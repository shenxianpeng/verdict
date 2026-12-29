//! Every system call that names a path makes that path an input. Which calls
//! there are, and their numbers, depends on the architecture.

#![cfg(all(any(target_arch = "x86_64", target_arch = "aarch64"), target_os = "linux"))]

use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// What a call is given. Most calls below then fail, but what they answer still
/// comes from what is there.
enum Give {
    /// `d/f`
    Path,
    /// `f`, for a call that is also given `Dir`
    Name,
    /// The directory `d`, opened
    Dir,
    /// Nothing is there.
    Missing,
    /// Room for an answer, or a structure of zeros
    Room,
    Number(i64),
}
use Give::*;

type Case = (&'static str, i64, &'static [Give]);

const CASES: &[Case] = &[
    ("openat", libc::SYS_openat, &[Dir, Name, Number(0)]),
    ("openat2", libc::SYS_openat2, &[Dir, Name, Room, Number(24)]),
    ("newfstatat", libc::SYS_newfstatat, &[Dir, Name, Room, Number(0)]),
    ("statx", libc::SYS_statx, &[Dir, Name, Number(0), Number(0xfff), Room]),
    ("statfs", libc::SYS_statfs, &[Path, Room]),
    ("faccessat", libc::SYS_faccessat, &[Dir, Name, Number(0)]),
    ("faccessat2", libc::SYS_faccessat2, &[Dir, Name, Number(0), Number(0)]),
    ("readlinkat", libc::SYS_readlinkat, &[Dir, Name, Room, Number(99)]),
    ("execve", libc::SYS_execve, &[Path, Room, Room]),
    ("execveat", libc::SYS_execveat, &[Dir, Name, Room, Room, Number(0)]),
    ("chdir", libc::SYS_chdir, &[Path]),
    ("getxattr", libc::SYS_getxattr, &[Path, Missing, Room, Number(99)]),
    ("lgetxattr", libc::SYS_lgetxattr, &[Path, Missing, Room, Number(99)]),
    ("listxattr", libc::SYS_listxattr, &[Path, Room, Number(99)]),
    ("llistxattr", libc::SYS_llistxattr, &[Path, Room, Number(99)]),
    ("inotify_add_watch", libc::SYS_inotify_add_watch, &[Number(-1), Path, Number(2)]),
    ("mkdirat", libc::SYS_mkdirat, &[Dir, Name, Number(0o755)]),
    ("unlinkat", libc::SYS_unlinkat, &[Dir, Name, Number(0)]),
    ("symlinkat", libc::SYS_symlinkat, &[Missing, Dir, Name]),
    ("truncate", libc::SYS_truncate, &[Path, Number(0)]),
    ("fchmodat", libc::SYS_fchmodat, &[Dir, Name, Number(0o600)]),
    ("fchmodat2", libc::SYS_fchmodat2, &[Dir, Name, Number(0o600), Number(0)]),
    ("fchownat", libc::SYS_fchownat, &[Dir, Name, Number(-1), Number(-1), Number(0)]),
    ("utimensat", libc::SYS_utimensat, &[Dir, Name, Number(0), Number(0)]),
    ("linkat_from", libc::SYS_linkat, &[Dir, Name, Dir, Missing, Number(0)]),
    ("linkat_to", libc::SYS_linkat, &[Dir, Missing, Dir, Name, Number(0)]),
    ("renameat_from", libc::SYS_renameat, &[Dir, Name, Dir, Missing]),
    ("renameat_to", libc::SYS_renameat, &[Dir, Missing, Dir, Name]),
    ("renameat2_from", libc::SYS_renameat2, &[Dir, Name, Dir, Missing, Number(0)]),
    ("renameat2_to", libc::SYS_renameat2, &[Dir, Missing, Dir, Name, Number(0)]),
];

#[cfg(target_arch = "x86_64")]
const OTHER_CASES: &[Case] = &[
    ("open", libc::SYS_open, &[Path, Number(0)]),
    ("creat", libc::SYS_creat, &[Path, Number(0o644)]),
    ("stat", libc::SYS_stat, &[Path, Room]),
    ("lstat", libc::SYS_lstat, &[Path, Room]),
    ("access", libc::SYS_access, &[Path, Number(0)]),
    ("readlink", libc::SYS_readlink, &[Path, Room, Number(99)]),
    ("mkdir", libc::SYS_mkdir, &[Path, Number(0o755)]),
    ("rmdir", libc::SYS_rmdir, &[Path]),
    ("unlink", libc::SYS_unlink, &[Path]),
    ("symlink", libc::SYS_symlink, &[Missing, Path]),
    ("chmod", libc::SYS_chmod, &[Path, Number(0o600)]),
    ("chown", libc::SYS_chown, &[Path, Number(-1), Number(-1)]),
    ("lchown", libc::SYS_lchown, &[Path, Number(-1), Number(-1)]),
    ("utime", libc::SYS_utime, &[Path, Number(0)]),
    ("utimes", libc::SYS_utimes, &[Path, Number(0)]),
    ("futimesat", libc::SYS_futimesat, &[Dir, Name, Number(0)]),
    ("link_from", libc::SYS_link, &[Path, Missing]),
    ("link_to", libc::SYS_link, &[Missing, Path]),
    ("rename_from", libc::SYS_rename, &[Path, Missing]),
    ("rename_to", libc::SYS_rename, &[Missing, Path]),
];
#[cfg(target_arch = "aarch64")]
const OTHER_CASES: &[Case] = &[
    ("mknodat", libc::SYS_mknodat, &[Dir, Name, Number(0o100644), Number(0)]),
    ("setxattr", libc::SYS_setxattr, &[Path, Missing, Room, Number(1), Number(0)]),
    ("lsetxattr", libc::SYS_lsetxattr, &[Path, Missing, Room, Number(1), Number(0)]),
    ("removexattr", libc::SYS_removexattr, &[Path, Missing]),
    ("lremovexattr", libc::SYS_lremovexattr, &[Path, Missing]),
    ("name_to_handle_at", libc::SYS_name_to_handle_at, &[Dir, Name, Room, Room, Number(0)]),
];

/// For the checks below, which name a call. Otherwise it does nothing.
#[test]
fn one_call() {
    let Ok(name) = std::env::var("CALL") else { return };
    let (_, number, give) = CASES.iter().chain(OTHER_CASES).find(|case| case.0 == name).unwrap();
    let mut room = [0u64; 512];
    let dir = unsafe { libc::open(c"d".as_ptr(), libc::O_PATH) };
    assert!(dir >= 0);
    let mut given = [0i64; 6];
    for (to, from) in given.iter_mut().zip(*give) {
        *to = match from {
            Path => c"d/f".as_ptr() as i64,
            Name => c"f".as_ptr() as i64,
            Missing => c"missing".as_ptr() as i64,
            Dir => dir as i64,
            Room => room.as_mut_ptr() as i64,
            Number(number) => *number,
        };
    }
    let [a, b, c, d, e, f] = given;
    let done = unsafe { libc::syscall(*number, a, b, c, d, e, f) };
    let error = std::io::Error::last_os_error().raw_os_error();
    assert!(done >= 0 || error != Some(libc::EFAULT), "the kernel did not get the path");
}

struct Project {
    _dir: TempDir,
    root: PathBuf,
}

impl Project {
    fn new(config: &str) -> Self {
        let dir = tempfile::Builder::new().prefix("temsel-test-").tempdir_in("/var/tmp").unwrap();
        let project = Project { root: dir.path().join("repo"), _dir: dir };
        fs::create_dir_all(project.root.join("d")).unwrap();
        fs::create_dir(project._dir.path().join("home")).unwrap();
        fs::write(project.root.join("temsel.toml"), config).unwrap();
        fs::write(project.root.join("d/f"), "1").unwrap();
        assert!(project.command("git").args(["init", "-q", "-b", "main"]).status().unwrap().success());
        project
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command.current_dir(&self.root).env("HOME", self._dir.path().join("home"));
        command
    }

    /// For each check, whether its result was reused. All must pass.
    fn reused(&self) -> BTreeMap<String, bool> {
        let out = self.command(env!("CARGO_BIN_EXE_temsel")).args(["run", "--json"]).output().unwrap();
        let answers: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
        answers.iter().for_each(|answer| assert_eq!(answer["verdict"], "pass", "{answer}"));
        answers.iter().map(|answer| (answer["check"].as_str().unwrap().into(), answer["reused"].as_bool().unwrap())).collect()
    }
}

/// A check that runs a test of this file.
fn check(name: &str, test: &str) -> String {
    let this = std::env::current_exe().unwrap();
    format!("[check.{name}]\nrun = '{} --exact {test}'\nenv = {{ CALL = '{name}' }}\n", this.display())
}

fn names(reused: &BTreeMap<String, bool>, which: bool) -> Vec<&String> {
    reused.iter().filter(|(_, reused)| **reused == which).map(|(name, _)| name).collect()
}

#[test]
fn a_path_is_an_input_whichever_call_names_it() {
    let p = Project::new(&CASES.iter().chain(OTHER_CASES).map(|case| check(case.0, "one_call")).collect::<String>());
    assert!(names(&p.reused(), true).is_empty());
    fs::write(p.root.join("d/other"), "1").unwrap();
    assert!(names(&p.reused(), false).is_empty());
    fs::write(p.root.join("d/f"), "2").unwrap();
    assert_eq!(names(&p.reused(), true), Vec::<&String>::new(), "these missed that the file changed");
}

/// The kernel opens it, and no process asks for it.
#[test]
fn what_loads_the_libraries_of_a_program_is_an_input() {
    let loader = if cfg!(target_arch = "aarch64") { "/lib/ld-linux-aarch64.so.1" } else { "/lib64/ld-linux-x86-64.so.2" };
    if !Path::new(loader).exists() {
        return; // not a system with glibc
    }
    let p = Project::new("[check.a]\nrun = './program'\n");
    fs::write(p.root.join("main.c"), "int main(void) { return 0; }\n").unwrap();
    let built = p.command("cc").args(["main.c", "-o", "program", "-Wl,--dynamic-linker=/work/loader"]).status().unwrap();
    assert!(built.success());
    fs::copy(loader, p.root.join("loader")).unwrap();
    assert!(!p.reused()["a"]);
    assert!(p.reused()["a"]);
    let mut other = fs::read(loader).unwrap();
    other.push(0);
    fs::write(p.root.join("loader"), other).unwrap();
    assert!(!p.reused()["a"]);
}

/// For the check below: the highest byte of an address may say something else.
#[cfg(target_arch = "aarch64")]
#[test]
fn one_call_with_a_tag() {
    if std::env::var_os("CALL").is_none() {
        return;
    }
    let allowed = unsafe { libc::prctl(libc::PR_SET_TAGGED_ADDR_CTRL, libc::PR_TAGGED_ADDR_ENABLE, 0, 0, 0) };
    assert_eq!(allowed, 0);
    let path = c"d/f".as_ptr() as u64 | 0x5a << 56;
    let file = unsafe { libc::syscall(libc::SYS_openat, libc::AT_FDCWD, path, 0) };
    assert!(file >= 0, "{}", std::io::Error::last_os_error());
}

#[cfg(target_arch = "aarch64")]
#[test]
fn a_path_is_an_input_when_its_address_has_a_tag() {
    let p = Project::new(&check("tag", "one_call_with_a_tag"));
    assert!(!p.reused()["tag"]);
    assert!(p.reused()["tag"]);
    fs::write(p.root.join("d/f"), "2").unwrap();
    assert!(!p.reused()["tag"]);
}
