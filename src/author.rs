//! The author's side: seal what the work is for, ask the oracle while working.

use crate::config::Config;
use crate::exam::Examiner;
use crate::fork::{self, Fork};
use crate::git::Git;
use crate::identity::Identity;
use crate::object::{self, Body, Intent, Object, Outcome, short};
use crate::snapshot::{self, Baseline};
use crate::store::Store;
use crate::{Answer, scope};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct IntentArgs {
    pub goal: String,
    pub accept: Vec<PathBuf>,
    pub touch: Vec<String>,
    pub may_change: Vec<String>,
    pub platforms: Vec<String>,
}

/// Seals an intent against the baseline as it is now.
pub fn seal(store: &Store, dir: &Path, args: IntentArgs, signer: &Identity) -> Result<(String, Intent)> {
    let baseline = Baseline::read(store)?;
    let config = baseline.config(&store.git)?;
    crate::config::Globs::new(&args.touch)?;
    for os in &args.platforms {
        crate::config::known_system(os)?;
    }
    for name in &args.may_change {
        if !config.contracts.iter().any(|c| &c.name == name) {
            bail!("there is no contract named {name}");
        }
    }
    let here = Git::at(dir);
    let root = crate::sys::real(&here.root()?)?;
    let mut accept = BTreeMap::new();
    for file in &args.accept {
        let full =
            crate::sys::real(&dir.join(file)).with_context(|| format!("no file {}", file.display()))?;
        let inside =
            full.strip_prefix(&root).map_err(|_| anyhow!("{} is outside the repository", file.display()))?;
        let blob =
            here.run([std::ffi::OsStr::new("hash-object"), std::ffi::OsStr::new("-w"), full.as_os_str()])?;
        accept.insert(inside.to_string_lossy().replace('\\', "/"), blob);
    }
    let intent = Intent {
        goal: args.goal,
        base: baseline.snapshot.clone(),
        seal: config.seal(&store.git, &baseline.tree)?,
        accept,
        touch: args.touch,
        may_change: args.may_change,
        platforms: args.platforms,
        at: object::now(),
    };
    let id = store.put(&signer.sign(Object::new(Body::Intent(intent.clone()))))?;
    store.file_under("intents", "all", &id)?;
    Ok((id, intent))
}

pub fn intent(store: &Store, id: &str) -> Result<(Intent, Option<String>)> {
    let object = store.get(id)?;
    let signer = crate::identity::signer(&object);
    match object.body {
        Body::Intent(intent) => Ok((intent, signer)),
        other => bail!("{} is a {}, not an intent", short(id), other.kind()),
    }
}

/// Puts the files that say when the work is done into a fork, for the author to read and run.
pub fn show_exam(store: &Store, fork: &Fork) -> Result<()> {
    let Some(id) = &fork.intent else { return Ok(()) };
    let (intent, _) = intent(store, id)?;
    for (path, blob) in &intent.accept {
        let to = fork.path.join(path);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(to, store.git.blob(blob)?)?;
    }
    Ok(())
}

/// Where a command of the author runs: a fork, or any working tree, held against the baseline.
pub struct Place {
    pub root: PathBuf,
    pub base: String,
    pub base_tree: String,
    pub intent: Option<String>,
    pub author: String,
}

pub fn place(store: &Store, dir: &Path) -> Result<Place> {
    match fork::here(store, dir) {
        Ok(fork) => Ok(Place {
            root: Git::at(dir).root()?,
            base: fork.base,
            base_tree: fork.base_tree,
            intent: fork.intent,
            author: fork.author,
        }),
        Err(_) => {
            let root = Git::at(dir).root()?;
            let baseline = Baseline::read(store)?;
            let author = std::env::var("TEMSEL_AS").unwrap_or_else(|_| "author".to_string());
            Ok(Place { root, base: baseline.snapshot, base_tree: baseline.tree, intent: None, author })
        }
    }
}

/// The inner loop: the working tree as it is, against the sealed oracle.
pub fn check(store: &Store, dir: &Path, names: &[String], fresh: bool) -> Result<Answer> {
    let place = place(store, dir)?;
    let config = Config::of_tree(&store.git, &place.base_tree)?;
    for name in names {
        if !config.checks.iter().any(|c| &c.name == name) {
            bail!("the oracle has no check named {name}");
        }
    }
    let signer = Identity::load_or_create(&place.author)?;
    let tree = Git::at(&place.root).write_working_tree(&store.tmp())?;
    let (snapshot, body) = snapshot::make(store, &tree, snapshot::environment(store, &config)?)?;
    let sealed = place.intent.as_deref().map(|id| intent(store, id)).transpose()?;
    let by_owner =
        sealed.as_ref().is_some_and(|(_, by)| by.as_ref().is_some_and(|by| config.trust.owners.contains(by)));
    let intent = sealed.map(|(intent, _)| intent);
    let touched = scope::touched(&store.git, &config, intent.as_ref(), by_owner, &place.base_tree, &tree)?;
    let examiner = Examiner { store, config: &config, signer: &signer, trusted: None, fresh };
    let past = Examiner { store, config: &config, signer: &signer, trusted: None, fresh: false };

    let mut checks = Vec::new();
    let mut text = String::new();
    let mut ok = true;
    // A check that is for other systems only cannot be asked here.
    let os = crate::sys::os();
    let asked: Vec<_> =
        config.checks.iter().filter(|c| names.is_empty() || names.contains(&c.name)).collect();
    let elsewhere: Vec<&str> = asked.iter().filter(|c| !c.runs_on(&os)).map(|c| c.name.as_str()).collect();
    if !elsewhere.is_empty() {
        text.push_str(&format!("not asked on {os}, they are for other systems: {}\n", elsewhere.join(", ")));
    }
    for check in asked.iter().copied().filter(|c| c.runs_on(&os)) {
        let found = examiner.check(check, &place.root, &tree, &body.env)?;
        let evidence = &found.evidence;
        // What the same check said on the code this work started from, if anyone asked.
        let spec = json!({"run": check.run, "format": check.format});
        let before = past
            .key(&evidence.property, &spec, &place.base_tree, &body.env, &check.inputs)
            .ok()
            .and_then(|key| past.known(&key));
        let mut failures = Vec::new();
        let mut mine = 0;
        for failure in &evidence.failures {
            let on_base = match &before {
                None => "unknown",
                Some(before) if before.evidence.tests.is_empty() => {
                    if before.evidence.passed {
                        "passes"
                    } else {
                        "fails"
                    }
                }
                Some(before) => match before.evidence.tests.get(&failure.test) {
                    Some(Outcome::Fail) => "fails",
                    Some(_) => "passes",
                    None => "absent",
                },
            };
            let flaky = evidence.flaky.contains(&failure.test);
            if on_base != "fails" && !flaky {
                mine += 1;
            }
            let mut value = serde_json::to_value(failure)?;
            value["on_baseline"] = json!(on_base);
            if flaky {
                value["flaky"] = json!(true);
            }
            failures.push(value);
            text.push_str(&format!("  {}", failure.test));
            if !failure.file.is_empty() {
                text.push_str(&format!("  {}:{}", failure.file, failure.line));
            }
            if flaky {
                text.push_str("  (passed when run again: flaky)");
            } else if on_base == "fails" {
                text.push_str("  (fails on the baseline too: not this change)");
            }
            text.push('\n');
            for line in failure.message.lines().take(6) {
                text.push_str(&format!("    {line}\n"));
            }
            if !failure.repro.is_empty() {
                text.push_str(&format!("    again: {}\n", failure.repro));
            }
        }
        let status = if evidence.passed {
            "pass"
        } else if mine > 0 || evidence.failures.is_empty() {
            "fail"
        } else if evidence.failures.iter().all(|f| evidence.flaky.contains(&f.test)) {
            "flaky"
        } else {
            "baseline-broken"
        };
        ok &= status == "pass";
        let head = format!(
            "{}: {} ({}{} ms, {} tests)\n",
            check.name,
            status.to_uppercase(),
            if found.reused { "known, " } else { "" },
            evidence.ms,
            evidence.tests.len().max(evidence.count as usize)
        );
        text.insert_str(
            text.len()
                - text.lines().rev().take_while(|l| l.starts_with("  ")).map(|l| l.len() + 1).sum::<usize>(),
            &head,
        );
        let mut said = json!({
            "name": check.name, "status": status, "reused": found.reused, "ms": evidence.ms,
            "tests": evidence.tests.len().max(evidence.count as usize), "failures": failures, "evidence": found.id,
        });
        if status == "fail" {
            // Where to look: the files of this change that the output names, in that order;
            // if it names none, all of them. On the baseline this passed, so it is one of these.
            let log = store
                .log(&evidence.log)
                .map(|log| String::from_utf8_lossy(&log).to_string())
                .unwrap_or_default();
            let mine: Vec<&String> =
                touched.changed.iter().filter(|(status, _)| *status != 'D').map(|(_, path)| path).collect();
            let mut named: Vec<(usize, &String)> =
                mine.iter().filter_map(|path| log.find(path.as_str()).map(|at| (at, *path))).collect();
            named.sort();
            let related: Vec<&String> =
                if named.is_empty() { mine } else { named.into_iter().map(|(_, path)| path).collect() };
            let related: Vec<&String> = related.into_iter().take(10).collect();
            if !related.is_empty() {
                text.push_str(&format!(
                    "  look at: {}\n",
                    related.iter().map(|p| p.as_str()).collect::<Vec<_>>().join(", ")
                ));
            }
            said["related"] = json!(related);
        }
        checks.push(said);
    }

    // What the verifier will hold against the change, known without running anything.
    let mut notes: Vec<Value> = Vec::new();
    let mut note = |code: &str, paths: &[String], say: &str| {
        if !paths.is_empty() {
            notes.push(json!({"code": code, "paths": paths, "text": say}));
            text.push_str(&format!("note: {say}: {}\n", paths.join(", ")));
        }
    };
    note("forbidden", &touched.forbidden, "no change may touch these, and the verifier will block it");
    note(
        "sealed",
        &touched.sealed,
        "these are sealed: the verifier runs the baseline's, and an owner must approve yours",
    );
    if !config.policy.allow_new_tests {
        note(
            "new-tests",
            &touched.added,
            "these are new where the exam is kept: the verifier runs the exam without them, and an owner must approve them",
        );
    }
    note(
        "harness",
        &crate::verify::harness(store, &config, &touched, &place.base_tree),
        "these can change how the oracle's commands run, so a person will be asked",
    );
    note("outside-intent", &touched.outside, "the intent does not name these, so a person will be asked");
    let radius = touched.radius(&config)?;
    Ok(Answer {
        json: json!({
            "ok": ok, "snapshot": snapshot, "tree": tree, "checks": checks, "elsewhere": elsewhere,
            "notes": notes, "radius": radius,
        }),
        text,
        code: if ok { 0 } else { 1 },
    })
}
