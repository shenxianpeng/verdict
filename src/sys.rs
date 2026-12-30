//! What differs between Linux, macOS and Windows, in one place.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The systems a verdict can speak about.
pub const SYSTEMS: [&str; 3] = ["linux", "macos", "windows"];

/// The system this runs on, as evidence names it: `linux`, `macos`, `windows`.
///
/// `TEMSEL_TEST_OS` puts another name there. It is for Temsel's own tests,
/// which have one machine and need the answers of three. It gives nobody a
/// power they did not have: the system named in evidence is the word of the
/// key that signs it, here as everywhere.
pub fn os() -> String {
    match std::env::var("TEMSEL_TEST_OS") {
        Ok(name) if SYSTEMS.contains(&name.as_str()) => name,
        _ => std::env::consts::OS.to_string(),
    }
}

/// The shell that runs the oracle's commands. One command line should mean
/// the same on every system, so on Windows it is the `sh` that Git for Windows
/// brings along: whoever has git there has it.
pub fn shell() -> OsString {
    #[cfg(windows)]
    {
        static FOUND: std::sync::OnceLock<OsString> = std::sync::OnceLock::new();
        FOUND.get_or_init(find_shell).clone()
    }
    #[cfg(not(windows))]
    {
        OsString::from("sh")
    }
}

#[cfg(windows)]
fn find_shell() -> OsString {
    if let Some(named) = std::env::var_os("TEMSEL_SH").filter(|named| !named.is_empty()) {
        return named;
    }
    // `git --exec-path` is deep inside Git's own directory; `bin/sh.exe` at its
    // top starts the shell with Git's tools on the path.
    let out = std::process::Command::new("git").arg("--exec-path").output();
    if let Ok(out) = out {
        let inside = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        for above in inside.ancestors() {
            let shell = above.join("bin").join("sh.exe");
            if shell.is_file() {
                return shell.into_os_string();
            }
        }
    }
    OsString::from("sh")
}

/// Variables every command gets from whoever runs Temsel.
pub fn passed() -> &'static [&'static str] {
    if cfg!(windows) {
        &[
            "PATH",
            "HOME",
            "LANG",
            "LC_ALL",
            "TERM",
            "TZ",
            "TEMP",
            "TMP",
            "USERPROFILE",
            "USERNAME",
            "HOMEDRIVE",
            "HOMEPATH",
            "APPDATA",
            "LOCALAPPDATA",
            "PROGRAMDATA",
            "PROGRAMFILES",
            "PROGRAMFILES(X86)",
            "COMMONPROGRAMFILES",
            "SYSTEMROOT",
            "SYSTEMDRIVE",
            "WINDIR",
            "COMSPEC",
            "PATHEXT",
            "NUMBER_OF_PROCESSORS",
            "PROCESSOR_ARCHITECTURE",
            "OS",
        ]
    } else {
        &["PATH", "HOME", "LANG", "LC_ALL", "TERM", "TMPDIR", "USER", "SHELL", "TZ"]
    }
}

/// The path with links followed, as other programs take it. On Windows the
/// system's own answer starts with `\\?\`, which git and the shell do not read.
pub fn real(path: &Path) -> std::io::Result<PathBuf> {
    let whole = path.canonicalize()?;
    #[cfg(windows)]
    {
        let text = whole.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            let drive = rest.as_bytes();
            if drive.len() >= 3 && drive[0].is_ascii_alphabetic() && drive[1] == b':' && drive[2] == b'\\' {
                return Ok(PathBuf::from(rest.to_string()));
            }
        }
    }
    Ok(whole)
}

/// A path inside a tree, as git names it: with `/`, whatever the system writes.
pub fn slashed(path: &str) -> String {
    if cfg!(windows) { path.replace('\\', "/") } else { path.to_string() }
}

/// Whether this process may do what only the administrator may: mount an overlay.
pub fn is_root() -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Everything a command started, held together so that it can be ended with it.
/// On Unix that is a process group, made when the command is started. On
/// Windows it is a job, which the command is put into just after.
pub struct Started {
    #[cfg(windows)]
    job: *mut std::ffi::c_void,
    #[cfg(unix)]
    group: i32,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attributes: *mut std::ffi::c_void, name: *const u16) -> *mut std::ffi::c_void;
    fn AssignProcessToJobObject(job: *mut std::ffi::c_void, process: *mut std::ffi::c_void) -> i32;
    fn TerminateJobObject(job: *mut std::ffi::c_void, code: u32) -> i32;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
}

impl Started {
    /// Before the command is started.
    pub fn prepare(command: &mut std::process::Command) {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(not(unix))]
        let _ = command;
    }

    /// Just after.
    pub fn hold(child: &std::process::Child) -> Started {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            let job = unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };
            if !job.is_null() {
                unsafe { AssignProcessToJobObject(job, child.as_raw_handle() as *mut std::ffi::c_void) };
            }
            Started { job }
        }
        #[cfg(unix)]
        {
            Started { group: child.id() as i32 }
        }
    }

    /// Ends whatever of it still runs.
    pub fn end(&self) {
        #[cfg(windows)]
        if !self.job.is_null() {
            unsafe { TerminateJobObject(self.job, 1) };
        }
        #[cfg(unix)]
        unsafe {
            libc::kill(-self.group, libc::SIGKILL);
        }
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.job.is_null() {
            unsafe { CloseHandle(self.job) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_system_is_one_that_a_verdict_can_name() {
        if std::env::var_os("TEMSEL_TEST_OS").is_none() {
            assert_eq!(os(), std::env::consts::OS);
        }
        assert_eq!(slashed("a/b"), "a/b");
    }
}
