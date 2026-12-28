//! What is checked: a git tree, read as a list of paths and contents.

use crate::inputs::{self, Use};
use anyhow::{Context, Result, anyhow, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    File,
    Executable,
    Link,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub mode: Mode,
    pub blob: String,
}

#[derive(Debug, Default)]
pub struct Manifest {
    pub tree: String,
    pub files: BTreeMap<String, Entry>,
    /// Each directory with the names in it. The root is "".
    pub dirs: BTreeMap<String, Vec<String>>,
    /// Where links lead.
    links: BTreeMap<String, String>,
}

pub struct Repo {
    pub root: PathBuf,
    /// Shared by every worktree of a clone, so that results are too.
    pub state: PathBuf,
    /// Not shown to a check, which must read its own copy.
    pub hide: Vec<PathBuf>,
}

impl Repo {
    pub fn find(from: &Path) -> Result<Self> {
        let ask = |what: &[&str]| -> Result<PathBuf> {
            let out = output(Command::new("git").arg("-C").arg(from).arg("rev-parse").args(what))?;
            Ok(PathBuf::from(out.trim_end()))
        };
        let root = ask(&["--show-toplevel"])?;
        let common = ask(&["--path-format=absolute", "--git-common-dir"])?;
        let mut hide = vec![root.clone(), common.clone()];
        if common.ends_with(".git") {
            hide.push(common.parent().unwrap().to_path_buf());
        }
        let state = common.join("verdict");
        std::fs::create_dir_all(&state)?;
        Ok(Repo { root, state, hide })
    }

    pub fn git(&self) -> Command {
        let mut git = Command::new("git");
        git.arg("-C").arg(&self.root);
        git
    }

    /// The working tree as it is now: tracked files, and new ones that are not ignored.
    pub fn working_tree(&self) -> Result<Manifest> {
        self.manifest(&self.write_tree()?)
    }

    fn write_tree(&self) -> Result<String> {
        let index = self.state.join(format!("index.{}", std::process::id()));
        let real = output(self.git().args(["rev-parse", "--path-format=absolute", "--git-path", "index"]))?;
        // The copy keeps git from hashing every file again. It must look as old as
        // the original: a file as new as the index is one that git does not trust.
        let real = real.trim_end();
        if let Ok(time) = std::fs::metadata(real).and_then(|meta| meta.modified()) {
            std::fs::copy(real, &index)?;
            std::fs::File::options().write(true).open(&index)?.set_modified(time)?;
        }
        let tree = output(self.git().env("GIT_INDEX_FILE", &index).args(["add", "-A"]))
            .and_then(|_| output(self.git().env("GIT_INDEX_FILE", &index).arg("write-tree")));
        let _ = std::fs::remove_file(&index);
        Ok(tree?.trim_end().to_string())
    }

    pub fn branch(&self) -> Option<String> {
        output(self.git().args(["symbolic-ref", "--short", "-q", "HEAD"])).ok().map(|name| name.trim_end().into())
    }

    pub fn commit_id(&self, revision: &str) -> Result<String> {
        let id = output(self.git().args(["rev-parse", "--verify", "--quiet", "--end-of-options"]).arg(format!("{revision}^{{commit}}")))
            .map_err(|_| anyhow!("no commit {revision:?}"))?;
        Ok(id.trim_end().to_string())
    }

    /// The working tree as a commit, which is `HEAD` itself when nothing changed.
    pub fn commit_working_tree(&self) -> Result<String> {
        let (tree, head) = (self.write_tree()?, self.commit_id("HEAD")?);
        if self.revision(&head)?.tree == tree {
            return Ok(head);
        }
        self.commit(&tree, &[&head], "Changes that were not committed")
    }

    fn commit(&self, tree: &str, parents: &[&str], message: &str) -> Result<String> {
        let mut git = self.git();
        for who in ["AUTHOR", "COMMITTER"] {
            git.env(format!("GIT_{who}_NAME"), "verdict").env(format!("GIT_{who}_EMAIL"), "verdict@localhost");
        }
        git.args(["commit-tree", tree, "-m", message]);
        for parent in parents {
            git.args(["-p", parent]);
        }
        Ok(output(&mut git)?.trim_end().to_string())
    }

    /// A commit of `onto` with `change` merged, or the files that conflict.
    pub fn merge(&self, onto: &str, change: &str, message: &str) -> Result<Result<String, Vec<String>>> {
        let mut git = self.git();
        git.args(["merge-tree", "--write-tree", "-z", "--name-only", "--no-messages", onto, change]);
        let out = git.stdin(Stdio::null()).output()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut parts = text.split_terminator('\0');
        match out.status.code() {
            Some(0) => {
                let tree = parts.next().context("git merge-tree")?;
                self.commit(tree, &[onto, change], message).map(Ok)
            }
            Some(1) => Ok(Err(parts.skip(1).map(Into::into).collect())),
            _ => bail!("git merge-tree: {}", String::from_utf8_lossy(&out.stderr).trim()),
        }
    }

    /// The files that a change touches, seen from where it left `tip`.
    pub fn touched(&self, tip: &str, change: &str) -> Result<Vec<String>> {
        let list = output(self.git().args(["diff", "--name-only", "--no-renames", "-z"]).arg(format!("{tip}...{change}")))?;
        Ok(list.split_terminator('\0').map(Into::into).collect())
    }

    /// The commits since `tip` that wrote lines of this file, with how far their
    /// closest line is from the given one.
    pub fn writers(&self, tip: &str, commit: &str, file: &str, line: usize) -> Result<BTreeMap<String, usize>> {
        let text = output(self.git().args(["blame", "--porcelain", &format!("{tip}..{commit}"), "--", file]))?;
        let mut writers = BTreeMap::new();
        for words in text.lines().map(|line| line.split(' ').collect::<Vec<_>>()) {
            // `<commit> <old line> <new line>`, before each line; those from before `tip` are named too.
            if let [id, _, at, ..] = words[..]
                && id.len() >= 40
                && id.chars().all(|c| c.is_ascii_hexdigit())
                && let Ok(at) = at.parse::<usize>()
            {
                let far = writers.entry(id.to_string()).or_insert(usize::MAX);
                *far = at.abs_diff(line).min(*far);
            }
        }
        let new = output(self.git().args(["rev-list", commit]).arg(format!("^{tip}")))?;
        let new: BTreeSet<&str> = new.lines().collect();
        writers.retain(|id, _| new.contains(id.as_str()));
        Ok(writers)
    }

    pub fn contains(&self, tip: &str, commit: &str) -> Result<bool> {
        Ok(self.git().args(["merge-base", "--is-ancestor", commit, tip]).status()?.success())
    }

    /// Moves a ref, but only from where the caller last saw it.
    pub fn set_ref(&self, name: &str, to: &str, from: Option<&str>) -> Result<()> {
        output(self.git().args(["update-ref", name, to, from.unwrap_or("")])).map(|_| ())
    }

    pub fn revision(&self, revision: &str) -> Result<Manifest> {
        let tree = output(self.git().args(["rev-parse", "--verify", "--end-of-options"]).arg(format!("{revision}^{{tree}}")))?;
        self.manifest(tree.trim_end())
    }

    /// Where `revision` left `base`; none when there is no such branch.
    pub fn fork_point(&self, revision: &str, base: &str) -> Option<String> {
        [format!("origin/{base}"), base.to_string()].iter().find_map(|name| {
            let out = output(self.git().args(["merge-base", revision, name])).ok()?;
            Some(out.trim_end().to_string())
        })
    }

    fn manifest(&self, tree: &str) -> Result<Manifest> {
        let list = output(self.git().args(["ls-tree", "-r", "-z", "--full-tree", tree]))?;
        let mut manifest = Manifest { tree: tree.into(), ..Default::default() };
        manifest.dirs.insert(String::new(), vec![]);
        for line in list.split_terminator('\0') {
            let (meta, path) = line.split_once('\t').ok_or_else(|| anyhow!("git ls-tree: {line:?}"))?;
            let mut meta = meta.split(' ');
            let mode = match meta.next() {
                Some("100644") => Mode::File,
                Some("100755") => Mode::Executable,
                Some("120000") => Mode::Link,
                _ => bail!("{path}: submodules are not supported yet"),
            };
            let blob = meta.nth(1).context("git ls-tree")?.to_string();
            manifest.add(path, Entry { mode, blob });
        }
        let links: Vec<_> = manifest.files.iter().filter(|(_, e)| e.mode == Mode::Link).map(|(p, e)| (p.clone(), e.blob.clone())).collect();
        for (path, blob) in links {
            let target = output(self.git().args(["cat-file", "blob", &blob]))?;
            manifest.links.insert(path, target);
        }
        Ok(manifest)
    }

    pub fn read(&self, manifest: &Manifest, path: &str) -> Result<Option<String>> {
        let Some(entry) = manifest.files.get(path) else { return Ok(None) };
        output(self.git().args(["cat-file", "blob", &entry.blob])).map(Some)
    }
}

impl Manifest {
    fn add(&mut self, path: &str, entry: Entry) {
        let mut child = path;
        self.files.insert(path.into(), entry);
        loop {
            let (dir, name) = child.rsplit_once('/').unwrap_or(("", child));
            let known = self.dirs.contains_key(dir);
            self.dirs.entry(dir.into()).or_default().push(name.into());
            if known {
                break;
            }
            child = dir;
        }
    }

    /// What stands at a path, links followed. Every link on the way is part of
    /// the answer, so that a link that leads elsewhere is a change.
    pub fn state(&self, path: &str, how: Use) -> String {
        let mut way = String::new();
        let mut todo: Vec<String> = path.split('/').rev().map(Into::into).collect();
        let mut at = String::new();
        let mut links = 0;
        while let Some(part) = todo.pop() {
            match part.as_str() {
                "" | "." => continue,
                ".." => {
                    if at.is_empty() {
                        return way + "outside";
                    }
                    at.truncate(at.rfind('/').unwrap_or(0));
                    continue;
                }
                _ => {}
            }
            let next = if at.is_empty() { part } else { format!("{at}/{part}") };
            if let Some(target) = self.links.get(&next) {
                links += 1;
                way += &format!("{next}>{target}\n");
                if links > 40 {
                    return way + "loop";
                }
                let target = match target.strip_prefix('/') {
                    None => target.as_str(),
                    Some(rest) => match rest.strip_prefix("work") {
                        Some(inside) if inside.is_empty() || inside.starts_with('/') => {
                            at.clear();
                            inside
                        }
                        _ => return way + "outside",
                    },
                };
                todo.extend(target.split('/').rev().map(Into::into));
                continue;
            }
            if !self.dirs.contains_key(&next) && !todo.iter().all(|p| p.is_empty()) {
                return way + "absent";
            }
            at = next;
        }
        if let Some(names) = self.dirs.get(&at) {
            return match how {
                Use::Look | Use::Exists => way + "dir",
                Use::List => way + "list " + &inputs::hash(names.join("\0").as_bytes()),
                Use::Tree => way + "tree " + &self.below(&at),
            };
        }
        match self.files.get(&at) {
            Some(entry) if how == Use::Exists => way + &format!("{:?}", entry.mode),
            Some(entry) => way + &format!("{:?} {}", entry.mode, entry.blob),
            None => way + "absent",
        }
    }
}

impl Manifest {
    fn below(&self, dir: &str) -> String {
        let prefix = if dir.is_empty() { String::new() } else { format!("{dir}/") };
        let all = self.files.range(prefix.clone()..).take_while(|(path, _)| path.starts_with(&prefix));
        let text: String = all.map(|(path, entry)| format!("{path}\0{:?} {}\0", entry.mode, entry.blob)).collect();
        inputs::hash(text.as_bytes())
    }
}

/// Runs a command that must succeed; the error is what it said.
pub fn output(command: &mut Command) -> Result<String> {
    let out = command.stdin(Stdio::null()).output().with_context(|| format!("{command:?}"))?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    String::from_utf8(out.stdout).context("a path that is not UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        let mut m = Manifest::default();
        m.dirs.insert(String::new(), vec![]);
        for path in ["src/a.c", "src/deep/b.c", "link", "up"] {
            let mode = if path.starts_with("src") { Mode::File } else { Mode::Link };
            m.add(path, Entry { mode, blob: format!("blob-{path}") });
        }
        m.links.insert("link".into(), "src/deep".into());
        m.links.insert("up".into(), "../etc".into());
        m
    }

    #[test]
    fn follows_links_and_names_them() {
        let m = manifest();
        assert_eq!(m.state("src/a.c", Use::Look), "File blob-src/a.c");
        assert_eq!(m.state("link/b.c", Use::Look), "link>src/deep\nFile blob-src/deep/b.c");
        assert_eq!(m.state("link/../a.c", Use::Look), "link>src/deep\nFile blob-src/a.c");
        assert_eq!(m.state("up/passwd", Use::Look), "up>../etc\noutside");
        assert_eq!(m.state("src/none/x", Use::Look), "absent");
        assert_eq!(m.state("src/a.c/x", Use::Look), "absent");
        assert_eq!(m.state("link/b.c", Use::Exists), "link>src/deep\nFile");
        assert_eq!(m.state("src", Use::Look), "dir");
        assert_eq!(m.state("", Use::Look), "dir");
    }

    #[test]
    fn a_listing_changes_with_a_name() {
        let mut m = manifest();
        let before = m.state("src", Use::List);
        m.add("src/deep/c.c", Entry { mode: Mode::File, blob: "x".into() });
        assert_eq!(m.state("src", Use::List), before);
        m.add("src/z.c", Entry { mode: Mode::File, blob: "x".into() });
        assert_ne!(m.state("src", Use::List), before);
    }
}
