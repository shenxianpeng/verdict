//! Running a command of the oracle: with a clean set of variables, a time
//! limit that also ends what it started, and all it printed in one piece.

use crate::config;
use crate::watch::{Over, Watch, Wish};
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
    /// Whether attempts to connect were noted, every opened file was looked at
    /// for secrets, and the places of secrets were out of reach.
    pub watched: bool,
    pub opens: bool,
    pub hidden: bool,
    pub egress: Vec<String>,
    pub secrets: Vec<String>,
    /// Every path it opened, and every path it only asked about, when that was to be noted.
    pub reads: Vec<String>,
    pub looks: Vec<String>,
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

/// `at`: the path at which the directory is shown to the command, where the system can do that.
pub fn run(
    dir: &Path,
    at: Option<&Path>,
    command: &str,
    timeout: Duration,
    env: &config::Env,
) -> Result<Ran> {
    run_with(dir, at, None, command, timeout, env, std::env::var_os("TEMSEL_UNWATCHED").is_none(), &[], false)
}

/// As `run`, with files laid over the directory for this command only, and,
/// if asked, with every path noted that the command opens or asks about.
/// An error where nothing can be laid over a directory.
pub fn run_over(
    dir: &Path,
    over: Option<&Over>,
    command: &str,
    timeout: Duration,
    env: &config::Env,
    reading: bool,
) -> Result<Ran> {
    let watching = std::env::var_os("TEMSEL_UNWATCHED").is_none();
    run_with(dir, None, over, command, timeout, env, watching, &[], reading && watching)
}

/// As `run`, and every path the command asks the system about is noted: what
/// its result depends on. `None` where that cannot be done.
pub fn run_reading(
    dir: &Path,
    at: Option<&Path>,
    command: &str,
    timeout: Duration,
    env: &config::Env,
) -> Result<Option<Ran>> {
    if std::env::var_os("TEMSEL_UNWATCHED").is_some() {
        return Ok(None);
    }
    let ran = run_with(dir, at, None, command, timeout, env, true, &[], true)?;
    Ok(ran.watched.then_some(ran))
}

/// For a tool that the owners chose, not for code of a change: it is not
/// watched, has the network, and gets these variables besides.
pub fn run_trusted(
    dir: &Path,
    command: &str,
    timeout: Duration,
    env: &config::Env,
    more: &[(String, String)],
) -> Result<Ran> {
    let mut open = env.clone();
    open.network = true;
    run_with(dir, None, None, command, timeout, &open, false, more, false)
}

#[allow(clippy::too_many_arguments)]
fn run_with(
    dir: &Path,
    at: Option<&Path>,
    over: Option<&Over>,
    command: &str,
    timeout: Duration,
    env: &config::Env,
    watching: bool,
    more: &[(String, String)],
    reading: bool,
) -> Result<Ran> {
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
    for (name, value) in more {
        process.env(name, value);
    }
    // Tools print for programs, not for a terminal.
    process.env("CI", "true").env("NO_COLOR", "1").env("CARGO_TERM_COLOR", "never").env("TEMSEL", "1");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        process.process_group(0);
    }
    let home = crate::identity::home();
    let wish = Wish {
        watch: watching,
        opens: env.watch_files,
        reads: reading,
        network: env.network,
        dir: Some(dir),
        at: at.map(|at| (dir, at)),
        over,
        secret_files: &env.secret_files,
        temsel_home: &home,
    };
    let mut watch = Watch::prepare(&mut process, &wish);
    if over.is_some() && watch.is_none() {
        // Never run it on the directory as it is: that would answer another question.
        anyhow::bail!("nothing can be laid over a directory here");
    }
    let start = Instant::now();
    let spawned = process.spawn();
    if let Some(watch) = &mut watch {
        watch.spawned();
    }
    let mut child = match spawned {
        Ok(child) => child,
        // Where the command cannot be watched it runs unwatched, and the evidence says so.
        Err(_) if watch.is_some() && watching => {
            return run_with(dir, at, over, command, timeout, env, false, more, false);
        }
        Err(error) => return Err(error).with_context(|| format!("starting {command:?}")),
    };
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
    let ms = start.elapsed().as_millis() as u64;
    let seen = watch.map(Watch::finish).unwrap_or_default();
    secrets.extend(seen.secrets);
    Ok(Ran {
        exit: status.and_then(|s| s.code()),
        ms,
        output,
        timed_out,
        watched: seen.watched,
        opens: seen.opens,
        hidden: seen.hidden,
        egress: seen.egress,
        secrets,
        reads: seen.reads,
        looks: seen.looks,
    })
}
