//! Which paths a command and all it starts use: a seccomp filter stops them at
//! each system call that names a path, and this process notes the path.

#[cfg(not(all(target_arch = "x86_64", target_os = "linux")))]
compile_error!("verdict runs on x86_64 Linux only, for now");

use crate::inputs::{Paths, Use};
use anyhow::{Result, bail};
use libc::{c_int, c_long, c_void, pid_t};
use std::ffi::CString;
use std::io::{Error, Read};
use std::os::fd::{AsRawFd, OwnedFd};

/// Where a call has its path: the argument that holds the directory, if any,
/// and the argument that holds the path. Then what the call can tell.
struct Call(c_long, Option<usize>, usize, Use);

use Use::{Exists, Look};

const CALLS: &[Call] = &[
    Call(libc::SYS_open, None, 0, Look),
    Call(libc::SYS_creat, None, 0, Look),
    Call(libc::SYS_openat, Some(0), 1, Look),
    Call(libc::SYS_openat2, Some(0), 1, Look),
    Call(libc::SYS_stat, None, 0, Exists),
    Call(libc::SYS_lstat, None, 0, Exists),
    Call(libc::SYS_newfstatat, Some(0), 1, Exists),
    Call(libc::SYS_statx, Some(0), 1, Exists),
    Call(libc::SYS_statfs, None, 0, Exists),
    Call(libc::SYS_access, None, 0, Exists),
    Call(libc::SYS_faccessat, Some(0), 1, Exists),
    Call(libc::SYS_faccessat2, Some(0), 1, Exists),
    Call(libc::SYS_readlink, None, 0, Exists),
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
    Call(libc::SYS_mkdir, None, 0, Exists),
    Call(libc::SYS_mkdirat, Some(0), 1, Exists),
    Call(libc::SYS_rmdir, None, 0, Exists),
    Call(libc::SYS_unlink, None, 0, Exists),
    Call(libc::SYS_unlinkat, Some(0), 1, Exists),
    Call(libc::SYS_symlink, None, 1, Exists),
    Call(libc::SYS_symlinkat, Some(1), 2, Exists),
    Call(libc::SYS_truncate, None, 0, Exists),
    Call(libc::SYS_chmod, None, 0, Exists),
    Call(libc::SYS_fchmodat, Some(0), 1, Exists),
    Call(libc::SYS_fchmodat2, Some(0), 1, Exists),
    Call(libc::SYS_chown, None, 0, Exists),
    Call(libc::SYS_lchown, None, 0, Exists),
    Call(libc::SYS_fchownat, Some(0), 1, Exists),
    Call(libc::SYS_utime, None, 0, Exists),
    Call(libc::SYS_utimes, None, 0, Exists),
    Call(libc::SYS_futimesat, Some(0), 1, Exists),
    Call(libc::SYS_utimensat, Some(0), 1, Exists),
    // Both paths of a call that gives a file another name.
    Call(libc::SYS_link, None, 0, Look),
    Call(libc::SYS_link, None, 1, Look),
    Call(libc::SYS_linkat, Some(0), 1, Look),
    Call(libc::SYS_linkat, Some(2), 3, Look),
    Call(libc::SYS_rename, None, 0, Look),
    Call(libc::SYS_rename, None, 1, Look),
    Call(libc::SYS_renameat, Some(0), 1, Look),
    Call(libc::SYS_renameat, Some(2), 3, Look),
    Call(libc::SYS_renameat2, Some(0), 1, Look),
    Call(libc::SYS_renameat2, Some(2), 3, Look),
];

const LISTS: [c_long; 2] = [libc::SYS_getdents, libc::SYS_getdents64];

/// The newest call this file knows (mseal). A newer one could name a path in a
/// way not seen here, so it is refused as if the kernel were older.
const NEWEST: u32 = 462;

const AUDIT_ARCH_X86_64: u32 = 0xc000_003e;

/// Stops the caller, and all it starts, at the calls above. Cannot be undone.
pub fn install_filter() -> Result<()> {
    use libc::{BPF_ABS, BPF_JEQ, BPF_JGT, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W, sock_filter};
    let op = |code: u32, jt, jf, k| sock_filter { code: code as u16, jt, jf, k };
    let load = |offset| op(BPF_LD | BPF_W | BPF_ABS, 0, 0, offset);
    let equal = |k, jt, jf| op(BPF_JMP | BPF_JEQ | BPF_K, jt, jf, k);
    let answer = |k| op(BPF_RET | BPF_K, 0, 0, k);
    let refuse = |errno: c_int| answer(libc::SECCOMP_RET_ERRNO | errno as u32);

    let mut program = vec![load(4), equal(AUDIT_ARCH_X86_64, 1, 0), refuse(libc::ENOSYS), load(0)];
    program.extend([op(BPF_JMP | BPF_JGT | BPF_K, 0, 1, NEWEST), refuse(libc::ENOSYS)]);
    // Ways to open a file that this trace would not see.
    program.extend([equal(libc::SYS_io_uring_setup as u32, 0, 1), refuse(libc::ENOSYS)]);
    program.extend([equal(libc::SYS_open_by_handle_at as u32, 0, 1), refuse(libc::EPERM)]);
    for call in CALLS.iter().map(|call| call.0).chain(LISTS) {
        program.extend([equal(call as u32, 0, 1), answer(libc::SECCOMP_RET_TRACE)]);
    }
    program.push(answer(libc::SECCOMP_RET_ALLOW));

    let filter = libc::sock_fprog { len: program.len() as u16, filter: program.as_mut_ptr() };
    unsafe {
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            || libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &filter as *const _ as *const c_void) != 0
        {
            bail!("seccomp: {}", Error::last_os_error());
        }
    }
    Ok(())
}

pub struct Tracer {
    /// `/proc` of the namespace this process is in.
    pub proc: OwnedFd,
    /// Places that are new for each run, or that hide what the host has there.
    pub skip: Vec<String>,
    /// Places inside `skip` that do show the host.
    pub except: Vec<String>,
    pub paths: Paths,
}

/// Follows `pid`, which must not have started anything yet.
pub fn attach(pid: pid_t) -> Result<()> {
    let options = libc::PTRACE_O_TRACEFORK
        | libc::PTRACE_O_TRACEVFORK
        | libc::PTRACE_O_TRACECLONE
        | libc::PTRACE_O_TRACEEXEC
        | libc::PTRACE_O_TRACESECCOMP
        | libc::PTRACE_O_EXITKILL;
    if unsafe { libc::ptrace(libc::PTRACE_SEIZE, pid, 0, options as c_long) } != 0 {
        bail!("ptrace: {}", Error::last_os_error());
    }
    Ok(())
}

impl Tracer {
    /// Runs until `init` and everything under it is gone; its wait status.
    pub fn watch(&mut self, init: pid_t) -> Result<c_int> {
        let mut result = None;
        loop {
            let mut status = 0;
            let pid = unsafe { libc::waitpid(-1, &mut status, libc::__WALL) };
            if pid < 0 {
                match Error::last_os_error().raw_os_error() {
                    Some(libc::EINTR) => continue,
                    _ => break,
                }
            }
            if !libc::WIFSTOPPED(status) {
                if pid == init {
                    result = Some(status);
                }
                continue;
            }
            let signal = libc::WSTOPSIG(status);
            let mut request = libc::PTRACE_CONT;
            let mut deliver = 0;
            match status >> 16 {
                libc::PTRACE_EVENT_SECCOMP => self.call(pid),
                libc::PTRACE_EVENT_EXEC => self.started(pid),
                libc::PTRACE_EVENT_STOP if signal != libc::SIGTRAP => request = libc::PTRACE_LISTEN,
                0 => deliver = signal,
                _ => {}
            }
            // It fails if the process was killed meanwhile, which is then the next event.
            unsafe { libc::ptrace(request, pid, 0, deliver as c_long) };
        }
        result.ok_or_else(|| anyhow::anyhow!("lost the command"))
    }

    fn call(&mut self, pid: pid_t) {
        let mut info: libc::ptrace_syscall_info = unsafe { std::mem::zeroed() };
        let size = size_of_val(&info);
        if unsafe { libc::ptrace(libc::PTRACE_GET_SYSCALL_INFO, pid, size, &mut info) } < 0 {
            return;
        }
        let (number, args) = unsafe { (info.u.seccomp.nr as c_long, info.u.seccomp.args) };
        if LISTS.contains(&number) {
            if let Some(dir) = self.link(&format!("{pid}/fd/{}", args[0] as c_int)) {
                self.note(&dir, Use::List);
            }
            return;
        }
        for Call(_, dir, path, how) in CALLS.iter().filter(|call| call.0 == number) {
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
                let Some(start) = self.link(&start) else { continue };
                format!("{start}/{path}")
            };
            let full = self.through_proc(pid, full);
            let last = self.walk(&full, *how);
            let moves = [libc::SYS_rename, libc::SYS_renameat, libc::SYS_renameat2].contains(&number);
            if moves && std::fs::symlink_metadata(&last).is_ok_and(|meta| meta.is_dir()) {
                // Its files are read later under names that say nothing.
                self.note(&last, Use::Tree);
            }
            if [libc::SYS_execve, libc::SYS_execveat].contains(&number) {
                self.script(last);
            }
        }
    }

    /// The kernel itself opens the program that a script names.
    fn script(&mut self, mut path: String) {
        for _ in 0..5 {
            let mut head = [0; 256];
            let read = std::fs::File::open(&path).and_then(|mut file| file.read(&mut head));
            let Ok(length) = read else { return };
            let Some(line) = head[..length].strip_prefix(b"#!") else { return };
            let line = line.split(|b| *b == b'\n').next().unwrap_or_default();
            let line = String::from_utf8_lossy(line);
            let Some(program) = line.split_whitespace().next().filter(|p| p.starts_with('/')) else { return };
            path = self.walk(program, Look);
        }
    }

    /// And the one that loads a program's libraries.
    fn started(&mut self, pid: pid_t) {
        let Ok(maps) = std::fs::read_to_string(self.at(&format!("{pid}/maps"))) else { return };
        let files: Vec<String> = maps.lines().filter_map(|line| line.find('/').map(|at| line[at..].to_string())).collect();
        for file in files {
            self.walk(&file, Look);
        }
    }

    fn at(&self, name: &str) -> String {
        format!("/proc/self/fd/{}/{name}", self.proc.as_raw_fd())
    }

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

    /// Notes a path with every link on the way to it, as they are now: the
    /// command may have made some of them. Returns where it ends.
    fn walk(&mut self, path: &str, how: Use) -> String {
        let mut todo: Vec<String> = path.split('/').rev().map(Into::into).collect();
        let mut at = String::new();
        let mut links = 0;
        while let Some(part) = todo.pop() {
            match part.as_str() {
                "" | "." => continue,
                ".." => {
                    at.truncate(at.rfind('/').unwrap_or(0));
                    continue;
                }
                _ => {}
            }
            at = format!("{at}/{part}");
            match std::fs::read_link(&at) {
                Ok(target) if links < 40 => {
                    links += 1;
                    self.note(&at, Exists);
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
                _ => {}
            }
        }
        if at.is_empty() {
            at.push('/');
        }
        self.note(&at, how);
        at
    }

    fn note(&mut self, path: &str, how: Use) {
        let under = |dirs: &[String]| dirs.iter().any(|dir| path.strip_prefix(dir.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')));
        if !under(&self.skip) || under(&self.except) {
            self.paths.add(path, how);
        }
    }
}

/// A string in the memory of a stopped process.
fn read_string(pid: pid_t, mut address: u64) -> Option<String> {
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
