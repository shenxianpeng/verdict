//! The working directory as it would be with some files as another tree has
//! them: "what would the tests say without my change?", asked without
//! touching a file of the working directory, and with everything that is not
//! part of the tree still in place: installed packages, what a build left.
//!
//! On Linux the other files are laid over the directory for one command only,
//! which costs milliseconds whatever the size of the directory. Elsewhere, and
//! where Linux refuses, the directory is copied (cloned where the file system
//! can) and the files are written into the copy.
//!
//! The copy is made outside the repository. Many tools look for their file in
//! the directories above: `npm` for `package.json`, `cargo` for `Cargo.toml`,
//! `pytest` for its settings. In a copy below the working directory, where the
//! copy has no such file because the change brought it, they find the one of
//! the change, and the changed tests answer as "the tests without the change".

use crate::fork;
use crate::git::Git;
use crate::store::Store;
use crate::watch::Over;
use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};

pub struct View {
    /// Where a command is to be run.
    pub dir: PathBuf,
    /// What is laid over `dir` for it, if anything.
    pub over: Option<Over>,
    /// `overlay`, `clone`, `reflink` or `copy`.
    pub method: &'static str,
    scratch: PathBuf,
}

static NEXT: AtomicU32 = AtomicU32::new(0);

impl View {
    /// `root` as it is, but with `restore` as `tree` has them and without `remove`.
    pub fn make(
        store: &Store,
        root: &Path,
        tree: &str,
        restore: &[String],
        remove: &[String],
    ) -> Result<View> {
        let wish = std::env::var("TEMSEL_VIEW").unwrap_or_default();
        if wish.is_empty() || wish == "overlay" {
            // What is laid over the directory may lie in the repository: the command runs in the directory itself.
            let scratch = store.tmp().join(format!(
                "view-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&scratch);
            fs::create_dir_all(&scratch)?;
            match overlay(store, root, tree, restore, remove, &scratch) {
                Ok(over) => {
                    return Ok(View {
                        dir: root.to_path_buf(),
                        over: Some(over),
                        method: "overlay",
                        scratch,
                    });
                }
                Err(error) if wish == "overlay" => {
                    clear(&scratch);
                    return Err(error.context("TEMSEL_VIEW=overlay"));
                }
                Err(_) => clear(&scratch),
            }
        }
        let scratch = outside(root, remove)?;
        let made = copy(store, root, tree, restore, remove, &scratch);
        match made {
            Ok(method) => Ok(View { dir: scratch.join("copy"), over: None, method, scratch }),
            Err(error) => {
                clear(&scratch);
                Err(error)
            }
        }
    }
}

/// A new directory for a copy of `root`, which will be without `remove`, where
/// no tool that looks in the directories above finds a file of the change: not
/// in the repository, and with no file above it that has the name of one that
/// is taken away. Where there is no such place, that is said. An answer about
/// tests that were not the base's would be worse than none.
fn outside(root: &Path, remove: &[String]) -> Result<PathBuf> {
    let place = std::env::temp_dir();
    let place = place
        .canonicalize()
        .with_context(|| format!("no directory for temporary files at {}", place.display()))?;
    let root = root.canonicalize()?;
    if place.starts_with(&root) {
        bail!(
            "the directory for temporary files, {}, is inside this repository, and a copy of the \
             repository made there cannot stand for it without the change: a tool that looks in \
             the directories above would find the changed files. Set TMPDIR to a directory outside {}",
            place.display(),
            root.display()
        );
    }
    // The directories that are above the working directory too are above it whatever is run.
    let names: BTreeSet<&str> = remove.iter().filter_map(|path| path.rsplit('/').next()).collect();
    for above in place.ancestors().filter(|above| !root.starts_with(above)) {
        for name in &names {
            let other = above.join(name);
            if fs::metadata(&other).is_ok_and(|meta| !meta.is_dir()) {
                bail!(
                    "the change adds a file named {name}, and {} is above where the copy of this \
                     repository without the change would be: a tool that looks for {name} in the \
                     directories above would find that one, and what it ran would not be the tests \
                     without the change. Set TMPDIR to another directory, or take that file away",
                    other.display()
                );
            }
        }
    }
    for _ in 0..64 {
        let dir = place.join(format!(
            "temsel-view-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match private_dir(&dir) {
            Ok(()) => return Ok(dir),
            // Left by a run that was killed, or not ours: another name.
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(anyhow::Error::new(error).context(format!("no directory at {}", dir.display())));
            }
        }
    }
    bail!("no free name for a directory in {}", place.display())
}

/// Makes a directory that only its owner can open: where temporary files go,
/// others can look, and the copy holds every file of the working directory.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

impl Drop for View {
    fn drop(&mut self) {
        clear(&self.scratch);
    }
}

/// Removes a scratch directory, also the part that an overlay closed to everyone.
fn clear(scratch: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for closed in [scratch.join("work"), scratch.join("work/work")] {
            let _ = fs::set_permissions(closed, fs::Permissions::from_mode(0o700));
        }
    }
    let _ = fs::remove_dir_all(scratch);
}

/// Writes files of a tree under `to`, whatever is there now.
fn write_files(store: &Store, tree: &str, paths: &[String], to: &Path) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let index = store.tmp().join(format!(
        "view-index-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let git = store.git.with_index(&index);
    let done = (|| -> Result<()> {
        git.run(["read-tree", tree])?;
        let mut prefix = std::ffi::OsString::from("--prefix=");
        prefix.push(to);
        prefix.push("/");
        let mut command = git.command();
        command.args(["checkout-index", "-f", "-z", "--stdin"]).arg(prefix);
        command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut child = command.spawn().context("git cannot be started")?;
        let mut stdin = child.stdin.take().unwrap();
        let input: Vec<u8> = paths.iter().flat_map(|path| path.bytes().chain([0])).collect();
        let writer = std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
        let out = child.wait_with_output()?;
        let _ = writer.join();
        if !out.status.success() {
            bail!("git checkout-index: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    })();
    let _ = fs::remove_file(&index);
    done
}

/// What to take away so that none of `remove` is left: each path itself, or
/// the topmost directory above it that `tree` does not have. A directory that
/// came with the change goes whole, with what a build left in it.
fn to_remove(git: &Git, tree: &str, remove: &[String]) -> Result<BTreeSet<String>> {
    if remove.is_empty() {
        return Ok(BTreeSet::new());
    }
    let listed = git.run(["ls-tree", "-r", "-d", "-z", "--name-only", tree])?;
    let dirs: BTreeSet<&str> = listed.split('\0').filter(|dir| !dir.is_empty()).collect();
    let mut all = BTreeSet::new();
    for path in remove {
        let mut top = path.as_str();
        let mut at = path.as_str();
        while let Some((parent, _)) = at.rsplit_once('/') {
            if dirs.contains(parent) {
                break;
            }
            top = parent;
            at = parent;
        }
        all.insert(top.to_string());
    }
    Ok(all)
}

#[cfg(target_os = "linux")]
fn overlay(
    store: &Store,
    root: &Path,
    tree: &str,
    restore: &[String],
    remove: &[String],
    scratch: &Path,
) -> Result<Over> {
    use std::os::unix::ffi::OsStrExt;
    let over = Over { upper: scratch.join("upper"), work: scratch.join("work") };
    fs::create_dir_all(&over.upper)?;
    fs::create_dir_all(&over.work)?;
    write_files(store, tree, restore, &over.upper)?;
    for path in to_remove(&store.git, tree, remove)? {
        let at = over.upper.join(&path);
        if let Some(parent) = at.parent() {
            // Where the tree has a file and the directory has a directory, the file already hides it.
            if fs::create_dir_all(parent).is_err() {
                continue;
            }
        }
        // A character device 0:0 in the upper layer says: there is nothing here.
        let name = std::ffi::CString::new(at.as_os_str().as_bytes())?;
        if unsafe { libc::mknod(name.as_ptr(), libc::S_IFCHR, 0) } != 0 {
            bail!("no mark for a removed file: {}", std::io::Error::last_os_error());
        }
    }
    // Tried once with a command that does nothing: a refusal must not look like a failing test.
    let tried = crate::run::run_over(
        root,
        Some(&over),
        "true",
        std::time::Duration::from_secs(20),
        &crate::config::Env { network: true, watch_files: false, ..Default::default() },
        false,
    )?;
    if tried.exit != Some(0) {
        bail!("nothing can be laid over a directory here");
    }
    Ok(over)
}

#[cfg(not(target_os = "linux"))]
fn overlay(
    _store: &Store,
    _root: &Path,
    _tree: &str,
    _restore: &[String],
    _remove: &[String],
    _scratch: &Path,
) -> Result<Over> {
    bail!("no overlays on this system")
}

fn copy(
    store: &Store,
    root: &Path,
    tree: &str,
    restore: &[String],
    remove: &[String],
    scratch: &Path,
) -> Result<&'static str> {
    let to = scratch.join("copy");
    let method = fork::copy_tree(root, &to, Some(".git"))?;
    // The repository comes along, for tests that ask git; Temsel's own part of it does not.
    let git = root.join(".git");
    if git.is_dir() {
        fork::copy_tree(&git, &to.join(".git"), Some("temsel"))?;
    } else if git.is_file() {
        fs::copy(&git, to.join(".git"))?;
    }
    for path in to_remove(&store.git, tree, remove)? {
        let at = to.join(&path);
        match fs::symlink_metadata(&at) {
            Ok(meta) if meta.is_dir() => fs::remove_dir_all(&at)?,
            Ok(_) => fs::remove_file(&at)?,
            Err(_) => {}
        }
    }
    write_files(store, tree, restore, &to)?;
    Ok(method)
}
