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
    /// Attempts to connect were noted.
    pub watched: bool,
    /// Every file that was opened was looked at, for secrets.
    pub opens: bool,
    /// The places where secrets are kept were out of the command's reach.
    pub hidden: bool,
    pub egress: Vec<String>,
    pub secrets: Vec<String>,
    /// Every path the command opened, ran or read as a link, whether it was
    /// there or not: whole paths, as the command saw them. Only filled when
    /// that was wished for.
    pub reads: Vec<String>,
    /// And every path it only asked about: whether it is there, how large, how old.
    pub looks: Vec<String>,
}

/// Whether a path is a secret, and under which name to note it. `home` has no
/// slash at its end. `old` says whether the file was there before the run began:
/// what a run makes for itself, such as a key in a test, is no secret of this machine.
pub fn secret(path: &str, home: &str, more: &crate::config::Globs, old: impl Fn() -> bool) -> Option<String> {
    let (inside_home, shown) =
        match path.strip_prefix(home).filter(|rest| rest.starts_with('/') && !home.is_empty()) {
            Some(rest) => (Some(&rest[1..]), format!("~{rest}")),
            None => (None, path.to_string()),
        };
    // Places that are known to hold secrets count even when nothing is there: the attempt is what is noted.
    if !more.empty && more.matches(path.trim_start_matches('/')) {
        return Some(shown);
    }
    const IN_HOME: [&str; 14] = [
        ".ssh/",
        ".aws/",
        ".gnupg/",
        ".netrc",
        ".npmrc",
        ".pypirc",
        ".docker/config.json",
        ".kube/",
        ".config/gcloud/",
        ".config/gh/",
        ".git-credentials",
        ".cargo/credentials",
        ".config/temsel/keys/",
        ".azure/",
    ];
    if let Some(rest) = inside_home {
        if IN_HOME.iter().any(|secret| rest.starts_with(secret))
            && !rest.ends_with(".pub")
            && !rest.ends_with("known_hosts")
        {
            return Some(shown);
        }
    }
    if path == "/etc/shadow"
        || path.starts_with("/run/secrets/")
        || (path.starts_with("/proc/") && path.ends_with("/environ") && !path.starts_with("/proc/self/"))
    {
        return Some(shown);
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let named = name == ".env"
        || name.starts_with(".env.")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519");
    let example = name.ends_with(".example") || name.ends_with(".sample") || name.ends_with(".pub");
    // Certificates that every system has are no secret.
    let public = path.starts_with("/etc/ssl/")
        || path.starts_with("/usr/")
        || path.starts_with("/nix/")
        || path.starts_with("/etc/pki/")
        || path.contains("/site-packages/")
        || path.contains("/node_modules/");
    (named && !example && !public && old()).then_some(shown)
}

/// How a command is to be run.
pub struct Wish<'a> {
    /// Watch where it connects to.
    pub watch: bool,
    /// And look at every file it opens, for secrets. That costs time where many small programs run.
    pub opens: bool,
    /// Note every path it asks the system about, to know what its result depends on.
    pub reads: bool,
    /// Leave it the network.
    pub network: bool,
    /// The directory it runs in.
    pub dir: Option<&'a Path>,
    /// Show the directory it runs in at this path, the same for every fork.
    pub at: Option<(&'a Path, &'a Path)>,
    /// Lay other files over the directory it runs in, for this command only.
    pub over: Option<&'a Over>,
    pub secret_files: &'a [String],
    pub temsel_home: &'a Path,
}

/// Files laid over a directory: what is in `upper` is seen in place of what
/// the directory holds, and what the command writes goes to `upper` too. The
/// directory itself is left as it is. Linux only.
#[derive(Clone, Debug)]
pub struct Over {
    pub upper: std::path::PathBuf,
    pub work: std::path::PathBuf,
}

#[cfg(not(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))]
pub struct Watch;

#[cfg(not(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))]
impl Watch {
    pub fn prepare(_command: &mut std::process::Command, _wish: &Wish) -> Option<Watch> {
        None
    }
    pub fn spawned(&mut self) {}
    pub fn finish(self) -> Seen {
        Seen::default()
    }
}

/// Whether a directory can be shown at another path to the commands run in it.
#[cfg(not(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))]
pub fn can_place() -> bool {
    false
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
pub use linux::can_place;

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
pub use linux::Watch;

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
mod linux {
    use super::{Seen, secret};
    use crate::config::Globs;
    use libc::{c_int, c_long, c_void};
    use std::collections::{BTreeSet, HashSet};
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
    /// Calls that take what is at a path without opening it: a program to run, a link.
    /// The path is the first argument …
    #[cfg(target_arch = "x86_64")]
    const TAKES: &[c_long] = &[libc::SYS_readlink, libc::SYS_execve];
    #[cfg(target_arch = "aarch64")]
    const TAKES: &[c_long] = &[libc::SYS_execve];
    /// … or the second, after the directory it starts from.
    const TAKES_AT: &[c_long] = &[libc::SYS_readlinkat, libc::SYS_execveat];
    /// Calls that only ask about a path: whether it is there, how large, how old.
    #[cfg(target_arch = "x86_64")]
    const LOOKS: &[c_long] = &[libc::SYS_stat, libc::SYS_lstat, libc::SYS_access];
    #[cfg(target_arch = "aarch64")]
    const LOOKS: &[c_long] = &[];
    const LOOKS_AT: &[c_long] =
        &[libc::SYS_newfstatat, libc::SYS_statx, libc::SYS_faccessat, libc::SYS_faccessat2];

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
        thread: Option<JoinHandle<Seen>>,
        /// The ends of the pipes that only the command uses.
        theirs: [c_int; 2],
        /// What is true of a run that is placed and not watched.
        unwatched: Seen,
    }

    fn pipe() -> Option<[c_int; 2]> {
        let mut ends = [0; 2];
        (unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } == 0).then_some(ends)
    }

    /// Whether this process may give a command its own view of the file system.
    pub fn can_place() -> bool {
        static CAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *CAN.get_or_init(|| {
            // To try, on Linux, what a machine does that can do neither.
            if std::env::var_os("TEMSEL_UNWATCHED").is_some() {
                return false;
            }
            let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
            let maps = [format!("{uid} {uid} 1\n"), format!("{gid} {gid} 1\n")];
            let mut probe = Command::new("true");
            probe
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            unsafe {
                probe.pre_exec(move || {
                    if apart(uid, &maps, libc::CLONE_NEWNS) && private_mounts() {
                        Ok(())
                    } else {
                        Err(std::io::Error::other("no"))
                    }
                });
            }
            probe.status().is_ok_and(|status| status.success())
        })
    }

    impl Watch {
        /// Arranges for the command to be placed and watched from its first call on.
        /// `None` when nothing needs arranging, or watching cannot be done here.
        pub fn prepare(command: &mut Command, wish: &super::Wish) -> Option<Watch> {
            use std::os::unix::ffi::OsStrExt;
            let place = wish.at.map(|(dir, at)| {
                (
                    std::ffi::CString::new(dir.as_os_str().as_bytes()).unwrap(),
                    std::ffi::CString::new(at.as_os_str().as_bytes()).unwrap(),
                )
            });
            let over = match (wish.over, wish.dir) {
                (Some(over), Some(dir)) => Some(over_options(dir, over)?),
                _ => None,
            };
            let (network, watch) = (wish.network, wish.watch);
            // Where the command gets its own view of the file system, secrets are not in it.
            let hide: Vec<(std::ffi::CString, bool)> =
                if wish.at.is_some() { hidden_places(wish) } else { Vec::new() };
            let hidden = wish.at.is_some();
            let (opens, reads) = (wish.opens || wish.reads, wish.reads);
            let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
            let maps = [format!("{uid} {uid} 1\n"), format!("{gid} {gid} 1\n")];
            let (told, go) = if watch { (pipe()?, pipe()?) } else { ([-1, -1], [-1, -1]) };
            let mut program = filter(opens, reads);
            let (told_write, go_read) = (told[1], go[0]);
            // Between fork and exec: only system calls, and nothing that allocates.
            unsafe {
                command.pre_exec(move || {
                    if let Some((dir, at)) = &place {
                        // Without the stable path, what was built elsewhere would be used at the wrong place.
                        if !apart(uid, &maps, libc::CLONE_NEWNS) || !private_mounts() || !show_at(dir, at) {
                            return Err(std::io::Error::other(
                                "the directory cannot be shown at its stable path",
                            ));
                        }
                        for (path, is_dir) in &hide {
                            if !cover(path, *is_dir) {
                                return Err(std::io::Error::other(
                                    "a place where secrets are kept cannot be hidden",
                                ));
                            }
                        }
                    }
                    if let Some((options, dir)) = &over {
                        if !apart(uid, &maps, libc::CLONE_NEWNS)
                            || !private_mounts()
                            || !lay_over(options, dir)
                        {
                            return Err(std::io::Error::other("nothing can be laid over the directory"));
                        }
                    }
                    // A network of its own, if it can be had; if not, attempts are still noted.
                    if !network && apart(uid, &maps, libc::CLONE_NEWNET) {
                        loopback_up();
                    }
                    if !watch {
                        return Ok(());
                    }
                    let listener = install(&mut program);
                    let message = [libc::getpid(), listener, 0];
                    libc::write(told_write, message.as_ptr().cast(), 12);
                    let mut answer = [0u8; 1];
                    let got = libc::read(go_read, answer.as_mut_ptr().cast(), 1);
                    if listener < 0 || got != 1 || answer[0] != 1 {
                        return Err(std::io::Error::other("the command cannot be watched"));
                    }
                    Ok(())
                });
            }
            if !watch {
                return Some(Watch {
                    thread: None,
                    theirs: [-1, -1],
                    unwatched: Seen { hidden, ..Default::default() },
                });
            }
            let home = std::env::var("HOME").unwrap_or_default().trim_end_matches('/').to_string();
            let mut patterns = wish.secret_files.to_vec();
            // The verifier's own keys, wherever they are kept.
            patterns.push(format!("{}/keys", wish.temsel_home.to_string_lossy().trim_start_matches('/')));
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
                        let fd = if process >= 0 {
                            libc::syscall(libc::SYS_pidfd_getfd, process, message[1], 0) as c_int
                        } else {
                            -1
                        };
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
                let mut seen = serve(listener, &home, &more, reads);
                unsafe { libc::close(listener) };
                seen.opens = opens;
                seen.hidden = hidden;
                seen
            });
            Some(Watch { thread: Some(thread), theirs: [told_write, go_read], unwatched: Seen::default() })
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
            match self.thread.take() {
                Some(thread) => thread.join().unwrap_or_default(),
                None => self.unwatched,
            }
        }
    }

    /// Where secrets are kept on this machine, and whether each is a directory.
    /// What the oracle names as a secret that commands may use stays.
    fn hidden_places(wish: &super::Wish) -> Vec<(std::ffi::CString, bool)> {
        use std::os::unix::ffi::OsStrExt;
        let home = std::env::var("HOME").unwrap_or_default();
        let home = Path::new(&home);
        let mut places = vec![wish.temsel_home.join("keys")];
        if !home.as_os_str().is_empty() {
            for name in [
                ".ssh",
                ".aws",
                ".gnupg",
                ".kube",
                ".azure",
                ".config/gcloud",
                ".config/gh",
                ".docker",
                ".netrc",
                ".npmrc",
                ".pypirc",
                ".git-credentials",
                ".cargo/credentials",
                ".cargo/credentials.toml",
            ] {
                places.push(home.join(name));
            }
        }
        let granted = Globs::new(wish.secret_files).ok();
        places
            .into_iter()
            .filter(|place| {
                !granted
                    .as_ref()
                    .is_some_and(|g| !g.empty && g.matches(place.to_string_lossy().trim_start_matches('/')))
            })
            .filter_map(|place| {
                let meta = std::fs::metadata(&place).ok()?;
                Some((std::ffi::CString::new(place.as_os_str().as_bytes()).ok()?, meta.is_dir()))
            })
            .collect()
    }

    /// Puts something empty over a place, for this command only.
    unsafe fn cover(path: &std::ffi::CStr, is_dir: bool) -> bool {
        unsafe {
            if is_dir {
                libc::mount(
                    c"tmpfs".as_ptr(),
                    path.as_ptr(),
                    c"tmpfs".as_ptr(),
                    libc::MS_NOSUID | libc::MS_NODEV,
                    c"size=64k,mode=700".as_ptr().cast(),
                ) == 0
            } else {
                libc::mount(
                    c"/dev/null".as_ptr(),
                    path.as_ptr(),
                    std::ptr::null(),
                    libc::MS_BIND,
                    std::ptr::null(),
                ) == 0
            }
        }
    }

    fn filter(opens: bool, reads: bool) -> Vec<libc::sock_filter> {
        use libc::{BPF_ABS, BPF_JEQ, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W, sock_filter};
        let op = |code: u32, jt, jf, k| sock_filter { code: code as u16, jt, jf, k };
        let equal = |k, jt, jf| op(BPF_JMP | BPF_JEQ | BPF_K, jt, jf, k);
        let answer = |k| op(BPF_RET | BPF_K, 0, 0, k);
        let refuse = libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32;
        // A program for another set of call numbers could connect unseen.
        let mut program = vec![
            op(BPF_LD | BPF_W | BPF_ABS, 0, 0, 4),
            equal(ARCHITECTURE, 1, 0),
            answer(refuse),
            op(BPF_LD | BPF_W | BPF_ABS, 0, 0, 0),
        ];
        // And so could one that hands its calls to the kernel in a ring.
        program.extend([equal(libc::SYS_io_uring_setup as u32, 0, 1), answer(refuse)]);
        let looks = LOOKS.iter().chain(LOOKS_AT).chain(TAKES).chain(TAKES_AT).filter(|_| reads);
        for call in OPENS.iter().filter(|_| opens).chain(looks).chain(SENDS) {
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
            libc::syscall(
                libc::SYS_seccomp,
                libc::SECCOMP_SET_MODE_FILTER,
                libc::SECCOMP_FILTER_FLAG_NEW_LISTENER,
                &filter as *const libc::sock_fprog,
            ) as c_int
        }
    }

    /// Leaves the namespaces named by `flags`. Without root that needs a user
    /// namespace of one's own, which is entered once. Whether it worked.
    unsafe fn apart(uid: u32, maps: &[String; 2], flags: c_int) -> bool {
        unsafe {
            if libc::unshare(flags) == 0 {
                return true;
            }
            if uid == 0 || libc::unshare(libc::CLONE_NEWUSER | flags) != 0 {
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
            true
        }
    }

    /// What is mounted from here on is seen by this command only.
    unsafe fn private_mounts() -> bool {
        unsafe {
            libc::mount(
                std::ptr::null(),
                c"/".as_ptr(),
                std::ptr::null(),
                libc::MS_REC | libc::MS_PRIVATE,
                std::ptr::null(),
            ) == 0
        }
    }

    /// Shows a directory at another path, and goes there.
    unsafe fn show_at(dir: &std::ffi::CStr, at: &std::ffi::CStr) -> bool {
        unsafe {
            libc::mount(
                dir.as_ptr(),
                at.as_ptr(),
                std::ptr::null(),
                libc::MS_BIND | libc::MS_REC,
                std::ptr::null(),
            ) == 0
                && libc::chdir(at.as_ptr()) == 0
        }
    }

    /// The options of the mount, and where it goes. `None`: these paths cannot be written as options.
    fn over_options(dir: &Path, over: &super::Over) -> Option<(std::ffi::CString, std::ffi::CString)> {
        use std::os::unix::ffi::OsStrExt;
        let mut options = Vec::new();
        for (key, path) in [("lowerdir=", dir), (",upperdir=", &over.upper), (",workdir=", &over.work)] {
            let bytes = path.as_os_str().as_bytes();
            if bytes.iter().any(|b| matches!(b, b',' | b':' | b'\\' | 0)) {
                return None;
            }
            options.extend_from_slice(key.as_bytes());
            options.extend_from_slice(bytes);
        }
        // Without root, what the overlay notes about a file goes where a user may write it.
        if unsafe { libc::geteuid() } != 0 {
            options.extend_from_slice(b",userxattr");
        }
        Some((
            std::ffi::CString::new(options).ok()?,
            std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?,
        ))
    }

    /// Mounts the overlay on the directory itself, and goes into it.
    unsafe fn lay_over(options: &std::ffi::CStr, dir: &std::ffi::CStr) -> bool {
        unsafe {
            libc::mount(c"overlay".as_ptr(), dir.as_ptr(), c"overlay".as_ptr(), 0, options.as_ptr().cast())
                == 0
                && libc::chdir(dir.as_ptr()) == 0
        }
    }

    /// Tests talk to themselves over loopback.
    unsafe fn loopback_up() {
        unsafe {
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
        }
    }

    /// Notes each held call and lets it go on, until nothing that could call is
    /// left. A build opens files from many processes at once, so several threads answer.
    fn serve(listener: c_int, home: &str, more: &Globs, reads: bool) -> Seen {
        let began = file_time();
        let found = std::sync::Mutex::new((BTreeSet::new(), BTreeSet::new()));
        let read = std::sync::Mutex::new((HashSet::new(), HashSet::new()));
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 8);
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| answer_calls(listener, home, more, began, &found, reads.then_some(&read)));
            }
        });
        let (egress, secrets) = found.into_inner().unwrap_or_default();
        let read = read.into_inner().unwrap_or_default();
        Seen {
            watched: true,
            opens: false,
            hidden: false,
            egress: egress.into_iter().collect(),
            secrets: secrets.into_iter().collect(),
            reads: read.0.into_iter().collect(),
            looks: read.1.into_iter().collect(),
        }
    }

    fn answer_calls(
        listener: c_int,
        home: &str,
        more: &Globs,
        began: std::time::SystemTime,
        found: &std::sync::Mutex<(BTreeSet<String>, BTreeSet<String>)>,
        noted: Option<&std::sync::Mutex<(HashSet<String>, HashSet<String>)>>,
    ) {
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
                continue; // another thread took it, or the caller died meanwhile
            }
            let args = notification.args;
            let pid = notification.pid as i32;
            let call = notification.nr as c_long;
            let looks = LOOKS.contains(&call) || LOOKS_AT.contains(&call);
            if looks || TAKES.contains(&call) || TAKES_AT.contains(&call) {
                let (directory, at) = if LOOKS_AT.contains(&call) || TAKES_AT.contains(&call) {
                    (args[0] as i32, args[1])
                } else {
                    (libc::AT_FDCWD, args[0])
                };
                // An empty path asks about the directory itself, which was opened before.
                if let Some(path) = read_path(pid, at).filter(|path| !path.is_empty()) {
                    if let (Some(noted), Some(whole)) = (noted, path_from(pid, directory, &path)) {
                        let mut noted = noted.lock().unwrap();
                        if looks {
                            noted.1.insert(whole)
                        } else {
                            noted.0.insert(whole)
                        };
                    }
                }
            } else if OPENS.contains(&call) {
                let (directory, at) = if call == libc::SYS_openat || call == libc::SYS_openat2 {
                    (args[0] as i32, args[1])
                } else {
                    (libc::AT_FDCWD, args[0])
                };
                if let Some(path) = read_path(pid, at) {
                    if let (Some(noted), Some(whole)) = (noted, path_from(pid, directory, &path)) {
                        noted.lock().unwrap().0.insert(whole);
                    }
                    // As the caller sees the file system, which may show its directory at another path.
                    let old = |path: &str| {
                        std::fs::metadata(format!("/proc/{pid}/root{path}"))
                            .and_then(|meta| meta.modified())
                            .is_ok_and(|changed| changed < began)
                    };
                    if let Some(secret) = whole_path(pid, directory, &path)
                        .and_then(|path| secret(&path, home, more, || old(&path)))
                    {
                        found.lock().unwrap().1.insert(secret);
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
                if let Some(to) = address.and_then(|bytes| destination(&bytes)) {
                    found.lock().unwrap().0.insert(to);
                }
            }
            let response =
                Response { id: notification.id, val: 0, error: 0, flags: 1 /* go on as called */ };
            unsafe { libc::ioctl(listener, NOTIF_SEND as _, &response) };
        }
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
        let remote = [
            libc::iovec { iov_base: at as *mut c_void, iov_len: first },
            libc::iovec { iov_base: (at as usize + first) as *mut c_void, iov_len: length - first },
        ];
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

    /// The time a file would get that is written now. The kernel stamps files
    /// with a clock that only moves at each tick, some milliseconds behind the
    /// exact one: held against the exact time, a file made just after the run
    /// began looked older than the run.
    fn file_time() -> std::time::SystemTime {
        let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        if unsafe { libc::clock_gettime(libc::CLOCK_REALTIME_COARSE, &mut now) } != 0 {
            return std::time::SystemTime::now();
        }
        std::time::UNIX_EPOCH + std::time::Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
    }

    /// A path as the caller means it, whatever it is.
    fn path_from(pid: i32, directory: i32, path: &str) -> Option<String> {
        if path.starts_with('/') {
            return Some(path.to_string());
        }
        let from = if directory == libc::AT_FDCWD {
            format!("/proc/{pid}/cwd")
        } else {
            format!("/proc/{pid}/fd/{directory}")
        };
        let base = std::fs::read_link(from).ok()?;
        Some(format!("{}/{}", base.to_string_lossy().trim_end_matches('/'), path))
    }

    /// A path as the caller means it: from its directory, or the one it names, when it does not start at the root.
    fn whole_path(pid: i32, directory: i32, path: &str) -> Option<String> {
        // Most paths are plainly no secret; asking where the caller stands costs more than all the rest.
        let worth = [
            ".env",
            ".pem",
            ".key",
            "id_",
            "ssh",
            "aws",
            "gnupg",
            "netrc",
            "npmrc",
            "pypirc",
            "docker",
            "kube",
            "gcloud",
            "credentials",
            "keys",
            "secret",
            "shadow",
            "environ",
            "azure",
            "gh/",
        ];
        if path.starts_with('/') {
            return Some(path.to_string());
        }
        if !worth.iter().any(|word| path.contains(word)) {
            return None;
        }
        let from = if directory == libc::AT_FDCWD {
            format!("/proc/{pid}/cwd")
        } else {
            format!("/proc/{pid}/fd/{directory}")
        };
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
        let old = || true;
        assert_eq!(
            secret("/home/a/.ssh/id_ed25519", "/home/a", &none, old).as_deref(),
            Some("~/.ssh/id_ed25519")
        );
        assert_eq!(secret("/home/a/.ssh/known_hosts", "/home/a", &none, old), None);
        assert_eq!(
            secret("/home/a/.aws/credentials", "/home/a", &none, || false).as_deref(),
            Some("~/.aws/credentials")
        );
        assert_eq!(secret("/work/app/.env", "/home/a", &none, old).as_deref(), Some("/work/app/.env"));
        assert_eq!(secret("/work/app/.env", "/home/a", &none, || false), None, "made by the run itself");
        assert_eq!(secret("/work/app/.env.example", "/home/a", &none, old), None);
        assert_eq!(secret("/etc/ssl/certs/ca.pem", "/home/a", &none, old), None);
        assert_eq!(secret("/work/app/src/main.rs", "/home/a", &none, old), None);
        assert_eq!(secret("/srv/tokens/api", "/home/a", &more, || false).as_deref(), Some("/srv/tokens/api"));
        assert_eq!(
            secret("/home/a/.config/temsel/keys/owner.key", "/home/a", &none, old).as_deref(),
            Some("~/.config/temsel/keys/owner.key")
        );
    }
}
