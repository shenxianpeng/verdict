//! After the merge. The baseline is a claim too: that it is good. Probes ask
//! again, in the world it runs in, and what they find is written back as new
//! claims with evidence. A refuted one can move the baseline back. It is the
//! same machinery before and after the merge, not a pipeline and then another.

use crate::config::Config;
use crate::exam::Examiner;
use crate::identity::Identity;
use crate::object::{self, Body, Claim, Evidence, Object, short};
use crate::snapshot::{self, Baseline};
use crate::store::Store;
use crate::{Answer, behaviour, fork, verify};
use anyhow::{Result, bail};
use serde_json::json;

pub fn observe(store: &Store, key: Option<&str>, oracle: bool, roll_back: bool) -> Result<Answer> {
    let baseline = Baseline::read(store)?;
    let config = baseline.config(&store.git)?;
    let observer = Identity::choose(key, "owner")?;
    if !config.trust.verifiers.contains(&observer.public()) {
        bail!("the key {} is not a verifier in the baseline's {}", observer.name, crate::config::FILE);
    }
    if config.probes.is_empty() && !oracle {
        bail!("{} names no [[probe]]; with --oracle the checks are run again", crate::config::FILE);
    }
    let about = snapshot::environment(store, &config)?;
    let env = object::hash(&serde_json::to_vec(&about)?);
    // Probes look at the world, so they have a network, whatever the oracle's checks have.
    let mut open = config.clone();
    open.env.network = true;
    let examiner = Examiner {
        store,
        config: &open,
        signer: &observer,
        trusted: Some(config.trust.verifiers.clone()),
        fresh: true,
    };
    let name = format!("o-{}-{}", short(&baseline.tree), std::process::id());
    let place = verify::scratch(store, &baseline, &name, &baseline.tree, &observer.name)?;
    let at = object::now();

    let mut results = Vec::new();
    let mut refuted = Vec::new();
    let mut text = String::new();
    let mut note = |property: String, holds: bool, detail: String, evidence: Evidence| -> Result<()> {
        // Asked again each time: the time is part of the question.
        let found = examiner.keep(evidence)?;
        let claim = Claim {
            snapshot: baseline.snapshot.clone(),
            property: property.clone(),
            note: detail.clone(),
            at,
            ..Default::default()
        };
        let claim = store.put(&observer.sign(Object::new(Body::Claim(claim))))?;
        store.file_under("drift", &baseline.snapshot, &found.id)?;
        text.push_str(&format!(
            "{} {property}{}\n",
            if holds { "holds  " } else { "REFUTED" },
            if detail.is_empty() { String::new() } else { format!(": {detail}") }
        ));
        if !holds {
            refuted.push(property.clone());
        }
        results.push(json!({"property": property, "status": if holds { "holds" } else { "refuted" }, "detail": detail, "claim": claim, "evidence": found.id}));
        Ok(())
    };
    let run = (|| -> Result<()> {
        for probe in &config.probes {
            let property = format!("drift:{}", probe.name);
            let ran = examiner.run(&place.path, &probe.run, probe.timeout)?;
            let mut evidence = Evidence {
                key: object::hash(format!("{property} {} {} {at}", baseline.tree, probe.run).as_bytes()),
                property: property.clone(),
                tree: baseline.tree.clone(),
                env: env.clone(),
                run: probe.run.clone(),
                exit: ran.exit,
                ms: ran.ms,
                passed: ran.exit == Some(0),
                watched: ran.watched,
                opens: ran.opens,
                hidden: ran.hidden,
                egress: ran.egress.clone(),
                log: store.put_log(&ran.output)?,
                at,
                ..Default::default()
            };
            let value = if probe.measure == "stdout" {
                behaviour::last_number(&ran.text())
            } else {
                Some(ran.ms as f64)
            };
            let (holds, detail) = match (ran.exit, value, probe.max) {
                (Some(0), Some(value), Some(most)) => {
                    evidence.samples.push(value);
                    (value <= most, format!("{value} (the most it may be is {most})"))
                }
                (Some(0), None, Some(_)) => (false, "it printed no number".to_string()),
                (Some(0), _, None) => (true, String::new()),
                (code, _, _) => (
                    false,
                    format!(
                        "`{}` {}",
                        probe.run,
                        code.map_or("did not end".to_string(), |c| format!("exits with {c}"))
                    ),
                ),
            };
            evidence.passed = holds;
            note(property, holds, detail, evidence)?;
        }
        if oracle {
            for check in &config.checks {
                let found = examiner.check(check, &place.path, &baseline.tree, &env)?;
                let failed: Vec<&str> = found.evidence.failures.iter().map(|f| f.test.as_str()).collect();
                let detail = if failed.is_empty() {
                    String::new()
                } else {
                    format!("fails now: {}", failed.join(", "))
                };
                let mut evidence = found.evidence.clone();
                evidence.property = format!("drift:check:{}", check.name);
                evidence.key = object::hash(format!("{} {at}", evidence.key).as_bytes());
                note(evidence.property.clone(), found.evidence.passed, detail, evidence)?;
            }
        }
        Ok(())
    })();
    let _ = fork::drop(store, &name);
    run?;

    let mut value = json!({"baseline": baseline.snapshot, "commit": baseline.commit, "ok": refuted.is_empty(), "claims": results});
    let mut code = if refuted.is_empty() { 0 } else { 1 };
    if !refuted.is_empty() {
        if roll_back {
            let back = roll_back_one(
                store,
                &baseline,
                &config,
                &format!("refuted after the merge: {}", refuted.join(", ")),
            )?;
            text.push_str(&back.text);
            value["rolled_back"] = back.json;
            code = 0;
        } else {
            text.push_str("next: temsel rollback (or observe --rollback)\n");
            value["next"] = json!(["temsel rollback"]);
        }
    }
    Ok(Answer { json: value, text, code })
}

pub fn rollback(store: &Store, key: Option<&str>, why: &str) -> Result<Answer> {
    let baseline = Baseline::read(store)?;
    let config = baseline.config(&store.git)?;
    let who = Identity::choose(key, "owner")?;
    if !config.trust.owners.contains(&who.public()) && !config.trust.verifiers.contains(&who.public()) {
        bail!(
            "the key {} is neither an owner nor a verifier in the baseline's {}",
            who.name,
            crate::config::FILE
        );
    }
    roll_back_one(store, &baseline, &config, if why.is_empty() { "rolled back by hand" } else { why })
}

/// Makes the baseline what it was before its last move. History is not
/// rewritten: a new commit carries the old tree, so the snapshot is the old
/// one again, and everything known about it is known still.
fn roll_back_one(store: &Store, baseline: &Baseline, config: &Config, why: &str) -> Result<Answer> {
    let now = format!("{}+{}", baseline.snapshot, baseline.commit);
    let log = store.ref_log("baseline");
    let before = log
        .iter()
        .rev()
        .find(|(_, _, to, _)| *to == now)
        .map(|(_, from, _, _)| from.split('+').next().unwrap_or("-").to_string());
    let Some(before) = before.filter(|from| from != "-") else {
        bail!("the baseline was never anything else: there is nothing to roll back to");
    };
    let tree = store.snapshot(&before)?.tree;
    let message =
        format!("Roll back to {}\n\n{why}\n\nTemsel-Rollback-Of: {}\n", short(&before), baseline.commit);
    let commit = store.git.commit_tree(&tree, &[&baseline.commit], &message)?;
    let new = Baseline::set(store, &commit, Some(baseline), &format!("rollback: {why}"))?;
    let mut branch = String::new();
    if !config.merge.branch.is_empty() {
        branch = match crate::merge::move_branch(store, &config.merge.branch, &baseline.commit, &commit) {
            Ok(()) => format!("; {} follows", config.merge.branch),
            Err(error) => format!("; the branch {} did not follow: {error:#}", config.merge.branch),
        };
    }
    Ok(Answer::new(
        json!({"baseline": new.snapshot, "commit": commit, "tree": new.tree, "was": baseline.snapshot, "why": why}),
        format!(
            "rolled back: the baseline is {} again (commit {}){branch}\n",
            short(&new.snapshot),
            short(&commit)
        ),
    ))
}
