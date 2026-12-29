//! Works through the queue: changes are merged and checked together, and only
//! when that fails is it found out which of them are to blame.

use crate::config::{self, Config};
use crate::engine::{Engine, Outcome};
use crate::queue::{Change, End, Incident, Queue, Reply};
use crate::report::Finding;
use crate::snapshot::Repo;
use crate::workspace::lock;
use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// Everything that was accepted.
pub const TIP: &str = "refs/temsel/next";

pub struct Server<'a> {
    repo: &'a Repo,
    queue: Queue,
    base: String,
    /// Changes are only judged, against the base branch of `origin`. Nothing is
    /// merged, and `TIP` is not used.
    observe: bool,
    /// The last round failed, so that the next one tries one change alone.
    failed: Option<i64>,
    pub checker: Checker<'a>,
}

/// Runs checks on merged changes, several at a time.
pub struct Checker<'a> {
    repo: &'a Repo,
    jobs: usize,
    pub runs: AtomicU64,
    pub reused: AtomicU64,
    /// How long each check takes when it passes.
    cost: Mutex<BTreeMap<String, u64>>,
    /// The commit whose temsel.toml counts, whatever a change says. None: that
    /// of each change.
    rules: Option<String>,
    awake: Awake,
}

/// Knows whether the computer slept, or was too busy to do anything. A check
/// that ran meanwhile did not have its time.
struct Awake(Arc<Mutex<Beat>>);

struct Beat {
    last: (Instant, SystemTime),
    slept: u64,
}

/// A check that failed on some commit.
struct Failure {
    commit: String,
    check: String,
    outcome: Outcome,
}

/// Why a change is refused.
struct Culprit {
    change: Change,
    outcome: Outcome,
    note: Option<String>,
}

impl<'a> Server<'a> {
    pub fn new(repo: &'a Repo, queue: Queue, jobs: usize) -> Result<Self> {
        let head = repo.commit_id(TIP).or_else(|_| repo.commit_id("HEAD"))?;
        let base = config_at(repo, &head)?.base;
        Ok(Server { repo, queue, base, observe: false, failed: None, checker: Checker::new(repo, jobs) })
    }

    /// One that only judges.
    pub fn observer(repo: &'a Repo, queue: Queue, base: String, jobs: usize) -> Self {
        Server { repo, queue, base, observe: true, failed: None, checker: Checker::new(repo, jobs) }
    }

    /// Until the process is stopped. What goes wrong is told, and tried again.
    pub fn observe(&mut self) -> ! {
        let mut pause = 1;
        loop {
            match self.round() {
                Ok(true) => (self.failed, pause) = (None, 1),
                Ok(false) => std::thread::sleep(Duration::from_millis(200)),
                Err(error) => {
                    eprintln!("temsel: {error:#}");
                    if let Err(error) = self.give_up() {
                        eprintln!("temsel: {error:#}");
                    }
                    std::thread::sleep(Duration::from_secs(pause));
                    pause = (pause * 2).min(60);
                }
            }
        }
    }

    /// After an error the oldest change is tried alone. If that fails too, it is
    /// answered, so that it does not keep the others from theirs.
    fn give_up(&mut self) -> Result<()> {
        let oldest = match self.queue.incident()? {
            Some(incident) => self.queue.repairs(incident.id)?.into_iter().next(),
            None => self.queue.next(1)?.into_iter().next(),
        };
        let id = oldest.map(|change| change.id);
        if let Some(id) = id
            && self.failed == Some(id)
        {
            let note = Some("could not be checked; the log of the service says why".into());
            self.queue.finish(id, &Reply { note, ..Reply::new(End::Unknown) })?;
        }
        self.failed = id;
        Ok(())
    }

    /// What a change is merged with.
    fn onto(&self) -> String {
        if self.observe { format!("origin/{}", self.base) } else { TIP.into() }
    }

    /// Until the process is stopped, or until there is nothing to do.
    pub fn serve(&mut self, until_idle: bool) -> Result<()> {
        let Some(_lock) = lock(&self.repo.state.join("locks/serve"), false)? else { bail!("another process serves this repository") };
        loop {
            if self.round()? {
                continue;
            }
            if until_idle {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// False if there was nothing to do.
    fn round(&mut self) -> Result<bool> {
        let tip = self.tip()?;
        if self.observe {
            self.checker.rules = Some(tip.clone());
        }
        if let Some(incident) = self.queue.incident()? {
            return self.repair(&tip, &incident);
        }
        let size = if self.failed.is_some() { 1 } else { self.queue.batch_size()? };
        let changes = self.queue.next(size)?;
        if changes.is_empty() {
            return Ok(false);
        }
        let clock = Instant::now();
        let size = changes.len();
        self.batch(&tip, changes)?;
        self.queue.batch_done(size, clock.elapsed().as_secs_f64())?;
        Ok(true)
    }

    /// What was accepted, with what was pushed to the base branch meanwhile.
    fn tip(&self) -> Result<String> {
        if self.observe {
            return self.repo.commit_id(&format!("refs/remotes/origin/{}", self.base));
        }
        let base = self.repo.commit_id(&format!("refs/remotes/origin/{}", self.base)).or_else(|_| self.repo.commit_id(&self.base))?;
        let Ok(tip) = self.repo.commit_id(TIP) else {
            self.repo.set_ref(TIP, &base, None)?;
            return Ok(base);
        };
        if self.repo.contains(&tip, &base)? {
            return Ok(tip);
        }
        let next = if self.repo.contains(&base, &tip)? {
            base
        } else {
            match self.repo.merge(&tip, &base, &format!("Merge {}", self.base))? {
                Ok(next) => next,
                Err(files) => bail!("{} no longer merges with the accepted changes in {TIP}: {}", self.base, files.join(", ")),
            }
        };
        self.repo.set_ref(TIP, &next, Some(&tip))?;
        Ok(next)
    }

    fn batch(&mut self, tip: &str, mut changes: Vec<Change>) -> Result<()> {
        // The check that failed last says soonest whether the rest is good.
        let mut first = None;
        let mut passed = BTreeSet::new();
        loop {
            changes = self.still_waiting(changes)?;
            let (commit, merged) = self.checker.join(tip, &changes)?;
            for change in changes.iter().filter(|c| !merged.contains(&c.id)) {
                // One that conflicts only with another of the batch waits for its fate.
                if let Err(files) = self.repo.merge(tip, &change.commit, "")? {
                    let note = Some(format!("conflicts in {}; merge {} into it and submit again", files.join(", "), self.onto()));
                    self.queue.finish(change.id, &Reply { note, files, ..Reply::new(End::Conflict) })?;
                }
            }
            changes.retain(|c| merged.contains(&c.id));
            if changes.is_empty() {
                return Ok(());
            }
            let Some(failure) = self.checker.failure(&commit, first.as_deref(), &mut passed)? else {
                return self.accept(tip, &commit, changes);
            };
            let before = self.checker.look(&failure.check, tip)?;
            if self.observe && before.unknown.is_some() {
                // That is not the fault of any of them, and nothing to repair either.
                for change in &changes {
                    self.refuse(
                        &Culprit { change: change.clone(), outcome: before.clone(), note: Some(format!("{} gives no result either", self.onto())) },
                        &failure.check,
                    )?;
                }
                return Ok(());
            }
            if !before.passed {
                return self.queue.open_incident(&failure.check, &told(&before), before.log.as_deref(), tip);
            }
            for mut culprit in self.checker.culprits(tip, &changes, &failure)? {
                changes.retain(|c| c.id != culprit.change.id);
                if self.observe && culprit.note.is_some() {
                    // What it was merged after does not get into main here.
                    let outcome = self.checker.look(&failure.check, &self.checker.join(tip, std::slice::from_ref(&culprit.change))?.0)?;
                    if outcome.passed {
                        continue;
                    }
                    culprit = Culprit { outcome, note: None, ..culprit };
                }
                self.refuse(&culprit, &failure.check)?;
            }
            first = Some(failure.check);
        }
    }

    fn accept(&self, tip: &str, commit: &str, changes: Vec<Change>) -> Result<()> {
        let count = changes.len();
        if self.still_waiting(changes.clone())?.len() < count {
            // One was replaced while it was checked. The rest is tried again without it.
            return Ok(());
        }
        if !self.observe {
            self.repo.set_ref(TIP, commit, Some(tip))?;
        }
        for change in changes {
            self.queue.finish(change.id, &self.good(tip, &change)?)?;
        }
        Ok(())
    }

    /// The answer to a change that passed all checks.
    fn good(&self, tip: &str, change: &Change) -> Result<Reply> {
        if !self.observe {
            return Ok(Reply::new(End::Accepted));
        }
        let files: Vec<_> = self.repo.touched(tip, &change.commit)?.into_iter().filter(|file| file == config::FILE).collect();
        Ok(Reply { end: if files.is_empty() { End::Passed } else { End::NeedsApproval }, files, ..Reply::new(End::Passed) })
    }

    fn refuse(&self, culprit: &Culprit, check: &str) -> Result<()> {
        let Culprit { change, outcome, note } = culprit;
        let end = if self.observe && outcome.unknown.is_some() { End::Unknown } else { End::Refused };
        let reply = Reply { check: Some(check.into()), findings: told(outcome), note: note.clone(), log: outcome.log.clone(), ..Reply::new(end) };
        self.queue.finish(change.id, &reply)
    }

    /// While the tip is broken nothing else is run.
    fn repair(&mut self, tip: &str, incident: &Incident) -> Result<bool> {
        if tip != incident.tip {
            let now = self.checker.look(&incident.check, tip)?;
            // Without a result, the next batch finds out.
            if now.passed || self.observe && now.unknown.is_some() {
                self.queue.close_incident(incident.id)?;
            } else {
                self.queue.still_broken(incident.id, tip)?;
            }
            return Ok(true);
        }
        let Some(change) = self.queue.repairs(incident.id)?.into_iter().next() else {
            if self.observe {
                self.queue.ask_one_present(incident)?;
            } else {
                self.queue.ask_another(incident)?;
            }
            return Ok(false);
        };
        let commit = match self.repo.merge(tip, &change.commit, &message(&change))? {
            Ok(commit) => commit,
            Err(files) => {
                let note = Some(format!("conflicts in {}; start from {}", files.join(", "), self.onto()));
                self.queue.finish(change.id, &Reply { note, files, ..Reply::new(End::Conflict) })?;
                return Ok(true);
            }
        };
        if let Some(failure) = self.checker.failure(&commit, Some(&incident.check), &mut BTreeSet::new())? {
            // What else is broken in the tip is the next incident, not a fault of this repair.
            if failure.check == incident.check || self.checker.look(&failure.check, tip)?.passed {
                self.refuse(&Culprit { change, outcome: failure.outcome, note: None }, &failure.check)?;
                return Ok(true);
            }
        }
        if self.observe {
            // It is repaired once this is in main.
            self.queue.finish(change.id, &self.good(tip, &change)?)?;
            return Ok(true);
        }
        self.repo.set_ref(TIP, &commit, Some(tip))?;
        self.queue.finish(change.id, &Reply::new(End::Accepted))?;
        self.queue.close_incident(incident.id)?;
        Ok(true)
    }

    fn still_waiting(&self, changes: Vec<Change>) -> Result<Vec<Change>> {
        changes.into_iter().filter_map(|change| self.queue.waits(change.id).map(|waits| waits.then_some(change)).transpose()).collect()
    }
}

impl Awake {
    /// A longer time without a beat is sleep.
    const GAP: Duration = Duration::from_secs(5);

    fn new() -> Self {
        let beat = Arc::new(Mutex::new(Beat { last: (Instant::now(), SystemTime::now()), slept: 0 }));
        let weak = Arc::downgrade(&beat);
        std::thread::spawn(move || {
            while let Some(beat) = weak.upgrade() {
                Self::beat(&beat);
                drop(beat);
                std::thread::sleep(Duration::from_secs(1));
            }
        });
        Awake(beat)
    }

    /// How often it slept so far.
    fn slept(&self) -> u64 {
        Self::beat(&self.0)
    }

    fn beat(beat: &Mutex<Beat>) -> u64 {
        let mut beat = beat.lock().unwrap();
        let now = (Instant::now(), SystemTime::now());
        // The first clock may stand still meanwhile, and the second one be set.
        let gap = (now.0 - beat.last.0).max(now.1.duration_since(beat.last.1).unwrap_or_default());
        beat.slept += u64::from(gap > Self::GAP);
        beat.last = now;
        beat.slept
    }
}

impl<'a> Checker<'a> {
    fn new(repo: &'a Repo, jobs: usize) -> Self {
        Checker { repo, jobs, runs: AtomicU64::new(0), reused: AtomicU64::new(0), cost: Mutex::default(), rules: None, awake: Awake::new() }
    }

    fn config(&self, commit: &str) -> Result<Config> {
        config_at(self.repo, self.rules.as_deref().unwrap_or(commit))
    }

    /// A commit with these changes on top of the tip, and which of them merged.
    fn join(&self, tip: &str, changes: &[Change]) -> Result<(String, BTreeSet<i64>)> {
        let mut commit = tip.to_string();
        let mut merged = BTreeSet::new();
        for change in changes {
            if let Ok(next) = self.repo.merge(&commit, &change.commit, &message(change))? {
                commit = next;
                merged.insert(change.id);
            }
        }
        Ok((commit, merged))
    }

    /// Runs the checks until one fails: `first` before the others, and last those
    /// that `passed` with a few changes more, since they will do so again. Cheap
    /// ones come sooner, because the search for who is to blame repeats the check.
    fn failure(&self, commit: &str, first: Option<&str>, passed: &mut BTreeSet<String>) -> Result<Option<Failure>> {
        let fail = |check: &str, outcome: Outcome| Some(Failure { commit: commit.into(), check: check.into(), outcome });
        let config = match self.config(commit) {
            Ok(config) => config,
            Err(_) => return Ok(fail(config::FILE, self.look(config::FILE, commit)?)),
        };
        if let Some(check) = first {
            let outcome = self.look(check, commit)?;
            if !outcome.passed {
                return Ok(fail(check, outcome));
            }
        }
        let (last, soon): (Vec<&String>, Vec<_>) =
            config.check.keys().rev().filter(|name| Some(name.as_str()) != first).partition(|name| passed.contains(*name));
        let todo = Mutex::new([last, soon].concat());
        let good = Mutex::new(passed);
        let failed = Mutex::new(None);
        std::thread::scope(|scope| {
            let work = || -> Result<()> {
                loop {
                    let Some(check) = todo.lock().unwrap().pop() else { return Ok(()) };
                    let outcome = self.look(check, commit)?;
                    if outcome.passed {
                        good.lock().unwrap().insert(check.clone());
                    } else {
                        todo.lock().unwrap().clear();
                        failed.lock().unwrap().get_or_insert(Failure { commit: commit.into(), check: check.clone(), outcome });
                    }
                }
            };
            let workers: Vec<_> = (0..self.jobs.max(1)).map(|_| scope.spawn(work)).collect();
            workers.into_iter().try_for_each(|worker| worker.join().unwrap())
        })?;
        Ok(failed.into_inner().unwrap())
    }

    /// What one check says of a commit. One that the commit does not have passes.
    fn look(&self, check: &str, commit: &str) -> Result<Outcome> {
        let passed = Outcome { passed: true, unknown: None, findings: vec![], log: None, reused: true, millis: 0 };
        let (manifest, config) = match self.repo.revision(commit).and_then(|manifest| Ok((self.config(commit)?, manifest))) {
            Ok((config, manifest)) => (manifest, config),
            Err(error) => {
                let finding = Finding { place: config::FILE.into(), message: format!("{error:#}"), certain: true };
                return Ok(Outcome { passed: false, findings: vec![finding], ..passed });
            }
        };
        let Some(definition) = config.check.get(check) else { return Ok(passed) };
        // A database connection belongs to one thread.
        let engine = Engine::new(self.repo)?;
        let (mut tries, mut slept) = (0, 0);
        let outcome = loop {
            let before = self.awake.slept();
            let outcome = engine.outcome(check, definition, &manifest)?;
            if outcome.reused { &self.reused } else { &self.runs }.fetch_add(1, Relaxed);
            if self.rules.is_none() || outcome.unknown.is_none() {
                break outcome;
            }
            // No result is no answer yet: it is tried twice, not counting those that were slept through.
            if slept < 5 && self.awake.slept() != before {
                slept += 1;
                continue;
            }
            tries += 1;
            if tries == 2 {
                break outcome;
            }
        };
        if outcome.passed {
            self.cost.lock().unwrap().insert(check.into(), outcome.millis);
        }
        Ok(outcome)
    }

    /// The changes that make a check fail, which passes on the tip.
    fn culprits(&self, tip: &str, changes: &[Change], failure: &Failure) -> Result<Vec<Culprit>> {
        let mut rest = changes.to_vec();
        let mut found = vec![];
        let mut tried = BTreeSet::new();
        let (mut at, mut seen) = (failure.commit.clone(), failure.outcome.clone());
        while !rest.is_empty() {
            let before = found.len();
            for change in self.writers(tip, &at, &seen.findings, &rest)? {
                if !tried.insert(change.id) {
                    continue;
                }
                let alone = self.look(&failure.check, &self.join(tip, std::slice::from_ref(&change))?.0)?;
                if !alone.passed {
                    rest.retain(|c| c.id != change.id);
                    found.push(Culprit { change, outcome: alone, note: None });
                }
            }
            if found.len() == before {
                // Those that touch a file named in the errors come last, and the search begins there.
                let mut others = vec![];
                let mut near = vec![];
                for change in rest {
                    if names(&seen.findings, &self.repo.touched(tip, &change.commit)?) { &mut near } else { &mut others }.push(change);
                }
                let mut middle = if near.is_empty() { others.len() / 2 } else { others.len() };
                rest = [others, near].concat();
                // It passes with the first `good` changes and fails with the first `bad`.
                let (mut good, mut bad) = (0, rest.len());
                while bad - good > 1 {
                    if middle <= good || middle >= bad {
                        middle = good + (bad - good) / 2;
                    }
                    let outcome = self.look(&failure.check, &self.join(tip, &rest[..middle])?.0)?;
                    if outcome.passed {
                        good = middle;
                    } else {
                        (bad, seen) = (middle, outcome);
                    }
                }
                let note = (good > 0).then(|| format!("found when merged after {}", ids(&rest[..good])));
                found.push(Culprit { change: rest.remove(good), outcome: seen, note });
            }
            at = self.join(tip, &rest)?.0;
            seen = self.look(&failure.check, &at)?;
            if seen.passed {
                break;
            }
        }
        Ok(found)
    }

    /// For each place that the errors name, the change that wrote the closest line.
    fn writers(&self, tip: &str, commit: &str, findings: &[Finding], changes: &[Change]) -> Result<Vec<Change>> {
        // More errors than this follow from the same cause.
        const PLACES: usize = 5;
        let mut places = BTreeSet::new();
        for change in changes {
            let touched = self.repo.touched(tip, &change.commit)?;
            places.extend(findings.iter().take(PLACES).flat_map(|f| touched.iter().filter_map(|file| Some((file.clone(), line_in(&f.place, file)?)))));
        }
        let mut closest = BTreeSet::new();
        for (file, line) in places {
            closest.extend(self.repo.writers(tip, commit, &file, line)?.into_iter().min_by_key(|(_, far)| *far).map(|(id, _)| id));
        }
        let mut found = vec![];
        for change in changes {
            for writer in &closest {
                if self.repo.contains(&change.commit, writer)? {
                    found.push(change.clone());
                    break;
                }
            }
        }
        Ok(found)
    }
}

/// The line, if a place such as `src/a.c:12:5` is in this file.
fn line_in(place: &str, file: &str) -> Option<usize> {
    let rest = &place[place.find(file)? + file.len()..];
    let digits = rest.strip_prefix(':')?;
    digits.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

pub fn config_at(repo: &Repo, commit: &str) -> Result<Config> {
    let text = repo.read(&repo.revision(commit)?, config::FILE)?.with_context(|| format!("no {}", config::FILE))?;
    Config::parse(&text)
}

/// Whether an error names one of these files.
fn names(findings: &[Finding], files: &[String]) -> bool {
    findings.iter().any(|f| files.iter().any(|file| f.place.contains(file) || f.message.contains(file)))
}

/// What to tell of an outcome. That there is none is also something to tell.
fn told(outcome: &Outcome) -> Vec<Finding> {
    let unknown = outcome.unknown.iter().map(|reason| Finding { place: String::new(), message: reason.clone(), certain: false });
    unknown.chain(outcome.findings.iter().cloned()).collect()
}

fn message(change: &Change) -> String {
    format!("Merge c-{} by {}", change.id, change.agent)
}

fn ids(changes: &[Change]) -> String {
    const SHOWN: usize = 5;
    let mut list = changes.iter().take(SHOWN).map(|c| format!("c-{}", c.id)).collect::<Vec<_>>().join(", ");
    if changes.len() > SHOWN {
        list += &format!(" and {} more", changes.len() - SHOWN);
    }
    list
}
