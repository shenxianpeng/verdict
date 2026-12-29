//! Code trees are git trees: git already names content by its hash, compares
//! trees and merges them.

use anyhow::{Context, Result, bail};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug)]
pub struct Git {
    /// The directory git is run in: a working tree.
    pub dir: PathBuf,
    env: Vec<(String, PathBuf)>,
}

impl Git {
    pub fn at(dir: &Path) -> Self {
        Git { dir: dir.to_path_buf(), env: Vec::new() }
    }

    /// With another index, so that the one a person or an agent uses stays as it is.
    pub fn with_index(&self, index: &Path) -> Self {
        let mut git = self.clone();
        git.env.push(("GIT_INDEX_FILE".into(), index.to_path_buf()));
        git
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new("git");
        command.arg("-C").arg(&self.dir);
        // Hooks, pagers and a person's settings have no say in what a tree is.
        command.args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.quotePath=false",
            "-c",
            "advice.detachedHead=false",
        ]);
        command.env("GIT_TERMINAL_PROMPT", "0").env_remove("GIT_DIR").env_remove("GIT_WORK_TREE");
        if self.env.is_empty() {
            command.env_remove("GIT_INDEX_FILE");
        }
        for (name, value) in &self.env {
            command.env(name, value);
        }
        command
    }

    /// Standard output without the last newline. An error carries what git said.
    pub fn run<I, S>(&self, args: I) -> Result<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args: Vec<_> = args.into_iter().map(|a| a.as_ref().to_os_string()).collect();
        let out =
            self.command().args(&args).stdin(Stdio::null()).output().context("git cannot be started")?;
        if !out.status.success() {
            let said = String::from_utf8_lossy(&out.stderr);
            bail!(
                "git {}: {}",
                args.iter().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" "),
                said.trim()
            );
        }
        let mut text = String::from_utf8_lossy(&out.stdout).to_string();
        while text.ends_with('\n') {
            text.pop();
        }
        Ok(text)
    }

    pub fn root(&self) -> Result<PathBuf> {
        Ok(PathBuf::from(self.run(["rev-parse", "--show-toplevel"])?))
    }

    /// The directory that every working tree of a clone shares.
    pub fn common_dir(&self) -> Result<PathBuf> {
        Ok(PathBuf::from(self.run(["rev-parse", "--path-format=absolute", "--git-common-dir"])?))
    }

    pub fn tree_of(&self, rev: &str) -> Result<String> {
        self.run(["rev-parse", "--verify", "--quiet", &format!("{rev}^{{tree}}")])
            .with_context(|| format!("no such revision: {rev}"))
    }

    /// The working tree as it is now, as a tree: tracked files and new ones that
    /// are not ignored. The index a person uses is not touched.
    pub fn write_working_tree(&self, scratch: &Path) -> Result<String> {
        let index = scratch.join(format!("index.{}", std::process::id()));
        let real = self.run(["rev-parse", "--path-format=absolute", "--git-path", "index"])?;
        // A copy of the real index keeps git from hashing every file again.
        // The copy must look as old as the original: git reads again every file
        // that is as new as its index, and a fresh copy would make all of them look old.
        if let Ok(time) = std::fs::metadata(&real).and_then(|meta| meta.modified()) {
            std::fs::copy(&real, &index)?;
            std::fs::File::options().write(true).open(&index)?.set_modified(time)?;
        }
        let git = self.with_index(&index);
        let tree = git.run(["add", "-A"]).and_then(|_| git.run(["write-tree"]));
        let _ = std::fs::remove_file(&index);
        tree
    }

    /// Path and blob of every file in a tree.
    pub fn files(&self, tree: &str) -> Result<Vec<(String, String)>> {
        let out = self.run(["ls-tree", "-r", "-z", tree])?;
        Ok(out
            .split('\0')
            .filter_map(|entry| {
                let (meta, path) = entry.split_once('\t')?;
                Some((path.to_string(), meta.split(' ').nth(2)?.to_string()))
            })
            .collect())
    }

    pub fn blob(&self, id: &str) -> Result<Vec<u8>> {
        let out = self.command().args(["cat-file", "blob", id]).output()?;
        if !out.status.success() {
            bail!("no such content: {id}");
        }
        Ok(out.stdout)
    }

    /// The content at a path of a tree, if there is such a file.
    pub fn file(&self, tree: &str, path: &str) -> Option<Vec<u8>> {
        let out = self
            .command()
            .args(["cat-file", "blob", &format!("{tree}:{path}")])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status.success().then_some(out.stdout)
    }

    /// Whether a tree has anything at this path, a file or a directory.
    pub fn has(&self, tree: &str, path: &str) -> bool {
        self.command()
            .args(["cat-file", "-e", &format!("{tree}:{path}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// Paths that differ between two trees, each with `A`, `M` or `D`. A rename is a `D` and an `A`.
    pub fn changed(&self, from: &str, to: &str) -> Result<Vec<(char, String)>> {
        let out = self.run(["diff-tree", "-r", "-z", "--no-renames", "--name-status", from, to])?;
        let mut parts = out.split('\0');
        let mut all = Vec::new();
        while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
            all.push((status.chars().next().unwrap_or('M'), path.to_string()));
        }
        Ok(all)
    }

    /// Lines added and removed between two trees.
    pub fn lines_changed(&self, from: &str, to: &str) -> Result<u32> {
        let out = self.run(["diff-tree", "-r", "--no-renames", "--numstat", from, to])?;
        Ok(out
            .lines()
            .map(|line| line.split('\t').take(2).map(|n| n.parse::<u32>().unwrap_or(1)).sum::<u32>())
            .sum())
    }

    /// A commit of a tree. It names no person: the claim and the verdict say who.
    pub fn commit_tree(&self, tree: &str, parents: &[&str], message: &str) -> Result<String> {
        let mut command = self.command();
        command.args(["commit-tree", tree]);
        for parent in parents {
            command.args(["-p", parent]);
        }
        for name in ["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"] {
            command.env(name, "Temsel");
        }
        for name in ["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"] {
            command.env(name, "temsel@localhost");
        }
        let out = command.args(["-m", message]).output()?;
        if !out.status.success() {
            bail!("git commit-tree: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}
