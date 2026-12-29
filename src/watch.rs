//! Watching a command for two things that tests do not show: where it tries
//! to connect to, and which secrets it tries to read.
//!
//! On Linux a seccomp filter holds the command, and all it starts, at each
//! call that connects or opens, until this process has noted the address or
//! the path; then the call goes on. Without a network of its own the command
//! also cannot reach anything: an attempt fails, and is noted all the same.
//! Elsewhere nothing is watched, and the evidence says so.

use std::path::Path;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Seen {
    pub watched: bool,
    pub egress: Vec<String>,
    pub secrets: Vec<String>,
}

/// Whether a path is a secret, and under which name to note it. `home` has no slash at its end.
pub fn secret(path: &str, home: &str, more: &crate::config::Globs) -> Option<String> {
    let (inside_home, shown) = match path.strip_prefix(home).filter(|rest| rest.starts_with('/') && !home.is_empty()) {
        Some(rest) => (Some(&rest[1..]), format!("~{rest}")),
        None => (None, path.to_string()),
    };
    if !more.empty && more.matches(path.trim_start_matches('/')) {
        return Some(shown);
    }
    const IN_HOME: [&str; 14] = [
        ".ssh/", ".aws/", ".gnupg/", ".netrc", ".npmrc", ".pypirc", ".docker/config.json", ".kube/", ".config/gcloud/", ".config/gh/", ".git-credentials", ".cargo/credentials", ".config/temsel/keys/", ".azure/",
    ];
    if let Some(rest) = inside_home {
        if IN_HOME.iter().any(|secret| rest.starts_with(secret)) && !rest.ends_with(".pub") && !rest.ends_with("known_hosts") {
            return Some(shown);
        }
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let named = name == ".env" || name.starts_with(".env.") || name.ends_with(".pem") || name.ends_with(".key") || name.starts_with("id_rsa") || name.starts_with("id_ed25519");
    let example = name.ends_with(".example") || name.ends_with(".sample") || name.ends_with(".pub");
    // Certificates that every system has are no secret.
    let public = path.starts_with("/etc/ssl/") || path.starts_with("/usr/") || path.starts_with("/nix/") || path.starts_with("/etc/pki/") || path.contains("/site-packages/") || path.contains("/node_modules/");
    if (named && !example && !public) || path == "/etc/shadow" || path.starts_with("/run/secrets/") || (path.starts_with("/proc/") && path.ends_with("/environ")) {
        return Some(shown);
    }
    None
}

#[cfg(not(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))]
pub struct Watch;

#[cfg(not(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))]
impl Watch {
    pub fn prepare(_command: &mut std::process::Command, _network: bool, _secret_files: &[String], _temsel_home: &Path) -> Option<Watch> {
        None
    }
    pub fn spawned(&mut self) {}
    pub fn finish(self) -> Seen {
        Seen::default()
    }
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
pub use linux::Watch;

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
mod linux {
    use super::{Seen, secret};
    use crate::config::Globs;
    use libc::{c_int, c_long, c_void};
    use std::collections::BTreeSet;
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::Command;
    use std::thread::JoinHandle;

    #[cfg(target_arch = "x86_64")]
    const ARCHITECTURE: u32 = 0xc000_003e;
    #[cfg(target_arch = "aarch64")]
    const ARCHITECTURE: u32 = 0xc000_00b7;

    #[cfg(target_arch = "x86_64")]
    const OPENS: &[c_long] = &[libc::SYS_openat, libc::SYS_openat2, libc::SYS_open];
    #[cfg(target_arch = "aarch64")]
    const OPENS: &[c_long] = &[libc::SYS_openat, libc::SYS_openat2];
    const SENDS: &[c_long] = &[libc::SYS_connect, libc::SYS_sendto, libc::SYS_sendmsg, libc::SYS_sendmmsg];

    const NOTIF_RECV: libc::c_ulong = 0xc050_2100;
    const NOTIF_SEND: libc::c_ulong = 0xc018_2101;

    #[repr(C)]
    #[derive(Default)]
    struct Notification {
        id: u64,
        pid: u32,
        flags: u32,
        nr: c_int,
        arch: u32,
        instruction_pointer: u64,
        args: [u64; 6],
    }

    #[repr(C)]
    #[derive(Default)]
    struct Response {
        id: u64,
        val: i64,
        error: i32,
        flags: u32,
    }

    pub struct Watch {
        thread: JoinHandle<Seen>,
        /// The ends of the pipes that only the command uses.
        theirs: [c_int; 2],
    }

    fn pipe() -> Option<[c_int; 2]> {
        let mut ends = [0; 2];
        (unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } == 0).then_some(ends)
    }

    impl Watch {
        /// Arranges for the command to be watched from its first call on.
        /// `None` when that cannot be done here; the command then runs unwatched.
        pub fn prepare(command: &mut Command, network: bool, secret_files: &[String], temsel_home: &Path) -> Option<Watch> {
            let told = pipe()?;
            let go = pipe()?;
            let mut program = filter();
            let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
            let maps = [format!("{uid} {uid} 1\n"), format!("{gid} {gid} 1\n")];
            let (told_write, go_read) = (told[1], go[0]);
            // Between fork and exec: only system calls, and nothing that allocates.
            unsafe {
                command.pre_exec(move || {
                    let mut alone = 0i32;
                    if !network {
                        alone = own_network(uid, &maps) as i32;
                    }
                    let listener = install(&mut program);
                    let message = [libc::getpid(), listener, alone];
                    libc::write(told_write, message.as_ptr().cast(), 12);
                    let mut answer = [0u8; 1];
                    let got = libc::read(go_read, answer.as_mut_ptr().cast(), 1);
                    if listener < 0 || got != 1 || answer[0] != 1 {
                        return Err(std::io::Error::other("the command cannot be watched"));
                    }
                    Ok(())
                });
            }
            let home = std::env::var("HOME").unwrap_or_default().trim_end_matches('/').to_string();
            let mut patterns = secret_files.to_vec();
            // The verifier's own keys, wherever they are kept.
            patterns.push(format!("{}/keys", temsel_home.to_string_lossy().trim_start_matches('/')));
            let more = Globs::new(&patterns).ok()?;
            let (told_read, go_write) = (told[0], go[1]);
            let thread = std::thread::spawn(move || {
                let mut message = [0i32; 3];
                let got = unsafe { libc::read(told_read, message.as_mut_ptr().cast(), 12) };
                unsafe { libc::close(told_read) };
                let mut listener = -1;
                if got == 12 && message[1] >= 0 {
                    listener = unsafe {
                        let process = libc::syscall(libc::SYS_pidfd_open, message[0], 0) as c_int;
                        let fd = if process >= 0 { libc::syscall(libc::SYS_pidfd_getfd, process, message[1], 0) as c_int } else { -1 };
                        libc::close(process);
                        fd
                    };
                }
                let answer = [(listener >= 0) as u8];
                unsafe {
                    libc::write(go_write, answer.as_ptr().cast(), 1);
                    libc::close(go_write);
                }
                if listener < 0 {
                    return Seen::default();
                }
                let seen = serve(listener, &home, &more);
                unsafe { libc::close(listener) };
                seen
            });
            Some(Watch { thread, theirs: [told_write, go_read] })
        }

        /// To be called once the command is started, or could not be.
        pub fn spawned(&mut self) {
            for end in &mut self.theirs {
                if *end >= 0 {
                    unsafe { libc::close(*end) };
                    *end = -1;
                }
            }
        }

        /// After the command and all it started have ended.
        pub fn finish(mut self) -> Seen {
            self.spawned();
            self.thread.join().unwrap_or_default()
        }
    }

    fn filter() -> Vec<libc::sock_filter> {
        use libc::{BPF_ABS, BPF_JEQ, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W, sock_filter};
        let op = |code: u32, jt, jf, k| sock_filter { code: code as u16, jt, jf, k };
        let equal = |k, jt, jf| op(BPF_JMP | BPF_JEQ | BPF_K, jt, jf, k);
        let answer = |k| op(BPF_RET | BPF_K, 0, 0, k);
        let refuse = libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32;
        // A program for another set of call numbers could connect unseen.
        let mut program = vec![op(BPF_LD | BPF_W | BPF_ABS, 0, 0, 4), equal(ARCHITECTURE, 1, 0), answer(refuse), op(BPF_LD | BPF_W | BPF_ABS, 0, 0, 0)];
        // And so could one that hands its calls to the kernel in a ring.
        program.extend([equal(libc::SYS_io_uring_setup as u32, 0, 1), answer(refuse)]);
        for call in OPENS.iter().chain(SENDS) {
            program.extend([equal(*call as u32, 0, 1), answer(libc::SECCOMP_RET_USER_NOTIF)]);
        }
        program.push(answer(libc::SECCOMP_RET_ALLOW));
        program
    }

    /// In the command, before it becomes the command. The number of the listener, or -1.
    unsafe fn install(program: &mut [libc::sock_filter]) -> c_int {
        unsafe {
            let filter = libc::sock_fprog { len: program.len() as u16, filter: program.as_mut_ptr() };
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                return -1;
            }
            libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, libc::SECCOMP_FILTER_FLAG_NEW_LISTENER, &filter as *const libc::sock_fprog) as c_int
        }
    }

    /// A network with nothing in it but this machine's own loopback. Whether that worked.
    unsafe fn own_network(uid: u32, maps: &[String; 2]) -> bool {
        unsafe {
            if uid == 0 {
                if libc::unshare(libc::CLONE_NEWNET) != 0 {
                    return false;
                }
            } else {
                // Without root, a user namespace of one's own is what allows it.
                if libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNET) != 0 {
                    return false;
                }
                let put = |path: &[u8], text: &[u8]| {
                    let file = libc::open(path.as_ptr().cast(), libc::O_WRONLY);
                    if file >= 0 {
                        libc::write(file, text.as_ptr().cast(), text.len());
                        libc::close(file);
                    }
                };
                put(b"/proc/self/setgroups\0", b"deny");
                put(b"/proc/self/uid_map\0", maps[0].as_bytes());
                put(b"/proc/self/gid_map\0", maps[1].as_bytes());
            }
            // Tests talk to themselves over loopback.
            let socket = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
            if socket >= 0 {
                let mut request: libc::ifreq = std::mem::zeroed();
                request.ifr_name[0] = b'l' as libc::c_char;
                request.ifr_name[1] = b'o' as libc::c_char;
                if libc::ioctl(socket, libc::SIOCGIFFLAGS as _, &mut request) == 0 {
                    request.ifr_ifru.ifru_flags |= (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;
                    libc::ioctl(socket, libc::SIOCSIFFLAGS as _, &request);
                }
                libc::close(socket);
            }
            true
        }
    }

    /// Notes each held call and lets it go on, until nothing that could call is left.
    fn serve(listener: c_int, home: &str, more: &Globs) -> Seen {
        let (mut egress, mut secrets) = (BTreeSet::new(), BTreeSet::new());
        loop {
            let mut poll = libc::pollfd { fd: listener, events: libc::POLLIN, revents: 0 };
            let ready = unsafe { libc::poll(&mut poll, 1, -1) };
            if ready < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if poll.revents & libc::POLLIN == 0 {
                break; // hung up: every process under the filter is gone
            }
            let mut notification = Notification::default();
            if unsafe { libc::ioctl(listener, NOTIF_RECV as _, &mut notification) } != 0 {
                continue; // the caller died meanwhile
            }
            let args = notification.args;
            let pid = notification.pid as i32;
            let call = notification.nr as c_long;
            if OPENS.contains(&call) {
                let (directory, at) = if call == libc::SYS_openat || call == libc::SYS_openat2 { (args[0] as i32, args[1]) } else { (libc::AT_FDCWD, args[0]) };
                if let Some(path) = read_path(pid, at) {
                    if let Some(found) = whole_path(pid, directory, &path).and_then(|path| secret(&path, home, more)) {
                        secrets.insert(found);
                    }
                }
            } else {
                let address = if call == libc::SYS_connect {
                    read(pid, args[1], (args[2] as usize).min(28))
                } else if call == libc::SYS_sendto {
                    if args[4] == 0 { None } else { read(pid, args[4], (args[5] as usize).min(28)) }
                } else {
                    // sendmsg and sendmmsg: a header that starts with where the address is, and how long.
                    read(pid, args[1], 12).and_then(|header| {
                        let at = u64::from_ne_bytes(header[..8].try_into().unwrap());
                        let length = u32::from_ne_bytes(header[8..12].try_into().unwrap()) as usize;
                        if at == 0 { None } else { read(pid, at, length.min(28)) }
                    })
                };
                if let Some(found) = address.and_then(|bytes| destination(&bytes)) {
                    egress.insert(found);
                }
            }
            let response = Response { id: notification.id, val: 0, error: 0, flags: 1 /* go on as called */ };
            unsafe { libc::ioctl(listener, NOTIF_SEND as _, &response) };
        }
        Seen { watched: true, egress: egress.into_iter().collect(), secrets: secrets.into_iter().collect() }
    }

    /// An address outside this machine, as text. A question to a name server is `dns`, wherever it goes.
    fn destination(bytes: &[u8]) -> Option<String> {
        if bytes.len() < 8 {
            return None;
        }
        let family = u16::from_ne_bytes([bytes[0], bytes[1]]) as c_int;
        let port = u16::from_be_bytes([bytes[2], bytes[3]]);
        let (text, local) = if family == libc::AF_INET {
            let ip = Ipv4Addr::new(bytes[4], bytes[5], bytes[6], bytes[7]);
            (ip.to_string(), ip.is_loopback() || ip.is_unspecified())
        } else if family == libc::AF_INET6 && bytes.len() >= 24 {
            let ip = Ipv6Addr::from(<[u8; 16]>::try_from(&bytes[8..24]).unwrap());
            match ip.to_ipv4_mapped() {
                Some(ip) => (ip.to_string(), ip.is_loopback() || ip.is_unspecified()),
                None => (format!("[{ip}]"), ip.is_loopback() || ip.is_unspecified()),
            }
        } else {
            return None;
        };
        if port == 53 {
            return Some("dns".to_string());
        }
        (!local).then(|| format!("{text}:{port}"))
    }

    /// Memory of the caller. A read that crosses into a page that is not there gives what is before it.
    fn read(pid: i32, at: u64, length: usize) -> Option<Vec<u8>> {
        if at == 0 || length == 0 {
            return None;
        }
        let mut buffer = vec![0u8; length];
        let first = (4096 - (at as usize % 4096)).min(length);
        let local = libc::iovec { iov_base: buffer.as_mut_ptr().cast::<c_void>(), iov_len: length };
        let remote = [libc::iovec { iov_base: at as *mut c_void, iov_len: first }, libc::iovec { iov_base: (at as usize + first) as *mut c_void, iov_len: length - first }];
        let parts = if length > first { 2 } else { 1 };
        let got = unsafe { libc::process_vm_readv(pid, &local, 1, remote.as_ptr(), parts, 0) };
        if got <= 0 {
            return None;
        }
        buffer.truncate(got as usize);
        Some(buffer)
    }

    fn read_path(pid: i32, at: u64) -> Option<String> {
        let bytes = read(pid, at, 4096)?;
        let end = bytes.iter().position(|b| *b == 0)?;
        String::from_utf8(bytes[..end].to_vec()).ok()
    }

    /// A path as the caller means it: from its directory, or the one it names, when it does not start at the root.
    fn whole_path(pid: i32, directory: i32, path: &str) -> Option<String> {
        // Most paths are plainly no secret; asking where the caller stands costs more than all the rest.
        let worth = [".env", ".pem", ".key", "id_", "ssh", "aws", "gnupg", "netrc", "npmrc", "pypirc", "docker", "kube", "gcloud", "credentials", "keys", "secret", "shadow", "environ", "azure", "gh/"];
        if path.starts_with('/') {
            return Some(path.to_string());
        }
        if !worth.iter().any(|word| path.contains(word)) {
            return None;
        }
        let from = if directory == libc::AT_FDCWD { format!("/proc/{pid}/cwd") } else { format!("/proc/{pid}/fd/{directory}") };
        let base = std::fs::read_link(from).ok()?;
        Some(format!("{}/{}", base.to_string_lossy().trim_end_matches('/'), path.trim_start_matches("./")))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn addresses() {
            let mut v4 = vec![2, 0, 0x01, 0xbb, 93, 184, 216, 34];
            v4.extend([0; 8]);
            assert_eq!(destination(&v4).as_deref(), Some("93.184.216.34:443"));
            let local = [2, 0, 0x1f, 0x90, 127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];
            assert_eq!(destination(&local), None);
            let dns = [2, 0, 0, 53, 127, 0, 0, 53, 0, 0, 0, 0, 0, 0, 0, 0];
            assert_eq!(destination(&dns).as_deref(), Some("dns"));
            let mut v6 = vec![10, 0, 0x01, 0xbb, 0, 0, 0, 0];
            v6.extend([0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
            v6.extend([0; 4]);
            assert_eq!(destination(&v6).as_deref(), Some("[2001:db8::1]:443"));
            assert_eq!(destination(&[1, 0, b'/', b't', b'm', b'p', 0, 0]), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_a_secret() {
        let none = crate::config::Globs::new(&[]).unwrap();
        let more = crate::config::Globs::new(&["srv/tokens".to_string()]).unwrap();
        assert_eq!(secret("/home/a/.ssh/id_ed25519", "/home/a", &none).as_deref(), Some("~/.ssh/id_ed25519"));
        assert_eq!(secret("/home/a/.ssh/known_hosts", "/home/a", &none), None);
        assert_eq!(secret("/home/a/.aws/credentials", "/home/a", &none).as_deref(), Some("~/.aws/credentials"));
        assert_eq!(secret("/work/app/.env", "/home/a", &none).as_deref(), Some("/work/app/.env"));
        assert_eq!(secret("/work/app/.env.example", "/home/a", &none), None);
        assert_eq!(secret("/etc/ssl/certs/ca.pem", "/home/a", &none), None);
        assert_eq!(secret("/work/app/src/main.rs", "/home/a", &none), None);
        assert_eq!(secret("/srv/tokens/api", "/home/a", &more).as_deref(), Some("/srv/tokens/api"));
        assert_eq!(secret("/home/a/.config/temsel/keys/owner.key", "/home/a", &none).as_deref(), Some("~/.config/temsel/keys/owner.key"));
    }
}
