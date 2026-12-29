//! Letting a change in. Nothing here judges: it only checks that a verdict
//! that counts says the change may land, and then moves the baseline.

use crate::fork;
use crate::object::{Decision, short};
use crate::snapshot::Baseline;
use crate::store::Store;
use crate::{Answer, author, verify};
use anyhow::{Result, bail};
use serde_json::json;

pub fn merge(store: &Store, id: &str) -> Result<Answer> {
    let (claim_id, claim, author) = verify::claim(store, id)?;
    let baseline = Baseline::read(store)?;
    let config = baseline.config(&store.git)?;
    let (verdict_id, verdict) = verify::standing(store, &claim_id, &author, &baseline, &config)?;
    let approval = match verdict.decision {
        Decision::Allow => None,
        Decision::Block => bail!("the verdict {} is BLOCK: the claim was refuted", short(&verdict_id)),
        Decision::Review => match verify::approved(store, &verdict_id, &author, &config) {
            Some(approval) => Some(approval),
            None => bail!(
                "the verdict {} is REVIEW: an owner must approve it first (temsel approve {})",
                short(&verdict_id),
                short(&claim_id)
            ),
        },
    };
    let goal = match &claim.intent {
        Some(intent) => author::intent(store, intent)?.0.goal,
        None => String::new(),
    };
    let mut message = if !claim.note.is_empty() {
        claim.note.clone()
    } else if !goal.is_empty() {
        goal
    } else {
        format!("Change {}", short(&claim_id))
    };
    message.push_str(&format!(
        "\n\nTemsel-Claim: {claim_id}\nTemsel-Verdict: {verdict_id}\nTemsel-Author: {author}\n"
    ));
    if let Some(intent) = &claim.intent {
        message.push_str(&format!("Temsel-Intent: {intent}\n"));
    }
    if let Some(approval) = &approval {
        message.push_str(&format!("Temsel-Approval: {approval}\n"));
    }
    let commit = store.git.commit_tree(&verdict.tree, &[&baseline.commit], &message)?;
    // Only if the baseline is still the one the verdict was given against.
    let new =
        Baseline::set(store, &commit, Some(&baseline), &format!("merge {claim_id} verdict {verdict_id}"))?;

    // The branch follows, where one is named and it can.
    let mut branch_note = String::new();
    if !config.merge.branch.is_empty() {
        branch_note = match move_branch(store, &config.merge.branch, &baseline.commit, &commit) {
            Ok(()) => format!("; {} follows", config.merge.branch),
            Err(error) => format!("; the branch {} did not follow: {error:#}", config.merge.branch),
        };
    }
    // What the verifier built is where the next forks start.
    let scratch = format!("v-{}", short(&claim_id));
    if let Some(fork) = fork::list(store).into_iter().find(|f| f.name == scratch) {
        if crate::watch::can_place() || config.env.movable {
            let _ = fork::promote(store, &fork, &new.tree);
        }
        let _ = fork::drop(store, &scratch);
    }
    Ok(Answer::new(
        json!({"merged": claim_id, "verdict": verdict_id, "approval": approval, "commit": commit, "baseline": new.snapshot, "tree": new.tree}),
        format!(
            "merged: commit {}, the new baseline is {}{branch_note}",
            short(&commit),
            short(&new.snapshot)
        ),
    ))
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
