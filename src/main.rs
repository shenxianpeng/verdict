mod config;
mod engine;
mod inputs;
mod report;
mod sandbox;
mod snapshot;
mod store;
mod trace;
mod workspace;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use config::{Check, Config};
use engine::{Answer, Engine, Verdict};
use snapshot::{Manifest, Repo};
use std::collections::BTreeMap;
use std::process::ExitCode;

/// Checks a change and answers in a few lines.
///
/// Exit code: 0 passed, 1 the change broke something, 2 wrong use,
/// 3 unknown, 4 the base revision is broken in the same way.
#[derive(Parser)]
#[command(version)]
struct Arguments {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Check the working tree, with files that are not committed yet
    Run {
        /// All of verdict.toml when none is named
        checks: Vec<String>,
        #[arg(long)]
        json: bool,
        /// Run again, from nothing, even if a result could be reused
        #[arg(long)]
        fresh: bool,
        /// Check a commit instead of the working tree
        #[arg(long)]
        rev: Option<String>,
    },
    /// Say whether a check would run, and which files are the reason
    Explain { check: String },
    /// Print the full log of a run
    Log { id: String },
    /// Run checks whose results would be reused, and compare
    Audit { checks: Vec<String> },
    #[command(name = "__sandbox", hide = true)]
    Sandbox,
}

const WRONG_USE: u8 = 2;

fn main() -> ExitCode {
    match act(Arguments::parse().command) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("verdict: {error:#}");
            ExitCode::from(WRONG_USE)
        }
    }
}

fn act(action: Action) -> Result<u8> {
    if let Action::Sandbox = action {
        return sandbox::main().map(|()| 0);
    }
    let repo = Repo::find(&std::env::current_dir()?)?;
    let engine = Engine::new(&repo)?;
    match action {
        Action::Run { checks, json, fresh, rev } => {
            let manifest = match &rev {
                Some(rev) => repo.revision(rev)?,
                None => repo.working_tree()?,
            };
            let config = config_of(&repo, &manifest)?;
            let base = repo.fork_point(rev.as_deref().unwrap_or("HEAD"), &config.base);
            let mut answers = vec![];
            for (name, check) in chosen(&config, &checks)? {
                let answer = engine.answer(name, check, &manifest, base.as_deref(), fresh)?;
                if !json {
                    print(&answer);
                }
                answers.push(answer);
            }
            if json {
                println!("{}", serde_json::to_string(&answers)?);
            }
            Ok(exit_code(&answers))
        }
        Action::Explain { check: name } => {
            let manifest = repo.working_tree()?;
            let config = config_of(&repo, &manifest)?;
            let check = chosen(&config, std::slice::from_ref(&name))?[&name];
            let def = engine.def(check);
            if check.network {
                println!("{name} would run: it may use the network");
            } else if engine.store.find(&def, &manifest)?.is_some() {
                println!("{name} would be reused: nothing it read has changed");
            } else if let Some((inputs, changed)) = engine.store.changed(&def, &manifest)? {
                println!("{name} would run: {} of {inputs} inputs changed", changed.len());
                for path in changed.iter().take(10) {
                    println!("  {}", inputs::inside(path).unwrap_or(path));
                }
            } else {
                println!("{name} would run: no result for this definition yet");
            }
            Ok(0)
        }
        Action::Log { id } => {
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_hexdigit()) {
                bail!("{id:?} is not the id of a log");
            }
            let mut log = std::fs::File::open(engine.log_file(&id)).with_context(|| format!("no log {id}"))?;
            std::io::copy(&mut log, &mut std::io::stdout())?;
            Ok(0)
        }
        Action::Audit { checks } => {
            let manifest = repo.working_tree()?;
            let config = config_of(&repo, &manifest)?;
            let mut wrong = 0;
            for (name, check) in chosen(&config, &checks)? {
                match engine.audit(name, check, &manifest)? {
                    None => println!("{name}: nothing to reuse"),
                    Some(true) => println!("{name}: the reused result holds"),
                    Some(false) => {
                        wrong += 1;
                        println!("{name}: a new run does not agree; its results are dropped");
                    }
                }
            }
            Ok(if wrong == 0 { 0 } else { 3 })
        }
        Action::Sandbox => unreachable!(),
    }
}

fn config_of(repo: &Repo, manifest: &Manifest) -> Result<Config> {
    let text = repo.read(manifest, config::FILE)?.with_context(|| format!("no {} at the root of the repository", config::FILE))?;
    Config::parse(&text)
}

fn chosen<'a>(config: &'a Config, names: &[String]) -> Result<BTreeMap<&'a String, &'a Check>> {
    if let Some(name) = names.iter().find(|name| !config.check.contains_key(*name)) {
        let known: Vec<_> = config.check.keys().map(String::as_str).collect();
        bail!("no check {name:?}; there are: {}", known.join(", "));
    }
    let chosen: BTreeMap<_, _> = config.check.iter().filter(|(name, _)| names.is_empty() || names.contains(name)).collect();
    if chosen.is_empty() {
        bail!("{} has no checks", config::FILE);
    }
    Ok(chosen)
}

fn exit_code(answers: &[Answer]) -> u8 {
    let any = |verdict| answers.iter().any(|a| a.verdict == verdict);
    if any(Verdict::Yours) {
        1
    } else if any(Verdict::Unknown) {
        3
    } else if any(Verdict::BaseBroken) {
        4
    } else {
        0
    }
}

fn print(answer: &Answer) {
    const SHOWN: usize = 3;
    let said = match answer.verdict {
        Verdict::Pass => "pass",
        Verdict::Flaky => "flaky",
        Verdict::Yours => "FAIL, caused by this change",
        Verdict::BaseBroken => "FAIL, but the base revision fails in the same way; do not fix it here",
        Verdict::Unknown => "UNKNOWN",
    };
    let time = answer.millis as f64 / 1000.0;
    let how = if answer.reused { format!("reused, saved {time:.1} s") } else { format!("{time:.1} s") };
    println!("{}: {said} ({how})", answer.check);
    if let Some(note) = &answer.note {
        println!("  {note}");
    }
    for finding in answer.findings.iter().take(SHOWN) {
        let separator = if finding.place.is_empty() || finding.message.is_empty() { "" } else { ": " };
        println!("  {}{separator}{}", finding.place, finding.message.replace('\n', "\n  "));
    }
    if answer.findings.len() > SHOWN {
        println!("  and {} more", answer.findings.len() - SHOWN);
    }
    if answer.verdict != Verdict::Pass
        && let Some(log) = &answer.log
    {
        println!("  repeat: verdict run {}   log: verdict log {log}", answer.check);
    }
}
