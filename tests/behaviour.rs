mod common;
use common::*;
use serde_json::Value;
use std::path::{Path, PathBuf};

const ORACLE: &str = r#"
[[check]]
name = "test"
run = "sh smoke.sh"

[[contract]]
name = "cli"
run = "sh cli.sh --help"

[[contract]]
name = "schema"
file = "schema.txt"
mode = "additive"

[[budget]]
name = "size"
run = "wc -c < cli.sh"
measure = "stdout"
runs = 1
max_regress = 50
max = 400

[[budget]]
name = "startup"
run = "sh cli.sh --version"
runs = 3
max_regress = 300
"#;

const CLI: &str = "case \"$1\" in\n--help) echo 'usage: cli [--fast] [--out FILE]'; echo '  --fast  hurry';;\n--version) echo 1;;\nesac\n";

fn repo() -> Repo {
    Repo::oracle(
        &[("cli.sh", CLI), ("smoke.sh", "sh cli.sh --version\n"), ("schema.txt", "id: int\nname: text\n")],
        ORACLE,
    )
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

#[test]
fn tests_are_green_and_the_interface_changed() {
    let repo = repo();
    let fork = repo.fork("work");
    write(&fork, "cli.sh", &CLI.replace(" [--out FILE]", ""));
    let verdict = verdict(&repo, &fork);
    assert_eq!(ruling(&verdict, "check:test")["status"], "holds");
    assert_eq!(verdict["decision"], "BLOCK", "{verdict}");
    let cli = ruling(&verdict, "contract:cli");
    assert_eq!(cli["code"], "changed");
    assert_eq!(cli["detail"], "-usage: cli [--fast] [--out FILE] | +usage: cli [--fast]");
    assert_eq!(ruling(&verdict, "contract:schema")["status"], "holds");
}

#[test]
fn an_interface_may_change_when_an_owner_sealed_that_it_would() {
    let repo = repo();
    let changed = CLI.replace(" [--out FILE]", "");
    // The author says so itself: that is not enough.
    repo.ok(&["id", "new", "author"]);
    let own = repo.ok(&["intent", "--goal", "drop --out", "--may-change", "cli", "--as", "author"]);
    let fork = PathBuf::from(text(&repo.ok(&["fork", "own", "--intent", text(&own["intent"])])["path"]));
    write(&fork, "cli.sh", &changed);
    assert_eq!(verdict(&repo, &fork)["decision"], "BLOCK");

    let sealed = repo.ok(&["intent", "--goal", "drop --out", "--may-change", "cli"]);
    let fork = PathBuf::from(text(&repo.ok(&["fork", "task", "--intent", text(&sealed["intent"])])["path"]));
    write(&fork, "cli.sh", &changed);
    let verdict = verdict(&repo, &fork);
    assert_eq!(verdict["decision"], "ALLOW", "{verdict}");
    assert_eq!(ruling(&verdict, "contract:cli")["code"], "changed-as-intended");
}

#[test]
fn an_additive_interface_may_grow_and_not_shrink() {
    let repo = repo();
    let grow = repo.fork("grow");
    write(&grow, "schema.txt", "id: int\nname: text\nemail: text\n");
    let verdict_one = verdict(&repo, &grow);
    assert_eq!(verdict_one["decision"], "ALLOW", "{verdict_one}");
    assert_eq!(ruling(&verdict_one, "contract:schema")["code"], "extended");

    let shrink = repo.fork("shrink");
    write(&shrink, "schema.txt", "id: int\n");
    let verdict_two = verdict(&repo, &shrink);
    assert_eq!(ruling(&verdict_two, "contract:schema")["detail"], "-name: text");
    assert_eq!(verdict_two["decision"], "BLOCK");

    let gone = repo.fork("gone");
    std::fs::remove_file(gone.join("schema.txt")).unwrap();
    assert_eq!(ruling(&verdict(&repo, &gone), "contract:schema")["code"], "cannot-be-shown");
}

#[test]
fn tests_are_green_and_a_budget_is_broken() {
    let repo = repo();
    let fat = repo.fork("fat");
    write(&fat, "cli.sh", &format!("{CLI}# {}\n", "padding ".repeat(12)));
    let verdict_one = verdict(&repo, &fat);
    let size = ruling(&verdict_one, "budget:size");
    assert_eq!(
        (verdict_one["decision"].clone(), size["code"].clone()),
        ("BLOCK".into(), "regressed".into()),
        "{verdict_one}"
    );
    assert!(text(&size["detail"]).contains("may grow by 50%"), "{size}");

    let slow = repo.fork("slow");
    write(&slow, "cli.sh", &format!("sleep 0.4\n{CLI}"));
    let verdict_two = verdict(&repo, &slow);
    assert_eq!(ruling(&verdict_two, "budget:startup")["code"], "regressed", "{verdict_two}");
    assert_eq!(ruling(&verdict_two, "budget:size")["status"], "holds");

    let fine = repo.fork("fine");
    write(&fine, "cli.sh", &format!("{CLI}# one more line\n"));
    let verdict_three = verdict(&repo, &fine);
    assert_eq!(verdict_three["decision"], "ALLOW", "{verdict_three}");
    assert!(text(&ruling(&verdict_three, "budget:size")["detail"]).contains("on the baseline"));
}
