//! Running a command of the oracle: with a clean set of variables, a time
//! limit that also ends what it started, and all it printed in one piece.

use crate::config;
use anyhow::{Context, Result};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
pub struct Ran {
    /// `None`: killed, or out of time.
    pub exit: Option<i32>,
    pub ms: u64,
    pub output: Vec<u8>,
    pub timed_out: bool,
    /// Whether network use and secrets were watched.
    pub watched: bool,
    pub egress: Vec<String>,
    pub secrets: Vec<String>,
}

impl Ran {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.output).to_string()
    }
}

/// Variables every command gets from whoever runs Temsel.
const PASSED: [&str; 9] = ["PATH", "HOME", "LANG", "LC_ALL", "TERM", "TMPDIR", "USER", "SHELL", "TZ"];

/// At most this much output is kept; the rest is dropped from the middle.
const MOST_OUTPUT: usize = 8 << 20;

pub fn run(dir: &Path, command: &str, timeout: Duration, env: &config::Env) -> Result<Ran> {
    let mut process = Command::new("sh");
    process.arg("-c").arg(format!("exec 2>&1\n{command}")).current_dir(dir);
    process.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    process.env_clear();
    let mut secrets = Vec::new();
    for name in PASSED.iter().map(|n| n.to_string()).chain(env.pass.iter().cloned()) {
        if let Some(value) = std::env::var_os(&name) {
            process.env(name, value);
        }
    }
    for name in &env.secrets {
        if let Some(value) = std::env::var_os(name) {
            process.env(name, value);
            secrets.push(format!("env:{name}"));
        }
    }
    // Tools print for programs, not for a terminal.
    process.env("CI", "true").env("NO_COLOR", "1").env("CARGO_TERM_COLOR", "never").env("TEMSEL", "1");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        process.process_group(0);
    }
    let start = Instant::now();
    let mut child = process.spawn().with_context(|| format!("starting {command:?}"))?;
    let mut pipe = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut all = Vec::new();
        let mut buffer = [0u8; 65536];
        while let Ok(n) = pipe.read(&mut buffer) {
            if n == 0 {
                break;
            }
            all.extend_from_slice(&buffer[..n]);
            if all.len() > 2 * MOST_OUTPUT {
                all.drain(MOST_OUTPUT / 2..all.len() - MOST_OUTPUT / 2);
            }
        }
        all
    });
    let mut pause = Duration::from_micros(500);
    let (status, timed_out) = loop {
        if let Some(status) = child.try_wait()? {
            break (Some(status), false);
        }
        if start.elapsed() >= timeout {
            break (None, true);
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(20));
    };
    // Whatever it started and left running goes with it; otherwise the pipe never closes.
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    if timed_out {
        let _ = child.kill();
        let _ = child.wait();
    }
    let mut output = reader.join().unwrap_or_default();
    if output.len() > MOST_OUTPUT {
        output.drain(MOST_OUTPUT / 2..output.len() - MOST_OUTPUT / 2);
    }
    Ok(Ran { exit: status.and_then(|s| s.code()), ms: start.elapsed().as_millis() as u64, output, timed_out, watched: false, egress: Vec::new(), secrets })
}
