//! Many claims, one answer. When twenty agents are done at about the same
//! time, each of their changes may be fine alone and the question that counts
//! is what the baseline becomes with all of them. So they are put on top of
//! each other and the oracle is run once on the result. If that holds, every
//! one of them is allowed in, together. If it does not, the group is halved
//! until the one that breaks it is found; the others still go in.
//!
//! Only changes that could go in with no person looking ride along. One that
//! touches the exam, or that an owner must look at for any other reason, is
//! told to be verified alone.

use crate::behaviour;
use crate::config::Config;
use crate::exam::Found;
use crate::falsify;
use crate::fork::{self, Fork};
use crate::identity::Identity;
use crate::object::{self, Decision, Intent, Platform, Radius, Ruling, Status, short};
use crate::scope;
use crate::snapshot::{self, Baseline};
use crate::store::Store;
use crate::verify::{self, Session};
use crate::{Answer, author};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// One claim of the group.
pub struct Part {
    pub id: String,
    pub author: String,
    pub intent: Option<Intent>,
    /// The intent's own tests, if an owner sealed them.
    pub accept: BTreeMap<String, String>,
    pub by_owner: bool,
    pub tree: String,
    pub base_tree: String,
}

impl Part {
    pub fn load(store: &Store, config: &Config, id: &str) -> Result<Part> {
        let (id, claim, author) = verify::claim(store, id)?;
        let (intent, intent_by) = match &claim.intent {
            Some(intent) => {
                let (intent, by) = author::intent(store, intent)?;
                (Some(intent), by)
            }
            None => (None, None),
        };
        let by_owner = intent_by.as_ref().is_some_and(|by| config.trust.owners.contains(by));
        let accept = match &intent {
            Some(intent) if by_owner => intent.accept.clone(),
            _ => BTreeMap::new(),
        };
        Ok(Part {
            id,
            author,
            intent,
            accept,
            by_owner,
            tree: store.snapshot(&claim.snapshot)?.tree,
            base_tree: store.snapshot(&claim.base)?.tree,
        })
    }
}

/// Claims put on top of a tree, one after the other.
pub struct Folded {
    /// The tree with all that merged.
    pub tree: String,
    /// Which merged, and the tree after each.
    pub kept: Vec<(usize, String)>,
    /// Which did not, and the paths in the way.
    pub apart: Vec<(usize, Vec<String>)>,
}

pub fn fold(
    store: &Store,
    baseline_tree: &str,
    under: &str,
    parts: &[Part],
    group: &[usize],
) -> Result<Folded> {
    let mut folded = Folded { tree: under.to_string(), kept: Vec::new(), apart: Vec::new() };
    for &i in group {
        match verify::landing(store, &folded.tree, &parts[i].base_tree, &parts[i].tree)? {
            Ok(merged) => {
                folded.tree = verify::with_files(store, &merged, baseline_tree, &[], &parts[i].accept)?;
                folded.kept.push((i, folded.tree.clone()));
            }
            Err(paths) => folded.apart.push((i, paths)),
        }
    }
    Ok(folded)
}

/// What became of one claim.
struct Line {
    claim: String,
    /// `ALLOW`, `BLOCK`, or nothing: no ruling was made.
    decision: Option<Decision>,
    verdict: Option<String>,
    why: String,
    rulings: Vec<Ruling>,
}

struct Train<'a> {
    store: &'a Store,
    config: &'a Config,
    baseline: &'a Baseline,
    verifier: &'a Identity,
    env: String,
    fresh: bool,
    parts: Vec<Part>,
    /// What the baseline itself gives, to compare with.
    before: Vec<Found>,
    fork: Fork,
    /// The tree whose files the fork has now.
    at: String,
    /// Trees on which the whole oracle held, with what was ruled, and the line of this system.
    held: BTreeMap<String, (Vec<Ruling>, Option<Platform>)>,
    runs: u32,
    /// Claims that break something on top of the ones before them.
    blamed: Vec<Blamed>,
    /// Claims that were not ruled on, and why.
    left: Vec<(usize, String)>,
}

struct Blamed {
    part: usize,
    tree: String,
    under: Vec<usize>,
    rulings: Vec<Ruling>,
    next: Vec<String>,
    here: Option<Platform>,
}

/// What one run of the whole oracle gave: the rulings, what to do next, and the line of this system.
type Examined = (Vec<Ruling>, Vec<String>, Option<Platform>);

/// Whether nothing in these rulings speaks against letting the tree in. That
/// the machine cannot watch is true of every tree alike.
fn clean(rulings: &[Ruling]) -> bool {
    rulings.iter().all(|r| r.status == Status::Holds || r.code == "not-watched")
}

impl Train<'_> {
    /// The whole oracle on one tree, compared with the baseline. No intent's leave counts here.
    fn examine(&mut self, tree: &str) -> Result<Examined> {
        verify::move_to(&self.fork, &self.at, tree)?;
        self.at = tree.to_string();
        let mut session =
            Session::new(self.store, self.config, self.baseline, self.verifier, self.env.clone(), self.fresh);
        session.on = crate::sys::os();
        session.was.extend(self.before.iter().cloned());
        let found = verify::rule_on_checks(&mut session, &self.fork, tree, &self.before, false)?;
        // Halving asks about some trees twice; the second time the answer is known.
        if found.iter().any(|found| !found.reused) {
            self.runs += 1;
        }
        let refuted = |session: &Session| session.rulings.iter().any(|r| r.status == Status::Refuted);
        if !refuted(&session) {
            behaviour::rule_on_contracts(&mut session, &self.fork.path, tree, &[])?;
            behaviour::rule_on_budgets(&mut session, &self.fork.path, tree)?;
        }
        if !refuted(&session) {
            falsify::rule_on_falsifiers(&mut session, &self.fork.path, tree, "")?;
        }
        let (now, was) = (session.now.clone(), session.was.clone());
        behaviour::rule_on_reach(&mut session, &crate::sys::os(), &now, &was);
        let here = verify::here(&session);
        Ok((std::mem::take(&mut session.rulings), std::mem::take(&mut session.next), here))
    }

    /// Of `group`, the claims that hold together on top of `under`, and the
    /// tree with them. Whatever tree is returned, the oracle held on it as a whole.
    fn settle(&mut self, under_tree: &str, under: &[usize], group: &[usize]) -> Result<(Vec<usize>, String)> {
        let folded = fold(self.store, &self.baseline.tree, under_tree, &self.parts, group)?;
        for (i, paths) in &folded.apart {
            self.left.push((
                *i,
                format!(
                    "does not merge with the claims before it ({}): verify it again when they are in",
                    paths.join(", ")
                ),
            ));
        }
        let group: Vec<usize> = folded.kept.iter().map(|(i, _)| *i).collect();
        if group.is_empty() {
            return Ok((Vec::new(), under_tree.to_string()));
        }
        let (rulings, next, here) = self.examine(&folded.tree)?;
        if clean(&rulings) {
            self.held.insert(folded.tree.clone(), (rulings, here));
            return Ok((group, folded.tree));
        }
        if group.len() == 1 {
            self.blamed.push(Blamed {
                part: group[0],
                tree: folded.tree,
                under: under.to_vec(),
                rulings,
                next,
                here,
            });
            return Ok((Vec::new(), under_tree.to_string()));
        }
        let (first, second) = group.split_at(group.len() / 2);
        let (mut good, tree) = self.settle(under_tree, under, first)?;
        let mut below = under.to_vec();
        below.extend(&good);
        let (more, tree) = self.settle(&tree, &below, second)?;
        good.extend(more);
        Ok((good, tree))
    }
}

pub fn verify(store: &Store, ids: &[String], key: Option<&str>, fresh: bool) -> Result<Answer> {
    let baseline = Baseline::read(store)?;
    let config = baseline.config(&store.git)?;
    let verifier = Identity::choose(key, "owner")?;
    if !config.trust.verifiers.contains(&verifier.public()) {
        bail!("the key {} is not a verifier in the baseline's {}", verifier.name, crate::config::FILE);
    }
    let mut parts = Vec::new();
    let mut seen = BTreeSet::new();
    for id in ids {
        let part = Part::load(store, &config, id)?;
        if !seen.insert(part.id.clone()) {
            continue;
        }
        // The line that everything else rests on, for each of them.
        if part.author == verifier.public() {
            bail!(
                "the author of {} cannot rule on it, alone or among others: verify with another key",
                short(&part.id)
            );
        }
        parts.push(part);
    }
    let about = snapshot::environment(store, &config)?;
    let env = object::hash(&serde_json::to_vec(&about)?);
    let session = || Session::new(store, &config, &baseline, &verifier, env.clone(), fresh);

    let mut lines: Vec<Option<Line>> = parts.iter().map(|_| None).collect();
    let mut own: Vec<(Vec<Ruling>, Radius)> = Vec::new();
    let mut riders = Vec::new();

    // 1. Each one alone, before anything is run: what it touches, how much, and whether a person must look.
    for (i, part) in parts.iter().enumerate() {
        own.push((Vec::new(), Radius::default()));
        let leave = |why: String| Line {
            claim: part.id.clone(),
            decision: None,
            verdict: None,
            why,
            rulings: Vec::new(),
        };
        let land = match verify::landing(store, &baseline.tree, &part.base_tree, &part.tree)? {
            Ok(merged) => verify::with_files(store, &merged, &baseline.tree, &[], &part.accept)?,
            Err(paths) => {
                let mut session = session();
                session.rule(
                    "merge",
                    Status::Refuted,
                    "conflict",
                    format!("the baseline moved, and these no longer merge: {}", paths.join(", ")),
                );
                session.next.push("fork again from the baseline and carry the change over".to_string());
                let radius = scope::touched(
                    &store.git,
                    &config,
                    part.intent.as_ref(),
                    part.by_owner,
                    &part.base_tree,
                    &part.tree,
                )?
                .radius(&config)?;
                let answer =
                    verify::finish(store, session, &verifier, &part.id, part.tree.clone(), radius, &[])?;
                lines[i] = Some(line_of(&part.id, &answer.json));
                continue;
            }
        };
        if land == baseline.tree {
            lines[i] = Some(leave("nothing differs from the baseline any more".to_string()));
            continue;
        }
        let touched =
            scope::touched(&store.git, &config, part.intent.as_ref(), part.by_owner, &baseline.tree, &land)?;
        let radius = touched.radius(&config)?;
        let mut session = session();
        verify::rule_first(&mut session, &touched, &land, part.intent.as_ref(), part.by_owner)?;
        verify::rule_on_policy(&mut session, &radius, part.by_owner);
        if session.rulings.iter().any(|r| r.status == Status::Refuted) {
            let answer = verify::finish(store, session, &verifier, &part.id, land, radius, &[])?;
            lines[i] = Some(line_of(&part.id, &answer.json));
            continue;
        }
        let doubts: Vec<String> = session
            .rulings
            .iter()
            .filter(|r| r.status == Status::Unknown)
            .map(|r| if r.code.is_empty() { r.property.clone() } else { r.code.clone() })
            .collect();
        if !doubts.is_empty() {
            lines[i] = Some(leave(format!(
                "a person must look ({}), so it does not ride along: temsel verify {}",
                doubts.join(", "),
                short(&part.id)
            )));
            continue;
        }
        if !touched.added.is_empty() {
            lines[i] = Some(leave(format!(
                "it adds tests, which are tried apart from the exam: temsel verify {}",
                short(&part.id)
            )));
            continue;
        }
        if part.by_owner && part.intent.as_ref().is_some_and(|intent| !intent.may_change.is_empty()) {
            lines[i] = Some(leave(format!(
                "its intent lets an interface change, which only counts for it alone: temsel verify {}",
                short(&part.id)
            )));
            continue;
        }
        own[i] = (std::mem::take(&mut session.rulings), radius);
        riders.push(i);
    }

    // 2. All that is left, on top of each other; halved where it does not hold.
    let mut runs = 0;
    let mut tree = baseline.tree.clone();
    let mut good = Vec::new();
    if !riders.is_empty() {
        let before = {
            let mut session = session();
            verify::baseline_evidence(&mut session)?
        };
        let name = format!("v-{}", short(&parts[riders[0]].id));
        let fork = verify::scratch(store, &baseline, &name, &baseline.tree, &verifier.name)?;
        let mut train = Train {
            store,
            config: &config,
            baseline: &baseline,
            verifier: &verifier,
            env: env.clone(),
            fresh,
            parts,
            before,
            fork,
            at: baseline.tree.clone(),
            held: BTreeMap::new(),
            runs: 0,
            blamed: Vec::new(),
            left: Vec::new(),
        };
        let settled = train.settle(&baseline.tree, &[], &riders);
        let (found, last) = match settled {
            Ok(settled) => settled,
            Err(error) => {
                let _ = fork::drop(store, &name);
                return Err(error);
            }
        };
        (good, tree) = (found, last);
        runs = train.runs;
        if good.is_empty() {
            fork::drop(store, &name)?;
        } else {
            // What the verifier built is where the next forks start, once these are in.
            verify::move_to(&train.fork, &train.at, &tree)?;
        }
        let (shared, here) = train.held.get(&tree).cloned().unwrap_or_default();
        let together: Vec<String> = if good.len() > 1 {
            good.iter().map(|&i| train.parts[i].id.clone()).collect()
        } else {
            Vec::new()
        };
        for &i in &good {
            let part = &train.parts[i];
            let mut session = session();
            session.author = part.author.clone();
            verify::require(&mut session, part.intent.as_ref());
            session.rulings = own[i].0.clone();
            session.rulings.extend(shared.iter().cloned());
            session.platforms.extend(here.clone());
            // The other systems are asked about the tree with all of them, as this one was.
            // What fails there fails for all of them: from here nobody can halve on another machine.
            verify::rule_on_platforms(&mut session, &[(tree.clone(), false)], &part.id)?;
            if !part.accept.is_empty() {
                session.rule(
                    "done",
                    Status::Holds,
                    "",
                    format!(
                        "the intent's own tests are in place: {}",
                        part.accept.keys().cloned().collect::<Vec<_>>().join(", ")
                    ),
                );
            }
            let answer = verify::finish(
                store,
                session,
                &verifier,
                &part.id,
                tree.clone(),
                own[i].1.clone(),
                &together,
            )?;
            lines[i] = Some(line_of(&part.id, &answer.json));
        }
        for blamed in std::mem::take(&mut train.blamed) {
            let part = &train.parts[blamed.part];
            let mut session = session();
            session.rulings = own[blamed.part].0.clone();
            session.rulings.extend(blamed.rulings);
            session.platforms.extend(blamed.here);
            session.next = blamed.next;
            // Alone on the baseline it is a plain verdict. On top of others, it says with whom.
            let mut together: Vec<String> = blamed.under.iter().map(|&i| train.parts[i].id.clone()).collect();
            if !together.is_empty() {
                together.push(part.id.clone());
            }
            let radius = own[blamed.part].1.clone();
            let line = if together.is_empty() || verify::decide(&session.rulings) == Decision::Block {
                let answer =
                    verify::finish(store, session, &verifier, &part.id, blamed.tree, radius, &together)?;
                line_of(&part.id, &answer.json)
            } else {
                // Nothing is refuted, and still a person must look: that is a verdict for it alone to get.
                Line {
                    claim: part.id.clone(),
                    decision: None,
                    verdict: None,
                    why: format!(
                        "a person must look, so it does not ride along: temsel verify {}",
                        short(&part.id)
                    ),
                    rulings: Vec::new(),
                }
            };
            lines[blamed.part] = Some(line);
        }
        for (i, why) in std::mem::take(&mut train.left) {
            let part = &train.parts[i];
            lines[i] = Some(Line {
                claim: part.id.clone(),
                decision: None,
                verdict: None,
                why,
                rulings: Vec::new(),
            });
        }
        parts = train.parts;
    }

    // 3. One answer for all of them.
    let lines: Vec<Line> = lines.into_iter().flatten().collect();
    let allowed: Vec<&Line> = lines.iter().filter(|l| l.decision == Some(Decision::Allow)).collect();
    let blocked = lines.iter().filter(|l| l.decision == Some(Decision::Block)).count();
    let others = lines.len() - allowed.len() - blocked;
    let merge = if good.is_empty() {
        None
    } else {
        Some(format!(
            "temsel merge {}",
            good.iter().map(|&i| short(&parts[i].id)).collect::<Vec<_>>().join(" ")
        ))
    };
    let mut text = vec![format!(
        "{} of {} may go in together, {} blocked, {} not ruled on  ({} runs of the oracle)",
        allowed.len(),
        lines.len(),
        blocked,
        others,
        runs
    )];
    for line in &lines {
        let word = match line.decision {
            Some(Decision::Allow) => "ALLOW ",
            Some(Decision::Block) => "BLOCK ",
            Some(Decision::Review) => "REVIEW",
            None => "  -   ",
        };
        text.push(format!("  {word} {}  {}", short(&line.claim), line.why));
        for ruling in line.rulings.iter().filter(|r| r.status == Status::Refuted) {
            for failure in ruling.failures.iter().take(3) {
                let place = if failure.file.is_empty() {
                    String::new()
                } else {
                    format!("  {}:{}", failure.file, failure.line)
                };
                text.push(format!("           {}{place}", failure.test));
            }
        }
    }
    if let Some(merge) = &merge {
        text.push(format!("next: {merge}"));
    }
    let value = json!({
        "baseline": baseline.snapshot,
        "tree": tree,
        "runs": runs,
        "together": good.iter().map(|&i| parts[i].id.clone()).collect::<Vec<_>>(),
        "claims": lines.iter().map(|line| json!({
            "claim": line.claim,
            "decision": line.decision,
            "verdict": line.verdict,
            "why": line.why,
        })).collect::<Vec<_>>(),
        "next": merge.iter().collect::<Vec<_>>(),
    });
    let code = if blocked > 0 {
        1
    } else if others > 0 || lines.iter().any(|l| l.decision == Some(Decision::Review)) {
        4
    } else {
        0
    };
    Ok(Answer { json: value, text: text.join("\n"), code })
}

fn session_decision(verdict: &Value) -> Option<Decision> {
    serde_json::from_value(verdict["decision"].clone()).ok()
}

/// One line of the answer, from a verdict that was just given.
fn line_of(claim: &str, verdict: &Value) -> Line {
    let rulings: Vec<Ruling> = serde_json::from_value(verdict["rulings"].clone()).unwrap_or_default();
    let why = rulings
        .iter()
        .filter(|r| r.status != Status::Holds)
        .map(|r| {
            let code = if r.code.is_empty() { String::new() } else { format!(" [{}]", r.code) };
            format!("{}{code}: {}", r.property, r.detail)
        })
        .collect::<Vec<_>>()
        .join("; ");
    Line {
        claim: claim.to_string(),
        decision: session_decision(verdict),
        verdict: verdict["verdict"].as_str().map(str::to_string),
        why,
        rulings,
    }
}
