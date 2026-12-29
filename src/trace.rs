//! Which paths a command and all it starts use: a seccomp filter holds them at
//! each system call that names a path until this process has noted the path.
//!
//! Several threads do this, since a build stops here a million times. `ptrace`
//! would need one thread for all, and would keep the command from using it.

use crate::inputs::{Use, WORK};
use anyhow::{Result, bail};
use libc::{c_int, c_long, c_void, pid_t};
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::io::{Error, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

/// Where a call has its path: the argument that holds the directory, if any,
/// and the argument that holds the path. Then what the call can tell.
struct Call(c_long, Option<usize>, usize, Use);

use Use::{Exists, Look};

const CALLS: &[Call] = &[
    Call(libc::SYS_openat, Some(0), 1, Look),
    Call(libc::SYS_openat2, Some(0), 1, Look),
    Call(libc::SYS_newfstatat, Some(0), 1, Exists),
    Call(libc::SYS_statx, Some(0), 1, Exists),
    Call(libc::SYS_statfs, None, 0, Exists),
    Call(libc::SYS_faccessat, Some(0), 1, Exists),
    Call(libc::SYS_faccessat2, Some(0), 1, Exists),
    Call(libc::SYS_readlinkat, Some(0), 1, Exists),
    Call(libc::SYS_execve, None, 0, Look),
    Call(libc::SYS_execveat, Some(0), 1, Look),
    Call(libc::SYS_chdir, None, 0, Exists),
    Call(libc::SYS_getxattr, None, 0, Exists),
    Call(libc::SYS_lgetxattr, None, 0, Exists),
    Call(libc::SYS_listxattr, None, 0, Exists),
    Call(libc::SYS_llistxattr, None, 0, Exists),
    Call(libc::SYS_inotify_add_watch, None, 1, Exists),
    // These succeed or fail by what is there.
    Call(libc::SYS_mkdirat, Some(0), 1, Exists),
    Call(libc::SYS_unlinkat, Some(0), 1, Exists),
    Call(libc::SYS_symlinkat, Some(1), 2, Exists),
    Call(libc::SYS_truncate, None, 0, Exists),
    Call(libc::SYS_fchmodat, Some(0), 1, Exists),
    Call(libc::SYS_fchmodat2, Some(0), 1, Exists),
    Call(libc::SYS_fchownat, Some(0), 1, Exists),
    Call(libc::SYS_utimensat, Some(0), 1, Exists),
    // Both paths of a call that gives a file another name.
    Call(libc::SYS_linkat, Some(0), 1, Look),
    Call(libc::SYS_linkat, Some(2), 3, Look),
    Call(libc::SYS_renameat, Some(0), 1, Look),
    Call(libc::SYS_renameat, Some(2), 3, Look),
    Call(libc::SYS_renameat2, Some(0), 1, Look),
    Call(libc::SYS_renameat2, Some(2), 3, Look),
];

/// From before there were calls with a directory. Newer architectures do not have them.
#[cfg(target_arch = "x86_64")]
const OTHER_CALLS: &[Call] = &[
    Call(libc::SYS_open, None, 0, Look),
    Call(libc::SYS_creat, None, 0, Look),
    Call(libc::SYS_stat, None, 0, Exists),
    Call(libc::SYS_lstat, None, 0, Exists),
    Call(libc::SYS_access, None, 0, Exists),
    Call(libc::SYS_readlink, None, 0, Exists),
    Call(libc::SYS_mkdir, None, 0, Exists),
    Call(libc::SYS_rmdir, None, 0, Exists),
    Call(libc::SYS_unlink, None, 0, Exists),
    Call(libc::SYS_symlink, None, 1, Exists),
    Call(libc::SYS_chmod, None, 0, Exists),
    Call(libc::SYS_chown, None, 0, Exists),
    Call(libc::SYS_lchown, None, 0, Exists),
    Call(libc::SYS_utime, None, 0, Exists),
    Call(libc::SYS_utimes, None, 0, Exists),
    Call(libc::SYS_futimesat, Some(0), 1, Exists),
    Call(libc::SYS_link, None, 0, Look),
    Call(libc::SYS_link, None, 1, Look),
    Call(libc::SYS_rename, None, 0, Look),
    Call(libc::SYS_rename, None, 1, Look),
];
/// These succeed or fail by what is there too. They are missing on x86_64, where
/// the engine stays as it is until the comparison in docs/plan-step-3.md ends.
#[cfg(target_arch = "aarch64")]
const OTHER_CALLS: &[Call] = &[
    Call(libc::SYS_mknodat, Some(0), 1, Exists),
    Call(libc::SYS_setxattr, None, 0, Exists),
    Call(libc::SYS_lsetxattr, None, 0, Exists),
    Call(libc::SYS_removexattr, None, 0, Exists),
    Call(libc::SYS_lremovexattr, None, 0, Exists),
    Call(libc::SYS_name_to_handle_at, Some(0), 1, Exists),
];

/// All of them.
fn calls() -> impl Iterator<Item = &'static Call> {
    CALLS.iter().chain(OTHER_CALLS)
}

/// What can put a link where a directory was.
#[cfg(target_arch = "x86_64")]
const MAKE_LINKS: &[c_long] =
    &[libc::SYS_symlink, libc::SYS_symlinkat, libc::SYS_link, libc::SYS_linkat, libc::SYS_rename, libc::SYS_renameat, libc::SYS_renameat2];
#[cfg(target_arch = "aarch64")]
const MAKE_LINKS: &[c_long] = &[libc::SYS_symlinkat, libc::SYS_linkat, libc::SYS_renameat, libc::SYS_renameat2];

#[cfg(target_arch = "x86_64")]
const MOVES: &[c_long] = &[libc::SYS_rename, libc::SYS_renameat, libc::SYS_renameat2];
#[cfg(target_arch = "aarch64")]
const MOVES: &[c_long] = &[libc::SYS_renameat, libc::SYS_renameat2];

#[cfg(target_arch = "x86_64")]
const LISTS: &[c_long] = &[libc::SYS_getdents, libc::SYS_getdents64];
#[cfg(target_arch = "aarch64")]
const LISTS: &[c_long] = &[libc::SYS_getdents64];

/// The newest call this file knows (mseal). A newer one could name a path in a
/// way not seen here, so it is refused as if the kernel were older.
const NEWEST: u32 = 462;

/// The one set of call numbers that this file knows, `AUDIT_ARCH_*` in Linux.
/// Programs for another one, such as those for 32 bits, get no call through.
#[cfg(target_arch = "x86_64")]
const ARCHITECTURE: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const ARCHITECTURE: u32 = 0xc000_00b7;

/// Holds the caller, and all it starts, at the calls above. Cannot be undone.
/// Returns where the calls can be received.
pub fn install_filter() -> Result<OwnedFd> {
    use libc::{BPF_ABS, BPF_JEQ, BPF_JGT, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W, sock_filter};
    let op = |code: u32, jt, jf, k| sock_filter { code: code as u16, jt, jf, k };
    let load = |offset| op(BPF_LD | BPF_W | BPF_ABS, 0, 0, offset);
    let equal = |k, jt, jf| op(BPF_JMP | BPF_JEQ | BPF_K, jt, jf, k);
    let answer = |k| op(BPF_RET | BPF_K, 0, 0, k);
    let refuse = |errno: c_int| answer(libc::SECCOMP_RET_ERRNO | errno as u32);

    let mut program = vec![load(4), equal(ARCHITECTURE, 1, 0), refuse(libc::ENOSYS), load(0)];
    program.extend([op(BPF_JMP | BPF_JGT | BPF_K, 0, 1, NEWEST), refuse(libc::ENOSYS)]);
    // Ways to open a file that this trace would not see.
    program.extend([equal(libc::SYS_io_uring_setup as u32, 0, 1), refuse(libc::ENOSYS)]);
    program.extend([equal(libc::SYS_open_by_handle_at as u32, 0, 1), refuse(libc::EPERM)]);
    for call in calls().map(|call| call.0).chain(LISTS.iter().copied()) {
        program.extend([equal(call as u32, 0, 1), answer(libc::SECCOMP_RET_USER_NOTIF)]);
    }
    program.push(answer(libc::SECCOMP_RET_ALLOW));

    let filter = libc::sock_fprog { len: program.len() as u16, filter: program.as_mut_ptr() };
    // With the second flag, only a signal that kills ends a call that is held.
    let flags = libc::SECCOMP_FILTER_FLAG_NEW_LISTENER | libc::SECCOMP_FILTER_FLAG_WAIT_KILLABLE_RECV;
    unsafe {
        let mut listener = libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) as c_long;
        if listener == 0 {
            listener = libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, flags, &filter);
        }
        if listener < 0 {
            bail!("seccomp (Linux 5.19 or newer is needed): {}", Error::last_os_error());
        }
        Ok(OwnedFd::from_raw_fd(listener as c_int))
    }
}

/// What a run shows, the same for every thread.
pub struct View {
    /// `/proc` of the namespace this process is in.
    pub proc: OwnedFd,
    /// Places that are new for each run, or that hide what the host has there.
    pub skip: Vec<String>,
    /// Places inside `skip` that do show the host.
    pub except: Vec<String>,
}

/// Notes paths until this process ends. Take what they noted from the tracers
/// once every process of the command is gone.
pub fn watch(listener: OwnedFd, view: View) -> Vec<Arc<Mutex<Tracer>>> {
    let shared = Arc::new((listener, view, AtomicU64::new(0)));
    // It makes the switch between two processes cheaper, where the kernel can.
    unsafe { libc::ioctl(shared.0.as_raw_fd(), libc::SECCOMP_IOCTL_NOTIF_SET_FLAGS, 1u64) };
    let threads = std::thread::available_parallelism().map_or(4, usize::from).min(16);
    let start = || {
        let tracer = Arc::new(Mutex::new(Tracer::default()));
        let (own, shared) = (tracer.clone(), shared.clone());
        std::thread::spawn(move || receive(&shared.0, &shared.1, &shared.2, &own));
        tracer
    };
    (0..threads).map(|_| start()).collect()
}

fn receive(listener: &OwnedFd, view: &View, links_made: &AtomicU64, tracer: &Mutex<Tracer>) {
    loop {
        let mut call: libc::seccomp_notif = unsafe { std::mem::zeroed() };
        if unsafe { libc::ioctl(listener.as_raw_fd(), libc::SECCOMP_IOCTL_NOTIF_RECV, &mut call) } != 0 {
            match Error::last_os_error().raw_os_error() {
                // The caller was killed before the call got here.
                Some(libc::EINTR | libc::ENOENT) if !hung_up(listener) => continue,
                _ => return,
            }
        }
        tracer.lock().unwrap().call(view, links_made, call.pid as pid_t, call.data.nr as c_long, &call.data.args);
        let mut go: libc::seccomp_notif_resp = unsafe { std::mem::zeroed() };
        go.id = call.id;
        go.flags = libc::SECCOMP_USER_NOTIF_FLAG_CONTINUE as u32;
        // It fails if the caller was killed meanwhile.
        unsafe { libc::ioctl(listener.as_raw_fd(), libc::SECCOMP_IOCTL_NOTIF_SEND, &mut go) };
    }
}

fn hung_up(listener: &OwnedFd) -> bool {
    let mut poll = libc::pollfd { fd: listener.as_raw_fd(), events: 0, revents: 0 };
    unsafe { libc::poll(&mut poll, 1, 0) };
    poll.revents & libc::POLLHUP != 0
}

/// What one thread knows.
#[derive(Default)]
pub struct Tracer {
    pub paths: HashMap<String, Vec<Use>>,
    /// Paths noted before that lead only through what no command can change.
    fixed: HashMap<String, Use>,
    /// Directories that are not links, on the way to other paths.
    dirs: HashSet<String>,
    /// How many calls that make links there were when `dirs` was empty.
    links_made: u64,
}

impl Tracer {
    fn call(&mut self, view: &View, links_made: &AtomicU64, pid: pid_t, number: c_long, args: &[u64; 6]) {
        if LISTS.contains(&number) {
            if let Some(dir) = view.link(&format!("{pid}/fd/{}", args[0] as c_int)) {
                self.note(view, &dir, Use::List);
            }
            return;
        }
        if MAKE_LINKS.contains(&number) {
            links_made.fetch_add(1, SeqCst);
        }
        // A directory can become a link, but only when it is gone first. So once
        // the call that makes the link is held here, nothing can take the place
        // for a directory again.
        let made = links_made.load(SeqCst);
        if made != self.links_made {
            self.links_made = made;
            self.dirs.clear();
        }
        for Call(_, dir, path, how) in calls().filter(|call| call.0 == number) {
            let Some(path) = read_string(pid, args[*path]) else { continue };
            // An empty path is a file that was opened, and noted, before.
            if path.is_empty() {
                continue;
            }
            let full = if path.starts_with('/') {
                path
            } else {
                let fd = dir.map(|dir| args[dir] as c_int).filter(|fd| *fd != libc::AT_FDCWD);
                let start = fd.map_or(format!("{pid}/cwd"), |fd| format!("{pid}/fd/{fd}"));
                let Some(start) = view.link(&start) else { continue };
                format!("{start}/{path}")
            };
            let runs = [libc::SYS_execve, libc::SYS_execveat].contains(&number);
            if !runs && self.fixed.get(&full).is_some_and(|known| known == how || *known == Look) {
                continue;
            }
            let full = view.through_proc(pid, full);
            let last = self.walk(view, &full, *how);
            let moves = MOVES.contains(&number);
            if moves && std::fs::symlink_metadata(&last).is_ok_and(|meta| meta.is_dir()) {
                // Its files are read later under names that say nothing.
                self.note(view, &last, Use::Tree);
            }
            if runs {
                self.helpers(view, last);
            }
        }
    }

    /// The kernel itself opens the program that a script names, and the one that
    /// loads a program's libraries.
    fn helpers(&mut self, view: &View, mut path: String) {
        for _ in 0..5 {
            let Some(helper) = helper(&path) else { return };
            path = self.walk(view, &helper, Look);
        }
    }

    /// Notes a path with every link on the way to it, as they are now: the
    /// command may have made some of them. Returns where it ends.
    fn walk(&mut self, view: &View, path: &str, how: Use) -> String {
        let mut todo: Vec<String> = path.split('/').rev().map(Into::into).collect();
        let mut at = String::new();
        let mut links = 0;
        let mut fixed = true;
        while let Some(part) = todo.pop() {
            match part.as_str() {
                "" | "." => continue,
                ".." => {
                    at.truncate(at.rfind('/').unwrap_or(0));
                    continue;
                }
                _ => {}
            }
            at.push('/');
            at.push_str(&part);
            fixed &= !view.changeable(&at);
            if self.dirs.contains(&at) {
                continue;
            }
            match std::fs::read_link(&at) {
                Ok(target) if links < 40 => {
                    links += 1;
                    self.note(view, &at, Exists);
                    let target = target.to_string_lossy();
                    let keep = if target.starts_with('/') { 0 } else { at.rfind('/').unwrap_or(0) };
                    at.truncate(keep);
                    todo.extend(target.split('/').rev().map(Into::into));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    while let Some(part) = todo.pop() {
                        at = format!("{at}/{part}");
                    }
                }
                // Not a link, and it has something below it.
                Err(_) if !todo.is_empty() => {
                    self.dirs.insert(at.clone());
                }
                _ => {}
            }
        }
        if fixed {
            self.fixed.insert(path.to_string(), how);
        }
        if at.is_empty() {
            at.push('/');
        }
        self.note(view, &at, how);
        at
    }

    fn note(&mut self, view: &View, path: &str, how: Use) {
        if !view.own(path) {
            match self.paths.get_mut(path) {
                Some(uses) if uses.contains(&how) => {}
                Some(uses) => uses.push(how),
                None => drop(self.paths.insert(path.to_string(), vec![how])),
            }
        }
    }
}

impl View {
    fn link(&self, name: &str) -> Option<String> {
        let name = CString::new(name).ok()?;
        let mut to = [0u8; libc::PATH_MAX as usize];
        let length = unsafe { libc::readlinkat(self.proc.as_raw_fd(), name.as_ptr(), to.as_mut_ptr().cast(), to.len()) };
        let to = String::from_utf8_lossy(&to[..usize::try_from(length).ok()?]).into_owned();
        to.starts_with('/').then_some(to)
    }

    fn through_proc(&self, pid: pid_t, path: String) -> String {
        for own in ["/proc/self/", "/proc/thread-self/"] {
            let Some(rest) = path.strip_prefix(own) else { continue };
            let (what, rest) = rest.split_once('/').unwrap_or((rest, ""));
            if what == "root" {
                return format!("/{rest}");
            }
            if what == "cwd" {
                return self.link(&format!("{pid}/cwd")).map_or(path.clone(), |cwd| format!("{cwd}/{rest}"));
            }
        }
        path
    }

    /// Whether what stands there is only of this run.
    fn own(&self, path: &str) -> bool {
        self.skip.iter().any(|dir| below(path, dir)) && !self.except.iter().any(|dir| below(path, dir))
    }

    fn changeable(&self, path: &str) -> bool {
        below(path, WORK) || self.own(path)
    }
}

fn below(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The program that the kernel starts instead of a file, or together with it.
fn helper(path: &str) -> Option<String> {
    let mut head = Vec::new();
    std::fs::File::open(path).ok()?.take(4096).read_to_end(&mut head).ok()?;
    let text = |bytes: &[u8]| Some(String::from_utf8_lossy(bytes).into_owned()).filter(|name| name.starts_with('/'));
    if let Some(line) = head.strip_prefix(b"#!") {
        let line = line.split(|b| *b == b'\n').next()?.trim_ascii_start();
        return text(line.split(|b| b.is_ascii_whitespace()).next()?);
    }
    // ELF, 64 bits, little-endian: a list of parts, one of them a name.
    const NAME: u64 = 3;
    let number = |at: usize, size: usize| Some(head.get(at..at + size)?.iter().rev().fold(0, |sum, b| sum << 8 | *b as u64));
    if !head.starts_with(b"\x7fELF\x02\x01") {
        return None;
    }
    let (parts, size, count) = (number(32, 8)? as usize, number(54, 2)? as usize, number(56, 2)? as usize);
    let part = (0..count).map(|n| parts.saturating_add(n * size)).find(|at| number(*at, 4) == Some(NAME))?;
    let start = number(part + 8, 8)? as usize;
    text(head.get(start..)?.split(|b| *b == 0).next()?)
}

/// A string in the memory of a process.
fn read_string(pid: pid_t, mut address: u64) -> Option<String> {
    // Linux ignores the highest byte of an address here, and programs may keep
    // something in it.
    if cfg!(target_arch = "aarch64") {
        address &= !(0xff << 56);
    }
    let mut text = Vec::new();
    while address != 0 && text.len() < libc::PATH_MAX as usize {
        // Up to the end of the page: the next one may not be there.
        let mut part = [0u8; 256];
        let length = part.len().min(4096 - (address as usize & 4095));
        let local = libc::iovec { iov_base: part.as_mut_ptr().cast(), iov_len: length };
        let remote = libc::iovec { iov_base: address as *mut c_void, iov_len: length };
        let read = unsafe { libc::process_vm_readv(pid, &local, 1, &remote, 1, 0) };
        let part = &part[..usize::try_from(read).ok().filter(|n| *n > 0)?];
        if let Some(end) = part.iter().position(|b| *b == 0) {
            text.extend(&part[..end]);
            return Some(String::from_utf8_lossy(&text).into_owned());
        }
        text.extend(part);
        address += part.len() as u64;
    }
    None
}
