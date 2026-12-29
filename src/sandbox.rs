//! One run of a command, alone: its own root, network and processes. The host is
//! read-only, and `$HOME` and `/tmp` are new and empty.
//!
//! `run` starts this program again as `temsel __sandbox`, because the
//! namespaces must be entered by a process with one thread.

#[cfg(all(any(target_arch = "x86_64", target_arch = "aarch64"), target_os = "linux"))]
mod inside;
#[cfg(all(any(target_arch = "x86_64", target_arch = "aarch64"), target_os = "linux"))]
pub use inside::main;

use crate::inputs::Paths;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Elsewhere this program can be built, but it cannot run a check.
pub fn supported() -> Result<()> {
    if cfg!(not(all(any(target_arch = "x86_64", target_arch = "aarch64"), target_os = "linux"))) {
        bail!("checks run only on x86_64 and arm64 Linux, for now; this is {} {}", std::env::consts::ARCH, std::env::consts::OS);
    }
    Ok(())
}

#[cfg(not(all(any(target_arch = "x86_64", target_arch = "aarch64"), target_os = "linux")))]
pub fn main() -> Result<()> {
    supported()
}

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

/// The user a command runs as.
pub fn user() -> String {
    fs::metadata("/proc/self").map(|meta| format!("{}:{}", meta.uid(), meta.gid())).unwrap_or_default()
}
