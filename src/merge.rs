//! Letting a change in. Nothing here judges: it only checks that a verdict
//! that counts says the change may land, and then moves the baseline.

use crate::config::Config;
use crate::fork;
use crate::object::{Claim, Decision, Verdict, short};
use crate::snapshot::Baseline;
use crate::store::Store;
use crate::train::{self, Part};
use crate::{Answer, author, verify};
use anyhow::{Result, bail};
use serde_json::json;

/// The verdict that lets a claim in now, and an owner's approval where it needs one.
fn leave(
    store: &Store,
    claim_id: &str,
    author: &str,
    baseline: &Baseline,
    config: &Config,
) -> Result<(String, Verdict, Option<String>)> {
    let (verdict_id, verdict) = verify::standing(store, claim_id, author, baseline, config)?;
    let approval = match verdict.decision {
        Decision::Allow => None,
        Decision::Block => {
            bail!("the verdict {} on {} is BLOCK: the claim was refuted", short(&verdict_id), short(claim_id))
        }
        Decision::Review => match verify::approved(store, &verdict_id, author, config) {
            Some(approval) => Some(approval),
            None => bail!(
                "the verdict {} is REVIEW: an owner must approve it first (temsel approve {})",
                short(&verdict_id),
                short(claim_id)
            ),
        },
    };
    Ok((verdict_id, verdict, approval))
}

/// What the commit of a claim says, with where its leave to land came from.
fn message(
    store: &Store,
    claim_id: &str,
    claim: &Claim,
    author: &str,
    verdict_id: &str,
    approval: Option<&String>,
    with: usize,
) -> Result<String> {
    let goal = match &claim.intent {
        Some(intent) => author::intent(store, intent)?.0.goal,
        None => String::new(),
    };
    let mut message = if !claim.note.is_empty() {
        claim.note.clone()
    } else if !goal.is_empty() {
        goal
    } else {
        format!("Change {}", short(claim_id))
    };
    message.push_str(&format!(
        "\n\nTemsel-Claim: {claim_id}\nTemsel-Verdict: {verdict_id}\nTemsel-Author: {author}\n"
    ));
    if let Some(intent) = &claim.intent {
        message.push_str(&format!("Temsel-Intent: {intent}\n"));
    }
    if let Some(approval) = approval {
        message.push_str(&format!("Temsel-Approval: {approval}\n"));
    }
    if with > 1 {
        // The oracle ran on what all of them give together, not on this commit alone.
        message.push_str(&format!("Temsel-Together: {with} claims, judged as one\n"));
    }
    Ok(message)
}

pub fn merge(store: &Store, ids: &[String]) -> Result<Answer> {
    let baseline = Baseline::read(store)?;
    let config = baseline.config(&store.git)?;
    let mut claims = Vec::new();
    for id in ids {
        let (claim_id, claim, author) = verify::claim(store, id)?;
        if claims
            .iter()
            .any(|(known, ..): &(String, Claim, String, String, Verdict, Option<String>)| known == &claim_id)
        {
            continue;
        }
        let (verdict_id, verdict, approval) = leave(store, &claim_id, &author, &baseline, &config)?;
        claims.push((claim_id, claim, author, verdict_id, verdict, approval));
    }
    let tree = claims[0].4.tree.clone();
    let together = claims[0].4.together.clone();
    // A verdict for several holds for exactly those, and for no part of them.
    let asked: std::collections::BTreeSet<&String> = claims.iter().map(|c| &c.0).collect();
    let judged: std::collections::BTreeSet<&String> =
        if together.is_empty() { asked.iter().take(1).cloned().collect() } else { together.iter().collect() };
    let same = claims.iter().all(|c| c.4.tree == tree && c.4.together == together);
    if !same || asked != judged {
        if claims.len() == 1 {
            bail!(
                "{} was judged together with others, and goes in with them or not at all: temsel merge {}",
                short(&claims[0].0),
                together.iter().map(|id| short(id)).collect::<Vec<_>>().join(" ")
            );
        }
        bail!(
            "these claims were not judged as one: verify them together first (temsel verify {})",
            claims.iter().map(|c| short(&c.0)).collect::<Vec<_>>().join(" ")
        );
    }
    // One commit for each, in the order they were put on top of each other.
    let mut commit = baseline.commit.clone();
    if together.is_empty() {
        let (claim_id, claim, author, verdict_id, _, approval) = &claims[0];
        let message = message(store, claim_id, claim, author, verdict_id, approval.as_ref(), 1)?;
        commit = store.git.commit_tree(&tree, &[&commit], &message)?;
    } else {
        let mut parts = Vec::new();
        for id in &together {
            parts.push(Part::load(store, &config, id)?);
        }
        let order: Vec<usize> = (0..parts.len()).collect();
        let folded = train::fold(store, &baseline.tree, &baseline.tree, &parts, &order)?;
        if !folded.apart.is_empty() || folded.tree != tree {
            bail!("put together again, these claims do not give the tree that was judged: verify them again");
        }
        for (i, tree) in &folded.kept {
            let (claim_id, claim, author, verdict_id, _, approval) =
                claims.iter().find(|c| c.0 == parts[*i].id).expect("asked and judged are the same");
            let message =
                message(store, claim_id, claim, author, verdict_id, approval.as_ref(), together.len())?;
            commit = store.git.commit_tree(tree, &[&commit], &message)?;
        }
    }
    // Only if the baseline is still the one the verdicts were given against.
    let all = claims.iter().map(|c| c.0.as_str()).collect::<Vec<_>>().join(",");
    let new =
        Baseline::set(store, &commit, Some(&baseline), &format!("merge {all} verdict {}", claims[0].3))?;

    // The branch follows, where one is named and it can.
    let mut branch_note = String::new();
    if !config.merge.branch.is_empty() {
        branch_note = match move_branch(store, &config.merge.branch, &baseline.commit, &commit) {
            Ok(()) => format!("; {} follows", config.merge.branch),
            Err(error) => format!("; the branch {} did not follow: {error:#}", config.merge.branch),
        };
    }
    // What the verifier built is where the next forks start.
    let mut promoted = false;
    for fork in fork::list(store) {
        let Some(claim) = fork.name.strip_prefix("v-").and_then(|claim| store.resolve(claim).ok()) else {
            continue;
        };
        if asked.contains(&claim) {
            if !promoted && (crate::watch::can_place() || config.env.movable) {
                promoted = fork::promote(store, &fork, &new.tree).is_ok();
            }
            let _ = fork::drop(store, &fork.name);
        } else if fork.base != new.snapshot && !store.listed("verdicts", &claim).is_empty() {
            // What other verifiers kept for a merge was built on the old baseline, and their verdicts no longer count.
            let _ = fork::drop(store, &fork.name);
        }
    }
    let merged: Vec<&String> = claims.iter().map(|c| &c.0).collect();
    let text = if claims.len() == 1 {
        format!(
            "merged: commit {}, the new baseline is {}{branch_note}",
            short(&commit),
            short(&new.snapshot)
        )
    } else {
        format!(
            "merged {} claims: the last commit is {}, the new baseline is {}{branch_note}",
            claims.len(),
            short(&commit),
            short(&new.snapshot)
        )
    };
    let mut value = json!({"merged": merged, "commit": commit, "baseline": new.snapshot, "tree": new.tree});
    if claims.len() == 1 {
        value["merged"] = json!(claims[0].0);
        value["verdict"] = json!(claims[0].3);
        value["approval"] = json!(claims[0].5);
    }
    Ok(Answer::new(value, text))
}

/// Moves a branch from one commit to the next. A branch that someone has
/// checked out is moved there, with its files, and only if nothing is in the way.
pub fn move_branch(store: &Store, branch: &str, from: &str, to: &str) -> Result<()> {
    let name = format!("refs/heads/{branch}");
    let worktrees = store.git.run(["worktree", "list", "--porcelain"])?;
    let mut path = None;
    for block in worktrees.split("\n\n") {
        if block.lines().any(|l| l == format!("branch {name}")) {
            path = block.lines().find_map(|l| l.strip_prefix("worktree ")).map(str::to_string);
        }
    }
    match path {
        Some(path) => {
            crate::git::Git::at(std::path::Path::new(&path)).run(["merge", "--ff-only", "--quiet", to])?;
        }
        None => {
            store.git.run(["update-ref", &name, to, from])?;
        }
    }
    Ok(())
}
