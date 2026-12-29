//! What skills/temsel/SKILL.md tells agents must be true of this program.

use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn read(path: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

fn card() -> String {
    read("skills/temsel/SKILL.md")
}

fn temsel() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_temsel"));
    for name in ["TEMSEL_AGENT", "TEMSEL_MODEL", "TEMSEL_PROTOCOL"] {
        command.env_remove(name);
    }
    command
}

/// The first two cells of each row below a heading, without the head.
fn rows(heading: &str) -> Vec<(String, String)> {
    let card = card();
    let part = card.split(&format!("\n## {heading}\n")).nth(1).unwrap().split("\n## ").next().unwrap();
    let cell = |text: &str| text.trim().trim_matches('`').to_string();
    let rows = part.lines().filter_map(|line| line.strip_prefix('|')).skip(2);
    rows.map(|row| row.split('|').collect::<Vec<_>>()).map(|cells| (cell(cells[0]), cell(cells[1]))).collect()
}

/// The limits of https://agentskills.io/specification. A client may leave out a
/// skill that breaks them without a word.
#[test]
fn the_head_fits_the_format() {
    let card = card();
    let head = card.strip_prefix("---\n").unwrap().split("\n---\n").next().unwrap();
    let mut names = vec![];
    for line in head.lines() {
        let (name, value) = line.split_once(": ").unwrap();
        let longest = match name {
            "name" => 64,
            "description" => 1024,
            "compatibility" => 500,
            "license" => 100,
            _ => panic!("{name} is not in the format"),
        };
        assert!((1..=longest).contains(&value.chars().count()), "{name}");
        // More would need quotes in YAML.
        assert!(!value.contains(": ") && !value.contains(" #"), "{name}");
        names.push(name);
    }
    assert_eq!(names, ["name", "description", "license", "compatibility"]);
    // The name must be that of the directory.
    assert!(head.starts_with("name: temsel\n"));
}

#[test]
fn every_command_in_it_is_accepted() {
    let card = card();
    let shown = card.lines().filter_map(|line| line.strip_prefix("$ temsel "));
    let named = card.split('`').skip(1).step_by(2).filter_map(|code| code.strip_prefix("temsel "));
    let commands: Vec<_> = shown.chain(named).collect();
    assert!(commands.len() > 8, "{commands:?}");
    for command in commands {
        // Options before --help are still looked at, and nothing is run.
        let words = command.split('"').enumerate().flat_map(|(i, part)| if i % 2 == 1 { vec![part] } else { part.split_whitespace().collect() });
        let out = temsel().args(words).arg("--help").output().unwrap();
        assert!(out.status.success(), "temsel {command}: {}", String::from_utf8_lossy(&out.stderr));
    }
}

#[test]
fn it_names_every_tool() {
    let mut process = temsel().arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let meta = json!({ "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {} });
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "_meta": meta } });
    writeln!(process.stdin.take().unwrap(), "{request}").unwrap();
    let answer: Value = serde_json::from_slice(&process.wait_with_output().unwrap().stdout).unwrap();
    let tools: Vec<_> = answer["result"]["tools"].as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(rows("What it can do").into_iter().map(|(_, tool)| tool).collect::<Vec<_>>(), tools);
}

#[test]
fn it_names_every_action() {
    let schema: Value = serde_json::from_str(&read("docs/protocol/temsel-1.schema.json")).unwrap();
    let mut actions: BTreeSet<_> =
        schema["$defs"]["next"]["properties"]["action"]["examples"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect();
    // Not sent yet, and the card says only what works.
    assert!(actions.remove("add_test"));
    assert_eq!(rows("Act on the answer").into_iter().map(|(action, _)| action).collect::<BTreeSet<_>>(), actions);
}
