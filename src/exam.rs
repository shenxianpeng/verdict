//! Asking the oracle. A question is named by its content, so that it is
//! answered once: twenty agents with the same code do not run the same test
//! twenty times.

use crate::config::{Check, Config, Globs};
use crate::identity::{self, Identity};
use crate::object::{self, Body, Evidence, Object};
use crate::parse;
use crate::run::{self, Ran};
use crate::store::Store;
use anyhow::Result;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct Examiner<'a> {
    pub store: &'a Store,
    pub config: &'a Config,
    /// Who signs what is found.
    pub signer: &'a Identity,
    /// Whose earlier evidence answers a question. `None`: anyone's, which is
    /// right for an author and never for a verdict.
    pub trusted: Option<Vec<String>>,
    /// Ask again even where an answer is known.
    pub fresh: bool,
}

#[derive(Clone, Debug)]
pub struct Found {
    pub id: String,
    pub evidence: Evidence,
    /// An earlier answer was used, and nothing was run.
    pub reused: bool,
    /// Who signed it.
    pub by: String,
}

impl Examiner<'_> {
    /// The files a question is about: the whole tree, or those its `inputs` name.
    fn files(&self, tree: &str, inputs: &[String]) -> Result<serde_json::Value> {
        if inputs.is_empty() {
            return Ok(json!(tree));
        }
        let globs = Globs::new(inputs)?;
        let files: BTreeMap<String, String> =
            self.store.git.files(tree)?.into_iter().filter(|(path, _)| globs.matches(path)).collect();
        Ok(json!(object::hash(&serde_json::to_vec(&files)?)))
    }

    /// The name of a question: what is run, on which files, in which environment.
    pub fn key(
        &self,
        property: &str,
        spec: &serde_json::Value,
        tree: &str,
        env: &str,
        inputs: &[String],
    ) -> Result<String> {
        let files = self.files(tree, inputs)?;
        let question = json!({"property": property, "spec": spec, "files": files, "env": env, "network": self.config.env.network, "opens": self.config.env.watch_files, "secret_files": self.config.env.secret_files});
        Ok(object::hash(&serde_json::to_vec(&question)?))
    }

    /// The same question with no machine in it: what is run, on which files.
    /// Each system answers it for itself, and the answers are found under this name.
    pub fn question(
        &self,
        property: &str,
        spec: &serde_json::Value,
        tree: &str,
        inputs: &[String],
    ) -> Result<String> {
        let files = self.files(tree, inputs)?;
        let question = json!({"property": property, "spec": spec, "files": files, "network": self.config.env.network, "opens": self.config.env.watch_files, "secret_files": self.config.env.secret_files});
        Ok(object::hash(&serde_json::to_vec(&question)?))
    }

    /// The question that a check asks of a tree, with no machine in it.
    pub fn question_of(&self, check: &Check, tree: &str) -> Result<String> {
        let spec = json!({"run": check.run, "format": check.format});
        self.question(&format!("check:{}", check.name), &spec, tree, &check.inputs)
    }

    /// What was answered to a question on another system, newest first, by
    /// those whose word counts there and never by `except`, the author of the
    /// claim. A run that failed, was flaky or did not end is an answer too: it
    /// cannot be asked again from here.
    pub fn answers(&self, os: &str, question: &str, trusted: &[String], except: &str) -> Vec<Found> {
        let mut all = Vec::new();
        for id in self.store.listed("answers", &format!("{os}-{question}")) {
            let Ok(object) = self.store.get(&id) else { continue };
            let Some(by) = identity::signer(&object) else { continue };
            if by == except || !trusted.contains(&by) {
                continue;
            }
            if let Body::Evidence(evidence) = object.body {
                if evidence.os == os && evidence.question == question {
                    all.push(Found { id, evidence, reused: true, by });
                }
            }
        }
        all.sort_by(|a, b| b.evidence.at.cmp(&a.evidence.at));
        all
    }

    /// An earlier answer to the same question, by someone whose word counts here.
    pub fn known(&self, key: &str) -> Option<Found> {
        if self.fresh {
            return None;
        }
        for id in self.store.listed("evidence", key).into_iter().rev() {
            let Ok(object) = self.store.get(&id) else { continue };
            let Some(by) = identity::signer(&object) else { continue };
            if self.trusted.as_ref().is_some_and(|trusted| !trusted.contains(&by)) {
                continue;
            }
            if let Body::Evidence(evidence) = object.body {
                // What failed once and passed once is not known.
                if evidence.key == key && evidence.flaky.is_empty() && evidence.exit.is_some() {
                    return Some(Found { id, evidence, reused: true, by });
                }
            }
        }
        None
    }

    pub fn keep(&self, mut evidence: Evidence) -> Result<Found> {
        evidence.os = crate::sys::os();
        evidence.arch = std::env::consts::ARCH.to_string();
        let id = self.store.put(&self.signer.sign(Object::new(Body::Evidence(evidence.clone()))))?;
        file(self.store, &id, &evidence)?;
        Ok(Found { id, evidence, reused: false, by: self.signer.public() })
    }

    /// Whether what a build leaves behind may come along into forks: only where
    /// every fork is shown to its commands at one path, or the oracle says that
    /// what is built here does not mind being moved.
    pub fn carries(&self) -> bool {
        crate::watch::can_place() || self.config.env.movable
    }

    pub fn run(&self, dir: &Path, command: &str, timeout: u64) -> Result<Ran> {
        let at = self.store.dir.join("at");
        let at = if crate::watch::can_place() {
            std::fs::create_dir_all(&at)?;
            Some(at.as_path())
        } else {
            None
        };
        run::run(dir, at, command, Duration::from_secs(timeout), &self.config.env)
    }

    /// A file as a path in the tree, however the output named it: tools remember
    /// whole paths from earlier runs elsewhere.
    fn in_tree(&self, file: &str, dir: &Path) -> String {
        let file = &crate::sys::slashed(file);
        if file.is_empty()
            || (!file.starts_with('/') && !file.starts_with("..") && !Path::new(file).is_absolute())
        {
            return file.to_string();
        }
        let at = self.store.dir.join("at");
        let mut whole = PathBuf::new();
        for part in at.join(file).components() {
            match part {
                std::path::Component::ParentDir => {
                    whole.pop();
                }
                std::path::Component::CurDir => {}
                part => whole.push(part),
            }
        }
        let forks = self.store.dir.join("forks");
        let inside = whole.strip_prefix(&at).or_else(|_| whole.strip_prefix(dir)).ok().or_else(|| {
            // Another fork's path: the same file, as this tree has it.
            let rest = whole.strip_prefix(&forks).ok()?;
            let mut parts = rest.components();
            parts.next()?;
            Some(parts.as_path())
        });
        match inside {
            Some(path) if !path.as_os_str().is_empty() => crate::sys::slashed(&path.to_string_lossy()),
            _ => file.to_string(),
        }
    }

    /// Runs one check of the oracle in `dir`, which holds the files of `tree`.
    pub fn check(&self, check: &Check, dir: &Path, tree: &str, env: &str) -> Result<Found> {
        let property = format!("check:{}", check.name);
        let spec = json!({"run": check.run, "format": check.format});
        let key = self.key(&property, &spec, tree, env, &check.inputs)?;
        if let Some(found) = self.known(&key) {
            return Ok(found);
        }
        let question = self.question(&property, &spec, tree, &check.inputs)?;
        let ran = self.run(dir, &check.run, check.timeout)?;
        let text = ran.text();
        let mut parsed = parse::parse(&check.format, &check.run, &text, dir);
        if !check.one.is_empty() {
            for failure in &mut parsed.failures {
                failure.repro = check.one.replace("{}", &failure.test);
            }
        }
        let mut failures = parsed.failures;
        for failure in &mut failures {
            failure.file = self.in_tree(&failure.file, dir);
        }
        if ran.timed_out {
            failures.push(object::Failure {
                test: check.name.clone(),
                message: format!("no end after {} s", check.timeout),
                repro: check.run.clone(),
                ..Default::default()
            });
        } else if ran.exit != Some(0) && failures.is_empty() {
            failures.push(parse::unnamed_failure(&check.name, &check.run, &text));
        }
        let passed = ran.exit == Some(0) && failures.is_empty();

        // A few failures are run once more, each alone. One that passes then is
        // not the change's fault, or not only.
        let mut flaky = Vec::new();
        if !passed && !ran.timed_out && failures.len() <= 3 {
            for failure in &failures {
                if failure.repro.is_empty()
                    || failure.repro == check.run
                    || !parsed.tests.contains_key(&failure.test)
                {
                    continue;
                }
                let again = self.run(dir, &failure.repro, check.timeout)?;
                if again.exit == Some(0) {
                    flaky.push(failure.test.clone());
                }
            }
        }
        let evidence = Evidence {
            key,
            property,
            question,
            tree: tree.to_string(),
            env: env.to_string(),
            run: check.run.clone(),
            exit: ran.exit,
            ms: ran.ms,
            passed,
            tests: parsed.tests,
            count: parsed.count,
            failures,
            flaky,
            watched: ran.watched,
            opens: ran.opens,
            hidden: ran.hidden,
            egress: ran.egress,
            secrets: ran.secrets,
            log: self.store.put_log(&ran.output)?,
            at: object::now(),
            ..Default::default()
        };
        self.keep(evidence)
    }
}

/// Files evidence where it is looked for: under its key, and under the system
/// and the question it answers.
pub fn file(store: &Store, id: &str, evidence: &Evidence) -> Result<()> {
    store.file_under("evidence", &evidence.key, id)?;
    if !evidence.os.is_empty() && !evidence.question.is_empty() {
        store.file_under("answers", &format!("{}-{}", evidence.os, evidence.question), id)?;
    }
    Ok(())
}
