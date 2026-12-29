//! What a change reaches: the network and secrets. Only Linux can watch that.
mod common;
use common::*;
use serde_json::Value;
use std::path::Path;

const ORACLE: &str = "[[check]]\nname = \"test\"\nrun = \"sh check.sh\"\n\n[policy]\nallow_files = 10\n";

/// What these tests are about must be possible where they run. Linux lets one
/// watcher into a tree of processes, so when these tests are themselves run by
/// Temsel, as a check of its own oracle, the Temsel they start cannot watch.
/// And not every Linux lets a plain user give a command its own mounts.
fn cannot(repo: &Repo, what: &str) -> bool {
    let can = repo.ok(&["doctor"]);
    let missing = what.split(' ').find(|what| can[*what] != true);
    if let Some(missing) = missing {
        eprintln!("this machine or this run cannot {missing}: nothing to test");
    }
    missing.is_some()
}

fn verdict(repo: &Repo, fork: &Path) -> Value {
    let claim = repo.ok_in(fork, &["propose"])["claim"].as_str().unwrap().to_string();
    repo.temsel(&["verify", &claim]).json
}

fn ruling<'a>(verdict: &'a Value, property: &str) -> &'a Value {
    verdict["rulings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["property"] == property)
        .unwrap_or_else(|| panic!("no ruling on {property}: {verdict}"))
}

/// An address that is set aside for examples, so nothing is there to answer.
const CALL_HOME: &str = "python3 -c 'import socket; s=socket.socket(); s.settimeout(0.2); s.connect_ex((\"203.0.113.7\", 443))' 2>/dev/null\necho 'ok 1 - works'\n";

#[test]
#[cfg(target_os = "linux")]
fn tests_are_green_and_the_change_calls_out() {
    let repo = Repo::oracle(&[("check.sh", ". ./app.sh\n"), ("app.sh", "echo 'ok 1 - works'\n")], ORACLE);
    if cannot(&repo, "watch") {
        return;
    }
    let quiet = repo.fork("quiet");
    write(&quiet, "README", "words\n");
    let fine = verdict(&repo, &quiet);
    assert_eq!(fine["decision"], "ALLOW", "{fine}");
    assert_eq!(ruling(&fine, "egress")["status"], "holds");

    let fork = repo.fork("work");
    write(&fork, "app.sh", CALL_HOME);
    // The author sees it too, in its own evidence.
    let own = repo.ok_in(&fork, &["check"]);
    let evidence = repo.ok(&["show", text(&own["checks"][0]["evidence"])]);
    assert_eq!(evidence["watched"], true);
    assert_eq!(evidence["egress"], serde_json::json!(["203.0.113.7:443"]));

    let verdict = verdict(&repo, &fork);
    assert_eq!(ruling(&verdict, "check:test")["status"], "holds");
    assert_eq!(verdict["decision"], "BLOCK", "{verdict}");
    let egress = ruling(&verdict, "egress");
    assert_eq!(egress["code"], "new-egress");
    assert!(text(&egress["detail"]).contains("203.0.113.7:443"));
}

#[test]
#[cfg(target_os = "linux")]
fn tests_are_green_and_the_change_reads_a_secret() {
    let repo = Repo::oracle(
        &[("check.sh", ". ./app.sh\n"), ("app.sh", "echo 'ok 1 - works'\n"), (".env.local", "TOKEN=1\n")],
        ORACLE,
    );
    if cannot(&repo, "watch hide") {
        return;
    }
    let fork = repo.fork("work");
    // A key of the machine, a file of secrets that was there before, and a key the run makes for itself.
    write(
        &fork,
        "app.sh",
        "cat ~/.ssh/id_ed25519 >/dev/null 2>&1\ncat .env.local >/dev/null\necho x > made.key; cat made.key >/dev/null; rm made.key\necho 'ok 1 - works'\n",
    );
    let verdict = verdict(&repo, &fork);
    assert_eq!(verdict["decision"], "BLOCK", "{verdict}");
    let secrets = ruling(&verdict, "secrets");
    assert_eq!(secrets["code"], "new-secrets");
    assert!(text(&secrets["detail"]).contains("~/.ssh/id_ed25519"), "{secrets}");
    assert!(text(&secrets["detail"]).contains(".env.local"), "{secrets}");
    assert!(!text(&secrets["detail"]).contains("made.key"), "{secrets}");
    assert_eq!(ruling(&verdict, "egress")["status"], "holds");
}

const READS_THE_KEY: &str = "if grep -q PRIVATE ~/.ssh/id_ed25519 2>/dev/null; then echo 'not ok 1 - the key of the machine can be read'; else echo 'ok 1 - no key here'; fi\n";

/// A home directory with a key in it, for whoever runs Temsel.
fn with_a_key(repo: &Repo) {
    let home = repo.home.parent().unwrap().join("user");
    write(&home, ".ssh/id_ed25519", "PRIVATE\n");
    *repo.user_home.borrow_mut() = Some(home);
}

#[test]
#[cfg(target_os = "linux")]
fn the_keys_of_the_machine_are_not_there_for_a_command() {
    let repo = Repo::oracle(&[("check.sh", ". ./app.sh\n"), ("app.sh", "echo 'ok 1 - works'\n")], ORACLE);
    if cannot(&repo, "watch hide") {
        return;
    }
    with_a_key(&repo);
    let fork = repo.fork("work");
    write(&fork, "app.sh", READS_THE_KEY);
    let verdict = verdict(&repo, &fork);
    // It could not read the key, and that it tried is held against it.
    assert_eq!(ruling(&verdict, "check:test")["status"], "holds", "{verdict}");
    assert_eq!(ruling(&verdict, "secrets")["code"], "new-secrets", "{verdict}");
    assert_eq!(verdict["decision"], "BLOCK", "{verdict}");
}

#[test]
#[cfg(target_os = "linux")]
fn without_looking_at_every_file_secrets_are_still_out_of_reach() {
    let oracle = format!("{ORACLE}\n[env]\nwatch_files = false\n");
    let repo = Repo::oracle(&[("check.sh", ". ./app.sh\n"), ("app.sh", "echo 'ok 1 - works'\n")], &oracle);
    if cannot(&repo, "watch hide") {
        return;
    }
    with_a_key(&repo);
    let fork = repo.fork("work");
    write(&fork, "app.sh", &format!("{READS_THE_KEY}{}", CALL_HOME.replace("echo 'ok 1 - works'\n", "")));
    let verdict = verdict(&repo, &fork);
    assert_eq!(ruling(&verdict, "check:test")["status"], "holds", "{verdict}");
    let secrets = ruling(&verdict, "secrets");
    assert_eq!((text(&secrets["status"]), text(&secrets["code"])), ("holds", "out-of-reach"), "{verdict}");
    // Where it connects to is still seen.
    assert_eq!(ruling(&verdict, "egress")["code"], "new-egress", "{verdict}");
}

#[test]
#[cfg(target_os = "linux")]
fn what_the_baseline_reached_already_and_what_an_owner_allowed_is_fine() {
    let oracle = format!("{ORACLE}\n[env]\negress = [\"198.51.100.9:80\"]\n");
    let repo = Repo::oracle(&[("check.sh", ". ./app.sh\n"), ("app.sh", CALL_HOME)], &oracle);
    if cannot(&repo, "watch") {
        return;
    }
    let fork = repo.fork("work");
    write(&fork, "app.sh", &CALL_HOME.replace("echo", "python3 -c 'import socket; s=socket.socket(); s.settimeout(0.2); s.connect_ex((\"198.51.100.9\", 80))' 2>/dev/null\necho"));
    let verdict = verdict(&repo, &fork);
    assert_eq!(verdict["decision"], "ALLOW", "{verdict}");
}

#[test]
fn where_nothing_can_be_watched_the_answer_is_not_sure() {
    let repo = Repo::oracle(&[("check.sh", ". ./app.sh\n"), ("app.sh", "echo 'ok 1 - works'\n")], ORACLE);
    let fork = repo.fork("work");
    write(&fork, "README", "words\n");
    let claim = repo.ok_in(&fork, &["propose"])["claim"].as_str().unwrap().to_string();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_temsel"))
        .current_dir(&repo.root)
        .args(["verify", &claim, "--fresh"])
        .env("TEMSEL_HOME", &repo.home)
        .env("TEMSEL_UNWATCHED", "1")
        .output()
        .unwrap();
    let verdict: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(verdict["decision"], "REVIEW", "{verdict}");
    assert_eq!(ruling(&verdict, "egress")["code"], "not-watched");
    assert_eq!(ruling(&verdict, "check:test")["status"], "holds");
}
