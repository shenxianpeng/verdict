//! Temsel: continuous verification for coding agents.
//!
//! A change is not "checks passed". It is a set of claims about a snapshot,
//! each with evidence, ruled on by someone other than the author.

mod config;
mod git;
mod identity;
mod object;
mod store;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use identity::Identity;
use serde_json::{Value, json};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use store::Store;

#[derive(Parser)]
#[command(name = "temsel", version, about = "Continuous verification for coding agents", max_term_width = 100)]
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
    /// Keys: who seals, who claims, who rules
    Id {
        #[command(subcommand)]
        command: IdCommand,
    },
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
    let dir = cli.dir.clone().unwrap_or_else(|| PathBuf::from("."));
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
        Command::Id { command: IdCommand::New { name } } => {
            let identity = Identity::create(&name)?;
            Ok(Answer::new(json!({"name": name, "key": identity.public()}), format!("{name}: {}", identity.public())))
        }
        Command::Id { command: IdCommand::List } => {
            let keys = identity::list()?;
            let text = keys.iter().map(|(name, key)| format!("{name}: {key}")).collect::<Vec<_>>().join("\n");
            Ok(Answer::new(json!(keys.iter().map(|(name, key)| json!({"name": name, "key": key})).collect::<Vec<_>>()), text))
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
            bail!("{} names no owner: add\n\n[trust]\nowners = [\"{key}\"]\nverifiers = [\"{key}\"]", config::FILE, key = owner.public());
        }
    }
    let text = if wrote {
        format!("wrote {}: read it, commit it, then `temsel baseline`\nowner key: {}", config::FILE, owner.public())
    } else {
        format!("ready; {} was there already", config::FILE)
    };
    Ok(Answer::new(json!({"store": store.dir, "config": file, "wrote_config": wrote, "owner": owner.public()}), text))
}

/// A guess at the oracle from what the repository holds. A person reads it before it counts.
fn first_config(root: &Path, owner: &str) -> String {
    let has = |name: &str| root.join(name).exists();
    let (run, sealed, probe) = if has("Cargo.toml") {
        ("cargo test", "\"tests\"", "\"rustc --version\"")
    } else if has("go.mod") {
        ("go test ./...", "\"**/*_test.go\"", "\"go version\"")
    } else if has("package.json") {
        ("npm test", "\"test\", \"tests\", \"**/*.test.*\"", "\"node --version\"")
    } else if has("pyproject.toml") || has("setup.py") || has("pytest.ini") || has("tests") {
        ("python3 -m pytest -q -rA", "\"tests\"", "\"python3 --version\"")
    } else {
        ("true  # the command that tests this repository", "", "")
    };
    format!(
        r#"# What Temsel holds every change to. It is read from the baseline, never
# from the change that is judged: a change to this file needs an owner.

[oracle]
# The exam. The verifier takes these files from the baseline, whatever a change did to them.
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

[trust]
# Owners seal the exam and approve what needs review. Verifiers rule on claims.
# The author of a change can never rule on it, whatever is listed here.
owners = ["{owner}"]
verifiers = ["{owner}"]
"#
    )
}
