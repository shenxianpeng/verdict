//! `temsel.toml`: the oracle, the policy and whom to trust. It is always read
//! from the baseline, never from the change that is being judged.

use crate::git::Git;
use crate::object;
use anyhow::{Context, Result, bail};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const FILE: &str = "temsel.toml";

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub oracle: Oracle,
    #[serde(default, rename = "check", skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<Check>,
    #[serde(default, rename = "contract", skip_serializing_if = "Vec::is_empty")]
    pub contracts: Vec<Contract>,
    #[serde(default, rename = "budget", skip_serializing_if = "Vec::is_empty")]
    pub budgets: Vec<Budget>,
    #[serde(default, rename = "falsifier", skip_serializing_if = "Vec::is_empty")]
    pub falsifiers: Vec<Falsifier>,
    #[serde(default, rename = "probe", skip_serializing_if = "Vec::is_empty")]
    pub probes: Vec<Probe>,
    #[serde(default)]
    pub env: Env,
    #[serde(default)]
    pub policy: Policy,
    #[serde(default, skip_serializing_if = "Platforms::is_empty")]
    pub platforms: Platforms,
    #[serde(default)]
    pub trust: Trust,
    #[serde(default)]
    pub merge: Merge,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Oracle {
    /// The exam: files that the verifier takes from the baseline, whatever the
    /// change did to them. A change to one is a proposal to change the oracle.
    #[serde(default)]
    pub sealed: Vec<String>,
    /// Paths that no change may touch.
    #[serde(default)]
    pub forbidden: Vec<String>,
}

fn default_timeout() -> u64 {
    600
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub name: String,
    /// Run by `sh -c` at the root of the tree.
    pub run: String,
    /// How to read the output: `cargo`, `pytest`, `go`, `tap`, `junit:PATH`, or `auto`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub format: String,
    /// Seconds.
    #[serde(default = "default_timeout")]
    pub timeout: u64,
    /// The files it depends on. Empty: the whole tree. A result is used again
    /// for every tree in which these files are the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<String>,
    /// How to run one test alone, with `{}` for its name. Used to run a failure again.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub one: String,
    /// The systems it is run on. Empty: every one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on: Vec<String>,
    /// For the inner loop, `temsel quick`: the files of tests that can each be
    /// run without the others, by pattern, …
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    /// … and how to run only some of them, with `{}` for their paths. It must
    /// do everything `run` does before the tests start, a build too.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub some: String,
}

impl Check {
    pub fn runs_on(&self, os: &str) -> bool {
        self.on.is_empty() || self.on.iter().any(|on| on == os)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    pub name: String,
    /// A command whose output is the interface, …
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub run: String,
    /// … or a file that is.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// `strict`: any difference breaks it. `additive`: new lines are let in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mode: String,
    #[serde(default = "default_timeout")]
    pub timeout: u64,
}

fn default_runs() -> u32 {
    5
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub name: String,
    pub run: String,
    /// `time`: milliseconds the command takes. `stdout`: the last number it prints.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub measure: String,
    #[serde(default = "default_runs")]
    pub runs: u32,
    /// The most it may be, whatever the baseline is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// The most it may grow against the baseline, in percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_regress: Option<f64>,
    /// Run once before measuring, and not measured: a build.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prepare: String,
    #[serde(default = "default_timeout")]
    pub timeout: u64,
}

/// Something else that tries to refute a change: a fuzzer, a model that writes
/// tests. It can only object, and only with a command that Temsel then runs itself.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Falsifier {
    pub name: String,
    pub run: String,
    #[serde(default = "default_timeout")]
    pub timeout: u64,
}

/// A claim about the baseline that is checked again and again after a merge.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    pub name: String,
    pub run: String,
    /// As for a budget. Without it, the command must only succeed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub measure: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default = "default_timeout")]
    pub timeout: u64,
}

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Env {
    /// Commands whose output is part of the environment: `rustc --version`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub probe: Vec<String>,
    /// Variables a command is given, besides PATH, HOME, LANG, TERM, TMPDIR and USER.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pass: Vec<String>,
    /// Variables that are secrets. A command gets them, and that is noted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
    /// Places of secrets that commands may use, as paths from the root:
    /// `home/me/.npmrc`. Everything else that Temsel knows as a place of secrets
    /// (`~/.ssh`, `~/.aws`, its own keys, …) is out of reach on Linux.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_files: Vec<String>,
    /// Addresses that a change may newly reach, as they are noted: `10.0.0.5:5432`, `dns`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub egress: Vec<String>,
    /// Look at every file a command opens, for secrets it should not read. On by
    /// default. Where a command starts thousands of small programs this costs
    /// time; without it, secrets are still out of reach on Linux, only attempts
    /// to read them are no longer noted.
    #[serde(default = "yes")]
    pub watch_files: bool,
    /// What is built here still works when its directory is moved. Elsewhere
    /// than on Linux, where every fork is shown to its commands at one path,
    /// only then does a fork start with what the baseline built.
    #[serde(default)]
    pub movable: bool,
    /// Whether commands have a network at all. Without one, an attempt fails and is noted.
    #[serde(default)]
    pub network: bool,
}

impl Default for Env {
    fn default() -> Self {
        toml::from_str("").expect("an empty table is an environment")
    }
}

fn default_files() -> u32 {
    10
}

fn default_lines() -> u32 {
    400
}

/// How much a change may touch and still go in with no person looking.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    #[serde(default = "default_files")]
    pub allow_files: u32,
    #[serde(default = "default_lines")]
    pub allow_lines: u32,
    /// Every changed path must be under one of these. Empty: any path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_paths: Vec<String>,
    /// Whether a change may add files where the exam is kept (new tests) and
    /// still go in with no person looking. Either way the exam is run without
    /// them on the change that adds them. Once in, they are part of the exam,
    /// and a file of tests can change what other tests see: that is the risk.
    #[serde(default)]
    pub allow_new_tests: bool,
    /// Whether a run that could not be watched for network use and secrets may
    /// still let a change in: `true`, `false`, or the systems where it may,
    /// such as `["macos", "windows"]`. Such evidence is weaker, and the verdict
    /// says so either way.
    #[serde(default)]
    pub allow_unwatched: Unwatched,
    /// Whether an intent must be sealed by an owner for a change to go in alone.
    #[serde(default)]
    pub owner_intent: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            allow_files: default_files(),
            allow_lines: default_lines(),
            allow_paths: Vec::new(),
            allow_new_tests: false,
            allow_unwatched: Unwatched::default(),
            owner_intent: false,
        }
    }
}

/// The systems a change must be shown to work on.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Platforms {
    /// `linux`, `macos`, `windows`. The oracle must have been run on each, by
    /// someone whose word counts there; a system with no such run is `unknown`,
    /// and so never `ALLOW`. Empty: only the system the verifier runs on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
}

impl Platforms {
    pub fn is_empty(&self) -> bool {
        self.required.is_empty()
    }
}

/// Where a run that nobody could watch may still count.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum Unwatched {
    Everywhere(bool),
    On(Vec<String>),
}

impl Default for Unwatched {
    fn default() -> Self {
        Unwatched::Everywhere(false)
    }
}

impl Unwatched {
    pub fn allows(&self, os: &str) -> bool {
        match self {
            Unwatched::Everywhere(all) => *all,
            Unwatched::On(systems) => systems.iter().any(|system| system == os),
        }
    }

    fn systems(&self) -> &[String] {
        match self {
            Unwatched::Everywhere(_) => &[],
            Unwatched::On(systems) => systems,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Trust {
    /// Who may seal the exam, approve what needs review, and roll back.
    #[serde(default)]
    pub owners: Vec<String>,
    /// Whose verdicts count.
    #[serde(default)]
    pub verifiers: Vec<String>,
    /// Keys that may only say what the oracle did on one system, by system.
    /// They rule on nothing. Where the code that is judged cannot be kept from
    /// the key that signs (macOS and Windows, for now), a key that is lost
    /// then speaks for that one system and for nothing else.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub witnesses: BTreeMap<String, Vec<String>>,
}

impl Trust {
    /// Whose evidence counts for a system: every verifier, and that system's witnesses.
    pub fn for_evidence_on(&self, os: &str) -> Vec<String> {
        let mut keys = self.verifiers.clone();
        keys.extend(self.witnesses.get(os).into_iter().flatten().cloned());
        keys
    }
}

/// Refuses a name that no system has, so that a slip (`macOS`, `win`) is not a system that never answers.
pub fn known_system(name: &str) -> Result<()> {
    if !crate::sys::SYSTEMS.contains(&name) {
        bail!("{name:?} is not a system Temsel knows: {}", crate::sys::SYSTEMS.join(", "));
    }
    Ok(())
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Merge {
    /// The branch that the baseline is. Empty: only Temsel's own pointer moves.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch: String,
}

impl Config {
    pub fn parse(text: &str) -> Result<Self> {
        let config: Config = toml::from_str(text).with_context(|| format!("{FILE} is not right"))?;
        let mut seen = std::collections::BTreeSet::new();
        let names = config.checks.iter().map(|c| ("check", &c.name));
        let names = names.chain(config.contracts.iter().map(|c| ("contract", &c.name)));
        let names = names.chain(config.budgets.iter().map(|c| ("budget", &c.name)));
        let names = names.chain(config.probes.iter().map(|c| ("probe", &c.name)));
        for (kind, name) in names.chain(config.falsifiers.iter().map(|c| ("falsifier", &c.name))) {
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                bail!("{FILE}: a {kind}'s name is letters, digits, '-' and '_': {name:?}");
            }
            if !seen.insert((kind, name)) {
                bail!("{FILE}: two {kind}s are named {name}");
            }
        }
        for check in &config.checks {
            if check.parts.is_empty() != check.some.is_empty() {
                bail!("{FILE}: check {} needs both `parts` and `some`, or neither", check.name);
            }
            if !check.some.is_empty() && !check.some.contains("{}") {
                bail!("{FILE}: `some` of check {} needs `{{}}` where the files go", check.name);
            }
            Globs::new(&check.parts)?;
        }
        for contract in &config.contracts {
            if contract.run.is_empty() == contract.file.is_empty() {
                bail!("{FILE}: contract {} needs either `run` or `file`", contract.name);
            }
        }
        let named = config.platforms.required.iter().chain(config.policy.allow_unwatched.systems());
        let named = named.chain(config.trust.witnesses.keys());
        for name in named.chain(config.checks.iter().flat_map(|c| &c.on)) {
            known_system(name).with_context(|| format!("{FILE} is not right"))?;
        }
        for globs in [&config.oracle.sealed, &config.oracle.forbidden, &config.policy.allow_paths] {
            Globs::new(globs)?;
        }
        Ok(config)
    }

    /// As it is in a tree. A tree without the file has no oracle yet.
    pub fn of_tree(git: &Git, tree: &str) -> Result<Self> {
        match git.file(tree, FILE) {
            Some(bytes) => Self::parse(&String::from_utf8_lossy(&bytes)),
            None => bail!("the tree {} has no {FILE}", object::short(tree)),
        }
    }

    /// The sealed files of a tree: the oracle's own file, and all that `sealed` names.
    pub fn sealed(&self) -> Result<Globs> {
        let mut globs = self.oracle.sealed.clone();
        globs.push(FILE.to_string());
        Globs::new(&globs)
    }

    /// One hash over everything the author must not move: this file and every sealed file.
    pub fn seal(&self, git: &Git, tree: &str) -> Result<String> {
        let sealed = self.sealed()?;
        let files: BTreeMap<String, String> =
            git.files(tree)?.into_iter().filter(|(path, _)| sealed.matches(path)).collect();
        Ok(object::hash(&serde_json::to_vec(&files)?))
    }
}

/// Paths by pattern: `*` stays inside a directory, `**` does not, and a
/// pattern that names a directory means everything in it.
pub struct Globs {
    set: GlobSet,
    pub empty: bool,
}

impl Globs {
    pub fn new(patterns: &[String]) -> Result<Self> {
        let mut builder = GlobSetBuilder::new();
        for pattern in patterns {
            let pattern = pattern.trim_end_matches('/');
            for form in [pattern.to_string(), format!("{pattern}/**")] {
                let glob = globset::GlobBuilder::new(&form).literal_separator(true).build();
                builder.add(glob.with_context(|| format!("not a path pattern: {pattern:?}"))?);
            }
        }
        let _ = Glob::new("*");
        Ok(Globs { set: builder.build()?, empty: patterns.is_empty() })
    }

    pub fn matches(&self, path: &str) -> bool {
        self.set.is_match(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_name_files_and_whole_directories() {
        let globs = Globs::new(&["tests".into(), "src/*.rs".into(), "docs/**/*.md".into()]).unwrap();
        for path in ["tests/a.rs", "tests/deep/b.py", "src/lib.rs", "docs/a/b/c.md", "docs/x.md"] {
            assert!(globs.matches(path), "{path}");
        }
        for path in ["src/deep/lib.rs", "testsuite/a.rs", "docs/a.txt", "README.md"] {
            assert!(!globs.matches(path), "{path}");
        }
    }

    #[test]
    fn a_small_file_is_enough_and_mistakes_are_named() {
        let config = Config::parse("[[check]]\nname = \"test\"\nrun = \"true\"\n").unwrap();
        assert_eq!(config.checks[0].timeout, 600);
        assert_eq!(config.policy.allow_files, 10);
        assert!(Config::parse("[[check]]\nname = \"a b\"\nrun = \"true\"\n").is_err());
        assert!(
            Config::parse(
                "[[check]]\nname = \"a\"\nrun = \"true\"\n[[check]]\nname = \"a\"\nrun = \"true\"\n"
            )
            .is_err()
        );
        assert!(Config::parse("[[contract]]\nname = \"a\"\n").is_err());
        assert!(Config::parse("[oracle]\nseeled = []\n").is_err());
        let check = "[[check]]\nname = \"a\"\nrun = \"true\"\n";
        assert!(Config::parse(&format!("{check}parts = [\"t/*.py\"]\n")).is_err());
        assert!(Config::parse(&format!("{check}parts = [\"t/*.py\"]\nsome = \"run\"\n")).is_err());
        assert!(Config::parse(&format!("{check}parts = [\"t/*.py\"]\nsome = \"run {{}}\"\n")).is_ok());
    }

    #[test]
    fn systems_are_named_as_evidence_names_them() {
        let config = Config::parse(
            "[platforms]\nrequired = [\"linux\", \"macos\"]\n[trust]\nverifiers = [\"v\"]\n[trust.witnesses]\nmacos = [\"m\"]\n",
        )
        .unwrap();
        assert_eq!(config.trust.for_evidence_on("macos"), vec!["v", "m"]);
        assert_eq!(config.trust.for_evidence_on("windows"), vec!["v"]);
        assert!(Config::parse("[platforms]\nrequired = [\"macOS\"]\n").is_err());
        assert!(Config::parse("[trust.witnesses]\nwin = []\n").is_err());
        let everywhere = Config::parse("[policy]\nallow_unwatched = true\n").unwrap().policy.allow_unwatched;
        assert!(everywhere.allows("linux") && everywhere.allows("windows"));
        let some = Config::parse("[policy]\nallow_unwatched = [\"macos\"]\n").unwrap().policy.allow_unwatched;
        assert!(some.allows("macos") && !some.allows("linux"));
        assert!(!Config::default().policy.allow_unwatched.allows("macos"));
        assert!(Config::parse("[policy]\nallow_unwatched = [\"mac\"]\n").is_err());
        assert!(Config::parse("[[check]]\nname = \"a\"\nrun = \"true\"\non = [\"darwin\"]\n").is_err());
    }
}
