//! The directory a check runs in. It is kept, so that the next run writes only
//! what changed and finds the `outputs` of the last one.

use crate::inputs::Paths;
use crate::snapshot::{Entry, Manifest, Mode, Repo};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, Permissions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub struct Workspace {
    /// The files.
    pub dir: PathBuf,
    notes: PathBuf,
    known: Notes,
    outputs: Vec<String>,
    _lock: File,
}

#[derive(Default, Serialize, Deserialize)]
struct Notes {
    def: String,
    /// A run began and did not say what it read. What it left is not to be used.
    open: bool,
    /// All that was read while the outputs were made.
    seen: String,
    /// What was written, and how the file looked then.
    files: BTreeMap<String, (String, String)>,
}

impl Workspace {
    /// One that no other process uses, for this definition of the check.
    pub fn take(repo: &Repo, check: &str, def: &str, outputs: &[String]) -> Result<Self> {
        let home = repo.state.join("work").join(check);
        fs::create_dir_all(&home)?;
        for number in 0.. {
            let Some(lock) = lock(&home.join(format!("{number}.lock")), false)? else { continue };
            let notes = home.join(format!("{number}.json"));
            let known: Option<Notes> = fs::read(&notes).ok().and_then(|text| serde_json::from_slice(&text).ok());
            let mut workspace =
                Workspace { dir: home.join(number.to_string()), notes, known: known.unwrap_or_default(), outputs: outputs.to_vec(), _lock: lock };
            if workspace.known.def != def || workspace.known.open {
                workspace.empty()?;
                workspace.known.def = def.into();
            }
            return Ok(workspace);
        }
        unreachable!()
    }

    pub fn empty(&mut self) -> Result<()> {
        self.known = Notes { def: std::mem::take(&mut self.known.def), ..Default::default() };
        remove(&self.dir)
    }

    /// Makes the directory hold the manifest, and nothing else but outputs.
    pub fn fill(&mut self, repo: &Repo, manifest: &Manifest) -> Result<()> {
        fs::create_dir_all(&self.dir)?;
        fs::set_permissions(&self.dir, Permissions::from_mode(0o755))?;
        self.clean("", manifest)?;
        let mut write = vec![];
        for (path, entry) in &manifest.files {
            let id = format!("{:?} {}", entry.mode, entry.blob);
            let kept = self.known.files.get(path).is_some_and(|(had, look)| *had == id && looks(&self.dir.join(path)).as_ref() == Some(look));
            if !kept {
                write.push((path, entry, id));
            }
        }
        for dir in manifest.dirs.keys() {
            fs::create_dir_all(self.dir.join(dir))?;
        }
        self.write(repo, &write)?;
        for (path, _, id) in write {
            let look = looks(&self.dir.join(path)).context("a file went away")?;
            self.known.files.insert(path.clone(), (id, look));
        }
        self.known.files.retain(|path, _| manifest.files.contains_key(path));
        self.known.open = true;
        self.save()
    }

    /// After a run: what it read, with all that its outputs came from.
    pub fn done(&mut self, paths: &Paths) -> Result<Paths> {
        let mut all = paths.clone();
        if !self.outputs.is_empty() {
            all.0.extend(Paths::parse(&self.known.seen).0);
            self.known.seen = all.text();
        }
        self.known.open = false;
        self.save()?;
        Ok(all)
    }

    fn save(&self) -> Result<()> {
        let new = self.notes.with_extension("new");
        fs::write(&new, serde_json::to_vec(&self.known)?)?;
        Ok(fs::rename(new, &self.notes)?)
    }

    /// Removes what the manifest does not have, or has as something else.
    fn clean(&self, dir: &str, manifest: &Manifest) -> Result<()> {
        for entry in fs::read_dir(self.dir.join(dir))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                remove(&entry.path())?;
                continue;
            };
            let path = if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") };
            if self.outputs.contains(&path) {
                continue;
            }
            let leads_to_output = self.outputs.iter().any(|out| out.strip_prefix(&path).is_some_and(|rest| rest.starts_with('/')));
            let fits = if kind.is_dir() { manifest.dirs.contains_key(&path) || leads_to_output } else { manifest.files.contains_key(&path) };
            if !fits {
                remove(&entry.path())?;
            } else if kind.is_dir() {
                self.clean(&path, manifest)?;
            }
        }
        Ok(())
    }

    fn write(&self, repo: &Repo, list: &[(&String, &Entry, String)]) -> Result<()> {
        if list.is_empty() {
            return Ok(());
        }
        let mut git = repo.git().args(["cat-file", "--batch"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let mut ask = git.stdin.take().unwrap();
        let blobs: String = list.iter().map(|(_, entry, _)| format!("{}\n", entry.blob)).collect();
        let asking = std::thread::spawn(move || ask.write_all(blobs.as_bytes()));
        let mut answers = BufReader::new(git.stdout.take().unwrap());
        for (path, entry, _) in list {
            let mut head = String::new();
            answers.read_line(&mut head)?;
            let size: u64 = head.split_whitespace().nth(2).and_then(|n| n.parse().ok()).with_context(|| format!("git cat-file: {path}: {head}"))?;
            let to = self.dir.join(path);
            remove(&to)?;
            let mut content = (&mut answers).take(size);
            if entry.mode == Mode::Link {
                let mut target = String::new();
                content.read_to_string(&mut target)?;
                symlink(target, &to)?;
            } else {
                let mut file = File::create(&to)?;
                std::io::copy(&mut content, &mut file)?;
                let mode = if entry.mode == Mode::Executable { 0o755 } else { 0o644 };
                file.set_permissions(Permissions::from_mode(mode))?;
            }
            answers.read_exact(&mut [0])?;
        }
        asking.join().unwrap()?;
        if !git.wait()?.success() {
            bail!("git cat-file failed");
        }
        Ok(())
    }
}

fn looks(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    Some(format!("{:o} {} {} {}.{} {}.{}", meta.mode(), meta.ino(), meta.size(), meta.mtime(), meta.mtime_nsec(), meta.ctime(), meta.ctime_nsec()))
}

/// Also what is not there, and directories that were made read-only.
fn remove(path: &Path) -> Result<()> {
    let Ok(meta) = fs::symlink_metadata(path) else { return Ok(()) };
    if !meta.is_dir() {
        return fs::remove_file(path).with_context(|| path.display().to_string());
    }
    if fs::remove_dir_all(path).is_ok() {
        return Ok(());
    }
    fn unlock(dir: &Path) -> std::io::Result<()> {
        fs::set_permissions(dir, Permissions::from_mode(0o700))?;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                unlock(&entry.path())?;
            }
        }
        Ok(())
    }
    unlock(path).and_then(|()| fs::remove_dir_all(path)).with_context(|| path.display().to_string())
}

/// Held until the file is dropped. None when it is taken and `wait` is false.
pub fn lock(path: &Path, wait: bool) -> Result<Option<File>> {
    let file = File::options().create(true).truncate(false).write(true).open(path)?;
    if wait {
        file.lock()?;
        return Ok(Some(file));
    }
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(error)) => Err(error.into()),
    }
}
