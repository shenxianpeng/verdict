//! One run of a command, alone: its own root, network and processes. The host is
//! read-only, and `$HOME` and `/tmp` are new and empty.
//!
//! `run` starts this program again as `verdict __sandbox`, because the
//! namespaces must be entered by a process with one thread.

use crate::inputs::{Paths, WORK};
use crate::trace::{self, View};
use anyhow::{Context, Result, bail};
use libc::{c_int, c_ulong};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{Error, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, symlink};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::null;
use std::time::{Duration, Instant};

#[derive(Debug, Serialize, Deserialize)]
pub struct Spec {
    pub run: String,
    pub env: BTreeMap<String, String>,
    pub network: bool,
    /// Shown at `/work`.
    pub workspace: PathBuf,
    /// An empty directory to build the root on.
    pub root: PathBuf,
    pub log: PathBuf,
    pub home: Option<PathBuf>,
    /// What to show of `home`.
    pub show: Vec<String>,
    pub hide: Vec<PathBuf>,
    /// Shown at `CACHE`.
    pub cache: Option<PathBuf>,
}

/// In a place whose files are not recorded.
pub const CACHE: &str = "/run/cache";

pub enum End {
    Exit { code: i32, paths: Paths },
    Timeout,
}

#[derive(Serialize, Deserialize)]
struct Answer {
    code: i32,
    paths: String,
}

pub fn run(spec: &Spec, timeout: Duration) -> Result<End> {
    let deadline = Instant::now() + timeout;
    let mut child = Command::new("/proc/self/exe")
        .arg("__sandbox")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("starting the sandbox")?;
    child.stdin.take().unwrap().write_all(&serde_json::to_vec(spec)?)?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let (done, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut out, mut err) = (Vec::new(), String::new());
        let _ = stdout.read_to_end(&mut out);
        let _ = stderr.read_to_string(&mut err);
        let _ = done.send((out, err));
    });
    let answer = answer.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    if answer.is_err() {
        // Everything it started is killed with it.
        child.kill()?;
    }
    let status = child.wait()?;
    let Ok((out, err)) = answer else { return Ok(End::Timeout) };
    if !status.success() {
        bail!("sandbox: {}", if err.trim().is_empty() { status.to_string() } else { err.trim().to_string() });
    }
    let answer: Answer = serde_json::from_slice(&out)?;
    Ok(End::Exit { code: answer.code, paths: Paths::parse(&answer.paths) })
}

/// What `verdict __sandbox` does.
pub fn main() -> Result<()> {
    let spec: Spec = serde_json::from_reader(std::io::stdin())?;
    let log = File::create(&spec.log).context("log")?;
    let null_device = File::open("/dev/null")?;
    let proc: OwnedFd = File::open("/proc")?.into();

    enter(spec.network)?;
    let except = build_root(&spec)?;
    let (ours, theirs) = UnixStream::pair()?;

    // Not by unshare: a process that did that cannot have threads.
    let init = unsafe { libc::syscall(libc::SYS_clone, libc::CLONE_NEWPID | libc::SIGCHLD, 0, 0, 0, 0) } as libc::pid_t;
    if init < 0 {
        bail!("fork: {}", Error::last_os_error());
    }
    if init == 0 {
        drop(ours);
        let code = finish_root(&spec).and_then(|()| be_init(&spec, &log, &null_device, theirs)).unwrap_or_else(|error| {
            eprintln!("{error:#}");
            SETUP_FAILED
        });
        unsafe { libc::_exit(code) };
    }
    drop(theirs);
    let mut skip: Vec<String> = ["/proc", "/sys", "/dev", "/tmp", "/run"].map(Into::into).into();
    skip.extend(spec.home.iter().chain(&spec.hide).map(|path| path.display().to_string()));
    // None if the command could not be started.
    let tracers = receive_fd(&ours).map(|listener| trace::watch(listener, View { proc, skip, except })).unwrap_or_default();

    let mut status = 0;
    while unsafe { libc::waitpid(init, &mut status, 0) } < 0 {
        if Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            bail!("lost the command");
        }
    }
    if !libc::WIFEXITED(status) {
        bail!("the first process was killed");
    }
    let code = libc::WEXITSTATUS(status);
    if code == SETUP_FAILED {
        bail!("could not start the command");
    }
    let mut paths = Paths::default();
    for tracer in &tracers {
        for (path, uses) in &tracer.lock().unwrap().paths {
            uses.iter().for_each(|how| paths.add(path, *how));
        }
    }
    serde_json::to_writer(std::io::stdout(), &Answer { code, paths: paths.text() })?;
    Ok(())
}

/// Not a code that a shell gives.
const SETUP_FAILED: i32 = 199;

fn enter(network: bool) -> Result<()> {
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    let mut spaces = libc::CLONE_NEWUSER | libc::CLONE_NEWNS | libc::CLONE_NEWIPC | libc::CLONE_NEWUTS;
    if !network {
        spaces |= libc::CLONE_NEWNET;
    }
    check(unsafe { libc::unshare(spaces) }, "unshare (are user namespaces allowed here?)")?;
    die_with_parent();
    fs::write("/proc/self/setgroups", "deny")?;
    fs::write("/proc/self/uid_map", format!("{uid} {uid} 1"))?;
    fs::write("/proc/self/gid_map", format!("{gid} {gid} 1"))?;
    mount(None, Path::new("/"), None, libc::MS_REC | libc::MS_PRIVATE)
}

/// Everything but `/proc`. Returns the parts of `home` that show the host.
fn build_root(spec: &Spec) -> Result<Vec<String>> {
    let root = &spec.root;
    let inside = |path: &Path| root.join(path.strip_prefix("/").unwrap_or(path));
    tmpfs(root)?;
    for entry in fs::read_dir("/")? {
        let entry = entry?;
        let name = entry.file_name();
        if ["proc", "dev", "tmp", "run", "work"].iter().any(|own| name == *own) {
            continue;
        }
        let (from, to) = (entry.path(), root.join(&name));
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            symlink(fs::read_link(&from)?, &to)?;
        } else if kind.is_dir() && fs::read_dir(&from).is_ok() {
            fs::create_dir(&to)?;
            show(&from, &to)?;
        }
    }
    for name in ["proc", "dev", "tmp", "run", "work"] {
        fs::create_dir(root.join(name))?;
    }
    tmpfs(&root.join("tmp"))?;
    tmpfs(&root.join("run"))?;
    devices(&root.join("dev"))?;
    if spec.network && Path::new("/run/systemd/resolve").exists() {
        let names = root.join("run/systemd/resolve");
        fs::create_dir_all(&names)?;
        show(Path::new("/run/systemd/resolve"), &names)?;
    }

    for path in &spec.hide {
        if inside(path).is_dir() {
            tmpfs(&inside(path))?;
        }
    }
    let mut shown = vec![];
    if let Some(home) = &spec.home {
        let _ = fs::create_dir_all(inside(home));
        tmpfs(&inside(home))?;
        for name in &spec.show {
            let (from, to) = (home.join(name), inside(home).join(name));
            // Also when it is not there: then that is what was seen.
            shown.push(from.display().to_string());
            if from.is_dir() {
                fs::create_dir_all(&to)?;
            } else if from.is_file() {
                fs::create_dir_all(to.parent().unwrap())?;
                File::create(&to)?;
            } else {
                continue;
            }
            show(&from, &to)?;
        }
    }
    if let Some(cache) = &spec.cache {
        fs::create_dir(inside(Path::new(CACHE)))?;
        mount(Some(cache), &inside(Path::new(CACHE)), None, libc::MS_BIND)?;
    }
    mount(Some(&spec.workspace), &root.join("work"), None, libc::MS_BIND)?;
    Ok(shown)
}

/// Only the process that is first in the new process namespace may mount its
/// `/proc`, and only while the old one is still there.
fn finish_root(spec: &Spec) -> Result<()> {
    die_with_parent();
    let flags = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;
    mount(Some(Path::new("proc")), &spec.root.join("proc"), Some("proc"), flags).context("a new /proc")?;
    std::env::set_current_dir(&spec.root)?;
    let here = c".".as_ptr();
    check(unsafe { libc::syscall(libc::SYS_pivot_root, here, here) } as c_int, "pivot_root")?;
    check(unsafe { libc::umount2(here, libc::MNT_DETACH) }, "leaving the old root")?;
    std::env::set_current_dir("/")?;
    read_only(Path::new("/"), false)?;
    // Else the command could make a namespace of its own and mount in it.
    fs::write("/proc/sys/user/max_user_namespaces", "0")?;
    check(unsafe { libc::sethostname(c"verdict".as_ptr(), 7) }, "sethostname")?;
    if !spec.network {
        loopback()?;
    }
    Ok(())
}

fn be_init(spec: &Spec, log: &File, null_device: &File, tracer: UnixStream) -> Result<i32> {
    let command = unsafe { libc::fork() };
    if command == 0 {
        let error = start(spec, log, null_device, tracer).unwrap_err();
        eprintln!("{error:#}");
        unsafe { libc::_exit(SETUP_FAILED) };
    }
    drop(tracer);
    if command < 0 {
        bail!("fork: {}", Error::last_os_error());
    }
    loop {
        let mut status = 0;
        let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
        if pid == command {
            return Ok(if libc::WIFEXITED(status) { libc::WEXITSTATUS(status) } else { 128 + libc::WTERMSIG(status) });
        }
    }
}

/// Becomes the command.
fn start(spec: &Spec, log: &File, null_device: &File, tracer: UnixStream) -> Result<std::convert::Infallible> {
    let text = |s: &str| CString::new(s).context("a NUL in the command or its environment");
    let words = [text("sh")?, text("-c")?, text(&spec.run)?];
    let env = spec.env.iter().map(|(name, value)| text(&format!("{name}={value}"))).collect::<Result<Vec<_>>>()?;
    let pointers = |list: &[CString]| list.iter().map(|s| s.as_ptr()).chain([null()]).collect::<Vec<_>>();
    let (words, env) = (pointers(&words), pointers(&env));
    std::env::set_current_dir(WORK)?;
    unsafe {
        libc::setsid();
        libc::umask(0o022);
        for (from, to) in [(null_device, 0), (log, 1)] {
            check(libc::dup2(from.as_raw_fd(), to), "dup2")?;
        }
        drop_capabilities()?;
        // The errors of this function go to the sandbox, those of the command to the log.
        let errors = libc::fcntl(2, libc::F_DUPFD_CLOEXEC, 3);
        check(libc::syscall(libc::SYS_close_range, 3, c_int::MAX, libc::CLOSE_RANGE_CLOEXEC) as c_int, "close_range")?;
        check(libc::dup2(1, 2), "dup2")?;
        // From here on, each path that is used waits for the tracer.
        let result = trace::install_filter().and_then(|listener| send_fd(&tracer, &listener));
        if result.is_ok() {
            libc::execve(c"/bin/sh".as_ptr(), words.as_ptr(), env.as_ptr());
        }
        let error = Error::last_os_error();
        libc::dup2(errors, 2);
        result?;
        bail!("/bin/sh: {error}");
    }
}

fn drop_capabilities() -> Result<()> {
    #[repr(C)]
    struct Header(u32, c_int);
    const VERSION_3: u32 = 0x2008_0522;
    let none = [[0u32; 3]; 2];
    unsafe {
        let mut capability = 0;
        while libc::prctl(libc::PR_CAPBSET_DROP, capability, 0, 0, 0) == 0 {
            capability += 1;
        }
        check(libc::syscall(libc::SYS_capset, &Header(VERSION_3, 0), &none) as c_int, "capset")
    }
}

fn devices(dev: &Path) -> Result<()> {
    tmpfs(dev)?;
    for name in ["null", "zero", "full", "random", "urandom", "tty"] {
        File::create(dev.join(name))?;
        mount(Some(&Path::new("/dev").join(name)), &dev.join(name), None, libc::MS_BIND)?;
    }
    for (name, target) in
        [("fd", "/proc/self/fd"), ("stdin", "/proc/self/fd/0"), ("stdout", "/proc/self/fd/1"), ("stderr", "/proc/self/fd/2"), ("ptmx", "pts/ptmx")]
    {
        symlink(target, dev.join(name))?;
    }
    fs::create_dir(dev.join("shm"))?;
    fs::create_dir(dev.join("pts"))?;
    let options = CString::new("newinstance,ptmxmode=0666,mode=620")?;
    let target = c_path(&dev.join("pts"))?;
    let made = unsafe { libc::mount(c"devpts".as_ptr(), target.as_ptr(), c"devpts".as_ptr(), libc::MS_NOSUID | libc::MS_NOEXEC, options.as_ptr().cast()) };
    check(made, "devpts")
}

fn loopback() -> Result<()> {
    unsafe {
        let socket = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
        check(socket, "socket")?;
        let socket = OwnedFd::from_raw_fd(socket);
        let mut request: libc::ifreq = std::mem::zeroed();
        request.ifr_name[0] = b'l' as _;
        request.ifr_name[1] = b'o' as _;
        request.ifr_ifru.ifru_flags = (libc::IFF_UP | libc::IFF_RUNNING) as _;
        check(libc::ioctl(socket.as_raw_fd(), libc::SIOCSIFFLAGS as _, &request), "loopback")
    }
}

fn die_with_parent() {
    unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) };
}

/// Shows a part of the host, which cannot be changed there.
fn show(from: &Path, to: &Path) -> Result<()> {
    mount(Some(from), to, None, libc::MS_BIND | libc::MS_REC)?;
    read_only(to, true)
}

fn read_only(path: &Path, below: bool) -> Result<()> {
    #[repr(C)]
    struct Attributes {
        set: u64,
        clear: u64,
        propagation: u64,
        user: u64,
    }
    const MOUNT_ATTR_RDONLY: u64 = 1;
    let attributes = Attributes { set: MOUNT_ATTR_RDONLY, clear: 0, propagation: 0, user: 0 };
    let flags = if below { libc::AT_RECURSIVE } else { 0 };
    let name = c_path(path)?;
    let done = unsafe { libc::syscall(libc::SYS_mount_setattr, libc::AT_FDCWD, name.as_ptr(), flags, &attributes, size_of::<Attributes>()) };
    check(done as c_int, &format!("making {} read-only", path.display()))
}

fn tmpfs(path: &Path) -> Result<()> {
    mount(Some(Path::new("tmpfs")), path, Some("tmpfs"), libc::MS_NOSUID | libc::MS_NODEV)
}

fn mount(from: Option<&Path>, to: &Path, kind: Option<&str>, flags: c_ulong) -> Result<()> {
    let from = from.map(c_path).transpose()?;
    let kind = kind.map(CString::new).transpose()?;
    let target = c_path(to)?;
    let pointer = |s: &Option<CString>| s.as_ref().map_or(null(), |s| s.as_ptr());
    let done = unsafe { libc::mount(pointer(&from), target.as_ptr(), pointer(&kind), flags, null()) };
    check(done, &format!("mounting {}", to.display()))
}

fn c_path(path: &Path) -> Result<CString> {
    Ok(CString::new(path.as_os_str().as_encoded_bytes())?)
}

/// Room for one file descriptor, aligned as the kernel wants it.
type Control = [u64; 4];

fn message(byte: &mut libc::iovec, control: &mut Control) -> libc::msghdr {
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = byte;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = unsafe { libc::CMSG_SPACE(size_of::<c_int>() as u32) } as usize;
    message
}

fn send_fd(to: &UnixStream, fd: &OwnedFd) -> Result<()> {
    let mut byte = [0u8];
    let mut part = libc::iovec { iov_base: byte.as_mut_ptr().cast(), iov_len: 1 };
    let mut control = Control::default();
    let message = message(&mut part, &mut control);
    unsafe {
        let head = &mut *libc::CMSG_FIRSTHDR(&message);
        head.cmsg_level = libc::SOL_SOCKET;
        head.cmsg_type = libc::SCM_RIGHTS;
        head.cmsg_len = libc::CMSG_LEN(size_of::<c_int>() as u32) as usize;
        libc::CMSG_DATA(head).cast::<c_int>().write_unaligned(fd.as_raw_fd());
        check(libc::sendmsg(to.as_raw_fd(), &message, 0) as c_int, "sendmsg")
    }
}

fn receive_fd(from: &UnixStream) -> Option<OwnedFd> {
    let mut byte = [0u8];
    let mut part = libc::iovec { iov_base: byte.as_mut_ptr().cast(), iov_len: 1 };
    let mut control = Control::default();
    let mut message = message(&mut part, &mut control);
    unsafe {
        if libc::recvmsg(from.as_raw_fd(), &mut message, libc::MSG_CMSG_CLOEXEC) != 1 {
            return None;
        }
        let head = libc::CMSG_FIRSTHDR(&message).as_ref()?;
        Some(OwnedFd::from_raw_fd(libc::CMSG_DATA(head).cast::<c_int>().read_unaligned()))
    }
}

fn check(result: c_int, what: &str) -> Result<()> {
    if result < 0 {
        bail!("{what}: {}", Error::last_os_error());
    }
    Ok(())
}

/// The user a command runs as.
pub fn user() -> String {
    fs::metadata("/proc/self").map(|meta| format!("{}:{}", meta.uid(), meta.gid())).unwrap_or_default()
}
