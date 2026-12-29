//! Others that try to refute a change: a fuzzer, a model that writes tests.
//!
//! A falsifier never says "pass". It can only object, and an objection is a
//! command, with files if it needs them, that Temsel then runs itself: it must
//! succeed on the baseline and fail on the change, twice. What a model says
//! about a change settles nothing; what a command does can be seen again.

use crate::object::{self, Evidence, Failure, Status};
use crate::verify::Session;
use anyhow::Result;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Component, Path};
use std::time::Duration;

#[derive(Deserialize, Debug)]
struct Objection {
    /// Run by `sh -c` at the root: 0 on the baseline, anything else on the change.
    run: String,
    /// Files to put there first, by path.
    #[serde(default)]
    files: BTreeMap<String, String>,
    #[serde(default)]
    why: String,
}

/// At most this many objections of one falsifier are tried.
const MOST: usize = 5;

fn safe(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path).components().all(|part| matches!(part, Component::Normal(_)))
        && !path.starts_with(".git/")
}

/// Runs an objection's command with its files in place, and puts the directory back as it was.
fn attempt(
    session: &Session,
    dir: &Path,
    objection: &Objection,
    tree: &str,
    name: &str,
) -> Result<crate::exam::Found> {
    let mut before = Vec::new();
    for (path, text) in &objection.files {
        let full = dir.join(path);
        before.push((full.clone(), std::fs::read(&full).ok()));
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&full, text)?;
    }
    let ran = session.examiner.run(dir, &objection.run, 300);
    for (full, was) in before {
        match was {
            Some(bytes) => std::fs::write(&full, bytes)?,
            None => {
                let _ = std::fs::remove_file(&full);
            }
        }
    }
    let ran = ran?;
    let property = format!("falsifier:{name}");
    let key = object::hash(
        format!("{property} {tree} {} {}", objection.run, serde_json::to_string(&objection.files)?)
            .as_bytes(),
    );
    session.examiner.keep(Evidence {
        key,
        property,
        tree: tree.to_string(),
        env: session.env.clone(),
        run: objection.run.clone(),
        exit: ran.exit,
        ms: ran.ms,
        passed: ran.exit == Some(0),
        watched: ran.watched,
        opens: ran.opens,
        hidden: ran.hidden,
        egress: ran.egress.clone(),
        secrets: ran.secrets.clone(),
        log: session.store.put_log(&ran.output)?,
        at: object::now(),
        ..Default::default()
    })
}

pub fn rule_on_falsifiers(session: &mut Session, dir: &Path, tree: &str, goal: &str) -> Result<()> {
    for falsifier in &session.config.falsifiers.clone() {
        let property = format!("falsifier:{}", falsifier.name);
        let base = session.base_dir()?;
        let out = session.store.tmp().join(format!("objections-{}-{}", falsifier.name, std::process::id()));
        let diff = session.store.tmp().join(format!("diff-{}-{}", falsifier.name, std::process::id()));
        let _ = std::fs::remove_file(&out);
        std::fs::write(
            &diff,
            session.store.git.run(["diff-tree", "-r", "-p", &session.baseline.tree, tree])?,
        )?;
        let more = [
            ("TEMSEL_BASELINE".to_string(), base.to_string_lossy().to_string()),
            ("TEMSEL_CHANGE".to_string(), dir.to_string_lossy().to_string()),
            ("TEMSEL_DIFF".to_string(), diff.to_string_lossy().to_string()),
            ("TEMSEL_GOAL".to_string(), goal.to_string()),
            ("TEMSEL_OBJECTIONS".to_string(), out.to_string_lossy().to_string()),
        ];
        let ran = crate::run::run_trusted(
            dir,
            &falsifier.run,
            Duration::from_secs(falsifier.timeout),
            &session.config.env,
            &more,
        )?;
        let said = std::fs::read_to_string(&out).unwrap_or_default();
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(&diff);
        if ran.exit != Some(0) {
            let log = session.store.put_log(&ran.output)?;
            session.rule(
                &property,
                Status::Unknown,
                "did-not-run",
                format!(
                    "`{}` {}; its output is log {}",
                    falsifier.run,
                    ran.exit.map_or("did not end".to_string(), |c| format!("exits with {c}")),
                    object::short(&log)
                ),
            );
            continue;
        }
        // One objection on each line. A line that is not one is not an objection.
        let objections: Vec<Objection> = said
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .filter(|o: &Objection| !o.run.trim().is_empty() && o.files.keys().all(|p| safe(p)))
            .take(MOST)
            .collect();
        let mut stands = Vec::new();
        let mut evidence = Vec::new();
        for objection in &objections {
            // It must hold where the code was good, or it is an objection to the baseline, not to the change.
            let on_base =
                attempt(session, &base, objection, &session.baseline.tree.clone(), &falsifier.name)?;
            if !on_base.evidence.passed {
                continue;
            }
            let on_change = attempt(session, dir, objection, tree, &falsifier.name)?;
            if on_change.evidence.passed {
                continue;
            }
            // And fail again, or it is chance.
            let again = attempt(session, dir, objection, tree, &falsifier.name)?;
            if again.evidence.passed {
                continue;
            }
            let output = String::from_utf8_lossy(&session.store.log(&on_change.evidence.log)?).to_string();
            let tail = output
                .lines()
                .rev()
                .take(6)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            stands.push(Failure {
                test: if objection.why.is_empty() { objection.run.clone() } else { objection.why.clone() },
                message: tail,
                repro: objection.run.clone(),
                ..Default::default()
            });
            evidence.extend([on_change.id, on_base.id]);
        }
        if stands.is_empty() {
            session.rule(
                &property,
                Status::Holds,
                "",
                format!("{} objections, and none stood", objections.len()),
            );
        } else {
            for failure in &stands {
                session
                    .next
                    .push(format!("{} found: {} (see it: {})", falsifier.name, failure.test, failure.repro));
            }
            let ruling = session.rule(
                &property,
                Status::Refuted,
                "objection-stands",
                format!(
                    "{} of {} objections pass on the baseline and fail on the change",
                    stands.len(),
                    objections.len()
                ),
            );
            ruling.failures = stands;
            ruling.evidence = evidence;
        }
    }
    Ok(())
}
