//! What a change touches, held against what it may touch. Nothing is run for this.

use crate::config::{Config, Globs};
use crate::git::Git;
use crate::object::{Intent, Radius};
use anyhow::Result;

#[derive(Debug, Default)]
pub struct Touched {
    /// Every path that differs, with `A`, `M` or `D`.
    pub changed: Vec<(char, String)>,
    /// Sealed files that the change modified or deleted.
    pub sealed: Vec<String>,
    /// Files that the change adds where the exam is kept. A new file of tests
    /// can change what the old ones see, so it is no part of the exam until
    /// an owner says so.
    pub added: Vec<String>,
    /// Files that an owner sealed into the intent: the exam, whatever the author did to them.
    pub given: Vec<String>,
    pub forbidden: Vec<String>,
    /// Paths outside what the intent said the change would touch.
    pub outside: Vec<String>,
    pub lines: u32,
}

pub fn touched(
    git: &Git,
    config: &Config,
    intent: Option<&Intent>,
    by_owner: bool,
    base: &str,
    tree: &str,
) -> Result<Touched> {
    let changed = git.changed(base, tree)?;
    let sealed = config.sealed()?;
    let forbidden = Globs::new(&config.oracle.forbidden)?;
    let touch = Globs::new(intent.map(|i| i.touch.as_slice()).unwrap_or_default())?;
    let accept = intent.map(|i| &i.accept);
    let mut found = Touched { lines: git.lines_changed(base, tree)?, ..Default::default() };
    for (status, path) in &changed {
        if forbidden.matches(path) {
            found.forbidden.push(path.clone());
        }
        if by_owner && accept.is_some_and(|a| a.contains_key(path)) {
            // What an owner sealed into the intent is the exam already.
            found.given.push(path.clone());
        } else if sealed.matches(path) && *status != 'A' {
            found.sealed.push(path.clone());
        } else if sealed.matches(path) {
            found.added.push(path.clone());
        }
        // The files that say when the work is done are part of the task, wherever they are.
        if !touch.empty && !touch.matches(path) && !accept.is_some_and(|a| a.contains_key(path)) {
            found.outside.push(path.clone());
        }
    }
    found.changed = changed;
    Ok(found)
}

impl Touched {
    pub fn radius(&self, config: &Config) -> Result<Radius> {
        let allowed = Globs::new(&config.policy.allow_paths)?;
        let small = self.changed.len() as u32 <= config.policy.allow_files
            && self.lines <= config.policy.allow_lines
            && (allowed.empty || self.changed.iter().all(|(_, path)| allowed.matches(path)));
        Ok(Radius {
            files: self.changed.len() as u32,
            lines: self.lines,
            paths: self.changed.iter().take(50).map(|(_, path)| path.clone()).collect(),
            class: if small { "small" } else { "large" }.to_string(),
        })
    }
}
