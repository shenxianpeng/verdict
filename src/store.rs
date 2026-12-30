//! Where objects are kept: in the repository, beside git's own, shared by
//! every working tree and every fork of a clone.

use crate::git::Git;
use crate::object::{self, Body, Object};
use anyhow::{Context, Result, anyhow, bail};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub struct Store {
    pub dir: PathBuf,
    /// The repository itself, to ask git about trees.
    pub git: Git,
}

impl Store {
    /// The store of the repository that `from` is in.
    pub fn open(from: &Path) -> Result<Self> {
        let common = match Git::at(from).common_dir() {
            Ok(common) => common,
            // A fork whose files a restart took away is still inside its store.
            Err(error) => crate::sys::real(from)
                .ok()
                .and_then(|from| {
                    from.ancestors()
                        .find(|dir| dir.ends_with("temsel/forks"))
                        .and_then(|forks| Some(forks.parent()?.parent()?.to_path_buf()))
                })
                .filter(|common| common.join("temsel/objects").is_dir())
                .ok_or(error)
                .context("temsel works in a git repository")?,
        };
        let dir = common.join("temsel");
        if !dir.join("objects").is_dir() {
            bail!("no temsel here yet: run `temsel init`");
        }
        Ok(Store { dir, git: Git::at(&repo_dir(&common)) })
    }

    pub fn init(from: &Path) -> Result<Self> {
        let common =
            Git::at(from).common_dir().context("temsel works in a git repository: run `git init` first")?;
        let dir = common.join("temsel");
        for part in ["objects", "logs", "index", "refs", "warm", "forks", "tmp"] {
            fs::create_dir_all(dir.join(part))?;
        }
        Ok(Store { dir, git: Git::at(&repo_dir(&common)) })
    }

    pub fn tmp(&self) -> PathBuf {
        self.dir.join("tmp")
    }

    fn object_path(&self, id: &str) -> PathBuf {
        self.dir.join("objects").join(&id[..2]).join(&id[2..])
    }

    pub fn put(&self, object: &Object) -> Result<String> {
        let bytes = object.bytes();
        let id = object::hash(&bytes);
        let path = self.object_path(&id);
        if !path.exists() {
            fs::create_dir_all(path.parent().unwrap())?;
            write_whole(&path, &bytes)?;
        }
        Ok(id)
    }

    /// By a whole id, or by its start when only one object starts so.
    pub fn resolve(&self, id: &str) -> Result<String> {
        let id = id.trim();
        if id.len() == 64 && self.object_path(id).exists() {
            return Ok(id.to_string());
        }
        if id.len() < 4 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("not an object id: {id:?}");
        }
        let mut found = Vec::new();
        if let Ok(entries) = fs::read_dir(self.dir.join("objects").join(&id[..2])) {
            for entry in entries {
                let name = entry?.file_name().to_string_lossy().to_string();
                if name.starts_with(&id[2..]) {
                    found.push(format!("{}{name}", &id[..2]));
                }
            }
        }
        match found.len() {
            0 => bail!("no object {id}"),
            1 => Ok(found.remove(0)),
            n => bail!("{n} objects start with {id}"),
        }
    }

    pub fn get(&self, id: &str) -> Result<Object> {
        let id = self.resolve(id)?;
        let bytes = fs::read(self.object_path(&id))?;
        if object::hash(&bytes) != id {
            bail!("object {id} is damaged: its content no longer has that hash");
        }
        Object::parse(&bytes)
    }

    /// The bytes of an object as they are kept, to hand to another store.
    pub fn raw(&self, id: &str) -> Result<Vec<u8>> {
        Ok(fs::read(self.object_path(&self.resolve(id)?))?)
    }

    pub fn snapshot(&self, id: &str) -> Result<object::Snapshot> {
        match self.get(id)?.body {
            Body::Snapshot(snapshot) => Ok(snapshot),
            other => Err(anyhow!("{} is a {}, not a snapshot", object::short(id), other.kind())),
        }
    }

    /// The whole output of a run, by its hash.
    pub fn put_log(&self, bytes: &[u8]) -> Result<String> {
        let id = object::hash(bytes);
        let path = self.dir.join("logs").join(&id);
        if !path.exists() {
            write_whole(&path, bytes)?;
        }
        Ok(id)
    }

    pub fn log(&self, id: &str) -> Result<Vec<u8>> {
        Ok(fs::read(self.dir.join("logs").join(id))?)
    }

    /// Ids filed under a name, oldest first: the evidence for a key, the verdicts on a claim.
    pub fn listed(&self, index: &str, name: &str) -> Vec<String> {
        let text = fs::read_to_string(self.dir.join("index").join(index).join(name)).unwrap_or_default();
        text.lines().map(str::to_string).collect()
    }

    pub fn file_under(&self, index: &str, name: &str, id: &str) -> Result<()> {
        if self.listed(index, name).iter().any(|known| known == id) {
            return Ok(());
        }
        let path = self.dir.join("index").join(index).join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        let mut file = fs::OpenOptions::new().create(true).append(true).open(path)?;
        Ok(file.write_all(format!("{id}\n").as_bytes())?)
    }

    pub fn read_ref(&self, name: &str) -> Option<String> {
        let text = fs::read_to_string(self.dir.join("refs").join(name)).ok()?;
        Some(text.trim().to_string()).filter(|t| !t.is_empty())
    }

    /// Moves a pointer, and notes the move. With `expect`, only if it still
    /// points where the caller saw it: two merges cannot both win.
    pub fn move_ref(&self, name: &str, expect: Option<&str>, to: &str, why: &str) -> Result<()> {
        let path = self.dir.join("refs").join(name);
        let lock = self.dir.join("refs").join(format!("{name}.lock"));
        let mut tries = 0;
        let _held = loop {
            match fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
                Ok(file) => break file,
                Err(_) if tries < 200 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => {
                    bail!("{name} is locked ({error}); if no temsel is running, delete {}", lock.display())
                }
            }
        };
        let result = (|| {
            let now = self.read_ref(name);
            if let Some(expect) = expect {
                if now.as_deref() != Some(expect) {
                    bail!("{name} moved meanwhile");
                }
            }
            write_whole(&path, format!("{to}\n").as_bytes())?;
            let mut log = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.dir.join("refs").join(format!("{name}.log")))?;
            // A pointer's value may be two words; in the log they are joined, so that a line still has four parts.
            let line = format!(
                "{} {} {} {}\n",
                object::now(),
                now.as_deref().unwrap_or("-").replace(' ', "+"),
                to.replace(' ', "+"),
                why.replace('\n', " ")
            );
            Ok(log.write_all(line.as_bytes())?)
        })();
        let _ = fs::remove_file(&lock);
        result
    }

    /// Every move of a pointer, oldest first: time, from, to, why.
    pub fn ref_log(&self, name: &str) -> Vec<(u64, String, String, String)> {
        let text = fs::read_to_string(self.dir.join("refs").join(format!("{name}.log"))).unwrap_or_default();
        text.lines()
            .filter_map(|line| {
                let mut parts = line.splitn(4, ' ');
                Some((
                    parts.next()?.parse().ok()?,
                    parts.next()?.to_string(),
                    parts.next()?.to_string(),
                    parts.next().unwrap_or("").to_string(),
                ))
            })
            .collect()
    }
}

/// The directory to run git in for a repository whose shared directory is `common`.
fn repo_dir(common: &Path) -> PathBuf {
    if common.file_name().is_some_and(|name| name == ".git") {
        common.parent().unwrap().to_path_buf()
    } else {
        common.to_path_buf()
    }
}

/// Written beside and renamed, so that a reader never sees half of it.
pub fn write_whole(path: &Path, bytes: &[u8]) -> Result<()> {
    let beside = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&beside, bytes)?;
    Ok(fs::rename(&beside, path)?)
}
