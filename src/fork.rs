//! Forks: a whole environment, copied on write from a known-good one.
//!
//! A warm directory holds the files of a tree and whatever building and testing
//! left beside them. It is never written to again. A fork is a copy of it that
//! costs almost nothing: a clone on APFS, shared blocks on Btrfs and XFS, an
//! overlay for root on Linux, and a plain copy where none of that is possible.

use crate::git::Git;
use crate::object;
use crate::snapshot::Baseline;
use crate::store::Store;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Fork {
    pub name: String,
    pub path: PathBuf,
    /// The snapshot it was forked from, with its tree and commit.
    pub base: String,
    pub base_tree: String,
    pub base_commit: String,
    #[serde(default)]
    pub intent: Option<String>,
    /// The name of the key that claims are signed with.
    pub author: String,
    /// `clone`, `reflink`, `overlay` or `copy`.
    pub method: String,
    pub ms: u64,
    pub at: u64,
}

fn warm_dir(store: &Store, tree: &str) -> PathBuf {
    store.dir.join("warm").join(tree)
}

/// The warm directory of a tree. Without one, the files are written out from git.
pub fn warm(store: &Store, tree: &str) -> Result<PathBuf> {
    let dir = warm_dir(store, tree);
    if dir.is_dir() {
        return Ok(dir);
    }
    let making = checkout(store, tree)?;
    adopt(store, &making, tree);
    Ok(dir)
}

pub fn has_warm(store: &Store, tree: &str) -> bool {
    warm_dir(store, tree).is_dir()
}

/// The files of a tree, written out to a new directory that nobody else knows of yet.
pub fn checkout(store: &Store, tree: &str) -> Result<PathBuf> {
    let making = store.tmp().join(format!("warm-{}-{}", object::short(tree), std::process::id()));
    let _ = fs::remove_dir_all(&making);
    fs::create_dir_all(&making)?;
    let index = store.tmp().join(format!("warm-index-{}", std::process::id()));
    let git = store.git.with_index(&index);
    git.run(["read-tree", tree])?;
    let mut argument = std::ffi::OsString::from("--prefix=");
    argument.push(&making);
    argument.push("/");
    let done = git.run([std::ffi::OsStr::new("checkout-index"), std::ffi::OsStr::new("-a"), &argument]);
    let _ = fs::remove_file(&index);
    done?;
    Ok(making)
}

/// Makes a directory the warm directory of a tree, unless there is one.
pub fn adopt(store: &Store, making: &Path, tree: &str) {
    // Another process may have made it meanwhile; then that one is as good.
    if fs::rename(making, warm_dir(store, tree)).is_err() {
        let _ = fs::remove_dir_all(making);
    }
}

/// Makes a fork's directory the warm directory of a tree: what was built there
/// is where the next forks start.
pub fn promote(store: &Store, fork: &Fork, tree: &str) -> Result<()> {
    let dir = warm_dir(store, tree);
    if dir.is_dir() {
        return Ok(());
    }
    let making = store.tmp().join(format!("promote-{}-{}", object::short(tree), std::process::id()));
    let _ = fs::remove_dir_all(&making);
    copy_tree(&fork.path, &making, Some(".git"))?;
    if fs::rename(&making, &dir).is_err() {
        let _ = fs::remove_dir_all(&making);
    }
    Ok(())
}

pub fn list(store: &Store) -> Vec<Fork> {
    let mut all: Vec<Fork> = fs::read_dir(store.dir.join("forks"))
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
                .filter_map(|e| serde_json::from_slice(&fs::read(e.path()).ok()?).ok())
                .collect()
        })
        .unwrap_or_default();
    all.sort_by(|a, b| (a.at, &a.name).cmp(&(b.at, &b.name)));
    for fork in &all {
        let _ = mount_again(store, fork);
    }
    all
}

/// The fork that a directory is in.
pub fn here(store: &Store, dir: &Path) -> Result<Fork> {
    // Listing them mounts again what a restart took away, so that comes first.
    let all = list(store);
    let root = Git::at(dir).root()?;
    let root = crate::sys::real(&root).unwrap_or(root);
    all.into_iter()
        .find(|fork| crate::sys::real(&fork.path).is_ok_and(|path| path == root))
        .ok_or_else(|| anyhow!("{} is not a fork: make one with `temsel fork`", root.display()))
}

fn meta(store: &Store, name: &str) -> PathBuf {
    store.dir.join("forks").join(format!("{name}.json"))
}

pub fn create(
    store: &Store,
    baseline: &Baseline,
    name: Option<&str>,
    at: Option<&Path>,
    intent: Option<String>,
    author: &str,
) -> Result<Fork> {
    let name = match name {
        Some(name) => name.to_string(),
        None => (1..).map(|n| format!("f{n}")).find(|name| !meta(store, name).exists()).unwrap(),
    };
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') || name.is_empty() {
        bail!("a fork's name is letters, digits, '-' and '_': {name:?}");
    }
    if meta(store, &name).exists() {
        bail!("there is a fork named {name} already");
    }
    let path = match at {
        Some(path) => std::path::absolute(path)?,
        None => store.dir.join("forks").join(&name),
    };
    if path.exists() && fs::read_dir(&path).map(|mut d| d.next().is_some()).unwrap_or(true) {
        bail!("{} exists already", path.display());
    }
    let warm = warm(store, &baseline.tree)?;
    let start = Instant::now();

    // A working tree of the same repository, so that git works in the fork as anywhere.
    store.git.run(["worktree", "prune"])?;
    store.git.run([
        std::ffi::OsStr::new("worktree"),
        std::ffi::OsStr::new("add"),
        std::ffi::OsStr::new("--no-checkout"),
        std::ffi::OsStr::new("--detach"),
        path.as_os_str(),
        std::ffi::OsStr::new(&baseline.commit),
    ])?;
    let method = match fill(store, &name, &warm, &path) {
        Ok(method) => method,
        Err(error) => {
            let _ = remove_dirs(store, &name, &path);
            return Err(error);
        }
    };
    let git = Git::at(&path);
    git.run(["read-tree", &baseline.tree])?;
    // Files were copied with their times, so this only looks at them and reads none.
    git.run([
        "-c",
        "core.checkStat=minimal",
        "-c",
        "core.trustctime=false",
        "update-index",
        "-q",
        "--refresh",
    ])
    .ok();

    let fork = Fork {
        name: name.clone(),
        path,
        base: baseline.snapshot.clone(),
        base_tree: baseline.tree.clone(),
        base_commit: baseline.commit.clone(),
        intent,
        author: author.to_string(),
        method: method.to_string(),
        ms: start.elapsed().as_millis() as u64,
        at: object::now(),
    };
    crate::store::write_whole(&meta(store, &name), &serde_json::to_vec_pretty(&fork)?)?;
    Ok(fork)
}

pub fn drop(store: &Store, name: &str) -> Result<()> {
    let fork: Fork =
        serde_json::from_slice(&fs::read(meta(store, name)).map_err(|_| anyhow!("no fork named {name}"))?)?;
    remove_dirs(store, name, &fork.path)?;
    fs::remove_file(meta(store, name))?;
    Ok(())
}

fn remove_dirs(store: &Store, name: &str, path: &Path) -> Result<()> {
    unmount(path);
    let _ = fs::remove_dir_all(path);
    let _ = fs::remove_dir_all(layer(store, name, "upper"));
    let _ = fs::remove_dir_all(layer(store, name, "work"));
    store.git.run(["worktree", "prune"])?;
    Ok(())
}

fn layer(store: &Store, name: &str, part: &str) -> PathBuf {
    store.dir.join("forks").join(format!("{name}.{part}"))
}

/// Fills a new working tree with the files of a warm directory.
fn fill(store: &Store, name: &str, warm: &Path, path: &Path) -> Result<&'static str> {
    let wish = std::env::var("TEMSEL_FORK").unwrap_or_default();
    if wish.is_empty() || wish == "overlay" {
        let pointer = fs::read(path.join(".git"))?;
        let (upper, work) = (layer(store, name, "upper"), layer(store, name, "work"));
        if overlay(warm, &upper, &work, path).is_ok() {
            fs::write(path.join(".git"), pointer)?;
            return Ok("overlay");
        }
        let _ = fs::remove_dir_all(&upper);
        let _ = fs::remove_dir_all(&work);
        if wish == "overlay" {
            bail!("an overlay cannot be mounted here: it needs Linux and root");
        }
    }
    copy_tree(warm, path, None)
}

/// After a restart the overlay of a fork is gone, and what the author wrote is
/// still in its upper layer.
#[cfg(not(unix))]
fn mount_again(_store: &Store, _fork: &Fork) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn mount_again(store: &Store, fork: &Fork) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    // What is mounted is on a device of its own.
    let device = |path: &Path| fs::metadata(path).map(|meta| meta.dev()).ok();
    let mounted = fork.path.parent().is_some_and(|parent| device(&fork.path) != device(parent));
    if fork.method != "overlay" || mounted || !fork.path.is_dir() {
        return Ok(());
    }
    let warm = warm_dir(store, &fork.base_tree);
    overlay(&warm, &layer(store, &fork.name, "upper"), &layer(store, &fork.name, "work"), &fork.path)
        .with_context(|| format!("the fork {} cannot be mounted again", fork.name))?;
    eprintln!(
        "the fork {} was mounted again; a shell that is inside it sees its files after `cd .`",
        fork.name
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn overlay(lower: &Path, upper: &Path, work: &Path, at: &Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    if !crate::sys::is_root() {
        bail!("not root");
    }
    let mut options = Vec::new();
    for (key, dir) in [("lowerdir=", lower), (",upperdir=", upper), (",workdir=", work)] {
        let bytes = dir.as_os_str().as_bytes();
        if bytes.iter().any(|b| matches!(b, b',' | b':' | b'\\' | 0)) {
            bail!("a path with ',' or ':' cannot be a layer");
        }
        options.extend_from_slice(key.as_bytes());
        options.extend_from_slice(bytes);
    }
    fs::create_dir_all(upper)?;
    fs::create_dir_all(work)?;
    let c = |bytes: &[u8]| std::ffi::CString::new(bytes).unwrap();
    let (kind, target, options) = (c(b"overlay"), c(at.as_os_str().as_bytes()), c(&options));
    let result =
        unsafe { libc::mount(kind.as_ptr(), target.as_ptr(), kind.as_ptr(), 0, options.as_ptr().cast()) };
    if result != 0 {
        bail!("mount: {}", std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn overlay(_lower: &Path, _upper: &Path, _work: &Path, _at: &Path) -> Result<()> {
    bail!("no overlays on this system")
}

#[cfg(target_os = "linux")]
fn unmount(path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    if let Ok(target) = std::ffi::CString::new(path.as_os_str().as_bytes()) {
        unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) };
    }
}

#[cfg(not(target_os = "linux"))]
fn unmount(_path: &Path) {}

/// Copies a directory into another that is empty or absent, sharing the
/// content where the file system can, and keeping times, so that a build tool
/// sees nothing new. `skip` is a name at the top that is left out.
pub fn copy_tree(from: &Path, to: &Path, skip: Option<&str>) -> Result<&'static str> {
    fs::create_dir_all(to)?;
    #[cfg(target_os = "macos")]
    if std::env::var("TEMSEL_FORK").map_or(true, |wish| wish.is_empty() || wish == "clone")
        && clone_entries(from, to, skip).is_ok()
    {
        return Ok("clone");
    }
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    walk(from, Path::new(""), skip, &mut dirs, &mut files)?;
    for dir in &dirs {
        fs::create_dir_all(to.join(dir))?;
    }
    let shared = std::sync::atomic::AtomicBool::new(true);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    let chunk = files.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let handles: Vec<_> = files
            .chunks(chunk)
            .map(|part| {
                let shared = &shared;
                scope.spawn(move || -> Result<()> {
                    for file in part {
                        if !copy_file(&from.join(file), &to.join(file))? {
                            shared.store(false, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                    Ok(())
                })
            })
            .collect();
        handles.into_iter().try_for_each(|handle| handle.join().unwrap())
    })?;
    // Deepest first: writing into a directory changes its time.
    for dir in dirs.iter().rev() {
        keep_times(&from.join(dir), &to.join(dir));
    }
    Ok(if shared.load(std::sync::atomic::Ordering::Relaxed) && !files.is_empty() {
        "reflink"
    } else {
        "copy"
    })
}

fn walk(
    root: &Path,
    at: &Path,
    skip: Option<&str>,
    dirs: &mut Vec<PathBuf>,
    files: &mut Vec<PathBuf>,
) -> Result<()> {
    for entry in
        fs::read_dir(root.join(at)).with_context(|| format!("reading {}", root.join(at).display()))?
    {
        let entry = entry?;
        if at.as_os_str().is_empty() && skip.is_some_and(|skip| entry.file_name() == skip) {
            continue;
        }
        let path = at.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            dirs.push(path.clone());
            walk(root, &path, None, dirs, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

/// Whether the content is shared with the original and not written again.
fn copy_file(from: &Path, to: &Path) -> Result<bool> {
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        #[cfg(unix)]
        std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
        // Windows lets only some accounts make links; where it does not, git wrote none either.
        #[cfg(windows)]
        let _ = std::os::windows::fs::symlink_file(fs::read_link(from)?, to);
        return Ok(true);
    }
    if !meta.is_file() {
        // Sockets and pipes that a test left behind are not part of an environment.
        return Ok(true);
    }
    let shared = reflink(from, to);
    if !shared {
        fs::copy(from, to).with_context(|| format!("copying {}", from.display()))?;
    }
    fs::set_permissions(to, meta.permissions())?;
    keep_times(from, to);
    Ok(shared)
}

fn keep_times(from: &Path, to: &Path) {
    // Windows changes a file's times only through a handle that may write.
    let file = if cfg!(windows) { fs::File::options().write(true).open(to) } else { fs::File::open(to) };
    if let (Ok(meta), Ok(file)) = (fs::metadata(from), file) {
        if let Ok(modified) = meta.modified() {
            let _ = file.set_times(fs::FileTimes::new().set_modified(modified));
        }
    }
}

#[cfg(target_os = "linux")]
fn reflink(from: &Path, to: &Path) -> bool {
    use std::os::fd::AsRawFd;
    let (Ok(source), Ok(target)) = (fs::File::open(from), fs::File::create(to)) else { return false };
    unsafe { libc::ioctl(target.as_raw_fd(), libc::FICLONE, source.as_raw_fd()) == 0 }
}

#[cfg(not(target_os = "linux"))]
fn reflink(_from: &Path, _to: &Path) -> bool {
    false
}

/// On APFS one call clones a whole directory, whatever is in it.
#[cfg(target_os = "macos")]
fn clone_entries(from: &Path, to: &Path, skip: Option<&str>) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if skip.is_some_and(|skip| entry.file_name() == skip) {
            continue;
        }
        let source = std::ffi::CString::new(entry.path().as_os_str().as_bytes())?;
        let target = std::ffi::CString::new(to.join(entry.file_name()).as_os_str().as_bytes())?;
        if unsafe { libc::clonefile(source.as_ptr(), target.as_ptr(), 0) } != 0 {
            let error = std::io::Error::last_os_error();
            // Start again with plain copies.
            for made in fs::read_dir(to)?.flatten() {
                if made.file_name() != ".git" {
                    let _ = fs::remove_dir_all(made.path()).or_else(|_| fs::remove_file(made.path()));
                }
            }
            bail!("clonefile: {error}");
        }
    }
    Ok(())
}
