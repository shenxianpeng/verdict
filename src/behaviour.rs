//! The behaviour of a change held against the baseline's, beyond red and
//! green: what an interface looks like, and what a thing costs.

use crate::config::{Budget, Contract};
use crate::exam::Found;
use crate::object::{self, Evidence, Status};
use crate::verify::Session;
use anyhow::Result;
use serde_json::json;
use std::path::Path;

/// More of an interface's text than this is not kept, only compared.
const MOST_TEXT: usize = 256 << 10;

fn contract_evidence(session: &Session, contract: &Contract, dir: &Path, tree: &str) -> Result<Found> {
    let property = format!("contract:{}", contract.name);
    let spec = json!({"run": contract.run, "file": contract.file});
    let key = session.examiner.key(&property, &spec, tree, &session.env, &[])?;
    if let Some(found) = session.examiner.known(&key) {
        return Ok(found);
    }
    let mut evidence = Evidence {
        key,
        property,
        tree: tree.to_string(),
        env: session.env.clone(),
        at: object::now(),
        ..Default::default()
    };
    let text = if contract.file.is_empty() {
        let ran = session.examiner.run(dir, &contract.run, contract.timeout)?;
        evidence.run = contract.run.clone();
        evidence.exit = ran.exit;
        evidence.ms = ran.ms;
        evidence.watched = ran.watched;
        evidence.opens = ran.opens;
        evidence.hidden = ran.hidden;
        evidence.egress = ran.egress.clone();
        evidence.secrets = ran.secrets.clone();
        evidence.log = session.store.put_log(&ran.output)?;
        ran.text()
    } else {
        evidence.run = format!("cat {}", contract.file);
        match session.store.git.file(tree, &contract.file) {
            Some(bytes) => {
                // Nothing ran, so there was nothing to watch.
                evidence.watched = true;
                evidence.opens = true;
                evidence.hidden = true;
                evidence.exit = Some(0);
                String::from_utf8_lossy(&bytes).to_string()
            }
            None => {
                evidence.exit = Some(1);
                String::new()
            }
        }
    };
    evidence.passed = evidence.exit == Some(0);
    evidence.text = Some(if text.len() > MOST_TEXT {
        format!("(too long to keep; its hash is {})", object::hash(text.as_bytes()))
    } else {
        text
    });
    session.examiner.keep(evidence)
}

/// Lines that one text has and the other has not, each as often as it is missing.
fn lines_only_in<'a>(one: &'a str, other: &str) -> Vec<&'a str> {
    let mut have = std::collections::BTreeMap::<&str, i32>::new();
    for line in other.lines() {
        *have.entry(line).or_default() += 1;
    }
    one.lines()
        .filter(|line| {
            let left = have.entry(line).or_default();
            *left -= 1;
            *left < 0
        })
        .collect()
}

pub fn rule_on_contracts(session: &mut Session, dir: &Path, tree: &str, may_change: &[String]) -> Result<()> {
    for contract in &session.config.contracts.clone() {
        let property = format!("contract:{}", contract.name);
        let base_tree = session.baseline.tree.clone();
        let before = match session.examiner.known(&session.examiner.key(
            &property,
            &json!({"run": contract.run, "file": contract.file}),
            &base_tree,
            &session.env,
            &[],
        )?) {
            Some(found) => found,
            None => {
                let base = session.base_dir()?;
                contract_evidence(session, contract, &base, &base_tree)?
            }
        };
        let after = contract_evidence(session, contract, dir, tree)?;
        session.now.push(after.clone());
        session.was.push(before.clone());
        let evidence = vec![after.id.clone(), before.id.clone()];
        let (was, now) =
            (before.evidence.text.as_deref().unwrap_or(""), after.evidence.text.as_deref().unwrap_or(""));
        let removed = lines_only_in(was, now);
        let added = lines_only_in(now, was);
        let show = |mark: &str, lines: &[&str]| {
            lines.iter().take(5).map(|l| format!("{mark}{}", l.trim())).collect::<Vec<_>>().join(" | ")
        };
        let ruling = if !before.evidence.passed {
            session.rule(
                &property,
                Status::Unknown,
                "baseline-broken",
                "the baseline cannot show this interface either",
            )
        } else if !after.evidence.passed {
            session.next.push(format!(
                "the interface `{}` can no longer be shown: {}",
                contract.name, after.evidence.run
            ));
            session.rule(
                &property,
                Status::Refuted,
                "cannot-be-shown",
                format!("`{}` fails now, and worked on the baseline", after.evidence.run),
            )
        } else if removed.is_empty() && added.is_empty() {
            session.rule(&property, Status::Holds, "", "")
        } else if removed.is_empty() && contract.mode == "additive" {
            session.rule(&property, Status::Holds, "extended", show("+", &added))
        } else {
            let detail = [show("-", &removed), show("+", &added)]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" | ");
            if may_change.contains(&contract.name) {
                session.rule(&property, Status::Holds, "changed-as-intended", detail)
            } else {
                session.next.push(format!("the interface `{}` changed; keep it, or have an owner seal an intent with --may-change {}", contract.name, contract.name));
                session.rule(&property, Status::Refuted, "changed", detail)
            }
        };
        ruling.evidence = evidence;
    }
    Ok(())
}

fn budget_evidence(session: &Session, budget: &Budget, dir: &Path, tree: &str, fresh: bool) -> Result<Found> {
    let property = format!("budget:{}", budget.name);
    let spec =
        json!({"run": budget.run, "measure": budget.measure, "runs": budget.runs, "prepare": budget.prepare});
    let key = session.examiner.key(&property, &spec, tree, &session.env, &[])?;
    if !fresh {
        if let Some(found) = session.examiner.known(&key) {
            return Ok(found);
        }
    }
    let mut evidence = Evidence {
        key,
        property,
        tree: tree.to_string(),
        env: session.env.clone(),
        run: budget.run.clone(),
        at: object::now(),
        exit: Some(0),
        ..Default::default()
    };
    let mut log = Vec::new();
    if !budget.prepare.is_empty() {
        let ran = session.examiner.run(dir, &budget.prepare, budget.timeout)?;
        log.extend_from_slice(&ran.output);
        if ran.exit != Some(0) {
            evidence.exit = ran.exit.or(Some(-1));
        }
    }
    for _ in 0..budget.runs.max(1) {
        if evidence.exit != Some(0) {
            break;
        }
        let ran = session.examiner.run(dir, &budget.run, budget.timeout)?;
        log.extend_from_slice(&ran.output);
        evidence.exit = ran.exit;
        evidence.ms += ran.ms;
        let sample = if budget.measure == "stdout" { last_number(&ran.text()) } else { Some(ran.ms as f64) };
        match sample {
            Some(sample) if ran.exit == Some(0) => evidence.samples.push(sample),
            _ => evidence.exit = ran.exit.filter(|code| *code != 0).or(Some(-1)),
        }
    }
    evidence.passed = evidence.exit == Some(0) && !evidence.samples.is_empty();
    evidence.log = session.store.put_log(&log)?;
    session.examiner.keep(evidence)
}

/// The last number in what a command printed.
pub fn last_number(text: &str) -> Option<f64> {
    text.split_whitespace().rev().find_map(|word| {
        word.trim_matches(|c: char| !c.is_ascii_digit() && c != '.' && c != '-').parse::<f64>().ok()
    })
}

pub fn median(samples: &[f64]) -> f64 {
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    match sorted.len() {
        0 => 0.0,
        n if n % 2 == 1 => sorted[n / 2],
        n => (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0,
    }
}

fn growth(was: f64, now: f64) -> f64 {
    if was <= 0.0 { if now > 0.0 { f64::INFINITY } else { 0.0 } } else { (now - was) / was * 100.0 }
}

pub fn rule_on_budgets(session: &mut Session, dir: &Path, tree: &str) -> Result<()> {
    for budget in &session.config.budgets.clone() {
        let property = format!("budget:{}", budget.name);
        let base_tree = session.baseline.tree.clone();
        let after = budget_evidence(session, budget, dir, tree, false)?;
        let spec = json!({"run": budget.run, "measure": budget.measure, "runs": budget.runs, "prepare": budget.prepare});
        let known =
            session.examiner.known(&session.examiner.key(&property, &spec, &base_tree, &session.env, &[])?);
        let over = |before: &Found| {
            budget.max_regress.is_some_and(|most| {
                growth(median(&before.evidence.samples), median(&after.evidence.samples)) > most
            })
        };
        let before = match known {
            // A number from another hour may be from a machine that was less busy.
            // Before a change is blamed, the baseline is measured again, now.
            Some(found) if !over(&found) => found,
            _ => {
                let base = session.base_dir()?;
                budget_evidence(session, budget, &base, &base_tree, true)?
            }
        };
        session.now.push(after.clone());
        session.was.push(before.clone());
        let evidence = vec![after.id.clone(), before.id.clone()];
        let (was, now) = (median(&before.evidence.samples), median(&after.evidence.samples));
        let unit = if budget.measure == "stdout" { "" } else { " ms" };
        let grew = growth(was, now);
        let detail = format!("{was:.1}{unit} on the baseline, {now:.1}{unit} now ({grew:+.0}%)");
        let ruling = if !after.evidence.passed {
            session.next.push(format!("`{}` must run and give a number", budget.run));
            session.rule(
                &property,
                if before.evidence.passed { Status::Refuted } else { Status::Unknown },
                "cannot-be-measured",
                format!("`{}` fails", budget.run),
            )
        } else if budget.max.is_some_and(|most| now > most) {
            session.next.push(format!("`{}` is over its budget: {detail}", budget.name));
            session.rule(
                &property,
                Status::Refuted,
                "over-budget",
                format!("{detail}; the most it may be is {}", budget.max.unwrap()),
            )
        } else if !before.evidence.passed {
            session.rule(&property, Status::Unknown, "baseline-broken", "the baseline cannot be measured")
        } else if budget.max_regress.is_some_and(|most| grew > most) {
            session.next.push(format!("`{}` got slower or larger: {detail}", budget.name));
            session.rule(
                &property,
                Status::Refuted,
                "regressed",
                format!("{detail}; it may grow by {}%", budget.max_regress.unwrap()),
            )
        } else {
            session.rule(&property, Status::Holds, "", detail)
        };
        ruling.evidence = evidence;
    }
    Ok(())
}

/// A list for people: the first ten, and how many more there are.
fn some(all: &[String]) -> String {
    let shown = all.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
    if all.len() > 10 { format!("{shown} and {} more", all.len() - 10) } else { shown }
}

/// What the runs on the change reached that the runs on the baseline did not:
/// addresses outside the machine, and secrets.
///
/// `os` is the system the runs were made on, `now` the runs on the change and
/// `was` those on the baseline. Runs of one system are held against each
/// other only: what Linux saw says nothing about what the change does on Windows.
pub fn rule_on_reach(session: &mut Session, os: &str, now: &[Found], was: &[Found]) {
    if now.is_empty() {
        return;
    }
    let runs = || now.iter().chain(was);
    let unwatched = if session.config.policy.allow_unwatched.allows(os) {
        (Status::Holds, format!("not watched on {os}, and the policy lets that in"))
    } else {
        (
            Status::Unknown,
            format!(
                "what the commands connect to and read could not be watched on {os}; an owner can let that in with [policy] allow_unwatched = [\"{os}\"]"
            ),
        )
    };
    if runs().any(|found| !found.evidence.watched) {
        session.rule("egress", unwatched.0, "not-watched", unwatched.1.clone());
        session.rule("secrets", unwatched.0, "not-watched", unwatched.1);
        return;
    }
    let opens = runs().all(|found| found.evidence.opens);
    let hidden = runs().all(|found| found.evidence.hidden);
    let all = |runs: &[Found], pick: fn(&Evidence) -> &Vec<String>| -> std::collections::BTreeSet<String> {
        runs.iter().flat_map(|found| pick(&found.evidence).iter().cloned()).collect()
    };
    let allowed = &session.config.env.egress;
    let before = all(was, |e| &e.egress);
    let new: Vec<String> = all(now, |e| &e.egress)
        .into_iter()
        .filter(|to| !before.contains(to) && !allowed.contains(to))
        .collect();
    let evidence: Vec<String> = now
        .iter()
        .filter(|f| f.evidence.egress.iter().any(|to| new.contains(to)))
        .map(|f| f.id.clone())
        .collect();
    if new.is_empty() {
        session.rule("egress", Status::Holds, "", "");
    } else {
        session.next.push(format!(
            "the change tries to reach {}: take that out, or have an owner add it to [env] egress",
            some(&new)
        ));
        session
            .rule(
                "egress",
                Status::Refuted,
                "new-egress",
                format!("tries to reach what the baseline does not: {}", some(&new)),
            )
            .evidence = evidence;
    }
    if !opens {
        // Not every open was looked at. Where secrets were out of reach, none was read all the same.
        if hidden {
            session.rule(
                "secrets",
                Status::Holds,
                "out-of-reach",
                "the places where secrets are kept were hidden from every run",
            );
        } else {
            session.rule("secrets", unwatched.0, "not-watched", unwatched.1);
        }
        return;
    }
    let before = all(was, |e| &e.secrets);
    let new: Vec<String> =
        all(now, |e| &e.secrets).into_iter().filter(|secret| !before.contains(secret)).collect();
    let evidence: Vec<String> = now
        .iter()
        .filter(|f| f.evidence.secrets.iter().any(|s| new.contains(s)))
        .map(|f| f.id.clone())
        .collect();
    if new.is_empty() {
        session.rule("secrets", Status::Holds, "", "");
    } else {
        session.next.push(format!("the change reads secrets that the baseline does not: {}", some(&new)));
        session
            .rule(
                "secrets",
                Status::Refuted,
                "new-secrets",
                format!("reads what the baseline does not: {}", some(&new)),
            )
            .evidence = evidence;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_middle_and_the_difference() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
        assert_eq!(growth(100.0, 140.0), 40.0);
        assert_eq!(lines_only_in("a\nb\nb\nc", "b\nc\nd"), vec!["a", "b"]);
        assert_eq!(lines_only_in("b\nc\nd", "a\nb\nb\nc"), vec!["d"]);
    }
}
