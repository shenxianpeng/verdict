//! Temsel: continuous verification for coding agents.
//!
//! A change is not "checks passed". It is a set of claims about a snapshot,
//! each with evidence, ruled on by someone other than the author.

mod assertion;
mod author;
mod behaviour;
mod carry;
mod config;
mod drift;
mod exam;
mod falsify;
mod fork;
mod git;
mod identity;
mod merge;
mod object;
mod parse;
mod quick;
mod run;
mod scope;
mod snapshot;
mod store;
mod sys;
mod train;
mod verify;
mod watch;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use identity::Identity;
use object::short;
use serde_json::{Value, json};
use snapshot::Baseline;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use store::Store;

#[derive(Parser)]
#[command(
    name = "temsel",
    version,
    about = "Continuous verification for coding agents",
    max_term_width = 100
)]
struct Cli {
    /// Answer with one JSON object. The default when the output is not a terminal.
    #[arg(long, global = true, env = "TEMSEL_JSON", value_parser = clap::builder::FalseyValueParser::new())]
    json: bool,
    /// Answer in a few lines of text, also when the output is not a terminal.
    #[arg(long, global = true, conflicts_with = "json")]
    text: bool,
    /// Work in this directory instead of the current one.
    #[arg(short = 'C', global = true, value_name = "DIR")]
    dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start using Temsel in this repository
    Init,
    /// What Temsel can do on this machine: watch commands, hide secrets, fork fast
    Doctor,
    /// Keys: who seals, who claims, who rules
    Id {
        #[command(subcommand)]
        command: IdCommand,
    },
    /// Show the known-good snapshot, or (an owner) point it at a commit
    Baseline {
        /// A commit, branch or tag
        rev: Option<String>,
        /// The owner's key
        #[arg(long = "as", value_name = "KEY")]
        key: Option<String>,
        /// Take it although its own oracle fails
        #[arg(long)]
        even_if_broken: bool,
    },
    /// Seal what a change is for, before the work starts
    Intent {
        /// What the change is for
        #[arg(long)]
        goal: String,
        /// A file that says when the work is done, such as a test that fails now. Sealed with the intent.
        #[arg(long, value_name = "FILE")]
        accept: Vec<PathBuf>,
        /// Paths the change may touch; anything else is for a person to look at
        #[arg(long, value_name = "PATTERN")]
        touch: Vec<String>,
        /// A contract that this change is meant to change
        #[arg(long, value_name = "CONTRACT")]
        may_change: Vec<String>,
        /// A system the oracle must be run on for this change, besides those the
        /// baseline asks for: linux, macos, windows
        #[arg(long = "platform", value_name = "SYSTEM")]
        platforms: Vec<String>,
        /// The key to seal with; an owner's makes the intent count as the task's own
        #[arg(long = "as", value_name = "KEY")]
        key: Option<String>,
    },
    /// Fork an environment from the baseline, to work in
    Fork {
        /// A name for it; otherwise f1, f2, …
        name: Option<String>,
        /// Where to put it; otherwise inside the repository's .git
        #[arg(long, value_name = "DIR")]
        at: Option<PathBuf>,
        /// The intent this work is for
        #[arg(long, value_name = "ID")]
        intent: Option<String>,
        /// Or what the work is for, sealed now by the author itself
        #[arg(long, conflicts_with = "intent")]
        goal: Option<String>,
        /// The key that the author's claims are signed with
        #[arg(long = "as", value_name = "KEY", env = "TEMSEL_AS", default_value = "author")]
        key: String,
    },
    /// List the forks
    Forks,
    /// Remove a fork and everything in it
    Drop { name: String },
    /// Ask the oracle about the working tree as it is now
    Check {
        /// Only these checks
        names: Vec<String>,
        /// Run them even where the answer is known
        #[arg(long)]
        fresh: bool,
    },
    /// Ask only what the change can reach, in seconds; help for the author, never a verdict
    Quick {
        /// Only these checks
        names: Vec<String>,
        /// Run nothing of the change: only note, for the baseline, what each part of a check reads
        #[arg(long)]
        record: bool,
    },
    /// Claim that the working tree satisfies its intent
    Propose {
        /// A line about the change
        #[arg(short = 'm', long, default_value = "")]
        note: String,
    },
    /// Rule on a claim, as someone other than its author
    Verify {
        /// The claim. Several: they are judged as they would land together, the oracle
        /// is run once on all of them, and what breaks it is found by halving
        #[arg(required = true)]
        claims: Vec<String>,
        /// The verifier's key
        #[arg(long = "as", value_name = "KEY")]
        key: Option<String>,
        /// Run everything again, even where the answer is known
        #[arg(long)]
        fresh: bool,
        /// What a witness on another system answered (`temsel witness`). Taken in first.
        #[arg(long = "with", value_name = "FILE")]
        with: Vec<PathBuf>,
    },
    /// Write down what another system must be asked about a claim, with the code it needs
    Pack {
        /// The claim; several, if they are verified as one
        #[arg(required = true)]
        claims: Vec<String>,
        /// The file to write; otherwise temsel-CLAIM.questions
        #[arg(short = 'o', long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Run the oracle on this system on what `temsel pack` wrote, and sign what it showed
    Witness {
        /// The file of questions
        file: PathBuf,
        /// The key to sign with: a verifier's, or a witness's for this system
        #[arg(long = "as", value_name = "KEY")]
        key: Option<String>,
        /// The file to write; otherwise temsel-SYSTEM.answers
        #[arg(short = 'o', long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// Run everything again, even where the answer is known
        #[arg(long)]
        fresh: bool,
    },
    /// List the claims and where each stands: waiting, allowed, for a person, blocked, in
    Claims {
        /// Also those that are in already or that nothing can be done with
        #[arg(long)]
        all: bool,
    },
    /// Approve, as an owner, a claim whose verdict is REVIEW
    Approve {
        claim: String,
        #[arg(long = "as", value_name = "KEY")]
        key: Option<String>,
        #[arg(short = 'm', long, default_value = "")]
        note: String,
    },
    /// Let a claim in, if a verdict that counts allows it
    Merge {
        /// The claim, or all the claims that were judged together
        #[arg(required = true)]
        claims: Vec<String>,
    },
    /// Ask again, after the merge, whether the baseline is still good
    Observe {
        /// A verifier's key
        #[arg(long = "as", value_name = "KEY")]
        key: Option<String>,
        /// Run the oracle's checks again too, not only the probes
        #[arg(long)]
        oracle: bool,
        /// Move the baseline back if anything is refuted
        #[arg(long)]
        rollback: bool,
    },
    /// Make the baseline what it was before its last move
    Rollback {
        #[arg(long = "as", value_name = "KEY")]
        key: Option<String>,
        #[arg(short = 'm', long, default_value = "")]
        why: String,
    },
    /// Print everything a run printed
    Log {
        /// The evidence
        id: String,
    },
    /// Name the working tree as it is now, with its environment
    Snapshot,
    /// Show an object
    Show {
        /// An id, or its first characters
        id: String,
    },
}

#[derive(Subcommand)]
enum IdCommand {
    /// Make a key
    New { name: String },
    /// The keys on this machine
    List,
}

/// What a command answers: an object for programs, and a few lines for people.
pub struct Answer {
    pub json: Value,
    pub text: String,
    /// 0 fine, 1 the change is at fault, 3 not known, 4 a person is needed.
    pub code: i32,
}

impl Answer {
    pub fn new(json: Value, text: impl Into<String>) -> Self {
        Answer { json, text: text.into(), code: 0 }
    }
}

fn main() {
    let cli = Cli::parse();
    let as_json = cli.json || (!cli.text && !std::io::stdout().is_terminal());
    // By its whole path: a fork that is mounted again lies over the directory this was started in.
    let dir = cli.dir.clone().unwrap_or_else(|| PathBuf::from("."));
    let dir = std::env::current_dir().map(|here| here.join(&dir)).unwrap_or(dir);
    match run(cli.command, &dir) {
        Ok(answer) => {
            if as_json {
                println!("{}", answer.json);
            } else {
                println!("{}", answer.text.trim_end());
            }
            std::process::exit(answer.code);
        }
        Err(error) => {
            if as_json {
                println!("{}", json!({"error": format!("{error:#}")}));
            } else {
                eprintln!("temsel: {error:#}");
            }
            std::process::exit(2);
        }
    }
}

fn run(command: Command, dir: &Path) -> Result<Answer> {
    match command {
        Command::Init => init(dir),
        Command::Doctor => doctor(),
        Command::Id { command: IdCommand::New { name } } => {
            let identity = Identity::create(&name)?;
            Ok(Answer::new(
                json!({"name": name, "key": identity.public()}),
                format!("{name}: {}", identity.public()),
            ))
        }
        Command::Id { command: IdCommand::List } => {
            let keys = identity::list()?;
            let text = keys.iter().map(|(name, key)| format!("{name}: {key}")).collect::<Vec<_>>().join("\n");
            Ok(Answer::new(
                json!(keys.iter().map(|(name, key)| json!({"name": name, "key": key})).collect::<Vec<_>>()),
                text,
            ))
        }
        Command::Baseline { rev: None, .. } => {
            let store = Store::open(dir)?;
            let baseline = Baseline::read(&store)?;
            Ok(Answer::new(
                json!({"snapshot": baseline.snapshot, "commit": baseline.commit, "tree": baseline.tree, "env": baseline.env}),
                format!("baseline {} (commit {})", short(&baseline.snapshot), short(&baseline.commit)),
            ))
        }
        Command::Baseline { rev: Some(rev), key, even_if_broken } => {
            let store = Store::open(dir)?;
            let old = Baseline::read(&store).ok();
            // Whoever owns the baseline now says where it goes; the first time, whoever the new one names.
            let tree = match &old {
                Some(old) => old.tree.clone(),
                None => store.git.tree_of(&rev)?,
            };
            let owner = Identity::choose(key.as_deref(), "owner")?;
            if !config::Config::of_tree(&store.git, &tree)?.trust.owners.contains(&owner.public()) {
                bail!(
                    "only an owner moves the baseline by hand, and the key {} is not one in {}",
                    owner.name,
                    config::FILE
                );
            }
            verify::establish(&store, &rev, &owner, old.as_ref(), even_if_broken)
        }
        Command::Intent { goal, accept, touch, may_change, platforms, key } => {
            let store = Store::open(dir)?;
            let signer = Identity::choose(key.as_deref(), "owner")?;
            let args = author::IntentArgs { goal, accept, touch, may_change, platforms };
            let (id, intent) = author::seal(&store, dir, args, &signer)?;
            let mut value = serde_json::to_value(&intent)?;
            value["intent"] = json!(id);
            let mut text = format!("intent {} sealed by {}: {}", short(&id), signer.name, intent.goal);
            if !intent.accept.is_empty() {
                text.push_str(&format!(
                    "\n  done when these pass: {}",
                    intent.accept.keys().cloned().collect::<Vec<_>>().join(", ")
                ));
            }
            if !intent.touch.is_empty() {
                text.push_str(&format!("\n  may touch only: {}", intent.touch.join(", ")));
            }
            if !intent.may_change.is_empty() {
                text.push_str(&format!("\n  may change the interface: {}", intent.may_change.join(", ")));
            }
            if !intent.platforms.is_empty() {
                text.push_str(&format!("\n  must be shown on: {}", intent.platforms.join(", ")));
            }
            text.push_str(&format!("\nnext: temsel fork --intent {}", short(&id)));
            Ok(Answer::new(value, text))
        }
        Command::Check { names, fresh } => author::check(&Store::open(dir)?, dir, &names, fresh),
        Command::Quick { names, record } => quick::quick(&Store::open(dir)?, dir, &names, record),
        Command::Propose { note } => verify::propose(&Store::open(dir)?, dir, &note),
        Command::Verify { claims, key, fresh, with } => {
            let store = Store::open(dir)?;
            carry::take_all(&store, dir, &with)?;
            if claims.len() == 1 {
                verify::verify(&store, &claims[0], key.as_deref(), fresh)
            } else {
                train::verify(&store, &claims, key.as_deref(), fresh)
            }
        }
        Command::Pack { claims, out } => carry::pack(&Store::open(dir)?, dir, &claims, out.as_deref()),
        Command::Witness { file, key, out, fresh } => {
            carry::witness(dir, &file, key.as_deref(), out.as_deref(), fresh)
        }
        Command::Claims { all } => verify::claims(&Store::open(dir)?, all),
        Command::Approve { claim, key, note } => {
            verify::approve(&Store::open(dir)?, &claim, key.as_deref(), &note)
        }
        Command::Merge { claims } => merge::merge(&Store::open(dir)?, &claims),
        Command::Observe { key, oracle, rollback } => {
            drift::observe(&Store::open(dir)?, key.as_deref(), oracle, rollback)
        }
        Command::Rollback { key, why } => drift::rollback(&Store::open(dir)?, key.as_deref(), &why),
        Command::Log { id } => {
            let store = Store::open(dir)?;
            let object::Body::Evidence(evidence) = store.get(&id)?.body else {
                bail!("{id} is not evidence")
            };
            let log = String::from_utf8_lossy(&store.log(&evidence.log)?).to_string();
            Ok(Answer::new(json!({"run": evidence.run, "exit": evidence.exit, "log": log}), log))
        }
        Command::Fork { name, at, intent, goal, key } => {
            let store = Store::open(dir)?;
            let baseline = Baseline::read(&store)?;
            let signer = Identity::load_or_create(&key)?;
            let intent = match (intent, goal) {
                (Some(id), _) => {
                    let id = store.resolve(&id)?;
                    author::intent(&store, &id)?;
                    Some(id)
                }
                (None, Some(goal)) => {
                    let args = author::IntentArgs {
                        goal,
                        accept: Vec::new(),
                        touch: Vec::new(),
                        may_change: Vec::new(),
                        platforms: Vec::new(),
                    };
                    Some(author::seal(&store, dir, args, &signer)?.0)
                }
                (None, None) => None,
            };
            let fork = fork::create(&store, &baseline, name.as_deref(), at.as_deref(), intent, &key)?;
            author::show_exam(&store, &fork)?;
            let text = format!("{}: {} ({}, {} ms)", fork.name, fork.path.display(), fork.method, fork.ms);
            Ok(Answer::new(serde_json::to_value(&fork)?, text))
        }
        Command::Forks => {
            let store = Store::open(dir)?;
            let forks = fork::list(&store);
            let text = forks
                .iter()
                .map(|f| format!("{}: {} (from {})", f.name, f.path.display(), short(&f.base)))
                .collect::<Vec<_>>()
                .join("\n");
            Ok(Answer::new(serde_json::to_value(&forks)?, text))
        }
        Command::Drop { name } => {
            let store = Store::open(dir)?;
            fork::drop(&store, &name)?;
            Ok(Answer::new(json!({"dropped": name}), format!("dropped {name}")))
        }
        Command::Snapshot => {
            let store = Store::open(dir)?;
            let config = Baseline::read(&store)?.config(&store.git)?;
            let tree = git::Git::at(dir).write_working_tree(&store.tmp())?;
            let (id, snapshot) = snapshot::make(&store, &tree, snapshot::environment(&store, &config)?)?;
            Ok(Answer::new(json!({"snapshot": id, "tree": snapshot.tree, "env": snapshot.env}), id))
        }
        Command::Show { id } => {
            let store = Store::open(dir)?;
            let id = store.resolve(&id)?;
            let object = store.get(&id)?;
            let mut value = serde_json::to_value(&object)?;
            value["id"] = json!(id);
            value["signed"] = json!(identity::signer(&object).is_some());
            Ok(Answer::new(value.clone(), serde_json::to_string_pretty(&value)?))
        }
    }
}

/// The store, an owner's key, and a first `temsel.toml` to edit and commit.
/// What this machine lets Temsel do, found by trying.
fn doctor() -> Result<Answer> {
    let place = watch::can_place();
    let tried = run::run(
        &std::env::temp_dir(),
        None,
        "true",
        std::time::Duration::from_secs(10),
        &config::Env::default(),
    );
    let watched = tried.is_ok_and(|ran| ran.watched);
    let root = sys::is_root();
    let fork = match (std::env::consts::OS, root) {
        ("linux", true) => "overlay",
        ("macos", _) => "clone",
        _ => "clone where the file system can, else copy",
    };
    let os = sys::os();
    let mut text = vec![format!("system: {os} ({})", std::env::consts::ARCH)];
    text.push(if watched {
        "watch: yes. A verdict rules on what a change connects to and which secrets it opens.".to_string()
    } else {
        format!("watch: no. What is run here is weaker evidence, and says so: egress and secrets are `unknown`, so a verdict is REVIEW at best, unless an owner sets [policy] allow_unwatched = [\"{os}\"]. Linux can watch.")
    });
    text.push(if place {
        "place: yes. Every fork's commands run at one path, with the build of the baseline already there, and secrets of the machine are hidden from them.".to_string()
    } else {
        "place: no. Forks start with the files of the tree only and build for themselves, unless [env] movable is set; secrets of the machine are not hidden.".to_string()
    });
    text.push(format!("fork: {fork}"));
    Ok(Answer::new(
        json!({"watch": watched, "place": place, "hide": place, "fork": fork, "os": os, "arch": std::env::consts::ARCH, "shell": sys::shell().to_string_lossy()}),
        text.join("\n"),
    ))
}

fn init(dir: &Path) -> Result<Answer> {
    let store = Store::init(dir)?;
    let owner = Identity::load_or_create("owner")?;
    let root = git::Git::at(dir).root()?;
    let file = root.join(config::FILE);
    let wrote = !file.exists();
    if wrote {
        std::fs::write(&file, first_config(&root, &owner.public()))?;
    } else {
        let config = config::Config::parse(&std::fs::read_to_string(&file)?)?;
        if config.trust.owners.is_empty() {
            bail!(
                "{} names no owner: add\n\n[trust]\nowners = [\"{key}\"]\nverifiers = [\"{key}\"]",
                config::FILE,
                key = owner.public()
            );
        }
    }
    let text = if wrote {
        format!(
            "wrote {}: read it, commit it, then `temsel baseline`\nowner key: {}",
            config::FILE,
            owner.public()
        )
    } else {
        format!("ready; {} was there already", config::FILE)
    };
    Ok(Answer::new(
        json!({"store": store.dir, "config": file, "wrote_config": wrote, "owner": owner.public()}),
        text,
    ))
}

/// A guess at the oracle from what the repository holds. A person reads it before it counts.
fn first_config(root: &Path, owner: &str) -> String {
    let has = |name: &str| root.join(name).exists();
    let (run, sealed, probe) = if has("Cargo.toml") {
        ("cargo test", "\"tests\"", "\"rustc --version\"")
    } else if has("go.mod") {
        ("go test ./...", "\"**/*_test.go\", \"**/testdata/**\"", "\"go version\"")
    } else if has("package.json") {
        (
            "npm test",
            "\"test\", \"tests\", \"**/__tests__/**\", \"**/*.test.*\", \"**/*.spec.*\", \"**/__snapshots__/**\"",
            "\"node --version\"",
        )
    } else if has("pyproject.toml") || has("setup.py") || has("pytest.ini") || has("tests") {
        ("python3 -m pytest -q -rA", "\"tests\"", "\"python3 --version\"")
    } else {
        ("true  # the command that tests this repository", "", "")
    };
    // The branch people look at follows the baseline, when a change is let in.
    let branch = git::Git::at(root).run(["symbolic-ref", "--quiet", "--short", "HEAD"]).unwrap_or_default();
    let merge = if branch.is_empty() || branch.contains('"') {
        String::new()
    } else {
        format!(
            "\n[merge]\n# This branch follows the baseline when a change is let in.\nbranch = \"{branch}\"\n"
        )
    };
    format!(
        r#"# What Temsel holds every change to. It is read from the baseline, never
# from the change that is judged: a change to this file needs an owner.

[oracle]
# The exam. The verifier takes these files from the baseline, whatever a change did to them.
# Put here the tests, what they compare against (expected outputs, snapshots,
# fixtures), and the scripts that the checks below run.
sealed = [{sealed}]
# Paths that no agent may touch.
forbidden = []

[[check]]
name = "test"
run = "{run}"

[env]
# Commands whose output is part of the environment a result belongs to.
probe = [{probe}]

[policy]
# A change this small, with the oracle untouched and nothing refuted, goes in with no person looking.
allow_files = 10
allow_lines = 400

# Systems that every change must be shown to work on: linux, macos, windows.
# A verifier runs the oracle where it is; a witness runs it on each of the
# others (`temsel pack`, `temsel witness`, `temsel verify --with`).
# Without this, only the system the verifier is on is asked.
# [platforms]
# required = ["linux", "macos", "windows"]

[trust]
# Owners seal the exam and approve what needs review. Verifiers rule on claims.
# The author of a change can never rule on it, whatever is listed here.
owners = ["{owner}"]
verifiers = ["{owner}"]
{merge}
# Keys that only say what the oracle did on one system (`temsel id new NAME`
# there). They rule on nothing.
# [trust.witnesses]
# macos = []
# windows = []
"#
    )
}
