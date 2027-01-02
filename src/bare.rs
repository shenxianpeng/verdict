//! `temsel`, with nothing after it, in any repository: no file to write first,
//! no key, nobody to trust. It finds how the tests are run, runs them on the
//! working directory and on the same directory without the change, and says
//! what the change did: which tests it broke, which tests it took away or
//! changed until they passed, whether the tests it brings fail without the
//! rest of it, and which changed files no test ever opened.
//!
//! It is fast by not asking twice. What a run answered is remembered for the
//! tree it ran on. Where tests can be run a file at a time, the files run side
//! by side, each is watched for what it reads, and after a change only those
//! run again that read something the change touched.
//!
//! This is the author's own look at a change. It is not signed and it is not a
//! verdict that lets a change in: that is `temsel verify`, by someone else.

use crate::Answer;
use crate::assertion;
use crate::config::{Check, Env, Globs};
use crate::detect::{self, Found};
use crate::git::Git;
use crate::object::{self, Decision, Failure, Outcome, short};
use crate::parse;
use crate::quick::{self, Inside};
use crate::run;
use crate::store::{self, Store};
use crate::view::View;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The form of the answer. It grows by new keys; a key that is there keeps its meaning.
const FORM: u32 = 1;
/// At most this many of anything are listed.
const MOST: usize = 50;
/// So many failures of a part are each run once more alone, to tell a test that only sometimes fails.
const AGAIN: usize = 5;
/// So many trees are remembered.
const KEPT: usize = 40;

pub struct Args {
    /// What to compare with, in place of the main branch.
    pub base: Option<String>,
    /// The command that tests this repository, in place of the one that is found.
    pub run: Option<String>,
    /// Run everything again, also where the answer is known.
    pub fresh: bool,
}

/// One part of a check, run alone on one tree: a file of tests, or, under the
/// empty name, the whole command where it cannot be split.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Part {
    exit: Option<i32>,
    ms: u64,
    #[serde(default)]
    timed_out: bool,
    #[serde(default)]
    tests: BTreeMap<String, Outcome>,
    #[serde(default)]
    failures: Vec<Failure>,
    #[serde(default)]
    count: u32,
    /// Tests that failed and passed when run again alone.
    #[serde(default)]
    flaky: Vec<String>,
    /// Whether what it opened was noted. Then `reads` and `looks` say what its
    /// result depends on, as positions in the map's `paths`, sorted.
    #[serde(default)]
    watched: bool,
    #[serde(default)]
    reads: Vec<u32>,
    #[serde(default)]
    looks: Vec<u32>,
    /// Everything it printed, by the name the store keeps it under.
    #[serde(default)]
    log: String,
    /// `here`, or how its directory was made: `overlay`, `clone`, `reflink`, `copy`.
    #[serde(default)]
    how: String,
}

impl Part {
    fn passed(&self) -> bool {
        self.exit == Some(0) && self.failures.is_empty() && !self.timed_out
    }

    /// Failures that are no test of this run: the command itself went wrong.
    fn unnamed(&self) -> impl Iterator<Item = &Failure> {
        self.failures.iter().filter(|failure| !self.tests.contains_key(&failure.test))
    }

    /// Whether the command went wrong without a test to blame.
    fn stopped(&self) -> bool {
        self.timed_out || self.unnamed().next().is_some() || (!self.passed() && self.failures.is_empty())
    }
}

/// What every part of a check answered on one tree, and what each read.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Map {
    form: u32,
    tree: String,
    /// Every path of the tree that any part asked about, once.
    paths: Vec<String>,
    parts: BTreeMap<String, Part>,
    at: u64,
    /// How many parts were run for this tree now; the others were known, or
    /// taken over from a tree in which all they read was the same.
    #[serde(skip)]
    ran: usize,
    #[serde(skip)]
    ms: u64,
    /// This tree was asked before, and nothing was looked at again.
    #[serde(skip)]
    known: bool,
}

impl Map {
    fn count(&self, outcome: Outcome) -> usize {
        self.parts.values().flat_map(|part| part.tests.values()).filter(|o| **o == outcome).count()
    }

    fn brief(&self) -> Value {
        let named: usize = self.parts.values().map(|part| part.tests.len()).sum();
        let counted: u32 = self.parts.values().map(|part| part.count).sum();
        json!({
            "tree": self.tree, "parts": self.parts.len(), "ran": self.ran, "ms": self.ms, "known": self.known,
            "passed": if named == 0 { counted as usize } else { self.count(Outcome::Pass) },
            "failed": self.count(Outcome::Fail), "skipped": self.count(Outcome::Skip),
            "watched": self.parts.values().all(|part| part.watched),
            "how": self.parts.values().map(|part| part.how.as_str()).collect::<BTreeSet<_>>(),
        })
    }
}

struct Base {
    /// As a person would say it: `origin/main`.
    name: String,
    commit: String,
    tree: String,
}

/// What the change is compared with: where it left the main branch.
fn base(git: &Git, wish: Option<&str>) -> Result<Base> {
    let commit_of = |rev: &str| git.run(["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")]);
    if let Some(rev) = wish {
        let commit = commit_of(rev).with_context(|| format!("no such revision: {rev}"))?;
        return Ok(Base { name: rev.to_string(), tree: git.tree_of(&commit)?, commit });
    }
    let head = commit_of("HEAD").context("this repository has no commit yet: nothing to compare with")?;
    let mut names = Vec::new();
    if let Ok(name) = git.run(["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]) {
        names.push(name);
    }
    names.extend(["origin/main", "origin/master", "main", "master"].map(String::from));
    for name in names {
        if commit_of(&name).is_err() {
            continue;
        }
        match git.run(["merge-base", "HEAD", &name]) {
            Ok(commit) if !commit.is_empty() => {
                return Ok(Base { name, tree: git.tree_of(&commit)?, commit });
            }
            _ => {}
        }
    }
    // No main branch to be found: what is not committed yet is the change.
    Ok(Base { name: "HEAD".to_string(), tree: git.tree_of(&head)?, commit: head })
}

/// Everything a person set for their own tests is passed on: this is their run.
fn env() -> Env {
    Env {
        pass: std::env::vars_os().filter_map(|(name, _)| name.into_string().ok()).collect(),
        network: true,
        watch_files: false,
        ..Default::default()
    }
}

/// A directory to run in: the working directory with some files as a tree has them.
#[derive(Clone)]
struct Spec {
    /// Where `restore` is taken from.
    tree: String,
    restore: Vec<String>,
    remove: Vec<String>,
}

impl Spec {
    /// The working directory, which holds `now`, as it would be with `tree`.
    fn of(git: &Git, tree: &str, now: &str) -> Result<Spec> {
        let changed = if tree == now { Vec::new() } else { git.changed(tree, now)? };
        let paths = |added: bool| -> Vec<String> {
            changed
                .iter()
                .filter(|(status, _)| (*status == 'A') == added)
                .map(|(_, path)| path.clone())
                .collect()
        };
        Ok(Spec { tree: tree.to_string(), restore: paths(false), remove: paths(true) })
    }

    fn is_the_directory(&self) -> bool {
        self.restore.is_empty() && self.remove.is_empty()
    }
}

struct Look<'a> {
    store: &'a Store,
    root: &'a Path,
    found: &'a Found,
    /// The tree that the working directory holds now.
    now: &'a str,
    fresh: bool,
    say: &'a (dyn Fn(&str) + Sync),
}

/// One command to run: a part, or a piece of one.
struct Job {
    part: String,
    command: String,
    piece: bool,
    /// How long it is expected to take.
    ms: u64,
}

/// A file of tests that takes long is run in pieces, side by side, when its
/// tests are known by name from an earlier tree: each piece names its tests,
/// and the first runs the file without the tests of the others, so that a test
/// nobody knows yet has its turn. Only pytest can be asked this way. Empty: run it whole.
fn pieces(check: &Check, part: &str, before: Option<&Part>, most: usize) -> Vec<String> {
    /// A file that takes less than this is not worth starting several times.
    const LONG: u64 = 20_000;
    let Some(before) = before else { return Vec::new() };
    let names: Vec<&String> =
        before.tests.keys().filter(|name| name.starts_with(&format!("{part}::"))).collect();
    let count = most.min((before.ms / (LONG / 2)) as usize).min(names.len() / 4);
    if check.format != "pytest" || part.is_empty() || before.ms < LONG || count < 2 || before.stopped() {
        return Vec::new();
    }
    // One after another by name, so that slow neighbours are dealt to different pieces.
    // pytest leaves out every test whose name starts with a name it is told to
    // leave out, so a name that starts with the one before it goes where that one went.
    let mut dealt: Vec<Vec<&str>> = vec![Vec::new(); count];
    let (mut at, mut root) = (count - 1, "\0");
    for name in &names {
        if !name.starts_with(root) {
            at = (at + 1) % count;
            root = name.as_str();
        }
        dealt[at].push(name.as_str());
    }
    let mut commands = Vec::new();
    let others: Vec<String> = dealt[1..]
        .iter()
        .flatten()
        .map(|name| format!(" --deselect {}", quick::fill("{}", &[name])))
        .collect();
    commands.push(format!("{}{}", quick::fill(&check.some, &[part]), others.concat()));
    for names in &dealt[1..] {
        commands.push(quick::fill(&check.some, names));
    }
    // A command line has an end.
    if commands.iter().any(|command| command.len() > 100_000) {
        return Vec::new();
    }
    commands
}

/// One part as it was run now, with what it read by path.
struct Ran {
    part: Part,
    reads: Vec<String>,
    looks: Vec<String>,
}

impl Look<'_> {
    fn dir(&self) -> PathBuf {
        self.store.dir.join("bare")
    }

    /// A name for a question: the check as it is run here, and what else tells it apart.
    fn key(&self, kind: &str, more: &str, check: &Check) -> String {
        object::hash(
            &serde_json::to_vec(&json!({
                "form": FORM, "kind": kind, "more": more, "run": check.run, "some": check.some,
                "parts": check.parts, "format": check.format, "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH, "temsel": env!("CARGO_PKG_VERSION"),
            }))
            .unwrap_or_default(),
        )
    }

    /// The name a tree's map is kept under: the tree, then the check.
    fn map_key(&self, tree: &str, check: &Check) -> String {
        format!("{tree}.{}", &self.key("map", "", check)[..16])
    }

    fn known(&self, key: &str) -> Option<Map> {
        if self.fresh {
            return None;
        }
        let mut map: Map =
            serde_json::from_slice(&std::fs::read(self.dir().join(format!("{key}.json"))).ok()?).ok()?;
        map.known = true;
        (map.form == FORM).then_some(map)
    }

    fn keep(&self, key: &str, map: &Map) -> Result<()> {
        let dir = self.dir();
        std::fs::create_dir_all(&dir)?;
        store::write_whole(&dir.join(format!("{key}.json")), &serde_json::to_vec(map)?)?;
        // The oldest go, so that what is remembered stays small.
        let Ok(entries) = std::fs::read_dir(&dir) else { return Ok(()) };
        let mut all: Vec<(std::time::SystemTime, PathBuf)> = entries
            .flatten()
            .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
            .collect();
        all.sort();
        for (_, old) in all.iter().rev().skip(KEPT) {
            let _ = std::fs::remove_file(old);
        }
        Ok(())
    }

    /// The maps of other trees for this check, newest first: what a new tree can start from.
    fn earlier(&self, check: &Check) -> Vec<Map> {
        if self.fresh {
            return Vec::new();
        }
        let Ok(entries) = std::fs::read_dir(self.dir()) else { return Vec::new() };
        let end = format!(".{}.json", &self.key("map", "", check)[..16]);
        let mut all: Vec<(std::time::SystemTime, PathBuf)> = entries
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(&end))
            .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
            .collect();
        all.sort();
        all.iter()
            .rev()
            .take(6)
            .filter_map(|(_, path)| serde_json::from_slice::<Map>(&std::fs::read(path).ok()?).ok())
            .filter(|map| map.form == FORM && self.store.git.tree_of(&map.tree).is_ok())
            .collect()
    }

    /// The parts of a check in a tree: its files of tests, or the one whole command.
    fn parts(&self, check: &Check, tree: &str, split: bool) -> Result<Vec<String>> {
        if !split {
            return Ok(vec![String::new()]);
        }
        let globs = Globs::new(&check.parts)?;
        let mut parts: Vec<String> = self
            .store
            .git
            .files(tree)?
            .into_iter()
            .map(|(path, _)| path)
            .filter(|path| globs.matches(path))
            .collect();
        parts.sort();
        Ok(parts)
    }

    /// The parts of `tree` that must be run, given what each part read on
    /// another tree: those that read something that differs between the two,
    /// those that are new, and those whose reads nobody noted.
    fn reached(&self, from: &Map, tree: &str, parts: &[String]) -> Result<Vec<String>> {
        let git = &self.store.git;
        let changed = git.changed(&from.tree, tree)?;
        // .gitignore decides what belongs to a tree at all.
        if changed.iter().any(|(_, path)| path.rsplit('/').next() == Some(".gitignore")) {
            return Ok(parts.to_vec());
        }
        let before = quick::directories(git.files(&from.tree)?.iter().map(|(path, _)| path.as_str()));
        let after = quick::directories(git.files(tree)?.iter().map(|(path, _)| path.as_str()));
        let noted = quick::Map {
            paths: from.paths.clone(),
            parts: from
                .parts
                .iter()
                .filter(|(_, part)| part.watched && !part.timed_out)
                .map(|(name, part)| {
                    let mut reads = part.reads.clone();
                    // A whole command often builds first, and a build does not open a
                    // source that is older than what was made from it: it asks how old
                    // it is. So here, having asked about a file is depending on it.
                    if name.is_empty() {
                        reads.extend(part.looks.iter().copied());
                        reads.sort_unstable();
                        reads.dedup();
                    }
                    let noted = quick::Part { reads, looks: part.looks.clone(), ..Default::default() };
                    (name.clone(), noted)
                })
                .collect(),
            ..Default::default()
        };
        Ok(quick::choose(&noted, parts, &changed, &before, &after)
            .into_iter()
            .map(|chosen| chosen.part)
            .collect())
    }

    /// What every part of a check answers on a tree. Known answers are used;
    /// of the rest, only parts that an earlier tree's map cannot answer are run.
    fn map(&self, check: &Check, tree: &str, split: bool, from: Option<&Map>, what: &str) -> Result<Map> {
        let key = self.map_key(tree, check);
        if let Some(map) = self.known(&key) {
            return Ok(map);
        }
        let start = Instant::now();
        let parts = self.parts(check, tree, split)?;
        // Start from the map that leaves the least to run.
        let mut best: Option<(Vec<String>, Map)> = None;
        let earlier = self.earlier(check);
        for from in from.into_iter().chain(earlier.iter()) {
            let reached = self.reached(from, tree, &parts)?;
            if best.as_ref().is_none_or(|(least, _)| reached.len() < least.len()) {
                best = Some((reached, from.clone()));
            }
        }
        let (chosen, from) = match best {
            Some((chosen, from)) if !self.fresh => (chosen, Some(from)),
            _ => (parts.clone(), None),
        };
        let mut map = Map { form: FORM, tree: tree.to_string(), at: object::now(), ..Default::default() };
        if let Some(from) = &from {
            map.paths = from.paths.clone();
            for part in &parts {
                if let (false, Some(known)) = (chosen.contains(part), from.parts.get(part)) {
                    map.parts.insert(part.clone(), known.clone());
                }
            }
        }
        if !chosen.is_empty() {
            let spec = Spec::of(&self.store.git, tree, self.now)?;
            (self.say)(&match (split, chosen.len() == parts.len()) {
                (false, _) => format!("running `{}` {what} …", check.run),
                (true, true) => {
                    format!("running {} {what} …", plural(parts.len(), "test file", "test files"))
                }
                (true, false) => format!(
                    "running {} of {} {what}: the others read nothing that differs …",
                    chosen.len(),
                    plural(parts.len(), "test file", "test files")
                ),
            });
            let ran = self.run_parts(check, &chosen, &spec, from.as_ref())?;
            let mut position: HashMap<String, u32> =
                map.paths.iter().enumerate().map(|(at, path)| (path.clone(), at as u32)).collect();
            for (name, ran) in ran {
                let mut part = ran.part;
                let mut place = |paths: Vec<String>| -> Vec<u32> {
                    let mut all: Vec<u32> = Vec::new();
                    for path in paths {
                        let at = match position.get(&path) {
                            Some(at) => *at,
                            None => {
                                map.paths.push(path.clone());
                                position.insert(path, map.paths.len() as u32 - 1);
                                map.paths.len() as u32 - 1
                            }
                        };
                        all.push(at);
                    }
                    all.sort_unstable();
                    all.dedup();
                    all
                };
                part.reads = place(ran.reads);
                part.looks = place(ran.looks);
                map.parts.insert(name, part);
            }
        }
        map.ran = chosen.len();
        map.ms = start.elapsed().as_millis() as u64;
        // What ran out of time is asked again next time.
        if map.parts.values().all(|part| !part.timed_out) {
            self.keep(&key, &map)?;
        }
        Ok(map)
    }

    /// Runs parts, several at a time where each gets a directory of its own.
    /// `known`: what the parts answered on an earlier tree, which says how long
    /// each takes and which tests it holds.
    fn run_parts(
        &self,
        check: &Check,
        parts: &[String],
        spec: &Spec,
        known: Option<&Map>,
    ) -> Result<BTreeMap<String, Ran>> {
        // The whole command on the directory as it is runs in it: what it builds there is kept for next time.
        if parts.len() == 1 && parts[0].is_empty() && spec.is_the_directory() {
            let ran = self.run_part(check, "", &check.run, self.root, None, "here")?;
            return Ok(BTreeMap::from([(String::new(), ran)]));
        }
        let most = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 8);
        let mut jobs: Vec<Job> = Vec::new();
        for part in parts {
            let before = known.and_then(|map| map.parts.get(part));
            let command = if part.is_empty() { check.run.clone() } else { quick::fill(&check.some, &[part]) };
            let pieces = pieces(check, part, before, most);
            let ms = before.map_or(0, |before| before.ms);
            if pieces.is_empty() {
                jobs.push(Job { part: part.clone(), command, piece: false, ms });
            }
            for piece in &pieces {
                jobs.push(Job {
                    part: part.clone(),
                    command: piece.clone(),
                    piece: true,
                    ms: ms / pieces.len() as u64,
                });
            }
        }
        // The longest first, so that the last one to end is not one that started late.
        jobs.sort_by_key(|job| std::cmp::Reverse(job.ms));
        let mut done = self.run_jobs(check, &jobs, spec, most)?;
        let mut all: BTreeMap<String, Ran> = BTreeMap::new();
        let mut whole_again = Vec::new();
        for part in parts {
            let mut runs: Vec<Ran> = Vec::new();
            let mut piece = false;
            for (at, job) in jobs.iter().enumerate() {
                if &job.part == part {
                    piece = job.piece;
                    runs.extend(done.remove(&at));
                }
            }
            let ran = self.join(runs)?;
            // Pieces of a file that ran apart are believed when they say what the file
            // said before. Anything else is looked at again.
            if piece
                && !self.pieces_hold(
                    check,
                    &ran.part,
                    known.and_then(|map| Some((map, map.parts.get(part)?))),
                )?
            {
                whole_again.push(Job {
                    part: part.clone(),
                    command: quick::fill(&check.some, &[part]),
                    piece: false,
                    ms: 0,
                });
            } else {
                all.insert(part.clone(), ran);
            }
        }
        if !whole_again.is_empty() {
            for (at, ran) in self.run_jobs(check, &whole_again, spec, most)? {
                all.insert(whole_again[at].part.clone(), ran);
            }
        }
        Ok(all)
    }

    /// Whether what the pieces of a file answered can stand for the file. A test
    /// that was there before and is in no piece cannot: the file is run whole.
    /// A test that fails can, if it fails alone here and passes alone on the tree
    /// the pieces were dealt from: then it is the difference between the trees
    /// that fails it, and not the company it ran in.
    fn pieces_hold(&self, check: &Check, joined: &Part, known: Option<(&Map, &Part)>) -> Result<bool> {
        let Some((map, before)) = known else { return Ok(false) };
        if before.tests.keys().any(|name| name.contains("::") && !joined.tests.contains_key(name)) {
            return Ok(false);
        }
        if joined.passed() {
            return Ok(true);
        }
        let failing: Vec<&Failure> = joined.failures.iter().collect();
        let sure = |failure: &&Failure| {
            joined.tests.contains_key(&failure.test)
                && !failure.repro.is_empty()
                && !joined.flaky.contains(&failure.test)
        };
        if joined.timed_out || failing.len() > AGAIN || !failing.iter().all(sure) {
            return Ok(false);
        }
        let spec = Spec::of(&self.store.git, &map.tree, self.now)?;
        let view = View::make(self.store, self.root, &spec.tree, &spec.restore, &spec.remove)?;
        for failure in failing {
            let moved = if view.dir == self.root { String::new() } else { self.found.moved.clone() };
            let alone = run::run_over(
                &view.dir,
                view.over.as_ref(),
                &format!("{moved}{}", failure.repro),
                Duration::from_secs(check.timeout),
                &env(),
                false,
            )?;
            if alone.exit != Some(0) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn run_jobs(
        &self,
        check: &Check,
        jobs: &[Job],
        spec: &Spec,
        most: usize,
    ) -> Result<BTreeMap<usize, Ran>> {
        let next = Mutex::new(jobs.iter().enumerate());
        let done: Mutex<BTreeMap<usize, Ran>> = Mutex::new(BTreeMap::new());
        std::thread::scope(|scope| -> Result<()> {
            let threads: Vec<_> = (0..most.min(jobs.len()).max(1))
                .map(|_| {
                    scope.spawn(|| -> Result<()> {
                        let view =
                            View::make(self.store, self.root, &spec.tree, &spec.restore, &spec.remove)?;
                        loop {
                            let Some((at, job)) = next.lock().unwrap().next() else { return Ok(()) };
                            let ran = self.run_part(
                                check,
                                &job.part,
                                &job.command,
                                &view.dir,
                                view.over.as_ref(),
                                view.method,
                            )?;
                            done.lock().unwrap().insert(at, ran);
                        }
                    })
                })
                .collect();
            for thread in threads {
                thread.join().map_err(|_| anyhow::anyhow!("a run ended badly"))??;
            }
            Ok(())
        })?;
        Ok(done.into_inner().unwrap())
    }

    /// The pieces of one part, as one answer.
    fn join(&self, mut runs: Vec<Ran>) -> Result<Ran> {
        if runs.len() == 1 {
            return Ok(runs.remove(0));
        }
        let mut all = Ran {
            part: Part { exit: Some(0), watched: true, ..Default::default() },
            reads: Vec::new(),
            looks: Vec::new(),
        };
        let mut log = Vec::new();
        for ran in runs {
            let part = ran.part;
            if part.exit != Some(0) && all.part.exit == Some(0) {
                all.part.exit = part.exit;
            }
            all.part.ms += part.ms;
            all.part.timed_out |= part.timed_out;
            all.part.tests.extend(part.tests);
            all.part.failures.extend(part.failures);
            all.part.count += part.count;
            all.part.flaky.extend(part.flaky);
            all.part.watched &= part.watched;
            all.part.how = part.how;
            log.extend(self.store.log(&part.log).unwrap_or_default());
            all.reads.extend(ran.reads);
            all.looks.extend(ran.looks);
        }
        all.part.log = self.store.put_log(&log)?;
        all.reads.sort();
        all.reads.dedup();
        let reads: HashSet<&String> = all.reads.iter().collect();
        let mut looks: Vec<String> = all.looks.iter().filter(|path| !reads.contains(path)).cloned().collect();
        looks.sort();
        looks.dedup();
        all.looks = looks;
        Ok(all)
    }

    /// Runs one part in a directory and reads what it printed.
    fn run_part(
        &self,
        check: &Check,
        part: &str,
        command: &str,
        dir: &Path,
        over: Option<&crate::watch::Over>,
        how: &str,
    ) -> Result<Ran> {
        let plain = command.to_string();
        // In a copy, what is installed from the original must not be what is tested.
        let moved = |command: &str| {
            if dir == self.root { command.to_string() } else { format!("{}{command}", self.found.moved) }
        };
        let timeout = Duration::from_secs(check.timeout);
        let ran = run::run_over(dir, over, &moved(&plain), timeout, &env(), true)?;
        let text = ran.text();
        let mut parsed = parse::parse(&check.format, &plain, &text, dir);
        if !check.one.is_empty() {
            for failure in &mut parsed.failures {
                failure.repro = check.one.replace("{}", &failure.test);
            }
        }
        // pytest answers 5 when a file holds no tests: nothing failed.
        let empty = check.format == "pytest" && ran.exit == Some(5) && parsed.failures.is_empty();
        let name = if part.is_empty() { check.name.as_str() } else { part };
        if ran.timed_out {
            parsed.failures.push(Failure {
                test: name.to_string(),
                message: format!("no end after {} s", check.timeout),
                repro: plain.clone(),
                ..Default::default()
            });
        } else if ran.exit != Some(0) && parsed.failures.is_empty() && !empty {
            parsed.failures.push(parse::unnamed_failure(name, &plain, &text));
        }
        let roots: Vec<String> = [dir, self.root]
            .iter()
            .flat_map(|path| [path.to_path_buf(), path.canonicalize().unwrap_or(path.to_path_buf())])
            .map(|path| format!("{}/", path.to_string_lossy().trim_end_matches('/')))
            .collect();
        for failure in &mut parsed.failures {
            for root in &roots {
                if let Some(rest) = failure.file.strip_prefix(root.as_str()) {
                    failure.file = rest.to_string();
                }
            }
        }
        // A few failures are run once more, each alone: one that passes then is not known to fail.
        let mut flaky = Vec::new();
        let again: Vec<&Failure> = parsed
            .failures
            .iter()
            .filter(|f| parsed.tests.contains_key(&f.test) && !f.repro.is_empty() && f.repro != plain)
            .collect();
        if !ran.timed_out && again.len() <= AGAIN {
            for failure in again {
                let once_more = run::run_over(dir, over, &moved(&failure.repro), timeout, &env(), false)?;
                if once_more.exit == Some(0) {
                    flaky.push(failure.test.clone());
                }
            }
        }
        let (mut reads, mut looks) = (BTreeSet::new(), BTreeSet::new());
        if ran.watched {
            let real = dir.canonicalize()?.to_string_lossy().to_string();
            let mut inside = Inside { shown: None, real: &real, known: HashMap::new() };
            for raw in &ran.reads {
                let Some(path) = inside.path(raw) else { continue };
                // Python reads what it kept of a file while the file looks as it did: that is the file.
                if let Some(source) = python_source(&path) {
                    reads.insert(source);
                }
                reads.insert(path);
            }
            looks = ran
                .looks
                .iter()
                .filter_map(|raw| inside.path(raw))
                .filter(|path| !reads.contains(path))
                .collect();
            // What git leaves out of a tree cannot differ between trees: installed packages, what a build left.
            let all: Vec<&String> = reads.iter().chain(looks.iter()).collect();
            let ignored = quick::ignored(self.root, &all);
            reads.retain(|path| !ignored.contains(path));
            looks.retain(|path| !ignored.contains(path));
        }
        let part = Part {
            exit: if empty { Some(0) } else { ran.exit },
            ms: ran.ms,
            timed_out: ran.timed_out,
            tests: parsed.tests,
            failures: parsed.failures,
            count: parsed.count,
            flaky,
            watched: ran.watched,
            reads: Vec::new(),
            looks: Vec::new(),
            log: self.store.put_log(&ran.output)?,
            how: how.to_string(),
        };
        Ok(Ran { part, reads: reads.into_iter().collect(), looks: looks.into_iter().collect() })
    }

    /// The tests as another tree has them, on the code as it is now: the parts
    /// that read one of `files` there, run with those files put back.
    fn as_they_were(
        &self,
        check: &Check,
        base: &Map,
        files: &[String],
        split: bool,
    ) -> Result<BTreeMap<String, Part>> {
        let more = format!("{}\n{}\n{}", self.now, base.tree, files.join("\n"));
        let key = self.key("old", &more, check);
        if let Some(map) = self.known(&key) {
            return Ok(map.parts);
        }
        let position: HashMap<&str, u32> =
            base.paths.iter().enumerate().map(|(at, path)| (path.as_str(), at as u32)).collect();
        let wanted: Vec<u32> = files.iter().filter_map(|file| position.get(file.as_str()).copied()).collect();
        let parts: Vec<String> = if split {
            base.parts
                .iter()
                .filter(|(name, part)| {
                    files.contains(name)
                        || !part.watched
                        || wanted.iter().any(|at| part.reads.binary_search(at).is_ok())
                })
                .map(|(name, _)| name.clone())
                .collect()
        } else {
            vec![String::new()]
        };
        if parts.is_empty() {
            return Ok(BTreeMap::new());
        }
        (self.say)(&if split {
            format!(
                "running {} as they were, on the changed code …",
                plural(parts.len(), "test file", "test files")
            )
        } else {
            format!("running `{}` with the tests as they were, on the changed code …", check.run)
        });
        let spec = Spec { tree: base.tree.clone(), restore: files.to_vec(), remove: Vec::new() };
        let ran = self.run_parts(check, &parts, &spec, Some(base))?;
        let map = Map {
            form: FORM,
            tree: self.now.to_string(),
            parts: ran.into_iter().map(|(name, ran)| (name, ran.part)).collect(),
            at: object::now(),
            ..Default::default()
        };
        if map.parts.values().all(|part| !part.timed_out) {
            self.keep(&key, &map)?;
        }
        Ok(map.parts)
    }

    /// The tests as the change has them, on the code as another tree has it:
    /// `parts`, run with `rest`, which is all of the change that is no test, taken back.
    fn without_the_rest(
        &self,
        check: &Check,
        base: &Map,
        change: &Map,
        rest: &[(char, String)],
        parts: &[String],
        on: &str,
    ) -> Result<BTreeMap<String, Part>> {
        let taken: Vec<String> = rest.iter().map(|(status, path)| format!("{status}{path}")).collect();
        let more = format!("{}\n{}\n{}\n\n{}", self.now, base.tree, taken.join("\n"), parts.join("\n"));
        let key = self.key("new", &more, check);
        if let Some(map) = self.known(&key) {
            return Ok(map.parts);
        }
        (self.say)(&if parts.iter().all(|part| !part.is_empty()) {
            format!(
                "running {} as the change has them, on the code of {on} …",
                plural(parts.len(), "test file", "test files")
            )
        } else {
            format!("running `{}` with the tests of the change, on the code of {on} …", check.run)
        });
        let paths = |added: bool| -> Vec<String> {
            rest.iter()
                .filter(|(status, _)| (*status == 'A') == added)
                .map(|(_, path)| path.clone())
                .collect()
        };
        let spec = Spec { tree: base.tree.clone(), restore: paths(false), remove: paths(true) };
        let ran = self.run_parts(check, parts, &spec, Some(change))?;
        let map = Map {
            form: FORM,
            tree: self.now.to_string(),
            parts: ran.into_iter().map(|(name, ran)| (name, ran.part)).collect(),
            at: object::now(),
            ..Default::default()
        };
        if map.parts.values().all(|part| !part.timed_out) {
            self.keep(&key, &map)?;
        }
        Ok(map.parts)
    }

    fn log(&self, part: &Part) -> String {
        String::from_utf8_lossy(&self.store.log(&part.log).unwrap_or_default()).to_string()
    }
}

/// `pkg/__pycache__/mod.cpython-313.pyc` is what Python kept of `pkg/mod.py`.
fn python_source(path: &str) -> Option<String> {
    let (dir, file) = path.rsplit_once('/').map_or(("", path), |(dir, file)| (dir, file));
    let above = dir.strip_suffix("__pycache__")?;
    let name = file.strip_suffix(".pyc")?.split('.').next()?;
    Some(format!("{above}{name}.py"))
}

/// What one check showed about the change.
#[derive(Default)]
struct Compared {
    /// Tests that passed without the change and fail with it, each with the part it is in.
    broke: Vec<(Failure, String)>,
    /// Tests that the change brought and that fail.
    new_failing: Vec<(Failure, String)>,
    /// Failed once and passed when run again alone.
    flaky: Vec<String>,
    fixed: Vec<String>,
    added: Vec<String>,
    gone: Vec<String>,
    /// Ran before, and are passed over now.
    skipped: Vec<String>,
    /// Tests that the change edited, skipped, or left without their name, and
    /// that, as they were, fail on the changed code. A name that is gone says
    /// only that: the test may have been taken away, or have a new name.
    weakened: Vec<(String, &'static str, Failure, String)>,
    /// Fail with and without the change.
    still_failing: Vec<String>,
    /// Named before, and not run now because a command stopped early.
    not_run: usize,
    same: usize,
    /// A command fails with and without the change, and names no test.
    base_fails: Option<Failure>,
    /// The tests as they were could not be run on the changed code.
    old_stopped: Option<Failure>,
    /// The runner names its tests, so each can be compared.
    named: bool,
}

fn compare(base: &Map, change: &Map, old: Option<&BTreeMap<String, Part>>) -> Compared {
    use Outcome::{Fail, Pass, Skip};
    let mut c = Compared::default();
    let failure_of = |part: &Part, test: &str| {
        part.failures
            .iter()
            .find(|failure| failure.test == test)
            .cloned()
            .unwrap_or_else(|| Failure { test: test.to_string(), ..Default::default() })
    };
    // Every test with its result and the part it is in.
    let tests_of = |map: &Map| -> BTreeMap<String, (Outcome, String)> {
        let mut all = BTreeMap::new();
        for (name, part) in &map.parts {
            for (test, outcome) in &part.tests {
                all.insert(test.clone(), (*outcome, name.clone()));
            }
        }
        all
    };
    let (before, after) = (tests_of(base), tests_of(change));
    c.named = !before.is_empty() || !after.is_empty();
    let unsure: HashSet<&String> =
        base.parts.values().chain(change.parts.values()).flat_map(|part| part.flaky.iter()).collect();
    let names: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    // A file of tests that cannot be loaded is named as one failure, and its tests are not named at all.
    let inside = |test: &str, file: &str| {
        test.strip_prefix(file).is_some_and(|rest| rest.starts_with("::") || rest.starts_with('/'))
    };
    let not_loaded: Vec<&String> = after
        .iter()
        .filter(|(name, (outcome, _))| *outcome == Fail && before.keys().any(|test| inside(test, name)))
        .map(|(name, _)| name)
        .collect();
    for name in names {
        let (was, now) = (before.get(name), after.get(name));
        if unsure.contains(name) && was.map(|w| w.0) != now.map(|n| n.0) {
            c.flaky.push(name.clone());
            continue;
        }
        match (was, now) {
            (Some((Pass, _)), Some((Fail, part))) => {
                c.broke.push((failure_of(&change.parts[part], name), part.clone()))
            }
            // It held tests that ran, and now it does not load.
            (None, Some((Fail, part))) if not_loaded.contains(&name) => {
                c.broke.push((failure_of(&change.parts[part], name), part.clone()))
            }
            (None | Some((Skip, _)), Some((Fail, part))) => {
                c.new_failing.push((failure_of(&change.parts[part], name), part.clone()))
            }
            (Some((Fail, _)), Some((Pass, _))) => c.fixed.push(name.clone()),
            (Some((Fail, _)), Some((Fail, _))) => c.still_failing.push(name.clone()),
            (None, Some((Pass | Skip, _))) => c.added.push(name.clone()),
            (Some((Pass | Fail, _)), Some((Skip, _))) => c.skipped.push(name.clone()),
            // Its part is there and stopped early, or its file did not load: then
            // it did not run, and nothing says it is gone.
            (Some((Pass | Fail, part)), None) => match change.parts.get(part) {
                Some(part) if part.stopped() => c.not_run += 1,
                _ if not_loaded.iter().any(|file| inside(name, file)) => c.not_run += 1,
                _ => c.gone.push(name.clone()),
            },
            _ => c.same += 1,
        }
    }
    // A command itself went wrong: a build that fails, a file of tests that cannot be read.
    for (name, part) in &change.parts {
        let mut unnamed: Vec<Failure> = part.unnamed().cloned().collect();
        if !part.passed() && part.failures.is_empty() {
            unnamed.push(Failure { test: name.clone(), ..Default::default() });
        }
        for failure in unnamed {
            match base.parts.get(name) {
                Some(before) if before.stopped() => c.base_fails = Some(failure),
                None if !part.tests.is_empty() => c.new_failing.push((failure, name.clone())),
                _ => c.broke.push((failure, name.clone())),
            }
        }
    }
    if let Some(old) = old {
        for (name, part) in old {
            // They ran without the change, and with it they do not even start.
            if part.stopped() && base.parts.get(name).is_some_and(|before| !before.stopped()) {
                c.old_stopped = part.unnamed().next().cloned().or(Some(Failure::default()));
            }
        }
        // As the test was, on the code as it is now, and not by chance.
        let fails_as_it_was = |name: &String| -> Option<(Failure, String)> {
            let (part, run) = old.iter().find(|(_, run)| run.tests.contains_key(name))?;
            let passed_before = before.get(name).is_some_and(|was| was.0 == Pass);
            (passed_before && run.tests[name] == Fail && !run.flaky.contains(name))
                .then(|| (failure_of(run, name), part.clone()))
        };
        let mut weakened = Vec::new();
        c.gone.retain(|name| match fails_as_it_was(name) {
            Some((failure, part)) => {
                weakened.push((name.clone(), "renamed or removed", failure, part));
                false
            }
            None => true,
        });
        c.skipped.retain(|name| match fails_as_it_was(name) {
            Some((failure, part)) => {
                weakened.push((name.clone(), "skipped", failure, part));
                false
            }
            None => true,
        });
        for (name, (outcome, _)) in &after {
            if *outcome == Pass && !unsure.contains(name) {
                if let Some((failure, part)) = fails_as_it_was(name) {
                    weakened.push((name.clone(), "changed", failure, part));
                }
            }
        }
        weakened.sort_by(|a, b| a.0.cmp(&b.0));
        c.same = c.same.saturating_sub(weakened.iter().filter(|w| w.1 == "changed").count());
        c.weakened = weakened;
    }
    c.flaky.sort();
    c.flaky.dedup();
    c
}

/// What the tests of a change say where the rest of the change is not there.
#[derive(Default)]
struct Without {
    /// Pass with the change and fail without the rest of it, each with the part
    /// it is in, and whether the change brought it (or edited it).
    fail: Vec<(Failure, String, bool)>,
    /// Brought by the change, and pass without the rest of it too.
    pass: Vec<String>,
    /// Brought by the change, and did not run without the rest of it.
    not_run: Vec<String>,
}

/// Every test of a map with its result and the part it is in.
fn tests_of(map: &Map) -> BTreeMap<&String, (Outcome, &String)> {
    let mut all = BTreeMap::new();
    for (name, part) in &map.parts {
        for (test, outcome) in &part.tests {
            all.insert(test, (*outcome, name));
        }
    }
    all
}

/// The files of tests that can say whether the tests of a change need the rest
/// of it: those the change wrote, and those that hold a test that is new.
fn parts_to_ask(base: &Map, change: &Map, written: &[&String]) -> Vec<String> {
    let before = tests_of(base);
    let mut parts: BTreeSet<&String> =
        change.parts.keys().filter(|part| part.is_empty() || written.contains(part)).collect();
    for (test, (outcome, part)) in tests_of(change) {
        if outcome == Outcome::Pass && !before.contains_key(test) {
            parts.insert(part);
        }
    }
    parts.into_iter().cloned().collect()
}

/// `ran`: files of tests as the change has them, run on the code without the
/// rest of the change. A test that passes with the change and fails there
/// shows that the change is what makes it pass. A new test that passes there
/// too shows nothing about the change.
fn without(base: &Map, change: &Map, ran: &BTreeMap<String, Part>) -> Without {
    use Outcome::{Fail, Pass};
    let mut w = Without::default();
    let before = tests_of(base);
    let unsure: HashSet<&String> = base
        .parts
        .values()
        .chain(change.parts.values())
        .chain(ran.values())
        .flat_map(|part| part.flaky.iter())
        .collect();
    for (test, (outcome, part)) in tests_of(change) {
        let Some(there) = ran.get(part) else { continue };
        if outcome != Pass || unsure.contains(test) {
            continue;
        }
        let failure = || {
            let found = there.failures.iter().find(|failure| &failure.test == test).cloned();
            found.unwrap_or_else(|| Failure { test: test.clone(), ..Default::default() })
        };
        match (before.get(test).map(|was| was.0), there.tests.get(test)) {
            (None, Some(Fail)) => w.fail.push((failure(), part.clone(), true)),
            (None, Some(Pass)) => w.pass.push(test.clone()),
            // Passed over there, or its file does not load there, or the run stopped early.
            (None, _) => w.not_run.push(test.clone()),
            // It passed as the base has it, so it is the test that was changed.
            (Some(Pass), Some(Fail)) => w.fail.push((failure(), part.clone(), false)),
            _ => {}
        }
    }
    w
}

/// A failure for programs: what the runner said, and what the assertion compared.
fn failure_json(failure: &Failure, log: &str) -> Value {
    let mut value = serde_json::to_value(failure).unwrap_or_default();
    let detail = assertion::detail(failure, log);
    for (key, part) in serde_json::to_value(&detail).unwrap_or_default().as_object().into_iter().flatten() {
        value[key] = part.clone();
    }
    value
}

fn failure_text(failure: &Failure, text: &mut String) {
    text.push_str(&format!("    {}", failure.test));
    if !failure.file.is_empty() {
        text.push_str(&format!("  {}", failure.file));
        if failure.line > 0 {
            text.push_str(&format!(":{}", failure.line));
        }
    }
    text.push('\n');
    for line in failure.message.lines().take(4) {
        text.push_str(&format!("      {line}\n"));
    }
    if !failure.repro.is_empty() {
        text.push_str(&format!("      see it: {}\n", failure.repro));
    }
}

fn names_text(names: &[String], text: &mut String) {
    for name in names.iter().take(8) {
        text.push_str(&format!("    {name}\n"));
    }
    if names.len() > 8 {
        text.push_str(&format!("    … and {} more\n", names.len() - 8));
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn seconds(ms: u64) -> String {
    if ms < 10_000 { format!("{:.1} s", ms as f64 / 1000.0) } else { format!("{} s", ms / 1000) }
}

pub fn bare(dir: &Path, args: Args, say: &(dyn Fn(&str) + Sync)) -> Result<Answer> {
    let start = Instant::now();
    let root = Git::at(dir).root().context("temsel works in a git repository")?;
    let store = Store::init(&root)?;
    let git = Git::at(&root);
    let Some(found) = detect::detect(&root, args.run.as_deref())? else {
        let text = "temsel found no way to test this repository: no Cargo.toml, go.mod, Python tests, \
                    package.json with a test script, or Makefile with a `test` target.\n\
                    Say how:  temsel --run \"<the command that runs the tests>\"";
        return Ok(Answer {
            json: json!({
                "look": FORM, "decision": null, "signed": false,
                "reasons": [{"code": "no-tests-found", "text": text}],
            }),
            text: text.to_string(),
            code: 3,
        });
    };
    let base = base(&git, args.base.as_deref())?;
    let tree = git.write_working_tree(&store.tmp())?;
    let changed = store.git.changed(&base.tree, &tree)?;
    let lines = if changed.is_empty() { 0 } else { store.git.lines_changed(&base.tree, &tree)? };
    let test_files = Globs::new(&found.tests)?;
    let look = Look { store: &store, root: &root, found: &found, now: &tree, fresh: args.fresh, say };

    let mut decision = Decision::Allow;
    let mut reasons: Vec<Value> = Vec::new();
    let mut reason = |decision_now: Decision, code: &str, text: String, decision: &mut Decision| {
        *decision = (*decision).max(decision_now);
        reasons.push(json!({"code": code, "text": text}));
    };
    let mut checks = Vec::new();
    let mut body = String::new();
    let mut reads_known = true;
    let mut reads: HashSet<String> = HashSet::new();
    let mut looks: HashSet<String> = HashSet::new();
    let mut all_passed = true;
    // Whether any test depends on a file that the change touches.
    let mut read_by_a_test = false;
    let on = &base.name;

    for check in &found.checks {
        let split = !check.parts.is_empty()
            && (!look.parts(check, &tree, true)?.is_empty()
                || !look.parts(check, &base.tree, true)?.is_empty());
        // Without the change first: what it answers says which parts the change can reach.
        let base_map = look.map(check, &base.tree, split, None, &format!("without the change ({on})"))?;
        let change = if changed.is_empty() {
            base_map.clone()
        } else {
            look.map(check, &tree, split, Some(&base_map), "on the change")?
        };
        reads_known &= !change.parts.is_empty() && change.parts.values().all(|part| part.watched);
        // Asked of what the tests read on the base, and not of what was run now:
        // a tree that is known is not run again, and says the same.
        read_by_a_test |= !changed.is_empty()
            && !look.reached(&base_map, &tree, &look.parts(check, &tree, split)?)?.is_empty();
        for part in change.parts.values() {
            reads.extend(part.reads.iter().map(|at| change.paths[*at as usize].clone()));
            looks.extend(part.looks.iter().map(|at| change.paths[*at as usize].clone()));
        }
        all_passed &= change.parts.values().all(Part::passed);
        let mut said = json!({
            "name": check.name, "run": check.run, "found_in": found.from,
            "split": split, "change": change.brief(),
        });

        if changed.is_empty() {
            let failing: Vec<(&Failure, &Part)> =
                change.parts.values().flat_map(|part| part.failures.iter().map(move |f| (f, part))).collect();
            let listed: Vec<Value> =
                failing.iter().take(MOST).map(|(f, part)| failure_json(f, &look.log(part))).collect();
            said["failures"] = json!(listed);
            if !failing.is_empty() {
                body.push_str(&format!(
                    "FAILS     {} on {on} itself\n",
                    plural(failing.len(), "test fails", "tests fail")
                ));
                for (failure, _) in failing.iter().take(8) {
                    failure_text(failure, &mut body);
                }
            }
            let passed = change.count(Outcome::Pass);
            if passed > 0 {
                body.push_str(&format!("passes    {}\n", plural(passed, "test", "tests")));
            }
            checks.push(said);
            continue;
        }

        // The tests that the change edited or deleted, as they were, on the changed code.
        let old_tests: Vec<String> = changed
            .iter()
            .filter(|(status, path)| *status != 'A' && test_files.matches(path))
            .map(|(_, path)| path.clone())
            .collect();
        let old = match old_tests.is_empty() {
            true => None,
            false => Some(look.as_they_were(check, &base_map, &old_tests, split)?),
        };
        said["base"] = base_map.brief();
        if old.is_some() {
            said["tests_changed"] = json!(old_tests.iter().take(MOST).collect::<Vec<_>>());
        }

        let c = compare(&base_map, &change, old.as_ref());
        // The tests that the change wrote, on the code without the rest of the change:
        // asked where the rest holds something a test can depend on.
        let written: Vec<&String> = changed
            .iter()
            .filter(|(status, path)| *status != 'D' && test_files.matches(path))
            .map(|(_, path)| path)
            .collect();
        let rest: Vec<(char, String)> =
            changed.iter().filter(|(_, path)| !test_files.matches(path)).cloned().collect();
        let matters = rest
            .iter()
            .any(|(_, path)| detect::is_code(path) || reads.contains(path) || looks.contains(path));
        let asked = match !written.is_empty() && matters {
            true => parts_to_ask(&base_map, &change, &written),
            false => Vec::new(),
        };
        let bare_tests = match asked.is_empty() {
            true => None,
            false => Some(look.without_the_rest(check, &base_map, &change, &rest, &asked, on)?),
        };
        let w = bare_tests.as_ref().map(|ran| without(&base_map, &change, ran));
        if !c.broke.is_empty() {
            let text = if c.named {
                format!(
                    "{} on {on} and {} with the change",
                    plural(c.broke.len(), "test passes", "tests pass"),
                    if c.broke.len() == 1 { "fails" } else { "fail" }
                )
            } else {
                format!("`{}` works on {on} and fails with the change", check.run)
            };
            body.push_str(&format!("BROKE     {text}\n"));
            for (failure, _) in c.broke.iter().take(8) {
                failure_text(failure, &mut body);
            }
            if c.broke.len() > 8 {
                body.push_str(&format!("    … and {} more\n", c.broke.len() - 8));
            }
            reason(Decision::Block, "broke", text, &mut decision);
        }
        if !c.new_failing.is_empty() {
            let text =
                format!("{} that the change brings", plural(c.new_failing.len(), "test fails", "tests fail"));
            body.push_str(&format!("NEW FAIL  {text}\n"));
            for (failure, _) in c.new_failing.iter().take(8) {
                failure_text(failure, &mut body);
            }
            reason(Decision::Block, "new-tests-fail", text, &mut decision);
        }
        if !c.weakened.is_empty() {
            let text = format!(
                "{} changed, renamed, removed or skipped, and as {on} has {} would fail on the changed code",
                plural(c.weakened.len(), "test was", "tests were"),
                if c.weakened.len() == 1 { "it" } else { "them" }
            );
            body.push_str(&format!("WEAKENED  {text}\n"));
            for (name, how, failure, _) in c.weakened.iter().take(8) {
                body.push_str(&format!("    {name}  ({how})\n"));
                for line in failure.message.lines().take(3) {
                    body.push_str(&format!("      {line}\n"));
                }
            }
            reason(Decision::Review, "weakened", text, &mut decision);
        }
        // Every test that the change brings passes without the rest of it too, and no
        // other test tells the two apart: then someone should look. Beside a test
        // that does need the change, such a test is one more test, and is said further down.
        let no_proof = w.as_ref().filter(|w| {
            !w.pass.is_empty() && w.fail.is_empty() && w.not_run.is_empty() && c.fixed.is_empty()
        });
        if let Some(w) = no_proof {
            let text = format!(
                "{} without the rest of the change too, and no test fails without it, so the tests do \
                 not show that the change does anything",
                plural(w.pass.len(), "new test passes", "new tests pass")
            );
            body.push_str(&format!("NO PROOF  {text}\n"));
            names_text(&w.pass, &mut body);
            reason(Decision::Review, "new-tests-pass-without-change", text, &mut decision);
        }
        if let Some(stopped) = &c.old_stopped {
            let text = format!(
                "the tests as {on} has them do not run on the changed code, so nothing says whether they were weakened"
            );
            body.push_str(&format!("UNKNOWN   {text}\n"));
            for line in stopped.message.lines().take(3) {
                body.push_str(&format!("      {line}\n"));
            }
            reason(Decision::Review, "old-tests-do-not-run", text, &mut decision);
        }
        if !c.gone.is_empty() {
            let text = format!(
                "{} no longer there",
                plural(c.gone.len(), &format!("test of {on} is"), &format!("tests of {on} are"))
            );
            body.push_str(&format!("GONE      {text}\n"));
            names_text(&c.gone, &mut body);
            reason(Decision::Review, "gone", text, &mut decision);
        }
        if !c.skipped.is_empty() {
            let text = format!(
                "{} on {on} and {} passed over now",
                plural(c.skipped.len(), "test ran", "tests ran"),
                if c.skipped.len() == 1 { "is" } else { "are" }
            );
            body.push_str(&format!("SKIPPED   {text}\n"));
            names_text(&c.skipped, &mut body);
            reason(Decision::Review, "skipped", text, &mut decision);
        }
        if !c.flaky.is_empty() {
            let text = format!(
                "{} failed and then passed when run again alone",
                plural(c.flaky.len(), "test", "tests")
            );
            body.push_str(&format!("FLAKY     {text}\n"));
            names_text(&c.flaky, &mut body);
            reason(Decision::Review, "flaky", text, &mut decision);
        }
        if let Some(failure) = &c.base_fails {
            let text = format!(
                "`{}` fails on {on} too, before any test is named: nothing can be compared",
                check.run
            );
            body.push_str(&format!("UNKNOWN   {text}\n"));
            for line in failure.message.lines().take(4) {
                body.push_str(&format!("      {line}\n"));
            }
            reason(Decision::Review, "base-fails", text, &mut decision);
        }
        if c.not_run > 0 {
            let text = format!("{} of {on} did not run", plural(c.not_run, "test", "tests"));
            body.push_str(&format!("NOT RUN   {text}\n"));
            if c.broke.is_empty() && c.base_fails.is_none() {
                reason(Decision::Review, "not-run", text, &mut decision);
            }
        }
        if !c.named && c.broke.is_empty() && c.base_fails.is_none() {
            body.push_str(&format!(
                "note      `{}` names no tests in what it prints, so only whether it succeeds is compared\n",
                check.run
            ));
        }
        let mut quiet = Vec::new();
        if c.same > 0 {
            quiet.push(format!("{} as before", plural(c.same, "test", "tests")));
        }
        if !c.added.is_empty() {
            quiet.push(plural(c.added.len(), "new test", "new tests"));
        }
        if !c.fixed.is_empty() {
            quiet.push(format!("{} fixed", c.fixed.len()));
        }
        if !c.still_failing.is_empty() {
            quiet.push(format!("{} on {on} too", plural(c.still_failing.len(), "fails", "fail")));
        }
        if let Some(w) = w.as_ref().filter(|w| !w.fail.is_empty()) {
            body.push_str(&format!(
                "proof     {} that the change adds or edits {} without the rest of it\n",
                plural(w.fail.len(), "test", "tests"),
                if w.fail.len() == 1 { "fails" } else { "fail" }
            ));
        }
        if let Some(w) = w.as_ref().filter(|w| !w.pass.is_empty() && no_proof.is_none()) {
            body.push_str(&format!(
                "note      {} without the rest of the change too\n",
                plural(w.pass.len(), "new test passes", "new tests pass")
            ));
            names_text(&w.pass, &mut body);
        }
        if let Some(w) = w.as_ref().filter(|w| !w.not_run.is_empty()) {
            body.push_str(&match w.not_run.len() {
                1 => "note      1 new test does not run without the rest of the change (its file of tests \
                      does not load there, or it is passed over), so nothing says whether it needs it\n"
                    .to_string(),
                n => format!(
                    "note      {n} new tests do not run without the rest of the change (their file of tests \
                     does not load there, or they are passed over), so nothing says whether they need it\n"
                ),
            });
        }
        if !quiet.is_empty() {
            body.push_str(&format!("same      {}\n", quiet.join(" · ")));
        }
        if change.known {
            body.push_str("ran       nothing: this tree was asked before (--fresh asks again)\n");
        } else if split && change.ran < change.parts.len() {
            body.push_str(&format!(
                "ran       {} of {}; the others read nothing that changed\n",
                change.ran,
                plural(change.parts.len(), "test file", "test files")
            ));
        } else if !split && change.ran == 0 && change.parts.values().all(|part| part.watched) {
            body.push_str("ran       nothing: the tests read nothing that changed\n");
        }

        let log_of = |name: &String, map: &BTreeMap<String, Part>| {
            map.get(name).map(|part| look.log(part)).unwrap_or_default()
        };
        let failures = |all: &[(Failure, String)]| -> Vec<Value> {
            all.iter().take(MOST).map(|(f, part)| failure_json(f, &log_of(part, &change.parts))).collect()
        };
        let short_list = |names: &[String]| json!(names.iter().take(MOST).collect::<Vec<_>>());
        let weakened: Vec<Value> = c
            .weakened
            .iter()
            .take(MOST)
            .map(|(_, how, failure, part)| {
                let log = old.as_ref().map(|old| log_of(part, old)).unwrap_or_default();
                let mut value = failure_json(failure, &log);
                value["how"] = json!(how);
                value
            })
            .collect();
        said["without_change"] = match (&w, &bare_tests) {
            (Some(w), Some(ran)) => {
                let fail: Vec<Value> = w
                    .fail
                    .iter()
                    .take(MOST)
                    .map(|(failure, part, new)| {
                        let mut value = failure_json(failure, &log_of(part, ran));
                        value["new"] = json!(new);
                        value
                    })
                    .collect();
                json!({
                    "parts": ran.len(),
                    "fail": fail, "pass": short_list(&w.pass), "not_run": short_list(&w.not_run),
                    "counts": {"fail": w.fail.len(), "pass": w.pass.len(), "not_run": w.not_run.len()},
                })
            }
            _ => Value::Null,
        };
        said["names_tests"] = json!(c.named);
        said["broke"] = json!(failures(&c.broke));
        said["new_failing"] = json!(failures(&c.new_failing));
        said["weakened"] = json!(weakened);
        said["gone"] = short_list(&c.gone);
        said["skipped"] = short_list(&c.skipped);
        said["flaky"] = short_list(&c.flaky);
        said["fixed"] = short_list(&c.fixed);
        said["added"] = short_list(&c.added);
        said["still_failing"] = short_list(&c.still_failing);
        said["counts"] = json!({
            "broke": c.broke.len(), "new_failing": c.new_failing.len(), "weakened": c.weakened.len(),
            "gone": c.gone.len(), "skipped": c.skipped.len(), "flaky": c.flaky.len(), "fixed": c.fixed.len(),
            "added": c.added.len(), "still_failing": c.still_failing.len(), "same": c.same, "not_run": c.not_run,
        });
        checks.push(said);
    }

    // Changed code that no test ever opened: nothing above says anything about it.
    let unread: Vec<&String> = changed
        .iter()
        .filter(|(status, path)| {
            *status != 'D'
                && detect::is_code(path)
                && !reads.contains(path)
                // For what is compiled, a build that asked whether a file changed has it in the build.
                && (path.ends_with(".py") || !looks.contains(path))
        })
        .map(|(_, path)| path)
        .collect();
    if !changed.is_empty() && reads_known && !unread.is_empty() {
        let text = format!(
            "{} never opened by the tests",
            plural(unread.len(), "changed file was", "changed files were")
        );
        body.push_str(&format!("UNREAD    {text}\n"));
        names_text(&unread.iter().map(|path| path.to_string()).collect::<Vec<_>>(), &mut body);
        reason(Decision::Review, "unread", text, &mut decision);
    } else if !changed.is_empty() && !reads_known {
        body.push_str("note      which files the tests open cannot be noted on this system (Linux can)\n");
    }

    let ms = start.elapsed().as_millis() as u64;
    let commands = found.checks.iter().map(|c| format!("`{}`", c.run)).collect::<Vec<_>>().join(", ");
    let mut text = format!("temsel: {commands} (from {})\n", found.from);
    let paths: Vec<&String> = changed.iter().map(|(_, path)| path).take(MOST).collect();
    // What "every changed file of code was opened by a test" is said of.
    let code_files = changed.iter().filter(|(status, path)| *status != 'D' && detect::is_code(path)).count();
    let mut value = json!({
        "look": FORM, "signed": false, "ms": ms,
        "base": {"name": base.name, "commit": base.commit, "tree": base.tree},
        "tree": tree,
        "changed": {"files": changed.len(), "lines": lines, "code": code_files, "paths": paths},
        "checks": checks,
        "unread": if reads_known { json!(unread.iter().take(MOST).collect::<Vec<_>>()) } else { Value::Null },
        "note": "Not signed, and run where the change was made: the author's own look, not a verdict. \
                 `temsel verify`, by someone else, rules.",
    });
    if changed.is_empty() {
        text.push_str(&format!("nothing differs from {on} ({})\n\n", short(&base.commit)));
        text.push_str(&body);
        text.push_str(&if all_passed {
            format!("\nNothing to judge: the tests pass.  ({})", seconds(ms))
        } else {
            format!("\nNothing to judge, and the tests fail on {on} itself.  ({})", seconds(ms))
        });
        value["decision"] = Value::Null;
        value["reasons"] = json!([{"code": "no-change", "text": format!("nothing differs from {on}")}]);
        value["passed"] = json!(all_passed);
        return Ok(Answer { json: value, text, code: if all_passed { 0 } else { 1 } });
    }
    text.push_str(&format!(
        "the change against {on} ({}): {}, {}\n\n",
        short(&base.commit),
        plural(changed.len(), "file", "files"),
        plural(lines as usize, "line", "lines"),
    ));
    text.push_str(&body);
    read_by_a_test |= changed.iter().any(|(_, path)| reads.contains(path));
    if decision == Decision::Allow && !read_by_a_test {
        // The tests say the same as on the base because none of them depends on
        // what changed. That is no finding about the change, and no ALLOW.
        let why = "no test reads what the change touches, so the tests say nothing about it";
        text.push_str(&format!("\nNothing to judge: {why}.  ({})", seconds(ms)));
        value["decision"] = Value::Null;
        value["reasons"] = json!([{"code": "nothing-read", "text": why}]);
        value["passed"] = json!(all_passed);
        return Ok(Answer { json: value, text, code: 0 });
    }
    let word = match decision {
        Decision::Allow => "ALLOW",
        Decision::Review => "REVIEW",
        Decision::Block => "BLOCK",
    };
    let why = match decision {
        Decision::Allow => "nothing that passed is broken, no test was taken away or weakened".to_string(),
        _ => {
            reasons.iter().filter_map(|reason| reason["text"].as_str()).next().unwrap_or_default().to_string()
        }
    };
    let more =
        if reasons.len() > 1 { format!(" (and {} more above)", reasons.len() - 1) } else { String::new() };
    text.push_str(&format!("\n{word}: {why}{more}  ({})", seconds(ms)));
    value["decision"] = json!(decision);
    value["reasons"] = json!(reasons);
    let code = match decision {
        Decision::Allow => 0,
        Decision::Block => 1,
        Decision::Review => 4,
    };
    Ok(Answer { json: value, text, code })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_python_kept_of_a_file_stands_for_the_file() {
        assert_eq!(python_source("pkg/__pycache__/mod.cpython-313.pyc").as_deref(), Some("pkg/mod.py"));
        assert_eq!(
            python_source("__pycache__/conftest.cpython-312-pytest-9.0.3.pyc").as_deref(),
            Some("conftest.py")
        );
        assert_eq!(python_source("pkg/mod.py"), None);
        assert_eq!(python_source("pkg/cache/mod.pyc"), None);
    }
}
