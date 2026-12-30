//! Snapshots and the baseline: the one snapshot that is known to be good.

use crate::config::Config;
use crate::git::Git;
use crate::object::{self, Body, Object, Snapshot};
use crate::store::Store;
use anyhow::{Result, anyhow};
use std::collections::BTreeMap;
use std::process::{Command, Stdio};

/// The environment a result belongs to: the system, the processor, and what
/// the commands that the oracle names print.
pub fn environment(store: &Store, config: &Config) -> Result<BTreeMap<String, String>> {
    let mut about = BTreeMap::new();
    about.insert("os".to_string(), crate::sys::os());
    about.insert("arch".to_string(), std::env::consts::ARCH.to_string());
    if config.env.probe.is_empty() {
        return Ok(about);
    }
    // Asking every tool for its version costs more than a fork does, so an
    // answer is kept for a minute.
    let kept = store
        .tmp()
        .join(format!("env-{}", object::short(&object::hash(config.env.probe.join("\n").as_bytes()))));
    let fresh = std::fs::metadata(&kept)
        .and_then(|m| m.modified())
        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age.as_secs() < 60));
    if fresh {
        if let Ok(known) = serde_json::from_slice(&std::fs::read(&kept)?) {
            return Ok(known);
        }
    }
    for probe in &config.env.probe {
        let out = Command::new(crate::sys::shell())
            .arg("-c")
            .arg(probe)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let said = match out {
            Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_string(),
            _ => "(failed)".to_string(),
        };
        about.insert(format!("probe: {probe}"), said);
    }
    crate::store::write_whole(&kept, &serde_json::to_vec(&about)?)?;
    Ok(about)
}

pub fn make(store: &Store, tree: &str, about: BTreeMap<String, String>) -> Result<(String, Snapshot)> {
    let snapshot =
        Snapshot { tree: tree.to_string(), env: object::hash(&serde_json::to_vec(&about)?), about };
    let id = store.put(&Object::new(Body::Snapshot(snapshot.clone())))?;
    Ok((id, snapshot))
}

/// The known-good snapshot, and the commit that carries its tree.
#[derive(Clone, Debug)]
pub struct Baseline {
    pub snapshot: String,
    pub commit: String,
    pub tree: String,
    pub env: String,
}

impl Baseline {
    pub fn read(store: &Store) -> Result<Self> {
        let text = store
            .read_ref("baseline")
            .ok_or_else(|| anyhow!("no baseline yet: run `temsel baseline REV`"))?;
        let (snapshot, commit) =
            text.split_once(' ').ok_or_else(|| anyhow!("the baseline pointer is damaged"))?;
        let body = store.snapshot(snapshot)?;
        Ok(Baseline {
            snapshot: snapshot.to_string(),
            commit: commit.to_string(),
            tree: body.tree,
            env: body.env,
        })
    }

    pub fn config(&self, git: &Git) -> Result<Config> {
        Config::of_tree(git, &self.tree)
    }

    /// Points the baseline at a commit. `expect` is the baseline the caller
    /// built on, or `None` when there must be none yet.
    pub fn set(store: &Store, commit: &str, expect: Option<&Baseline>, why: &str) -> Result<Self> {
        let commit = store.git.run(["rev-parse", "--verify", &format!("{commit}^{{commit}}")])?;
        let tree = store.git.tree_of(&commit)?;
        let config = Config::of_tree(&store.git, &tree)?;
        let (snapshot, body) = make(store, &tree, environment(store, &config)?)?;
        let old = expect.map(|b| format!("{} {}", b.snapshot, b.commit));
        if expect.is_none() && store.read_ref("baseline").is_some() {
            anyhow::bail!("there is a baseline already");
        }
        store.move_ref("baseline", old.as_deref(), &format!("{snapshot} {commit}"), why)?;
        // Kept alive in git too: a commit that only Temsel made has no branch.
        store.git.run(["update-ref", "refs/temsel/baseline", &commit])?;
        Ok(Baseline { snapshot, commit, tree, env: body.env })
    }
}
