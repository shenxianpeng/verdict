//! The verifier's side. It takes nothing from the author but the tree: it
//! reads the oracle from the baseline, runs it itself, and looks for a way
//! in which the claim is false.

use crate::Answer;
use crate::author;
use crate::config::Config;
use crate::exam::{Examiner, Found};
use crate::fork::{self, Fork};
use crate::git::Git;
use crate::identity::{self, Identity};
use crate::object::{self, Body, Claim, Decision, Object, Outcome, Ruling, Status, Verdict, short};
use crate::scope::{self, Touched};
use crate::snapshot::{self, Baseline};
use crate::store::Store;
use anyhow::{Result, anyhow, bail};
use serde_json::json;
use std::path::Path;

/// The author's claim that the working tree satisfies its intent, with one
/// claim for each property that will be held against it.
pub fn propose(store: &Store, dir: &Path, note: &str) -> Result<Answer> {
    let place = author::place(store, dir)?;
    let config = Config::of_tree(&store.git, &place.base_tree)?;
    let signer = Identity::load_or_create(&place.author)?;
    let tree = Git::at(&place.root).write_working_tree(&store.tmp())?;
    if tree == place.base_tree {
        bail!("nothing differs from the baseline");
    }
    let (snapshot, _) = snapshot::make(store, &tree, snapshot::environment(store, &config)?)?;
    let at = object::now();
    let mut properties = vec!["scope".to_string(), "oracle".to_string()];
    properties.extend(config.checks.iter().map(|c| format!("check:{}", c.name)));
    properties.extend(config.contracts.iter().map(|c| format!("contract:{}", c.name)));
    properties.extend(config.budgets.iter().map(|c| format!("budget:{}", c.name)));
    properties.extend(["egress".to_string(), "secrets".to_string()]);
    let mut parts = Vec::new();
    for property in properties {
        let part = Claim {
            snapshot: snapshot.clone(),
            base: place.base.clone(),
            intent: place.intent.clone(),
            property,
            at,
            ..Default::default()
        };
        parts.push(store.put(&signer.sign(Object::new(Body::Claim(part))))?);
    }
    let claim = Claim {
        snapshot: snapshot.clone(),
        base: place.base.clone(),
        intent: place.intent.clone(),
        property: "satisfies".to_string(),
        parts,
        note: note.to_string(),
        at,
        ..Default::default()
    };
    let id = store.put(&signer.sign(Object::new(Body::Claim(claim))))?;
    store.file_under("claims", "all", &id)?;
    Ok(Answer::new(
        json!({"claim": id, "snapshot": snapshot, "tree": tree, "by": signer.public(), "next": [format!("temsel verify {}", short(&id))]}),
        format!("{id}\nnow someone else rules on it: temsel verify {}", short(&id)),
    ))
}

pub fn claim(store: &Store, id: &str) -> Result<(String, Claim, String)> {
    let id = store.resolve(id)?;
    let object = store.get(&id)?;
    let by = identity::signer(&object)
        .ok_or_else(|| anyhow!("the claim {} is not signed, or its signature is wrong", short(&id)))?;
    match object.body {
        Body::Claim(claim) if claim.property == "satisfies" => Ok((id, claim, by)),
        _ => bail!("{} is not a claim about a whole change", short(&id)),
    }
}

/// What one verification works with.
pub struct Session<'a> {
    pub store: &'a Store,
    pub config: &'a Config,
    pub baseline: &'a Baseline,
    pub examiner: Examiner<'a>,
    /// The environment of this machine, as a hash.
    pub env: String,
    pub rulings: Vec<Ruling>,
    pub next: Vec<String>,
    /// The name of the verifier's key, and its own fork of the baseline, made when first needed.
    pub verifier: String,
    pub base_fork: Option<Fork>,
    /// Everything that was run here on the change, and on the baseline, for what the runs reached.
    pub now: Vec<Found>,
    pub was: Vec<Found>,
    /// The system that the rulings made from now on are about. Empty: none in particular.
    pub on: String,
    /// The systems the oracle must have been run on: the baseline's, and the intent's.
    pub required: Vec<String>,
    /// The author of the claim, whose own evidence never counts.
    pub author: String,
    /// One line for each system that was looked at.
    pub platforms: Vec<object::Platform>,
}

impl<'a> Session<'a> {
    /// For a verifier: only what verifiers found is taken as known.
    pub fn new(
        store: &'a Store,
        config: &'a Config,
        baseline: &'a Baseline,
        verifier: &'a Identity,
        env: String,
        fresh: bool,
    ) -> Self {
        let examiner = Examiner {
            store,
            config,
            signer: verifier,
            trusted: Some(config.trust.verifiers.clone()),
            fresh,
        };
        Session {
            store,
            config,
            baseline,
            examiner,
            env,
            rulings: Vec::new(),
            next: Vec::new(),
            verifier: verifier.name.clone(),
            base_fork: None,
            now: Vec::new(),
            was: Vec::new(),
            on: String::new(),
            required: config.platforms.required.clone(),
            author: String::new(),
            platforms: Vec::new(),
        }
    }

    /// A directory with the baseline's files, to run on what the baseline was not asked yet.
    pub fn base_dir(&mut self) -> Result<std::path::PathBuf> {
        if self.base_fork.is_none() {
            let name = format!("v-base-{}-{}", short(&self.baseline.tree), std::process::id());
            self.base_fork =
                Some(scratch(self.store, self.baseline, &name, &self.baseline.tree, &self.verifier)?);
        }
        Ok(self.base_fork.as_ref().unwrap().path.clone())
    }

    pub fn done(&mut self) {
        if let Some(fork) = self.base_fork.take() {
            let _ = fork::drop(self.store, &fork.name);
        }
    }

    pub fn rule(
        &mut self,
        property: &str,
        status: Status,
        code: &str,
        detail: impl Into<String>,
    ) -> &mut Ruling {
        self.rulings.push(Ruling {
            property: property.to_string(),
            platform: self.on.clone(),
            status,
            code: code.to_string(),
            detail: detail.into(),
            failures: Vec::new(),
            evidence: Vec::new(),
        });
        self.rulings.last_mut().unwrap()
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        self.done();
    }
}

/// A fork that only the verifier works in, with the files of `tree`.
pub fn scratch(store: &Store, baseline: &Baseline, name: &str, tree: &str, verifier: &str) -> Result<Fork> {
    if fork::list(store).iter().any(|f| f.name == name) {
        fork::drop(store, name)?;
    }
    let fork = fork::create(store, baseline, Some(name), None, None, verifier)?;
    move_to(&fork, &baseline.tree, tree)?;
    Ok(fork)
}

/// Changes the files of a fork from one tree to another, touching only what differs.
pub fn move_to(fork: &Fork, from: &str, to: &str) -> Result<()> {
    if from != to {
        Git::at(&fork.path).run(["read-tree", "-m", "-u", from, to])?;
    }
    Ok(())
}

/// The baseline merged with the change, or the paths that conflict.
pub fn landing(
    store: &Store,
    onto: &str,
    base_tree: &str,
    tree: &str,
) -> Result<std::result::Result<String, Vec<String>>> {
    if base_tree == onto {
        return Ok(Ok(tree.to_string()));
    }
    let git = &store.git;
    let origin = git.commit_tree(base_tree, &[], "base")?;
    let ours = git.commit_tree(onto, &[&origin], "baseline")?;
    let theirs = git.commit_tree(tree, &[&origin], "change")?;
    let out = git
        .command()
        .args(["merge-tree", "--write-tree", "--name-only", "--no-messages", &ours, &theirs])
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let merged = lines.next().unwrap_or("").to_string();
    match out.status.code() {
        Some(0) => Ok(Ok(merged)),
        Some(1) => Ok(Err(lines.filter(|l| !l.is_empty()).map(str::to_string).collect())),
        _ => bail!("git merge-tree: {}", String::from_utf8_lossy(&out.stderr).trim()),
    }
}

/// A tree like `tree`, with these paths as they are in `from` (or gone, if they
/// are not there), and these files added.
pub fn with_files(
    store: &Store,
    tree: &str,
    from: &str,
    paths: &[String],
    add: &std::collections::BTreeMap<String, String>,
) -> Result<String> {
    if paths.is_empty() && add.is_empty() {
        return Ok(tree.to_string());
    }
    let index = store.tmp().join(format!("exam-index-{}", std::process::id()));
    let git = store.git.with_index(&index);
    let result = (|| {
        git.run(["read-tree", tree])?;
        for path in paths {
            let entry = store.git.run(["ls-tree", from, "--", path])?;
            match entry.split_once('\t') {
                Some((meta, _)) => {
                    let mut meta = meta.split(' ');
                    let (mode, _, blob) =
                        (meta.next().unwrap_or("100644"), meta.next(), meta.next().unwrap_or(""));
                    git.run(["update-index", "--add", "--cacheinfo", &format!("{mode},{blob},{path}")])?;
                }
                None => {
                    git.run(["update-index", "--force-remove", "--", path])?;
                }
            }
        }
        for (path, blob) in add {
            git.run(["update-index", "--add", "--cacheinfo", &format!("100644,{blob},{path}")])?;
        }
        git.run(["write-tree"])
    })();
    let _ = std::fs::remove_file(&index);
    result
}

/// Files that change how every test runs. A new one can empty an exam without touching it.
const HARNESS: [&str; 27] = [
    "conftest.py",
    "pytest.ini",
    "pyproject.toml",
    "tox.ini",
    "noxfile.py",
    "setup.cfg",
    "sitecustomize.py",
    "usercustomize.py",
    "package.json",
    "jest.config",
    "jest.setup",
    "vitest.config",
    "babel.config",
    ".mocharc",
    "karma.conf",
    ".npmrc",
    ".yarnrc",
    "build.rs",
    "rust-toolchain",
    "testmain",
    "makefile",
    "gnumakefile",
    "justfile",
    "taskfile",
    "rakefile",
    "gradle.properties",
    ".bazelrc",
];

/// Whether a changed path can change how the oracle's commands run: a file
/// that test tools read on their own, or one named like a word of a command
/// (`pytest.py` beside `python3 -m pytest` is run in place of pytest).
fn runs_the_exam(status: char, path: &str, config: &Config, in_baseline: &dyn Fn(&str) -> bool) -> bool {
    let lower = path.to_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    if HARNESS.iter().any(|h| name.starts_with(h))
        || lower.starts_with(".cargo/")
        || lower.contains("/.cargo/")
    {
        return true;
    }
    let first = path.split('/').next().unwrap_or(path);
    let top = first.to_lowercase();
    let top = top.split('.').next().unwrap_or("").to_string();
    // A check runs the exam, so a file that its command names is the exam's. A contract,
    // a budget or a probe often runs the product itself, which is what changes are for.
    let checks = config.checks.iter().flat_map(|c| [&c.run, &c.one]).map(|run| (true, run));
    let others = config.contracts.iter().map(|c| &c.run);
    let others = others.chain(config.budgets.iter().flat_map(|b| [&b.run, &b.prepare]));
    let others = others.chain(config.probes.iter().map(|p| &p.run)).map(|run| (false, run));
    for (exam, command) in checks.chain(others) {
        for word in
            command.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-' || c == '.' || c == '/'))
        {
            let word = word.to_lowercase();
            let word = word.trim_start_matches("./");
            if word.len() < 2 {
                continue;
            }
            if exam && (word == lower || (word.contains('.') && !word.contains('/') && word == name)) {
                return true;
            }
            // A new file or directory at the top, named like a program or a module of a
            // command, is found before the real one.
            let module = word.split('.').next().unwrap_or("");
            if status == 'A'
                && !word.contains('/')
                && module.len() >= 2
                && module == top
                && !in_baseline(first)
            {
                return true;
            }
        }
    }
    false
}

/// Lines a change added that switch a test off, and how many asserting lines it
/// removed from files that look like tests. Hints, not proof.
fn weakening(git: &Git, base: &str, tree: &str) -> Result<Vec<String>> {
    const SKIPS: [&str; 14] = [
        "#[ignore",
        "@pytest.mark.skip",
        "pytest.skip(",
        "@unittest.skip",
        "t.Skip(",
        "t.SkipNow(",
        ".skip(",
        "xit(",
        "xdescribe(",
        "@Disabled",
        "@Ignore",
        "it.todo(",
        "pytest.mark.xfail",
        "#[cfg(any())]",
    ];
    const ASSERTS: [&str; 6] = ["assert", "expect(", "require.", ".should", "t.Error", "t.Fatal"];
    let diff = git.run(["diff-tree", "-r", "-p", "--unified=0", "--no-renames", base, tree])?;
    let mut found = Vec::new();
    let mut file = String::new();
    let mut line_number = 0u32;
    let (mut fewer, mut in_test) = (std::collections::BTreeMap::<String, i32>::new(), false);
    for line in diff.lines() {
        if let Some(path) = line.strip_prefix("+++ b/") {
            file = path.to_string();
            let lower = file.to_lowercase();
            in_test = lower.contains("test") || lower.contains("spec");
        } else if let Some(rest) = line.strip_prefix("@@ ") {
            // "@@ -a,b +c,d @@"
            line_number = rest
                .split('+')
                .nth(1)
                .and_then(|p| p.split([',', ' ']).next())
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
        } else if line.starts_with('+') && !line.starts_with("+++") {
            let added = &line[1..];
            if let Some(mark) = SKIPS.iter().find(|mark| added.contains(**mark)) {
                found.push(format!("{file}:{line_number}: adds {mark}"));
            }
            if in_test && ASSERTS.iter().any(|a| added.contains(a)) {
                *fewer.entry(file.clone()).or_default() -= 1;
            }
            line_number += 1;
        } else if line.starts_with('-')
            && !line.starts_with("---")
            && in_test
            && ASSERTS.iter().any(|a| line.contains(a))
        {
            *fewer.entry(file.clone()).or_default() += 1;
        }
    }
    for (file, fewer) in fewer {
        // A deleted file is seen as removed tests; here it is about files that stay.
        if fewer > 0 && git.file(tree, &file).is_some() {
            found.push(format!("{file}: {fewer} asserting line{} fewer", if fewer == 1 { "" } else { "s" }));
        }
    }
    Ok(found)
}

/// Changed files that can change how the oracle's commands run, other than the sealed ones.
pub fn harness(store: &Store, config: &Config, touched: &Touched, base: &str) -> Vec<String> {
    let in_baseline = |top: &str| store.git.has(base, top);
    touched
        .changed
        .iter()
        .filter(|(_, path)| {
            !touched.sealed.contains(path) && !touched.added.contains(path) && !touched.given.contains(path)
        })
        .filter(|(status, path)| runs_the_exam(*status, path, config, &in_baseline))
        .map(|(_, path)| path.clone())
        .collect()
}

/// What the scope and the oracle rulings say, before anything is run.
pub fn rule_on_paths(session: &mut Session, touched: &Touched, base: &str, tree: &str) -> Result<()> {
    if !touched.forbidden.is_empty() {
        session.rule(
            "scope",
            Status::Refuted,
            "forbidden",
            format!("no change may touch: {}", touched.forbidden.join(", ")),
        );
        session.next.push(format!("leave these as the baseline has them: {}", touched.forbidden.join(", ")));
    } else if !touched.outside.is_empty() {
        session.rule(
            "scope",
            Status::Unknown,
            "outside-intent",
            format!("the intent does not name: {}", touched.outside.join(", ")),
        );
    } else {
        session.rule("scope", Status::Holds, "", "");
    }

    let harness = harness(session.store, session.config, touched, base);
    let hints = weakening(&session.store.git, base, tree)?;
    if !touched.sealed.is_empty() {
        session.rule("oracle", Status::Unknown, "oracle-changed", format!("the change modifies or deletes sealed files: {}. They were judged as the baseline has them; an owner must approve the new ones", touched.sealed.join(", ")));
    }
    if !touched.added.is_empty() && !session.config.policy.allow_new_tests {
        session.rule(
            "oracle",
            Status::Unknown,
            "oracle-extended",
            format!(
                "the change adds files where the exam is kept: {}. The exam was run without them; an owner must approve them",
                touched.added.join(", ")
            ),
        );
    }
    if !harness.is_empty() {
        session.rule(
            "oracle",
            Status::Unknown,
            "harness-changed",
            format!(
                "these can change how the oracle's commands run: {}. If one is the product and not the exam, have the check run it through a sealed script",
                harness.join(", ")
            ),
        );
    }
    if !hints.is_empty() {
        session.rule("oracle", Status::Unknown, "tests-weakened", hints.join("; "));
    }
    Ok(())
}

/// What can be said of a change before anything is run.
pub fn rule_first(
    session: &mut Session,
    touched: &Touched,
    land: &str,
    intent: Option<&object::Intent>,
    by_owner: bool,
) -> Result<()> {
    let base = session.baseline.tree.clone();
    rule_on_paths(session, touched, &base, land)?;
    if session.config.checks.is_empty() {
        session.rule("oracle", Status::Unknown, "no-checks", "the oracle has no check, so nothing was tried");
    }
    if intent.is_some_and(|i| !i.accept.is_empty()) && !by_owner {
        session.rule(
            "done",
            Status::Unknown,
            "exam-not-sealed-by-an-owner",
            "the intent's own tests were sealed by someone who is not an owner, and do not count",
        );
    }
    Ok(())
}

/// How much a change can break, and whether the policy lets that in without a person.
pub fn rule_on_policy(session: &mut Session, radius: &object::Radius, by_owner: bool) {
    let policy = &session.config.policy;
    if radius.class != "small" {
        let detail = format!(
            "{} files and {} lines; the policy lets in {} and {} without a person",
            radius.files, radius.lines, policy.allow_files, policy.allow_lines
        );
        session.rule("radius", Status::Unknown, "large", detail);
    }
    if session.config.policy.owner_intent && !by_owner {
        session.rule(
            "intent",
            Status::Unknown,
            "not-sealed-by-an-owner",
            "the policy lets in only changes whose intent an owner sealed",
        );
    }
}

/// Runs every check on a tree and rules on each by comparing with the baseline's result.
pub fn rule_on_checks(
    session: &mut Session,
    fork: &Fork,
    tree: &str,
    before: &[Found],
    own_oracle: bool,
) -> Result<Vec<Found>> {
    let os = crate::sys::os();
    let mut all = Vec::new();
    for (check, before) in session.config.checks.iter().filter(|check| check.runs_on(&os)).zip(before) {
        let found = session.examiner.check(check, &fork.path, tree, &session.env)?;
        session.now.push(found.clone());
        compare(session, &check.name, &found, before, own_oracle);
        all.push(found);
    }
    Ok(all)
}

/// Rules on one check by holding its result on the change against its result
/// on the baseline, both from the same system and the same environment.
pub fn compare(session: &mut Session, name: &str, found: &Found, before: &Found, own_oracle: bool) {
    // Where the repair is to be seen, when that is not where the verifier is.
    let elsewhere = if session.on.is_empty() || session.on == crate::sys::os() {
        String::new()
    } else {
        format!(" on {}", session.on)
    };
    {
        let property = format!("check:{name}");
        let (now, was) = (&found.evidence, &before.evidence);
        let evidence = vec![found.id.clone(), before.id.clone()];
        let mut mine = Vec::new();
        let (mut flaky, mut old) = (Vec::new(), Vec::new());
        for failure in &now.failures {
            let failed_before = if was.tests.is_empty() {
                !was.passed
            } else {
                was.tests.get(&failure.test) == Some(&Outcome::Fail)
            };
            if now.flaky.contains(&failure.test) {
                flaky.push(failure.test.clone());
            } else if failed_before {
                old.push(failure.test.clone());
            } else {
                mine.push(failure.clone());
            }
        }
        if !mine.is_empty() || (!now.passed && flaky.is_empty() && old.is_empty()) {
            let code = if now.exit.is_none() {
                "timeout"
            } else if own_oracle {
                "fails-with-its-own-tests"
            } else {
                "fails"
            };
            let detail = format!(
                "{} of {} tests fail that pass on the baseline",
                mine.len(),
                now.tests.len().max(mine.len())
            );
            for failure in mine.iter().take(3) {
                let place = if failure.file.is_empty() {
                    String::new()
                } else {
                    format!(" at {}:{}", failure.file, failure.line)
                };
                let again = if failure.repro.is_empty() {
                    String::new()
                } else {
                    format!(" (see it: {})", failure.repro)
                };
                session.next.push(format!("repair {}{place}{elsewhere}{again}", failure.test));
            }
            let ruling = session.rule(&property, Status::Refuted, code, detail);
            ruling.failures = mine;
            ruling.evidence = evidence.clone();
        } else if !old.is_empty() {
            session
                .rule(
                    &property,
                    Status::Unknown,
                    "baseline-broken",
                    format!("the baseline fails the same way: {}", old.join(", ")),
                )
                .evidence = evidence.clone();
        } else if !flaky.is_empty() {
            session
                .rule(
                    &property,
                    Status::Unknown,
                    "flaky",
                    format!("failed, and passed when run again: {}", flaky.join(", ")),
                )
                .evidence = evidence.clone();
        } else {
            session
                .rule(
                    &property,
                    Status::Holds,
                    if own_oracle { "with-its-own-tests" } else { "" },
                    format!(
                        "{} tests{}",
                        now.tests.len().max(now.count as usize),
                        if own_oracle { ", with the sealed files as the change has them" } else { "" }
                    ),
                )
                .evidence = evidence.clone();
        }

        // A test that the baseline had and the change has not is a weaker oracle, whatever else is true.
        if !own_oracle || now.passed {
            let gone: Vec<&String> = was
                .tests
                .iter()
                .filter(|(name, outcome)| **outcome == Outcome::Pass && !now.tests.contains_key(*name))
                .map(|(name, _)| name)
                .collect();
            let skipped: Vec<&String> = was
                .tests
                .iter()
                .filter(|(name, outcome)| {
                    **outcome == Outcome::Pass && now.tests.get(*name) == Some(&Outcome::Skip)
                })
                .map(|(name, _)| name)
                .collect();
            let list =
                |names: &[&String]| names.iter().take(10).map(|n| n.as_str()).collect::<Vec<_>>().join(", ");
            // Only when the run came to an end: a build that fails lists no tests at all.
            if !gone.is_empty() && now.passed {
                session
                    .rule(
                        "oracle",
                        Status::Unknown,
                        "tests-removed",
                        format!(
                            "{}: {} tests of the baseline no longer run: {}",
                            name,
                            gone.len(),
                            list(&gone)
                        ),
                    )
                    .evidence = evidence.clone();
            }
            if !skipped.is_empty() {
                session
                    .rule(
                        "oracle",
                        Status::Unknown,
                        "tests-skipped",
                        format!("{}: {} tests are now skipped: {}", name, skipped.len(), list(&skipped)),
                    )
                    .evidence = evidence.clone();
            }
            if was.tests.is_empty() && now.tests.is_empty() && now.count < was.count && now.passed {
                session
                    .rule(
                        "oracle",
                        Status::Unknown,
                        "fewer-tests",
                        format!("{}: {} tests passed on the baseline, {} now", name, was.count, now.count),
                    )
                    .evidence = evidence;
            }
        }
    }
}

/// The baseline's own answers to the oracle, by a verifier. Asked once for each baseline.
pub fn baseline_evidence(session: &mut Session) -> Result<Vec<Found>> {
    let os = crate::sys::os();
    let mut all = Vec::new();
    for check in session.config.checks.clone().iter().filter(|check| check.runs_on(&os)) {
        let property = format!("check:{}", check.name);
        let spec = json!({"run": check.run, "format": check.format});
        let key =
            session.examiner.key(&property, &spec, &session.baseline.tree, &session.env, &check.inputs)?;
        let found = match session.examiner.known(&key) {
            Some(found) => found,
            None => {
                let dir = session.base_dir()?;
                session.examiner.check(check, &dir, &session.baseline.tree, &session.env)?
            }
        };
        all.push(found);
    }
    Ok(all)
}

/// The line of the system the verifier itself is on, from what it ran there.
pub fn here(session: &Session) -> Option<object::Platform> {
    if session.now.is_empty() {
        return None;
    }
    let runs = || session.now.iter().chain(&session.was);
    let by: std::collections::BTreeSet<String> = runs().map(|found| found.by.clone()).collect();
    Some(object::Platform {
        os: crate::sys::os(),
        required: false,
        status: Status::Unknown,
        ran: true,
        watched: runs().all(|found| found.evidence.watched),
        by: by.into_iter().collect(),
        env: session.env.clone(),
    })
}

/// The other systems that the baseline or the intent asks for. The verifier
/// cannot run anything there. It takes what verifiers, and the witnesses of
/// that system, answered there to the same questions, and holds the answer
/// for the change against the answer for the baseline from the same
/// environment, as it does with its own runs. A system that nobody answered
/// from is `unknown`.
///
/// `trees` are the trees the oracle is run on, each with whether the sealed
/// files in it are the change's own.
pub fn rule_on_platforms(session: &mut Session, trees: &[(String, bool)], claim: &str) -> Result<()> {
    let here = crate::sys::os();
    let mut unasked = Vec::new();
    for os in session.required.clone().iter().filter(|os| **os != here) {
        let trusted = session.config.trust.for_evidence_on(os);
        let checks: Vec<_> = session.config.checks.iter().filter(|c| c.runs_on(os)).cloned().collect();
        session.on = os.clone();
        let (mut now, mut was, mut missing) = (Vec::new(), Vec::new(), Vec::new());
        for (tree, own_oracle) in trees {
            for check in &checks {
                let asked = session.examiner.question_of(check, tree)?;
                let answers = session.examiner.answers(os, &asked, &trusted, &session.author);
                let Some(found) = answers.into_iter().next() else {
                    missing.push(format!("check:{} on the change", check.name));
                    continue;
                };
                let asked = session.examiner.question_of(check, &session.baseline.tree)?;
                let answers = session.examiner.answers(os, &asked, &trusted, &session.author);
                let Some(before) = answers.into_iter().find(|b| b.evidence.env == found.evidence.env) else {
                    missing.push(format!(
                        "check:{} on the baseline, in the environment of the change's run",
                        check.name
                    ));
                    continue;
                };
                compare(session, &check.name, &found, &before, *own_oracle);
                now.push(found);
                was.push(before);
            }
        }
        if checks.is_empty() {
            session.rule(
                "platform",
                Status::Unknown,
                "no-checks",
                format!("the oracle has no check that runs on {os}, so nothing was tried there"),
            );
        }
        if !missing.is_empty() {
            missing.dedup();
            session.rule(
                "platform",
                Status::Unknown,
                "not-run",
                format!(
                    "nobody whose word counts on {os} ran the oracle there: no answer for {}",
                    missing.join(", ")
                ),
            );
            unasked.push(os.clone());
        }
        crate::behaviour::rule_on_reach(session, os, &now, &was);
        let by: std::collections::BTreeSet<String> = now.iter().chain(&was).map(|f| f.by.clone()).collect();
        session.platforms.push(object::Platform {
            os: os.clone(),
            required: true,
            status: Status::Unknown,
            ran: !now.is_empty(),
            watched: !now.is_empty() && now.iter().chain(&was).all(|found| found.evidence.watched),
            by: by.into_iter().collect(),
            env: now.first().map(|found| found.evidence.env.clone()).unwrap_or_default(),
        });
    }
    session.on.clear();
    if !unasked.is_empty() {
        session.next.push(format!(
            "have the oracle run on {}: `temsel pack {claim}` here, `temsel witness FILE` there, then `temsel verify {claim} --with ANSWERS` here",
            unasked.join(" and on "),
            claim = short(claim)
        ));
    }
    Ok(())
}

/// The worst that the rulings about one system say.
fn status_on(rulings: &[Ruling], os: &str) -> Status {
    let about = || rulings.iter().filter(|r| r.platform == os);
    if about().any(|r| r.status == Status::Refuted) {
        Status::Refuted
    } else if about().any(|r| r.status == Status::Unknown) || about().next().is_none() {
        Status::Unknown
    } else {
        Status::Holds
    }
}

pub fn decide(rulings: &[Ruling]) -> Decision {
    if rulings.iter().any(|r| r.status == Status::Refuted) {
        Decision::Block
    } else if rulings.iter().any(|r| r.status == Status::Unknown) {
        Decision::Review
    } else {
        Decision::Allow
    }
}

pub fn verify(store: &Store, id: &str, key: Option<&str>, fresh: bool) -> Result<Answer> {
    let (id, claim, author) = claim(store, id)?;
    let baseline = Baseline::read(store)?;
    let config = baseline.config(&store.git)?;
    let verifier = Identity::choose(key, "owner")?;
    // The line that everything else rests on.
    if verifier.public() == author {
        bail!("the author of a claim cannot rule on it: verify with another key");
    }
    if !config.trust.verifiers.contains(&verifier.public()) {
        bail!("the key {} is not a verifier in the baseline's {}", verifier.name, crate::config::FILE);
    }
    let about = snapshot::environment(store, &config)?;
    let env = object::hash(&serde_json::to_vec(&about)?);
    let mut session = Session::new(store, &config, &baseline, &verifier, env, fresh);
    session.author = author.clone();

    let (intent, intent_by) = match &claim.intent {
        Some(intent) => {
            let (intent, by) = author::intent(store, intent)?;
            (Some(intent), by)
        }
        None => (None, None),
    };
    // An intent can ask for more systems than the baseline does, whoever sealed it: that only makes it harder.
    require(&mut session, intent.as_ref());
    let by_owner = intent_by.as_ref().is_some_and(|by| config.trust.owners.contains(by));
    let tree = store.snapshot(&claim.snapshot)?.tree;
    let base_tree = store.snapshot(&claim.base)?.tree;

    // 1. What would land: the change on top of the baseline as it is now.
    let merged = match landing(store, &baseline.tree, &base_tree, &tree)? {
        Ok(merged) => merged,
        Err(paths) => {
            session.rule(
                "merge",
                Status::Refuted,
                "conflict",
                format!("the baseline moved, and these no longer merge: {}", paths.join(", ")),
            );
            session.next.push("fork again from the baseline and carry the change over".to_string());
            let radius = scope::touched(&store.git, &config, intent.as_ref(), by_owner, &base_tree, &tree)?
                .radius(&config)?;
            return finish(store, session, &verifier, &id, tree, radius, &[]);
        }
    };
    // The files that say when the work is done count when an owner sealed them.
    let none = Default::default();
    let accept = match &intent {
        Some(intent) if by_owner => &intent.accept,
        _ => &none,
    };
    let land = with_files(store, &merged, &baseline.tree, &[], accept)?;
    if land == baseline.tree {
        bail!("nothing differs from the baseline any more");
    }

    // 2. What it touches.
    let touched = scope::touched(&store.git, &config, intent.as_ref(), by_owner, &baseline.tree, &land)?;
    let radius = touched.radius(&config)?;
    rule_first(&mut session, &touched, &land, intent.as_ref(), by_owner)?;

    // 3. The sealed oracle, run by the verifier, on the change with the exam as the baseline has it.
    // Sealed places are as the baseline has them: what the change did there, and what it added, is set aside.
    let exam = exam_of(store, &baseline.tree, &land, &touched)?;
    // What is run here is about this system, and is said to be.
    session.on = crate::sys::os();
    let before = baseline_evidence(&mut session)?;
    session.was.extend(before.iter().cloned());
    let name = format!("v-{}", short(&id));
    let fork = scratch(store, &baseline, &name, &exam, &verifier.name)?;
    let after = rule_on_checks(&mut session, &fork, &exam, &before, false)?;
    let mut last = after;
    let mut asked = vec![(exam.clone(), false)];

    // 4. With the author's own changes to the exam, if any: that is the tree that would land.
    if exam != land {
        asked.push((land.clone(), true));
        move_to(&fork, &exam, &land)?;
        last = rule_on_checks(&mut session, &fork, &land, &before, true)?;
        if !touched.sealed.is_empty() {
            session.next.push(format!(
                "take back the changes to {}, or ask an owner to approve them",
                touched.sealed.join(", ")
            ));
        }
    }
    let _ = last;

    // 5. Beyond red and green: interfaces and budgets, on the tree that would land.
    if !session.rulings.iter().any(|r| r.status == Status::Refuted) {
        let may_change = match &intent {
            Some(intent) if by_owner => intent.may_change.clone(),
            _ => Vec::new(),
        };
        crate::behaviour::rule_on_contracts(&mut session, &fork.path, &land, &may_change)?;
        crate::behaviour::rule_on_budgets(&mut session, &fork.path, &land)?;
    }
    // 6. Whoever else wants to try. Only where nothing is refuted yet: these can cost.
    if !session.rulings.iter().any(|r| r.status == Status::Refuted) {
        let goal = intent.as_ref().map(|i| i.goal.clone()).unwrap_or_default();
        crate::falsify::rule_on_falsifiers(&mut session, &fork.path, &land, &goal)?;
    }
    let (now, was) = (session.now.clone(), session.was.clone());
    crate::behaviour::rule_on_reach(&mut session, &crate::sys::os(), &now, &was);
    session.on.clear();
    // 6b. The same exam on the other systems that are asked for, from those who ran it there.
    rule_on_platforms(&mut session, &asked, &id)?;
    if !accept.is_empty() && !session.rulings.iter().any(|r| r.status == Status::Refuted) {
        session.rule(
            "done",
            Status::Holds,
            "",
            format!(
                "the intent's own tests are in place: {}",
                accept.keys().cloned().collect::<Vec<_>>().join(", ")
            ),
        );
    }

    // 7. How much it can break.
    rule_on_policy(&mut session, &radius, by_owner);
    let answer = finish(store, session, &verifier, &id, land, radius, &[])?;
    if answer.json["decision"] == "BLOCK" {
        fork::drop(store, &name)?;
    }
    Ok(answer)
}

/// The tree the sealed oracle is run on: what would land, with the sealed places as the baseline has them.
pub fn exam_of(store: &Store, baseline_tree: &str, land: &str, touched: &Touched) -> Result<String> {
    let apart: Vec<String> = touched.sealed.iter().chain(&touched.added).cloned().collect();
    with_files(store, land, baseline_tree, &apart, &Default::default())
}

/// The trees the oracle is run on for a claim, each with whether the sealed
/// files in it are the change's own: what `verify` runs here, and what another
/// system must be asked about.
pub fn asked_of(
    store: &Store,
    baseline: &Baseline,
    config: &Config,
    claim: &Claim,
) -> Result<Vec<(String, bool)>> {
    let (intent, intent_by) = match &claim.intent {
        Some(intent) => {
            let (intent, by) = author::intent(store, intent)?;
            (Some(intent), by)
        }
        None => (None, None),
    };
    let by_owner = intent_by.as_ref().is_some_and(|by| config.trust.owners.contains(by));
    let tree = store.snapshot(&claim.snapshot)?.tree;
    let base_tree = store.snapshot(&claim.base)?.tree;
    let merged = match landing(store, &baseline.tree, &base_tree, &tree)? {
        Ok(merged) => merged,
        Err(paths) => bail!("the baseline moved, and these no longer merge: {}", paths.join(", ")),
    };
    let none = Default::default();
    let accept = match &intent {
        Some(intent) if by_owner => &intent.accept,
        _ => &none,
    };
    let land = with_files(store, &merged, &baseline.tree, &[], accept)?;
    if land == baseline.tree {
        bail!("nothing differs from the baseline any more");
    }
    let touched = scope::touched(&store.git, config, intent.as_ref(), by_owner, &baseline.tree, &land)?;
    let exam = exam_of(store, &baseline.tree, &land, &touched)?;
    Ok(if exam == land { vec![(exam, false)] } else { vec![(exam, false), (land, true)] })
}

/// Adds the systems an intent asks for to those the baseline asks for.
pub fn require(session: &mut Session, intent: Option<&object::Intent>) {
    for os in intent.into_iter().flat_map(|intent| &intent.platforms) {
        if !session.required.contains(os) {
            session.required.push(os.clone());
        }
    }
}

pub fn finish(
    store: &Store,
    mut session: Session,
    verifier: &Identity,
    claim: &str,
    tree: String,
    radius: object::Radius,
    together: &[String],
) -> Result<Answer> {
    session.done();
    // One line for each system: this one first, if anything was run here.
    let mut platforms = std::mem::take(&mut session.platforms);
    if !platforms.iter().any(|line| line.os == crate::sys::os()) {
        platforms.splice(0..0, here(&session));
    }
    for line in &mut platforms {
        line.required = session.required.contains(&line.os);
        line.status = status_on(&session.rulings, &line.os);
    }
    let decision = decide(&session.rulings);
    match decision {
        Decision::Allow if together.is_empty() => session.next.push(format!("temsel merge {}", short(claim))),
        Decision::Allow => session.next.push(format!(
            "temsel merge {}",
            together.iter().map(|id| short(id)).collect::<Vec<_>>().join(" ")
        )),
        Decision::Review => {
            // Where the only doubt is a system nobody ran it on, the way on is to run it there.
            let only_unasked =
                session.rulings.iter().all(|r| r.status != Status::Unknown || r.code == "not-run");
            session.next.push(if only_unasked {
                "or an owner lets it in without those systems: `temsel approve`, then `temsel merge`"
                    .to_string()
            } else {
                "a person must look: an owner runs `temsel approve`, then `temsel merge`".to_string()
            })
        }
        Decision::Block => {}
    }
    let verdict = Verdict {
        claim: claim.to_string(),
        baseline: session.baseline.snapshot.clone(),
        tree,
        decision,
        radius,
        rulings: std::mem::take(&mut session.rulings),
        platforms,
        together: together.to_vec(),
        next: std::mem::take(&mut session.next),
        at: object::now(),
    };
    let id = store.put(&verifier.sign(Object::new(Body::Verdict(verdict.clone()))))?;
    store.file_under("verdicts", claim, &id)?;
    let mut value = serde_json::to_value(&verdict)?;
    value["verdict"] = json!(id);
    value["by"] = json!(verifier.public());
    Ok(Answer {
        json: value,
        text: text_of(&verdict, &id),
        code: match decision {
            Decision::Allow => 0,
            Decision::Block => 1,
            Decision::Review => 4,
        },
    })
}

pub fn text_of(verdict: &Verdict, id: &str) -> String {
    let decision = format!("{:?}", verdict.decision).to_uppercase();
    let mut text = format!(
        "{decision}  {} files, {} lines: {} radius  (verdict {})\n",
        verdict.radius.files,
        verdict.radius.lines,
        verdict.radius.class,
        short(id)
    );
    if !verdict.together.is_empty() {
        text.push_str(&format!(
            "  judged as one with {} other claims: {}\n",
            verdict.together.len() - 1,
            verdict.together.iter().map(|id| short(id)).collect::<Vec<_>>().join(" ")
        ));
    }
    // Where there is one system and nobody asked for it by name, the lines below say it all.
    let several = verdict.platforms.len() > 1 || verdict.platforms.iter().any(|line| line.required);
    if several {
        for line in &verdict.platforms {
            let mark = match (line.ran, line.status) {
                (false, _) => "not run",
                (_, Status::Holds) => "holds  ",
                (_, Status::Refuted) => "REFUTED",
                (_, Status::Unknown) => "unknown",
            };
            let how = match (line.ran, line.watched) {
                (false, _) => "no evidence from there",
                (_, true) => "watched",
                (_, false) => "not watched: weaker evidence",
            };
            let asked = if line.required { "" } else { ", not asked for" };
            text.push_str(&format!("  {:<8} {mark}  {how}{asked}\n", line.os));
        }
    }
    for ruling in &verdict.rulings {
        let mark = match ruling.status {
            Status::Holds => "holds  ",
            Status::Refuted => "REFUTED",
            Status::Unknown => "unknown",
        };
        text.push_str(&format!("  {mark} {}", ruling.property));
        if several && !ruling.platform.is_empty() {
            text.push_str(&format!(" on {}", ruling.platform));
        }
        if !ruling.code.is_empty() {
            text.push_str(&format!(" [{}]", ruling.code));
        }
        if !ruling.detail.is_empty() {
            text.push_str(&format!(": {}", ruling.detail));
        }
        text.push('\n');
        for failure in &ruling.failures {
            text.push_str(&format!("      {}", failure.test));
            if !failure.file.is_empty() {
                text.push_str(&format!("  {}:{}", failure.file, failure.line));
            }
            text.push('\n');
            for line in failure.message.lines().take(4) {
                text.push_str(&format!("        {line}\n"));
            }
        }
    }
    for next in &verdict.next {
        text.push_str(&format!("next: {next}\n"));
    }
    text
}

/// The verdict that counts for a claim now: the newest one against the current
/// baseline, by a verifier the baseline trusts who is not the claim's author.
pub fn standing(
    store: &Store,
    claim_id: &str,
    author: &str,
    baseline: &Baseline,
    config: &Config,
) -> Result<(String, Verdict)> {
    for id in store.listed("verdicts", claim_id).into_iter().rev() {
        let object = store.get(&id)?;
        let Some(by) = identity::signer(&object) else { continue };
        if by == author || !config.trust.verifiers.contains(&by) {
            continue;
        }
        if let Body::Verdict(verdict) = object.body {
            if verdict.claim == claim_id && verdict.baseline == baseline.snapshot {
                return Ok((id, verdict));
            }
        }
    }
    bail!(
        "no verdict on {} against the baseline as it is now: temsel verify {}",
        short(claim_id),
        short(claim_id)
    )
}

/// Every claim about a whole change, newest first, with where it stands now.
pub fn claims(store: &Store, all: bool) -> Result<Answer> {
    let baseline = Baseline::read(store)?;
    let config = baseline.config(&store.git)?;
    let names: std::collections::BTreeMap<String, String> =
        identity::list().unwrap_or_default().into_iter().map(|(name, key)| (key, name)).collect();
    // What went in, from the story of the baseline.
    let merged: Vec<String> = store
        .ref_log("baseline")
        .iter()
        .filter_map(|(_, _, _, why)| {
            why.strip_prefix("merge ").map(|rest| rest.split(' ').next().unwrap_or("").to_string())
        })
        .flat_map(|ids| ids.split(',').map(str::to_string).collect::<Vec<_>>())
        .collect();
    let mut list = Vec::new();
    let mut text = Vec::new();
    for id in store.listed("claims", "all").into_iter().rev() {
        let Ok((id, claim, author)) = claim(store, &id) else { continue };
        let who =
            names.get(&author).cloned().unwrap_or_else(|| short(&author.replace("ed25519:", "")).to_string());
        let mut verdict = None;
        let (state, next) = if merged.contains(&id) {
            ("in", String::new())
        } else {
            match standing(store, &id, &author, &baseline, &config) {
                Err(_) if store.listed("verdicts", &id).is_empty() => {
                    ("waiting", format!("temsel verify {}", short(&id)))
                }
                Err(_) => {
                    ("stale", format!("the baseline moved since it was judged: temsel verify {}", short(&id)))
                }
                Ok((verdict_id, found)) => {
                    verdict = Some(verdict_id.clone());
                    let with = if found.together.is_empty() {
                        short(&id).to_string()
                    } else {
                        found.together.iter().map(|id| short(id)).collect::<Vec<_>>().join(" ")
                    };
                    match found.decision {
                        Decision::Allow => ("allowed", format!("temsel merge {with}")),
                        Decision::Block => ("blocked", found.next.first().cloned().unwrap_or_default()),
                        Decision::Review if approved(store, &verdict_id, &author, &config).is_some() => {
                            ("approved", format!("temsel merge {with}"))
                        }
                        // A system that nobody ran the oracle on yet: that comes before a person.
                        Decision::Review if found.rulings.iter().any(|r| r.code == "not-run") => {
                            ("review", found.next.first().cloned().unwrap_or_default())
                        }
                        Decision::Review => (
                            "review",
                            format!(
                                "an owner looks: temsel show {} ; temsel approve {}",
                                short(&verdict_id),
                                short(&id)
                            ),
                        ),
                    }
                }
            }
        };
        if !all && (state == "in" || state == "stale" && list.len() >= 20) {
            continue;
        }
        text.push(format!(
            "{:<8} {}  {:<10} {}{}",
            state,
            short(&id),
            who,
            claim.note.lines().next().unwrap_or(""),
            if next.is_empty() { String::new() } else { format!("\n           {next}") }
        ));
        list.push(json!({"claim": id, "state": state, "by": author, "name": who, "note": claim.note, "verdict": verdict, "next": next, "at": claim.at}));
    }
    if text.is_empty() {
        text.push("no claim is waiting for anything".to_string());
    }
    Ok(Answer::new(json!(list), text.join("\n")))
}

/// An owner's word that a change which needs a person may go in.
pub fn approve(store: &Store, id: &str, key: Option<&str>, note: &str) -> Result<Answer> {
    let (claim_id, claim, author) = claim(store, id)?;
    let baseline = Baseline::read(store)?;
    let config = baseline.config(&store.git)?;
    let owner = Identity::choose(key, "owner")?;
    if owner.public() == author {
        bail!("the author of a claim cannot approve it");
    }
    if !config.trust.owners.contains(&owner.public()) {
        bail!("the key {} is not an owner in the baseline's {}", owner.name, crate::config::FILE);
    }
    let (verdict_id, verdict) = standing(store, &claim_id, &author, &baseline, &config)?;
    match verdict.decision {
        Decision::Allow => bail!("it needs no approval: temsel merge {}", short(&claim_id)),
        Decision::Block => bail!("a refuted claim cannot be approved; the change must be repaired"),
        Decision::Review => {}
    }
    let approval = Claim {
        snapshot: claim.snapshot,
        property: "approved".to_string(),
        about: Some(verdict_id.clone()),
        note: note.to_string(),
        at: object::now(),
        ..Default::default()
    };
    let approval = store.put(&owner.sign(Object::new(Body::Claim(approval))))?;
    store.file_under("approvals", &verdict_id, &approval)?;
    Ok(Answer::new(
        json!({"approved": verdict_id, "claim": claim_id, "approval": approval, "by": owner.public(), "next": [format!("temsel merge {}", short(&claim_id))]}),
        format!("approved; now: temsel merge {}", short(&claim_id)),
    ))
}

/// Whether an owner who is not the author approved a verdict.
pub fn approved(store: &Store, verdict_id: &str, author: &str, config: &Config) -> Option<String> {
    store.listed("approvals", verdict_id).into_iter().find(|id| {
        let Ok(object) = store.get(id) else { return false };
        let Some(by) = identity::signer(&object) else { return false };
        let about = matches!(&object.body, Body::Claim(c) if c.property == "approved" && c.about.as_deref() == Some(verdict_id));
        about && by != author && config.trust.owners.contains(&by)
    })
}

/// Makes a commit the baseline, after asking the oracle about it: a baseline is
/// known to be good, not said to be.
pub fn establish(
    store: &Store,
    rev: &str,
    owner: &Identity,
    old: Option<&Baseline>,
    even_if_broken: bool,
) -> Result<Answer> {
    let commit = store.git.run(["rev-parse", "--verify", &format!("{rev}^{{commit}}")])?;
    let tree = store.git.tree_of(&commit)?;
    let config = Config::of_tree(&store.git, &tree)?;
    let about = snapshot::environment(store, &config)?;
    let env = object::hash(&serde_json::to_vec(&about)?);
    let (snapshot, _) = snapshot::make(store, &tree, about)?;
    let candidate = Baseline { snapshot, commit: commit.clone(), tree: tree.clone(), env: env.clone() };
    let examiner = Examiner {
        store,
        config: &config,
        signer: owner,
        trusted: Some(config.trust.verifiers.clone()),
        fresh: false,
    };
    let mut session = Session {
        store,
        config: &config,
        baseline: &candidate,
        examiner,
        env,
        rulings: Vec::new(),
        next: Vec::new(),
        verifier: owner.name.clone(),
        base_fork: None,
        now: Vec::new(),
        was: Vec::new(),
        on: String::new(),
        required: Vec::new(),
        author: String::new(),
        platforms: Vec::new(),
    };
    let found = if fork::has_warm(store, &tree) || !session.examiner.carries() {
        // Where forks cannot keep what was built, the warm directory holds the tree's files and nothing else.
        fork::warm(store, &tree)?;
        let found = baseline_evidence(&mut session);
        session.done();
        found?
    } else {
        // Run where the files are written out, so that what the checks build is there for every fork.
        let dir = fork::checkout(store, &tree)?;
        let mut found = Vec::new();
        for check in &config.checks {
            match session.examiner.check(check, &dir, &tree, &session.env) {
                Ok(one) => found.push(one),
                Err(error) => {
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(error);
                }
            }
        }
        fork::adopt(store, &dir, &tree);
        found
    };
    let failed: Vec<_> = found.iter().filter(|f| !f.evidence.passed).collect();
    if !failed.is_empty() && !even_if_broken {
        let mut text = format!(
            "{} is not good: its own oracle fails. Repair it, or pass --even-if-broken.\n",
            short(&commit)
        );
        let mut failures = Vec::new();
        for found in &failed {
            for failure in &found.evidence.failures {
                text.push_str(&format!("  {}: {}\n", found.evidence.property, failure.test));
                failures.push(
                    json!({"property": found.evidence.property, "failure": failure, "evidence": found.id}),
                );
            }
        }
        return Ok(Answer {
            json: json!({"error": "the oracle fails on this commit", "failures": failures}),
            text,
            code: 1,
        });
    }
    let baseline = Baseline::set(store, &commit, old, &format!("set by {}", owner.public()))?;
    Ok(Answer::new(
        json!({"snapshot": baseline.snapshot, "commit": baseline.commit, "tree": baseline.tree, "env": baseline.env, "good": failed.is_empty(),
               "checks": found.iter().map(|f| json!({"property": f.evidence.property, "passed": f.evidence.passed, "ms": f.evidence.ms, "evidence": f.id})).collect::<Vec<_>>()}),
        format!(
            "baseline {} (commit {}){}",
            short(&baseline.snapshot),
            short(&baseline.commit),
            if failed.is_empty() { "" } else { ", though its oracle fails" }
        ),
    ))
}
