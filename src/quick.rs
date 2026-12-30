//! The inner loop: after each change, only the tests that the change can
//! reach, in seconds, and what failed in a form for programs.
//!
//! Which tests a change can reach is not guessed from names or from imports
//! in the text. Once for a baseline, every file of tests (a *part* of a check)
//! is run alone while Temsel notes each path it asks the system about. A part
//! whose paths a change leaves alone gives the result it gave before, so it is
//! not run again. What is left is run, and nothing more is said than was seen:
//! this is help for the author, never a verdict.

use crate::assertion;
use crate::config::{Check, Config, Globs};
use crate::fork;
use crate::git::Git;
use crate::object::{self, Outcome};
use crate::parse;
use crate::run;
use crate::snapshot::{self, Baseline};
use crate::store::Store;
use crate::{Answer, watch};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The form of what `temsel quick` answers, and of what it keeps.
const FORM: u32 = 1;

/// What every part of a check read when it ran alone on one tree.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Map {
    pub quick: u32,
    pub check: String,
    pub tree: String,
    pub env: String,
    /// Every path that any part asked about, once; parts name them by position.
    pub paths: Vec<String>,
    pub parts: BTreeMap<String, Part>,
    /// How many parts were run for this tree; the others were taken over from an earlier one.
    pub recorded: u32,
    pub ms: u64,
    pub at: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Part {
    /// What it opened, ran, or read as a link: files, directories, and paths
    /// that were not there. Positions in `paths`, sorted.
    pub reads: Vec<u32>,
    /// What it only asked about (whether it is there, how large, how old) and never opened.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub looks: Vec<u32>,
    pub tests: BTreeMap<String, Outcome>,
    pub passed: bool,
    pub ms: u64,
}

/// A part that a change can reach, and through what.
#[derive(Debug, PartialEq)]
pub struct Chosen {
    pub part: String,
    /// The changed paths it read, or whose directory it looked into. Empty for a new part.
    pub because: Vec<String>,
}

/// The directories of a set of files; the top is `.`.
fn directories<'a>(files: impl Iterator<Item = &'a str>) -> HashSet<String> {
    let mut all = HashSet::from([".".to_string()]);
    for file in files {
        let mut path = file;
        while let Some((parent, _)) = path.rsplit_once('/') {
            if !all.insert(parent.to_string()) {
                break;
            }
            path = parent;
        }
    }
    all
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |(parent, _)| parent)
}

/// What a change can make a difference to, each with the changed path it
/// stands for, and whether a part that only asked about it, and never opened
/// it, is reached too.
///
/// A changed file reaches the parts that opened it. A file that came or went
/// also reaches the parts that only asked whether it is there, and the parts
/// that opened a directory whose listing now differs.
fn touched(
    changed: &[(char, String)],
    before: &HashSet<String>,
    after: &HashSet<String>,
) -> Vec<(String, usize, bool)> {
    let mut keys = Vec::new();
    for (at, (status, path)) in changed.iter().enumerate() {
        keys.push((path.clone(), at, *status != 'M'));
        if *status == 'M' {
            continue;
        }
        // Up to the first directory that was there before and still is.
        let mut dir = parent(path);
        loop {
            keys.push((dir.to_string(), at, false));
            if dir == "." || (before.contains(dir) && after.contains(dir)) {
                break;
            }
            dir = parent(dir);
        }
    }
    keys
}

/// The parts of `now` that a change can reach, by what each read on the tree the map is of.
pub fn choose(
    map: &Map,
    now: &[String],
    changed: &[(char, String)],
    before: &HashSet<String>,
    after: &HashSet<String>,
) -> Vec<Chosen> {
    let position: HashMap<&str, u32> =
        map.paths.iter().enumerate().map(|(at, path)| (path.as_str(), at as u32)).collect();
    let keys: Vec<(u32, &String, bool)> = touched(changed, before, after)
        .iter()
        .filter_map(|(key, at, looked)| Some((*position.get(key.as_str())?, &changed[*at].1, *looked)))
        .collect();
    let mut chosen = Vec::new();
    for part in now {
        match map.parts.get(part) {
            None => chosen.push(Chosen { part: part.clone(), because: Vec::new() }),
            Some(known) => {
                let mut because: Vec<String> = keys
                    .iter()
                    .filter(|(key, _, looked)| {
                        known.reads.binary_search(key).is_ok()
                            || (*looked && known.looks.binary_search(key).is_ok())
                    })
                    .map(|(_, path, _)| (*path).clone())
                    .collect();
                because.sort();
                because.dedup();
                if !because.is_empty() {
                    chosen.push(Chosen { part: part.clone(), because });
                }
            }
        }
    }
    chosen
}

fn quote(text: &str) -> String {
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "_-./:=@+,".contains(c)) {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

fn fill(some: &str, parts: &[&str]) -> String {
    some.replace("{}", &parts.iter().map(|part| quote(part)).collect::<Vec<_>>().join(" "))
}

/// A path as a command saw it, as a path of the tree, if it is inside.
/// `roots`: where the tree was shown to the command, and where it really is.
struct Inside<'a> {
    shown: Option<&'a str>,
    real: &'a str,
    /// Directories, by what they really are once links are followed.
    known: HashMap<String, String>,
}

impl Inside<'_> {
    fn path(&mut self, raw: &str) -> Option<String> {
        let mut pieces: Vec<&str> = Vec::new();
        for piece in raw.split('/') {
            match piece {
                "" | "." => {}
                ".." => {
                    pieces.pop();
                }
                piece => pieces.push(piece),
            }
        }
        let mut clean = format!("/{}", pieces.join("/"));
        if let Some(rest) = self.shown.and_then(|shown| under(&clean, shown)) {
            clean = if rest.is_empty() { self.real.to_string() } else { format!("{}/{rest}", self.real) };
        }
        if clean == self.real {
            return Some(".".to_string());
        }
        let (dir, name) = clean.rsplit_once('/')?;
        let real = match self.known.get(dir) {
            Some(real) => real,
            None => {
                let real = std::fs::canonicalize(if dir.is_empty() { "/" } else { dir })
                    .map(|real| real.to_string_lossy().to_string())
                    .unwrap_or_else(|_| dir.to_string());
                self.known.entry(dir.to_string()).or_insert(real)
            }
        };
        let whole = format!("{}/{name}", real.trim_end_matches('/'));
        let rest = under(&whole, self.real)?;
        (!rest.is_empty() && rest != ".git" && !rest.starts_with(".git/")).then(|| rest.to_string())
    }
}

/// `path` without `root` in front, when it is `root` or inside it.
fn under<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(root)?;
    if rest.is_empty() { Some("") } else { rest.strip_prefix('/') }
}

struct Recorded {
    reads: BTreeSet<String>,
    looks: BTreeSet<String>,
    tests: BTreeMap<String, Outcome>,
    passed: bool,
    ms: u64,
}

/// Where the commands of every fork are shown their directory, if that can be done here.
fn stable_path(store: &Store) -> Result<Option<PathBuf>> {
    if !watch::can_place() {
        return Ok(None);
    }
    let at = store.dir.join("at");
    std::fs::create_dir_all(&at)?;
    Ok(Some(at))
}

/// Makes files look changed. A tool that keeps what it made of a file for as
/// long as the file looks the same (an interpreter its compiled code, a build
/// its outputs) then has to open the file again, and so shows that it depends
/// on it. `second` must be one that none of the files was given before: some
/// tools, Python among them, compare times by the whole second.
#[cfg(unix)]
fn make_new(dir: &Path, files: &[String], second: i64) {
    use std::os::unix::ffi::OsStrExt;
    let times = [
        libc::timespec { tv_sec: 0, tv_nsec: libc::UTIME_OMIT },
        libc::timespec { tv_sec: second as libc::time_t, tv_nsec: 0 },
    ];
    for file in files {
        if let Ok(path) = std::ffi::CString::new(dir.join(file).as_os_str().as_bytes()) {
            unsafe {
                libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times.as_ptr(), libc::AT_SYMLINK_NOFOLLOW)
            };
        }
    }
}

#[cfg(not(unix))]
fn make_new(_dir: &Path, _files: &[String], _second: i64) {}

/// A second that is later than now and later than `last`.
fn next_second(last: i64) -> i64 {
    (object::now() as i64 + 1).max(last + 1)
}

/// Runs one part alone and notes what it read. `None` where commands cannot be watched.
#[allow(clippy::too_many_arguments)]
fn record_part(
    store: &Store,
    config: &Config,
    check: &Check,
    dir: &Path,
    part: &str,
    stale: &[String],
    second: i64,
    links: &HashSet<String>,
) -> Result<Option<Recorded>> {
    let at = stable_path(store)?;
    let command = fill(&check.some, &[part]);
    make_new(dir, stale, second);
    let Some(ran) =
        run::run_reading(dir, at.as_deref(), &command, Duration::from_secs(check.timeout), &config.env)?
    else {
        return Ok(None);
    };
    let parsed = parse::parse(&check.format, &command, &ran.text(), dir);
    let real = dir.canonicalize()?.to_string_lossy().to_string();
    let shown = at.map(|at| at.to_string_lossy().to_string());
    let mut inside = Inside { shown: shown.as_deref(), real: &real, known: HashMap::new() };
    let mut reads = BTreeSet::new();
    for raw in &ran.reads {
        let Some(path) = inside.path(raw) else { continue };
        // A link that the tree holds: what it points to counts too.
        if links.contains(&path) {
            if let Ok(to) = std::fs::canonicalize(dir.join(&path)) {
                if let Some(rest) = under(&to.to_string_lossy(), &real).filter(|rest| !rest.is_empty()) {
                    reads.insert(rest.to_string());
                }
            }
        }
        reads.insert(path);
    }
    let looks =
        ran.looks.iter().filter_map(|raw| inside.path(raw)).filter(|path| !reads.contains(path)).collect();
    Ok(Some(Recorded {
        reads,
        looks,
        tests: parsed.tests,
        passed: ran.exit == Some(0) && parsed.failures.is_empty() && !ran.timed_out,
        ms: ran.ms,
    }))
}

/// The paths of these that git leaves out of a tree: what a build wrote, caches.
fn ignored(dir: &Path, paths: &[&String]) -> HashSet<String> {
    let mut command = Git::at(dir).command();
    command.args(["check-ignore", "-z", "--stdin"]);
    command.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::null());
    let Ok(mut child) = command.spawn() else { return HashSet::new() };
    let mut stdin = child.stdin.take().unwrap();
    let input: Vec<u8> = paths.iter().flat_map(|path| path.bytes().chain([0])).collect();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let out = child.wait_with_output();
    let _ = writer.join();
    match out {
        Ok(out) => String::from_utf8_lossy(&out.stdout)
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_string)
            .collect(),
        Err(_) => HashSet::new(),
    }
}

/// The files of a tree that match a check's `parts`, and the links among all its files.
fn parts_of(git: &Git, check: &Check, tree: &str) -> Result<(Vec<String>, Vec<String>, HashSet<String>)> {
    let globs = Globs::new(&check.parts)?;
    let out = git.run(["ls-tree", "-r", "-z", tree])?;
    let (mut files, mut links) = (Vec::new(), HashSet::new());
    for entry in out.split('\0') {
        let Some((meta, path)) = entry.split_once('\t') else { continue };
        if meta.starts_with("120000") {
            links.insert(path.to_string());
        }
        files.push(path.to_string());
    }
    let parts = files.iter().filter(|path| globs.matches(path)).cloned().collect();
    Ok((parts, files, links))
}

fn maps_dir(store: &Store) -> PathBuf {
    store.dir.join("quick")
}

/// What a map is of, besides the tree: the same answer to this is the same way of running.
fn spec(config: &Config, check: &Check, env: &str) -> String {
    let spec = json!({
        "quick": FORM, "check": check.name, "some": check.some, "parts": check.parts, "format": check.format,
        "env": env, "network": config.env.network, "pass": config.env.pass,
    });
    object::hash(&serde_json::to_vec(&spec).expect("JSON"))
}

fn map_file(store: &Store, spec: &str, tree: &str) -> PathBuf {
    maps_dir(store).join(format!("{}-{tree}.json", object::short(spec)))
}

fn load(file: &Path) -> Option<Map> {
    let map: Map = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    (map.quick == FORM).then_some(map)
}

/// The map of a tree: known, or made now by running each part alone on a fork
/// of that tree. `None` where commands cannot be watched.
pub fn map(
    store: &Store,
    config: &Config,
    check: &Check,
    baseline: &Baseline,
    author: &str,
) -> Result<Option<Map>> {
    let spec = spec(config, check, &baseline.env);
    let file = map_file(store, &spec, &baseline.tree);
    if let Some(map) = load(&file) {
        return Ok(Some(map));
    }
    if !cfg!(target_os = "linux") || std::env::var_os("TEMSEL_UNWATCHED").is_some() {
        return Ok(None);
    }
    let start = Instant::now();
    let (parts, files, links) = parts_of(&store.git, check, &baseline.tree)?;
    if parts.is_empty() {
        bail!("no file of the baseline matches the `parts` of check {}", check.name);
    }
    // What an earlier baseline's map says still holds for every part that the
    // difference between the two cannot reach.
    let latest = maps_dir(store).join(format!("{}-latest", object::short(&spec)));
    let earlier = std::fs::read_to_string(&latest)
        .ok()
        .and_then(|tree| load(&map_file(store, &spec, tree.trim())))
        .filter(|map| map.tree != baseline.tree);
    let mut kept: BTreeMap<String, (Vec<String>, Vec<String>, Part)> = BTreeMap::new();
    let mut todo = parts.clone();
    if let Some(earlier) = &earlier {
        let changed = store.git.changed(&earlier.tree, &baseline.tree)?;
        if !changed.iter().any(|(_, path)| path.rsplit('/').next() == Some(".gitignore")) {
            let before = directories(store.git.files(&earlier.tree)?.iter().map(|(path, _)| path.as_str()));
            let after = directories(files.iter().map(String::as_str));
            let again: HashSet<String> =
                choose(earlier, &parts, &changed, &before, &after).into_iter().map(|c| c.part).collect();
            todo.retain(|part| again.contains(part));
            for part in parts.iter().filter(|part| !again.contains(*part)) {
                let known = &earlier.parts[part];
                let names =
                    |list: &[u32]| list.iter().map(|at| earlier.paths[*at as usize].clone()).collect();
                kept.insert(part.clone(), (names(&known.reads), names(&known.looks), known.clone()));
            }
        }
    }

    let recorded = todo.len() as u32;
    let mut found: BTreeMap<String, Recorded> = BTreeMap::new();
    if !todo.is_empty() {
        eprintln!(
            "temsel: noting what each of {} parts of check {} reads ({} known), once for this baseline",
            todo.len(),
            check.name,
            kept.len()
        );
        let jobs = std::thread::available_parallelism().map_or(2, |n| n.get()).min(todo.len()).min(8);
        let mut forks = Vec::new();
        for job in 0..jobs {
            let name = format!("quick-{}-{job}", std::process::id());
            let _ = fork::drop(store, &name);
            forks.push(fork::create(store, baseline, Some(&name), None, None, author)?);
        }
        // The slowest are started first, where an earlier map says which they are.
        if let Some(earlier) = &earlier {
            todo.sort_by_key(|part| earlier.parts.get(part).map_or(u64::MAX, |known| known.ms));
        }
        let queue = Mutex::new(todo);
        let results: Mutex<BTreeMap<String, Recorded>> = Mutex::new(BTreeMap::new());
        let problem: Mutex<Option<anyhow::Error>> = Mutex::new(None);
        let unwatched = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            for fork in &forks {
                scope.spawn(|| {
                    // In a new fork every file may have something kept about it; after
                    // that, only the files that the part before this one asked about.
                    let mut stale = files.clone();
                    let mut second = 0;
                    loop {
                        if problem.lock().unwrap().is_some()
                            || unwatched.load(std::sync::atomic::Ordering::Relaxed)
                        {
                            break;
                        }
                        let Some(part) = queue.lock().unwrap().pop() else { break };
                        second = next_second(second);
                        match record_part(store, config, check, &fork.path, &part, &stale, second, &links) {
                            Ok(Some(recorded)) => {
                                stale = recorded.reads.iter().chain(&recorded.looks).cloned().collect();
                                results.lock().unwrap().insert(part, recorded);
                            }
                            Ok(None) => unwatched.store(true, std::sync::atomic::Ordering::Relaxed),
                            Err(error) => *problem.lock().unwrap() = Some(error),
                        }
                    }
                });
            }
        });
        found = results.into_inner().unwrap();
        // What git would leave out of a tree can never be part of a change.
        let tracked: HashSet<&String> = files.iter().collect();
        let dirs = directories(files.iter().map(String::as_str));
        let loose: BTreeSet<&String> = found
            .values()
            .flat_map(|recorded| recorded.reads.iter().chain(&recorded.looks))
            .filter(|path| !tracked.contains(path) && !dirs.contains(path.as_str()))
            .collect();
        let out = ignored(&forks[0].path, &loose.into_iter().collect::<Vec<_>>());
        for fork in &forks {
            let _ = fork::drop(store, &fork.name);
        }
        if let Some(error) = problem.into_inner().unwrap() {
            return Err(error);
        }
        if unwatched.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(None);
        }
        for recorded in found.values_mut() {
            recorded.reads.retain(|path| !out.contains(path));
            recorded.looks.retain(|path| !out.contains(path));
        }
    }

    let mut map = Map {
        quick: FORM,
        check: check.name.clone(),
        tree: baseline.tree.clone(),
        env: baseline.env.clone(),
        recorded,
        at: object::now(),
        ..Default::default()
    };
    let mut every: BTreeSet<&String> =
        found.values().flat_map(|recorded| recorded.reads.iter().chain(&recorded.looks)).collect();
    every.extend(kept.values().flat_map(|(reads, looks, _)| reads.iter().chain(looks)));
    map.paths = every.into_iter().cloned().collect();
    let position: HashMap<&str, u32> =
        map.paths.iter().enumerate().map(|(at, path)| (path.as_str(), at as u32)).collect();
    let places = |paths: &mut dyn Iterator<Item = &String>| -> Vec<u32> {
        let mut places: Vec<u32> = paths.map(|path| position[path.as_str()]).collect();
        places.sort();
        places
    };
    let mut parts = BTreeMap::new();
    for (part, recorded) in &found {
        parts.insert(
            part.clone(),
            Part {
                reads: places(&mut recorded.reads.iter()),
                looks: places(&mut recorded.looks.iter()),
                tests: recorded.tests.clone(),
                passed: recorded.passed,
                ms: recorded.ms,
            },
        );
    }
    for (part, (reads, looks, known)) in &kept {
        parts.insert(
            part.clone(),
            Part { reads: places(&mut reads.iter()), looks: places(&mut looks.iter()), ..known.clone() },
        );
    }
    map.parts = parts;
    map.ms = start.elapsed().as_millis() as u64;
    std::fs::create_dir_all(maps_dir(store))?;
    crate::store::write_whole(&file, &serde_json::to_vec(&map)?)?;
    crate::store::write_whole(&latest, baseline.tree.as_bytes())?;
    forget(store, &spec);
    Ok(Some(map))
}

/// How many baselines' notes are kept for one check: forks may still be held
/// against a baseline or two before the last.
const KEPT: usize = 4;

/// Removes the notes of baselines long gone. Losing notes costs time, never an answer.
fn forget(store: &Store, spec: &str) {
    let start = format!("{}-", object::short(spec));
    let Ok(entries) = std::fs::read_dir(maps_dir(store)) else { return };
    let mut maps: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with(&start) && name.ends_with(".json")
        })
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    maps.sort();
    let gone = maps.len().saturating_sub(KEPT);
    for (_, file) in maps.into_iter().take(gone) {
        let _ = std::fs::remove_file(file);
    }
}

/// Where the author is: a fork, or any working tree, and what it is held against.
struct Here {
    root: PathBuf,
    baseline: Baseline,
    author: String,
}

fn here(store: &Store, dir: &Path) -> Result<Here> {
    let root = Git::at(dir).root()?;
    match fork::here(store, dir) {
        Ok(fork) => {
            let env = store.snapshot(&fork.base)?.env;
            let baseline =
                Baseline { snapshot: fork.base, commit: fork.base_commit, tree: fork.base_tree, env };
            Ok(Here { root, baseline, author: fork.author })
        }
        Err(_) => {
            let author = std::env::var("TEMSEL_AS").unwrap_or_else(|_| "author".to_string());
            Ok(Here { root, baseline: Baseline::read(store)?, author })
        }
    }
}

/// `temsel quick`: the working tree as it is now, asked only what the change can reach.
pub fn quick(store: &Store, dir: &Path, names: &[String], record: bool) -> Result<Answer> {
    let start = Instant::now();
    let here = here(store, dir)?;
    let config = Config::of_tree(&store.git, &here.baseline.tree)?;
    for name in names {
        if !config.checks.iter().any(|c| &c.name == name) {
            bail!("the oracle has no check named {name}");
        }
    }
    // A check that is for other systems only is not asked here, as `temsel check` does not.
    let os = crate::sys::os();
    let asked: Vec<&Check> = config
        .checks
        .iter()
        .filter(|c| (names.is_empty() || names.contains(&c.name)) && c.runs_on(&os))
        .collect();
    let whole_only: Vec<&str> =
        asked.iter().filter(|c| c.parts.is_empty()).map(|c| c.name.as_str()).collect();
    let split: Vec<&Check> = asked.iter().filter(|c| !c.parts.is_empty()).copied().collect();
    if split.is_empty() {
        bail!(
            "no check says how to run a part of itself: give one `parts` and `some` in {}",
            crate::config::FILE
        );
    }
    // The environment as it is now: a map of another one says nothing here.
    let about = snapshot::environment(store, &config)?;
    let env = object::hash(&serde_json::to_vec(&about)?);
    let baseline = Baseline { env, ..here.baseline.clone() };

    if record {
        let mut said = Vec::new();
        let mut text = String::new();
        for check in &split {
            match map(store, &config, check, &baseline, &here.author)? {
                Some(map) => {
                    let tests: usize = map.parts.values().map(|part| part.tests.len()).sum();
                    text.push_str(&format!(
                        "{}: {} parts, {} tests, {} paths ({} parts run now, {} ms)\n",
                        check.name,
                        map.parts.len(),
                        tests,
                        map.paths.len(),
                        map.recorded,
                        map.ms
                    ));
                    said.push(json!({
                        "name": check.name, "parts": map.parts.len(), "tests": tests, "paths": map.paths.len(),
                        "recorded": map.recorded, "ms": map.ms,
                        "fail_alone": map.parts.iter().filter(|(_, p)| !p.passed).map(|(n, _)| n).collect::<Vec<_>>(),
                    }));
                }
                None => {
                    text.push_str(&format!("{}: commands cannot be watched here\n", check.name));
                    said.push(json!({"name": check.name, "watched": false}));
                }
            }
        }
        return Ok(Answer::new(json!({"quick": FORM, "tree": baseline.tree, "checks": said}), text));
    }

    let tree = Git::at(&here.root).write_working_tree(&store.tmp())?;
    let changed = store.git.changed(&baseline.tree, &tree)?;
    let mut checks = Vec::new();
    let mut text = String::new();
    let (mut ok, mut complete) = (true, whole_only.is_empty());
    for check in &split {
        let asked = ask(store, &config, check, &here, &baseline, &tree, &changed)?;
        ok &= asked.ok;
        complete &= asked.whole;
        text.push_str(&asked.text);
        checks.push(asked.json);
    }
    if !whole_only.is_empty() {
        text.push_str(&format!(
            "not asked, they have no parts: {} (`temsel check` runs them)\n",
            whole_only.join(", ")
        ));
    }
    let note = if complete {
        "Everything was run, and it is still no verdict: only `temsel verify`, by someone else, rules."
    } else {
        "Not a verdict. Only what this change can reach was run; `temsel check` asks the whole oracle, and `temsel verify`, by someone else, rules."
    };
    text.push_str(note);
    Ok(Answer {
        json: json!({
            "quick": FORM, "ok": ok, "complete": complete, "ms": start.elapsed().as_millis() as u64,
            "base": baseline.tree, "tree": tree, "changed": changed.len(), "checks": checks,
            "not_asked": whole_only, "note": note,
        }),
        text,
        code: if ok { 0 } else { 1 },
    })
}

struct Asked {
    ok: bool,
    /// Everything the check has was run.
    whole: bool,
    json: Value,
    text: String,
}

/// At most this many of anything are listed.
const MOST: usize = 50;

fn ask(
    store: &Store,
    config: &Config,
    check: &Check,
    here: &Here,
    baseline: &Baseline,
    tree: &str,
    changed: &[(char, String)],
) -> Result<Asked> {
    let (parts, files, _) = parts_of(&store.git, check, tree)?;
    // A tree that is the baseline's needs no asking, and no notes to know that.
    let map = if changed.is_empty() {
        load(&map_file(store, &spec(config, check, &baseline.env), &baseline.tree))
    } else {
        map(store, config, check, baseline, &here.author)?
    };
    let known_tests: usize = map.iter().flat_map(|map| map.parts.values()).map(|part| part.tests.len()).sum();

    // What to run, and why everything if it comes to that.
    let mut chosen: Vec<Chosen> = Vec::new();
    let mut whole: Option<&str> = None;
    let mut unread: Vec<&String> = Vec::new();
    match &map {
        None if changed.is_empty() => {}
        None => whole = Some("this system cannot note what a test reads"),
        Some(_) if changed.iter().any(|(_, path)| path.rsplit('/').next() == Some(".gitignore")) => {
            whole = Some("the change touches .gitignore, which decides what belongs to a tree")
        }
        Some(map) => {
            let before = directories(store.git.files(&baseline.tree)?.iter().map(|(path, _)| path.as_str()));
            let after = directories(files.iter().map(String::as_str));
            chosen = choose(map, &parts, changed, &before, &after);
            let reached: HashSet<&String> = chosen.iter().flat_map(|c| c.because.iter()).collect();
            let new: HashSet<&String> =
                chosen.iter().filter(|c| c.because.is_empty()).map(|c| &c.part).collect();
            unread = changed
                .iter()
                .filter(|(status, path)| *status != 'D' && !reached.contains(path) && !new.contains(path))
                .map(|(_, path)| path)
                .collect();
            if !parts.is_empty() && chosen.len() == parts.len() {
                whole = Some("the change reaches every part");
            } else if fill(&check.some, &chosen.iter().map(|c| c.part.as_str()).collect::<Vec<_>>()).len()
                > 100_000
            {
                whole = Some("the change reaches more parts than fit on a command line");
            }
        }
    }

    let command = match whole {
        Some(_) => check.run.clone(),
        None => fill(&check.some, &chosen.iter().map(|c| c.part.as_str()).collect::<Vec<_>>()),
    };
    let mut said = json!({
        "name": check.name,
        "selection": if whole.is_some() { "whole" } else { "reads" },
        "parts": {"ran": if whole.is_some() { parts.len() } else { chosen.len() }, "of": parts.len()},
        "unread": unread.iter().take(MOST).collect::<Vec<_>>(),
    });
    if let Some(why) = whole {
        said["why"] = json!(why);
    }
    let mut text = String::new();
    let unread_text = |text: &mut String| {
        if !unread.is_empty() {
            text.push_str(&format!(
                "  no part reads: {}{}\n",
                unread.iter().take(8).map(|p| p.as_str()).collect::<Vec<_>>().join(", "),
                if unread.len() > 8 { format!(" and {} more", unread.len() - 8) } else { String::new() }
            ));
        }
    };
    if whole.is_none() && chosen.is_empty() {
        said["status"] = json!("nothing");
        said["tests"] = json!({"ran": 0, "known": known_tests});
        said["failures"] = json!([]);
        text.push_str(&format!(
            "{}: NOTHING TO RUN ({})\n",
            check.name,
            if changed.is_empty() {
                "the tree is the baseline's".to_string()
            } else {
                format!("no part of {} reads what changed", parts.len())
            }
        ));
        unread_text(&mut text);
        return Ok(Asked { ok: true, whole: false, json: said, text });
    }

    // As `temsel check` runs it, without looking at every opened file: that is for the verifier.
    let mut env = config.env.clone();
    env.watch_files = false;
    let at = stable_path(store)?;
    let ran = run::run(&here.root, at.as_deref(), &command, Duration::from_secs(check.timeout), &env)?;
    let log = ran.text();
    let mut parsed = parse::parse(&check.format, &command, &log, &here.root);
    if ran.timed_out {
        parsed.failures.push(object::Failure {
            test: check.name.clone(),
            message: format!("no end after {} s", check.timeout),
            repro: command.clone(),
            ..Default::default()
        });
    } else if ran.exit != Some(0) && parsed.failures.is_empty() {
        parsed.failures.push(parse::unnamed_failure(&check.name, &command, &log));
    }
    let passed = ran.exit == Some(0) && parsed.failures.is_empty();

    // Which part a test belongs to: the one its name starts with, or its file.
    let part_of = |failure: &object::Failure| -> Option<&Chosen> {
        chosen.iter().find(|c| failure.test.starts_with(&c.part) || failure.file == c.part)
    };
    let roots: Vec<String> = [at.as_deref(), Some(here.root.as_path())]
        .into_iter()
        .flatten()
        .map(|root| format!("{}/", root.to_string_lossy().trim_end_matches('/')))
        .collect();
    let mut failures = Vec::new();
    // Failures that the baseline does not have.
    let mut mine = 0;
    for failure in &mut parsed.failures {
        if !check.one.is_empty() {
            failure.repro = check.one.replace("{}", &quote(&failure.test));
        }
        if failure.repro.is_empty() {
            // The part alone shows it again, where the runner names no shorter way.
            if let Some(chosen) = part_of(failure) {
                failure.repro = fill(&check.some, &[chosen.part.as_str()]);
            }
        }
        for root in &roots {
            if let Some(rest) = failure.file.strip_prefix(root.as_str()) {
                failure.file = rest.to_string();
            }
        }
        let detail = assertion::detail(failure, &log);
        let mut value = serde_json::to_value(&*failure)?;
        for (key, part) in serde_json::to_value(&detail)?.as_object().into_iter().flatten() {
            value[key] = part.clone();
        }
        // What the same test did when its part ran alone on the code this work started from.
        let unnamed = failure.test == check.name;
        let before = map.as_ref().and_then(|map| {
            if unnamed {
                // The command failed and named no test. A part that does the same alone on the baseline explains it.
                let known = chosen.iter().any(|c| map.parts.get(&c.part).is_some_and(|part| !part.passed));
                return (whole.is_none()).then_some(if known { "fails" } else { "passes" });
            }
            let part = part_of(failure).map(|c| &c.part).or_else(|| {
                map.parts
                    .keys()
                    .find(|part| failure.test.starts_with(part.as_str()) || &failure.file == *part)
            })?;
            let part = map.parts.get(part)?;
            Some(match part.tests.get(&failure.test) {
                Some(Outcome::Fail) => "fails",
                Some(_) => "passes",
                None if part.tests.is_empty() => {
                    if part.passed {
                        "passes"
                    } else {
                        "fails"
                    }
                }
                None => "absent",
            })
        });
        if before != Some("fails") {
            mine += 1;
        }
        value["on_baseline"] = json!(before.unwrap_or("unknown"));
        let because = part_of(failure).map(|c| c.because.clone()).unwrap_or_default();
        text.push_str(&format!("  {}", failure.test));
        if !failure.file.is_empty() {
            text.push_str(&format!("  {}:{}", failure.file, failure.line));
        }
        if before == Some("fails") {
            text.push_str("  (fails on the baseline too: not this change)");
        }
        text.push('\n');
        if !detail.assertion.is_empty() {
            text.push_str(&format!("    {}\n", detail.assertion));
        }
        if !detail.expected.is_empty() || !detail.actual.is_empty() {
            text.push_str(&format!("    expected: {}\n    actual:   {}\n", detail.expected, detail.actual));
        } else if !detail.left.is_empty() || !detail.right.is_empty() {
            text.push_str(&format!("    left:  {}\n    right: {}\n", detail.left, detail.right));
        } else {
            for line in failure.message.lines().take(6) {
                text.push_str(&format!("    {line}\n"));
            }
        }
        if !failure.repro.is_empty() {
            text.push_str(&format!("    again: {}\n", failure.repro));
        }
        if !because.is_empty() {
            text.push_str(&format!("    it reads: {}\n", because.join(", ")));
            value["reads"] = json!(because);
        }
        failures.push(value);
    }
    let tests = parsed.tests.len().max(parsed.count as usize);
    let status = if passed {
        "pass"
    } else if mine > 0 {
        "fail"
    } else {
        "baseline-broken"
    };
    let head = format!(
        "{}: {} ({} of {} parts, {} of {} tests, {} ms{})\n",
        check.name,
        status.to_uppercase(),
        if whole.is_some() { parts.len() } else { chosen.len() },
        parts.len(),
        tests,
        known_tests.max(tests),
        ran.ms,
        whole.map(|why| format!("; everything, because {why}")).unwrap_or_default(),
    );
    text.insert_str(0, &head);
    unread_text(&mut text);
    said["status"] = json!(status);
    said["tests"] = json!({"ran": tests, "known": known_tests.max(tests)});
    said["ms"] = json!(ran.ms);
    said["run"] = json!(command);
    said["failures"] = json!(failures);
    said["log"] = json!(store.put_log(&ran.output).context("keeping the output")?);
    if whole.is_none() {
        said["ran"] = json!(
            chosen
                .iter()
                .take(MOST)
                .map(|c| if c.because.is_empty() {
                    json!({"part": c.part, "new": true})
                } else {
                    json!({"part": c.part, "reads": c.because.iter().take(5).collect::<Vec<_>>()})
                })
                .collect::<Vec<_>>()
        );
    }
    Ok(Asked { ok: status != "fail", whole: whole.is_some(), json: said, text })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parts with what each opened; a path with `?` in front was only asked about.
    fn map_of(parts: &[(&str, &[&str])]) -> Map {
        let paths: BTreeSet<&str> = parts
            .iter()
            .flat_map(|(_, reads)| reads.iter().map(|path| path.trim_start_matches('?')))
            .collect();
        let paths: Vec<String> = paths.into_iter().map(str::to_string).collect();
        let mut map = Map { quick: FORM, paths: paths.clone(), ..Default::default() };
        for (part, all) in parts {
            let places = |looked: bool| {
                let mut places: Vec<u32> = all
                    .iter()
                    .filter(|path| path.starts_with('?') == looked)
                    .map(|path| paths.iter().position(|p| p == path.trim_start_matches('?')).unwrap() as u32)
                    .collect();
                places.sort();
                places
            };
            let part_read =
                Part { reads: places(false), looks: places(true), passed: true, ..Default::default() };
            map.parts.insert(part.to_string(), part_read);
        }
        map
    }

    fn names(chosen: &[Chosen]) -> Vec<&str> {
        chosen.iter().map(|c| c.part.as_str()).collect()
    }

    fn changes(list: &[(char, &str)]) -> Vec<(char, String)> {
        list.iter().map(|(status, path)| (*status, path.to_string())).collect()
    }

    #[test]
    fn a_part_is_chosen_by_what_it_read() {
        let map = map_of(&[
            ("tests/test_cart.py", &["tests/test_cart.py", "shop/cart.py", "shop", "tests", "."]),
            ("tests/test_user.py", &["tests/test_user.py", "shop/user.py", "tests", "."]),
        ]);
        let now = vec!["tests/test_cart.py".to_string(), "tests/test_user.py".to_string()];
        let dirs =
            directories(["shop/cart.py", "shop/user.py", "tests/test_cart.py", "docs/a.md"].into_iter());
        let pick = |list: &[(char, &str)]| {
            choose(&map, &now, &changes(list), &dirs, &dirs).into_iter().map(|c| c.part).collect::<Vec<_>>()
        };
        assert_eq!(pick(&[('M', "shop/cart.py")]), ["tests/test_cart.py"]);
        assert_eq!(pick(&[('M', "shop/user.py")]), ["tests/test_user.py"]);
        assert_eq!(pick(&[('M', "tests/test_user.py")]), ["tests/test_user.py"]);
        assert!(pick(&[('M', "docs/a.md")]).is_empty(), "nobody reads it");
        // A file that comes or goes changes what a directory lists.
        assert_eq!(pick(&[('A', "shop/coupon.py")]), ["tests/test_cart.py"], "only it looked into shop/");
        assert_eq!(pick(&[('D', "shop/user.py")]), ["tests/test_cart.py", "tests/test_user.py"]);
        assert_eq!(pick(&[('A', "setup.cfg")]), ["tests/test_cart.py", "tests/test_user.py"], "the top");
        assert!(pick(&[('A', "docs/b.md")]).is_empty());
    }

    #[test]
    fn asking_about_a_file_is_not_reading_it() {
        // A runner looks at the files beside the one it runs, and asks for files that are not there.
        let map = map_of(&[
            ("tests/test_a.py", &["tests/test_a.py", "?tests/test_b.py", "?tests/conftest.py", "?README.md"]),
            ("tests/test_b.py", &["tests/test_b.py", "?tests/test_a.py", "?README.md"]),
        ]);
        let now = vec!["tests/test_a.py".to_string(), "tests/test_b.py".to_string()];
        let dirs = directories(["tests/test_a.py", "tests/test_b.py", "README.md"].into_iter());
        let pick = |list: &[(char, &str)]| {
            choose(&map, &now, &changes(list), &dirs, &dirs).into_iter().map(|c| c.part).collect::<Vec<_>>()
        };
        assert_eq!(pick(&[('M', "tests/test_b.py")]), ["tests/test_b.py"], "what is in it was never read");
        assert!(pick(&[('M', "README.md")]).is_empty());
        assert_eq!(pick(&[('D', "tests/test_b.py")]), ["tests/test_a.py", "tests/test_b.py"], "it is gone");
        assert_eq!(pick(&[('A', "tests/conftest.py")]), ["tests/test_a.py"], "it was asked for");
    }

    #[test]
    fn a_new_directory_is_seen_from_the_one_above() {
        let map = map_of(&[("t/a.py", &["t/a.py", "lib"]), ("t/b.py", &["t/b.py"])]);
        let now = vec!["t/a.py".to_string(), "t/b.py".to_string(), "t/c.py".to_string()];
        let before = directories(["lib/x.py", "t/a.py"].into_iter());
        let after = directories(["lib/x.py", "lib/new/deep/y.py", "t/a.py"].into_iter());
        let chosen = choose(&map, &now, &changes(&[('A', "lib/new/deep/y.py")]), &before, &after);
        assert_eq!(names(&chosen), ["t/a.py", "t/c.py"], "lib/ lists something new; t/c.py is not known yet");
        assert_eq!(chosen[0].because, ["lib/new/deep/y.py"]);
        assert!(chosen[1].because.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_path_as_a_command_saw_it() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(real.join("tree/src")).unwrap();
        std::os::unix::fs::symlink(real.join("tree/src"), real.join("elsewhere")).unwrap();
        let root = real.join("tree").to_string_lossy().to_string();
        let mut inside = Inside { shown: Some("/shown/at"), real: &root, known: HashMap::new() };
        assert_eq!(inside.path("/shown/at/src/a.py").as_deref(), Some("src/a.py"));
        assert_eq!(inside.path("/shown/at/src/../src/./a.py").as_deref(), Some("src/a.py"));
        assert_eq!(inside.path(&format!("{root}/src/missing.py")).as_deref(), Some("src/missing.py"));
        assert_eq!(inside.path("/shown/at").as_deref(), Some("."));
        assert_eq!(inside.path("/shown/atlas/x"), None);
        assert_eq!(inside.path("/usr/lib/python3/os.py"), None);
        assert_eq!(inside.path("/shown/at/.git/HEAD"), None);
        // Through a link from outside the tree.
        let through = format!("{}/elsewhere/a.py", real.to_string_lossy());
        assert_eq!(inside.path(&through).as_deref(), Some("src/a.py"));
    }

    #[test]
    fn files_are_quoted_for_the_shell() {
        assert_eq!(
            fill("pytest -q {}", &["tests/a.py", "tests/it's.py"]),
            "pytest -q tests/a.py 'tests/it'\\''s.py'"
        );
    }
}
