//! One check on one tree: reuse a result, or run, and say whose fault a failure is.

use crate::config::Check;
use crate::inputs::{self, Paths, Use, WORK};
use crate::report::{self, Finding};
use crate::sandbox::{self, End, Spec};
use crate::snapshot::{Manifest, Repo};
use crate::store::{Kept, Store};
use crate::workspace::{Workspace, lock};
use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    /// Failed, then passed with nothing changed.
    Flaky,
    /// The change broke it.
    Yours,
    /// It fails in the same way without the change.
    BaseBroken,
    /// Verdict cannot tell.
    Unknown,
}

#[derive(Debug, Serialize)]
pub struct Answer {
    pub check: String,
    pub verdict: Verdict,
    pub reused: bool,
    /// How long the check took when it ran.
    pub millis: u64,
    pub findings: Vec<Finding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
}

pub struct Engine<'a> {
    pub repo: &'a Repo,
    pub store: Store,
    /// The content of this program.
    program: String,
}

/// What a check says of one tree, whoever is to blame.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub passed: bool,
    /// No result, as after a timeout. Then `passed` is false.
    pub unknown: Option<String>,
    pub findings: Vec<Finding>,
    pub log: Option<String>,
    pub reused: bool,
    /// How long the check took when it ran.
    pub millis: u64,
}

/// What is known of one tree.
enum Known {
    Kept(Kept),
    Flaky(Kept),
    Unknown { reason: String, log: Option<String>, millis: u64 },
}

impl<'a> Engine<'a> {
    pub fn new(repo: &'a Repo) -> Result<Self> {
        for dir in ["logs", "locks", "root"] {
            std::fs::create_dir_all(repo.state.join(dir))?;
        }
        // SQLite does not wait for others while it makes a new database.
        let _lock = lock(&repo.state.join("locks/open"), true)?;
        let store = Store::open(&repo.state.join("results.db"))?;
        let program = inputs::content(&std::env::current_exe()?, &store)?;
        Ok(Engine { repo, store, program })
    }

    pub fn def(&self, check: &Check) -> String {
        // Another build of this program may see less, or more, of what a check reads.
        let home = home().map(|h| h.display().to_string()).unwrap_or_default();
        check.id(&[&self.program, &path_variable(), &home, &sandbox::user()])
    }

    /// `base` is the revision a failure is compared with.
    pub fn answer(&self, name: &str, check: &Check, manifest: &Manifest, base: Option<&str>, fresh: bool) -> Result<Answer> {
        let (known, reused) = self.know(name, check, manifest, fresh)?;
        let mut answer = Answer { check: name.into(), verdict: Verdict::Pass, reused, millis: 0, findings: vec![], note: None, log: None };
        let kept = match known {
            Known::Kept(kept) => kept,
            Known::Flaky(kept) => {
                let note = Some("failed, then passed with nothing changed".into());
                return Ok(Answer { verdict: Verdict::Flaky, millis: kept.millis, findings: kept.findings, log: Some(kept.log), note, ..answer });
            }
            Known::Unknown { reason, log, millis } => {
                return Ok(Answer { verdict: Verdict::Unknown, millis, note: Some(reason), log, ..answer });
            }
        };
        answer.millis = kept.millis;
        answer.log = Some(kept.log);
        if kept.passed {
            return Ok(answer);
        }
        answer.verdict = Verdict::Yours;
        answer.findings = kept.findings;
        let Some(base) = base else {
            answer.note = Some("no base revision to compare with".into());
            return Ok(answer);
        };
        let base = self.repo.revision(base)?;
        match self.know(name, check, &base, false)?.0 {
            Known::Kept(base) if !base.passed => {
                let old: BTreeSet<String> = base.findings.iter().map(Finding::key).collect();
                let new: Vec<Finding> = answer.findings.iter().filter(|f| !old.contains(&f.key())).cloned().collect();
                if new.is_empty() {
                    answer.verdict = Verdict::BaseBroken;
                    if answer.findings.iter().all(|f| f.place.is_empty()) {
                        answer.note = Some("only the last lines of the logs were compared; no error in them names a place".into());
                    }
                } else {
                    answer.findings = new;
                    answer.note = Some("the base revision fails too, in another way".into());
                }
            }
            Known::Kept(_) => {}
            Known::Flaky(_) => answer.note = Some("this check is flaky on the base revision".into()),
            Known::Unknown { reason, .. } => answer.note = Some(format!("could not check the base revision: {reason}")),
        }
        Ok(answer)
    }

    pub fn outcome(&self, name: &str, check: &Check, manifest: &Manifest) -> Result<Outcome> {
        let (known, reused) = self.know(name, check, manifest, false)?;
        Ok(match known {
            Known::Kept(kept) => Outcome { passed: kept.passed, unknown: None, findings: kept.findings, log: Some(kept.log), reused, millis: kept.millis },
            Known::Flaky(kept) => Outcome { passed: true, unknown: None, findings: vec![], log: Some(kept.log), reused, millis: kept.millis },
            Known::Unknown { reason, log, millis } => Outcome { passed: false, unknown: Some(reason), findings: vec![], log, reused, millis },
        })
    }

    fn know(&self, name: &str, check: &Check, manifest: &Manifest, fresh: bool) -> Result<(Known, bool)> {
        let def = self.def(check);
        let reuse = !fresh && !check.network;
        if reuse && let Some(kept) = self.store.find(&def, manifest)? {
            return Ok((Known::Kept(kept), true));
        }
        // Whoever asks for the same thing meanwhile waits here, and then finds it.
        // The names are few, so two different requests may also wait for each other.
        let id = inputs::hash(format!("{def} {}", manifest.tree).as_bytes());
        let _lock = lock(&self.repo.state.join("locks").join(&id[..2]), true)?;
        if reuse && let Some(kept) = self.store.find(&def, manifest)? {
            return Ok((Known::Kept(kept), true));
        }
        let mut workspace = Workspace::take(self.repo, name, &def, &check.outputs)?;
        if fresh {
            workspace.empty()?;
        }
        let first = self.run(&def, check, manifest, &mut workspace)?;
        let Ran::Done(kept, inputs) = first else { return Ok((first.known(), false)) };
        if kept.passed || kept.findings.iter().any(|f| f.certain) {
            self.keep(&def, &kept, inputs, check)?;
            return Ok((Known::Kept(kept), false));
        }
        // Only a failure that comes again is one.
        match self.run(&def, check, manifest, &mut workspace)? {
            Ran::Done(again, _) if again.passed => Ok((Known::Flaky(kept), false)),
            Ran::Done(again, inputs) => {
                self.keep(&def, &again, inputs, check)?;
                Ok((Known::Kept(again), false))
            }
            unknown => Ok((unknown.known(), false)),
        }
    }

    fn keep(&self, def: &str, kept: &Kept, inputs: Option<Inputs>, check: &Check) -> Result<()> {
        match inputs {
            Some((paths, states)) if !check.network => self.store.keep(def, &paths, &states, kept),
            _ => Ok(()),
        }
    }

    fn run(&self, def: &str, check: &Check, manifest: &Manifest, workspace: &mut Workspace) -> Result<Ran> {
        workspace.fill(self.repo, manifest)?;
        let now = SystemTime::now();
        let stamp = now.duration_since(SystemTime::UNIX_EPOCH)?.as_nanos();
        let log = inputs::hash(format!("{def} {} {stamp} {}", manifest.tree, std::process::id()).as_bytes())[..10].to_string();
        let home = home();
        let mut env = BTreeMap::from([
            ("PATH".to_string(), path_variable()),
            ("HOME".into(), home.as_ref().map_or("/tmp".into(), |h| h.display().to_string())),
            ("LANG".into(), "C.UTF-8".into()),
            ("TERM".into(), "dumb".into()),
            ("CI".into(), "true".into()),
        ]);
        let cache = check.cache.then(|| self.repo.state.join("cache"));
        if let Some(cache) = &cache {
            std::fs::create_dir_all(cache)?;
            env.insert("VERDICT_CACHE".into(), sandbox::CACHE.into());
        }
        env.extend(check.env.clone());
        let spec = Spec {
            run: check.run.clone(),
            env,
            network: check.network,
            workspace: workspace.dir.clone(),
            root: self.repo.state.join("root"),
            log: self.log_file(&log),
            home,
            show: check.home.clone(),
            hide: self.repo.hide.clone(),
            cache,
        };
        let clock = Instant::now();
        let end = sandbox::run(&spec, Duration::from_secs(check.timeout))?;
        let millis = clock.elapsed().as_millis() as u64;
        let unknown = |reason: String| Ok(Ran::Unknown { reason, log: Some(log.clone()), millis });
        let (code, paths) = match end {
            End::Exit { code, paths } => (code, paths),
            End::Timeout => return unknown(format!("no result after {} s", check.timeout)),
        };
        // Even an empty command needs a shell.
        let traced = !paths.0.is_empty();
        let mut paths = workspace.done(&paths)?;
        if code == 128 + libc::SIGKILL {
            return unknown("the command was killed, perhaps for lack of memory".into());
        }
        let passed = code == 0;
        let findings = if passed { vec![] } else { report::findings(&std::fs::read(&spec.log).context("log")?) };
        let kept = Kept { passed, findings, millis, tree: manifest.tree.clone(), log };
        // What is under an output is made by the check, unless the repository has files there.
        for output in &check.outputs {
            let output = format!("{WORK}/{output}");
            paths.0.retain(|line| !line[1..].strip_prefix(&output).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')));
            paths.add(&output, Use::Tree);
        }
        paths.simplify(check.trust_stat);
        // A name that is not UTF-8 cannot be looked up again.
        let sure = traced && !paths.0.iter().any(|line| line.contains('\u{fffd}')) && !inputs::host_changed_since(&paths, now);
        let inputs = if sure {
            let states = inputs::states(&paths, manifest, &self.store)?;
            Some((paths, states))
        } else {
            None
        };
        Ok(Ran::Done(kept, inputs))
    }

    pub fn log_file(&self, id: &str) -> PathBuf {
        self.repo.state.join("logs").join(id)
    }

    /// Runs a check whose result would be reused, and says if the result still
    /// holds. None when there is nothing to reuse.
    pub fn audit(&self, name: &str, check: &Check, manifest: &Manifest) -> Result<Option<bool>> {
        let def = self.def(check);
        let Some(kept) = self.store.find(&def, manifest)? else { return Ok(None) };
        let holds = match self.know(name, check, manifest, true)?.0 {
            Known::Kept(now) => now.passed == kept.passed,
            Known::Flaky(_) | Known::Unknown { .. } => false,
        };
        if !holds {
            self.store.forget(&def)?;
        }
        Ok(Some(holds))
    }
}

/// What a run depended on: the paths, and the state of each.
type Inputs = (Paths, Vec<String>);

/// How one run ended.
enum Ran {
    /// The inputs are missing when they are not known for sure.
    Done(Kept, Option<Inputs>),
    Unknown {
        reason: String,
        log: Option<String>,
        millis: u64,
    },
}

impl Ran {
    fn known(self) -> Known {
        match self {
            Ran::Done(kept, _) => Known::Kept(kept),
            Ran::Unknown { reason, log, millis } => Known::Unknown { reason, log, millis },
        }
    }
}

fn path_variable() -> String {
    std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into())
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).filter(|home| home.is_absolute() && home.parent().is_some())
}
