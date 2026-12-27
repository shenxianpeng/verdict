//! What a check depended on, and whether that is still so.

use crate::snapshot::Manifest;
use crate::store::Store;
use anyhow::Result;
use std::collections::BTreeSet;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Where a check sees the repository.
pub const WORK: &str = "/work";

pub fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex()[..32].to_string()
}

/// How much of a path was used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// What kind of thing stands there, and nothing of a file's content.
    Exists = b'e' as isize,
    /// What stands there: a file's content, or that it is a directory.
    Look = b'r' as isize,
    /// The names in a directory.
    List = b'l' as isize,
    /// Everything below a directory of the repository.
    Tree = b't' as isize,
}

/// Sorted lines, each the letter of a `Use` and a path.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Paths(pub BTreeSet<String>);

impl Paths {
    pub fn add(&mut self, path: &str, how: Use) {
        self.0.insert(format!("{}{path}", how as u8 as char));
    }

    /// Whether a size or a time is all that was asked of a file is not known,
    /// and they follow the content. So count the content, unless the check says
    /// that it needs them only to see what changed.
    pub fn simplify(&mut self, trust_stat: bool) {
        let asked: Vec<String> = self.0.iter().filter(|line| line.starts_with('e')).cloned().collect();
        for line in asked {
            let read = format!("r{}", &line[1..]);
            if !trust_stat {
                self.0.remove(&line);
                self.0.insert(read);
            } else if self.0.contains(&read) {
                self.0.remove(&line);
            }
        }
    }

    pub fn text(&self) -> String {
        self.0.iter().flat_map(|line| [line.as_str(), "\0"]).collect()
    }

    pub fn parse(text: &str) -> Self {
        Paths(text.split_terminator('\0').map(Into::into).collect())
    }
}

/// One short hash for each path, in order.
pub fn states(paths: &Paths, manifest: &Manifest, store: &Store) -> Result<Vec<String>> {
    paths
        .0
        .iter()
        .map(|line| {
            let how = match line.as_bytes()[0] {
                b'l' => Use::List,
                b't' => Use::Tree,
                b'e' => Use::Exists,
                _ => Use::Look,
            };
            let path = &line[1..];
            let state = match inside(path) {
                Some(path) => manifest.state(path, how),
                None => host_state(path, how, store)?,
            };
            Ok(hash(state.as_bytes())[..16].to_string())
        })
        .collect()
}

pub fn fingerprint(states: &[String]) -> String {
    hash(states.concat().as_bytes())
}

/// Whether a file outside the repository changed since a run began. What the run
/// read is then not known.
pub fn host_changed_since(paths: &Paths, start: SystemTime) -> bool {
    let start = start.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i128);
    paths
        .0
        .iter()
        .map(|line| &line[1..])
        .filter(|path| inside(path).is_none())
        .any(|path| std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && ctime(&meta) >= start))
}

fn ctime(meta: &Metadata) -> i128 {
    meta.ctime() as i128 * 1_000_000_000 + meta.ctime_nsec() as i128
}

/// The part of a path below the repository.
pub fn inside(path: &str) -> Option<&str> {
    let rest = path.strip_prefix(WORK)?;
    if rest.is_empty() { Some(rest) } else { rest.strip_prefix('/') }
}

/// The hash of a file outside the repository.
pub fn content(path: &Path, store: &Store) -> Result<String> {
    host_hash(&path.display().to_string(), &std::fs::metadata(path)?, store)
}

fn host_state(path: &str, how: Use, store: &Store) -> Result<String> {
    // A link that is made to lead elsewhere is a change, even between directories.
    let link = std::fs::read_link(path).map(|to| format!("{}>", to.display())).unwrap_or_default();
    let Ok(meta) = std::fs::metadata(path) else { return Ok(link + "absent") };
    if meta.is_dir() {
        if how != Use::List {
            return Ok(link + "dir");
        }
        let Ok(dir) = std::fs::read_dir(path) else { return Ok(link + "unreadable") };
        let mut names: Vec<_> = dir.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        return Ok(link + "list " + &hash(names.join("\0").as_bytes()));
    }
    if !meta.is_file() {
        return Ok(link + "other");
    }
    if how == Use::Exists {
        return Ok(format!("{link}{:o}", meta.mode() & 0o111));
    }
    Ok(format!("{link}{:o} {}", meta.mode() & 0o111, host_hash(path, &meta, store)?))
}

fn host_hash(path: &str, meta: &Metadata, store: &Store) -> Result<String> {
    let look = format!("{} {} {} {} {}.{}", meta.dev(), meta.ino(), meta.size(), ctime(meta), meta.mtime(), meta.mtime_nsec());
    if let Some(known) = store.host_hash(path, &look)? {
        return Ok(known);
    }
    let mut hasher = blake3::Hasher::new();
    let read = std::fs::File::open(path).and_then(|mut file| std::io::copy(&mut file, &mut hasher));
    if read.is_err() {
        return Ok("unreadable".into());
    }
    let content = hasher.finalize().to_hex()[..32].to_string();
    // A file changed just now may change again without its times showing it.
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos() as i128;
    if now - ctime(meta) > 2_000_000_000 {
        store.keep_host_hash(path, &look, &content)?;
    }
    Ok(content)
}
