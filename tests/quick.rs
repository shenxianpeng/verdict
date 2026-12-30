//! The inner loop: only what a change can reach is run, and what failed is
//! said in a form for programs.

mod common;

use common::{Repo, text, write};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

/// Two libraries, a file of tests for each, and a runner that runs the files it is given, or all.
const FILES: [(&str, &str); 7] = [
    ("lib/add.sh", "add() { echo $(($1 + $2)); }\n"),
    ("lib/sub.sh", "sub() { echo $(($1 - $2)); }\n"),
    (
        "tests/add.t",
        ". ./lib/add.sh\nt tests/add.t::adds \"$(add 1 2)\" 3\nt tests/add.t::adds_nothing \"$(add 1 0)\" 1\n",
    ),
    ("tests/sub.t", ". ./lib/sub.sh\nt tests/sub.t::subtracts \"$(sub 5 2)\" 3\n"),
    (
        "tests/run.sh",
        r##"n=0
fail=0
t() {
  n=$((n + 1))
  if [ "$2" = "$3" ]; then echo "ok $n - $1"; else echo "not ok $n - $1"; echo "# got $2, want $3"; fail=1; fi
}
if [ $# = 0 ]; then set -- tests/*.t; fi
for file in "$@"; do . "./$file"; done
echo "1..$n"
exit $fail
"##,
    ),
    ("docs/notes.md", "Notes.\n"),
    (".gitignore", "/out\n"),
];

const ORACLE: &str = r#"[oracle]
sealed = ["tests/run.sh"]

[[check]]
name = "test"
run = "sh tests/run.sh"
parts = ["tests/*.t"]
some = "sh tests/run.sh {}"
"#;

fn repo() -> Repo {
    Repo::oracle(&FILES, ORACLE)
}

/// Whether this machine can note what a command reads. Where it cannot, everything is run.
fn watches(repo: &Repo) -> bool {
    repo.ok(&["doctor"])["watch"] == true
}

fn quick(repo: &Repo, dir: &Path) -> (i32, Value) {
    let out = repo.temsel_in(dir, &["quick"]);
    assert!(out.code == 0 || out.code == 1, "temsel quick: {}", out.raw);
    (out.code, out.json["checks"][0].clone())
}

fn parts(check: &Value) -> Vec<&str> {
    check["ran"]
        .as_array()
        .map(|ran| ran.iter().map(|part| text(&part["part"])).collect())
        .unwrap_or_default()
}

#[test]
fn only_what_the_change_reaches_is_run() {
    let repo = repo();
    let fork = repo.fork("a");
    if !watches(&repo) {
        return;
    }
    write(&fork, "lib/add.sh", "add() { echo $(($1 + $2 + 1)); }\n");
    let out = repo.temsel_in(&fork, &["quick"]);
    assert_eq!(out.code, 1, "{}", out.raw);
    assert_eq!(out.json["quick"], 1);
    assert_eq!(out.json["ok"], false);
    assert_eq!(out.json["complete"], false, "it is not the whole oracle");
    let check = &out.json["checks"][0];
    assert_eq!(check["status"], "fail");
    assert_eq!(check["selection"], "reads");
    assert_eq!(check["parts"], serde_json::json!({"ran": 1, "of": 2}));
    assert_eq!(check["tests"], serde_json::json!({"ran": 2, "known": 3}));
    assert_eq!(check["run"], "sh tests/run.sh tests/add.t");
    assert_eq!(parts(check), ["tests/add.t"]);
    assert_eq!(check["ran"][0]["reads"], serde_json::json!(["lib/add.sh"]));
    let failure = &check["failures"][0];
    assert_eq!(failure["test"], "tests/add.t::adds");
    assert_eq!(failure["expected"], "3");
    assert_eq!(failure["actual"], "4");
    assert_eq!(failure["on_baseline"], "passes");
    assert_eq!(failure["reads"], serde_json::json!(["lib/add.sh"]));
    assert_eq!(failure["repro"], "sh tests/run.sh tests/add.t", "the part alone shows it again");
    assert_eq!(check["failures"].as_array().unwrap().len(), 2);

    // Repaired: the same part is run again, and passes.
    write(&fork, "lib/add.sh", "add() { echo $(($2 + $1)); }\n");
    let (code, check) = quick(&repo, &fork);
    assert_eq!((code, text(&check["status"])), (0, "pass"));
    assert_eq!(parts(&check), ["tests/add.t"]);
}

#[test]
fn what_no_test_reads_runs_nothing_and_is_said() {
    let repo = repo();
    let fork = repo.fork("a");
    if !watches(&repo) {
        return;
    }
    let (code, check) = quick(&repo, &fork);
    assert_eq!((code, text(&check["status"])), (0, "nothing"), "nothing changed yet");
    write(&fork, "docs/notes.md", "More notes.\n");
    write(&fork, "lib/mul.sh", "mul() { echo $(($1 * $2)); }\n");
    let (code, check) = quick(&repo, &fork);
    assert_eq!((code, text(&check["status"])), (0, "nothing"));
    assert_eq!(check["parts"], serde_json::json!({"ran": 0, "of": 2}));
    assert_eq!(
        check["unread"],
        serde_json::json!(["docs/notes.md", "lib/mul.sh"]),
        "a change no test looks at"
    );
}

#[test]
fn a_changed_and_a_new_file_of_tests_are_run() {
    let repo = repo();
    let fork = repo.fork("a");
    if !watches(&repo) {
        return;
    }
    write(
        &fork,
        "tests/sub.t",
        ". ./lib/sub.sh\nt tests/sub.t::subtracts \"$(sub 5 2)\" 3\nt tests/sub.t::to_zero \"$(sub 2 2)\" 0\n",
    );
    let (code, check) = quick(&repo, &fork);
    assert_eq!((code, text(&check["status"])), (0, "pass"));
    assert_eq!(parts(&check), ["tests/sub.t"], "the other file of tests only stands beside it");

    write(&fork, "lib/mul.sh", "mul() { echo $(($1 + $2)); }\n");
    write(&fork, "tests/mul.t", ". ./lib/mul.sh\nt tests/mul.t::multiplies \"$(mul 2 3)\" 6\n");
    let (code, check) = quick(&repo, &fork);
    assert_eq!((code, text(&check["status"])), (1, "fail"));
    assert_eq!(parts(&check), ["tests/mul.t", "tests/sub.t"]);
    assert_eq!(check["ran"][0]["new"], true);
    let failure = &check["failures"][0];
    assert_eq!(failure["test"], "tests/mul.t::multiplies");
    assert_eq!(failure["on_baseline"], "unknown", "the baseline has no such part");
    assert_eq!((text(&failure["expected"]), text(&failure["actual"])), ("6", "5"));
}

#[test]
fn a_change_that_reaches_everything_runs_the_whole_check() {
    let repo = repo();
    let fork = repo.fork("a");
    if !watches(&repo) {
        return;
    }
    // The runner itself: every part read it.
    let runner = std::fs::read_to_string(fork.join("tests/run.sh")).unwrap();
    write(&fork, "tests/run.sh", &format!("{runner}# changed\n"));
    let out = repo.temsel_in(&fork, &["quick"]);
    assert_eq!(out.code, 0, "{}", out.raw);
    let check = &out.json["checks"][0];
    assert_eq!(check["selection"], "whole");
    assert_eq!(check["run"], "sh tests/run.sh");
    assert_eq!(check["parts"], serde_json::json!({"ran": 2, "of": 2}));
    assert_eq!(out.json["complete"], true);
    assert!(text(&out.json["note"]).contains("no verdict"), "even then");
}

#[test]
fn what_the_baseline_fails_alone_is_not_blamed_on_the_change() {
    let mut files = FILES.to_vec();
    files[3] = ("tests/sub.t", ". ./lib/sub.sh\nt tests/sub.t::subtracts \"$(sub 5 2)\" 4\n");
    let repo = Repo::oracle(&files, ORACLE);
    let fork = repo.fork("a");
    if !watches(&repo) {
        return;
    }
    write(&fork, "lib/sub.sh", "sub() { echo $(($1 - $2)); } # the same\n");
    let out = repo.temsel_in(&fork, &["quick"]);
    assert_eq!(out.code, 0, "{}", out.raw);
    let check = &out.json["checks"][0];
    assert_eq!(check["status"], "baseline-broken");
    assert_eq!(check["failures"][0]["on_baseline"], "fails");
    assert_eq!(out.json["ok"], true);
}

/// A tool that keeps what it made of a file for as long as the file looks the
/// same never opens the file again. It depends on it all the same.
#[test]
fn a_file_that_is_only_looked_at_through_a_cache_still_counts() {
    let mut files = FILES.to_vec();
    files[2] = (
        "tests/add.t",
        r#"mkdir -p out
if [ ! out/add.sh -nt lib/add.sh ]; then cp lib/add.sh out/add.sh; fi
. ./out/add.sh
t tests/add.t::adds "$(add 1 2)" 3
"#,
    );
    let repo = Repo::oracle(&files, ORACLE);
    let fork = repo.fork("a");
    if !watches(&repo) {
        return;
    }
    assert!(fork.join("out/add.sh").exists() || !repo.ok(&["doctor"])["place"].as_bool().unwrap());
    write(&fork, "lib/add.sh", "add() { echo $(($1 + $2 + 1)); }\n");
    let (code, check) = quick(&repo, &fork);
    assert_eq!((code, text(&check["status"])), (1, "fail"), "{check}");
    assert_eq!(parts(&check), ["tests/add.t"]);
}

/// Python trusts what it compiled while the file has the same size and was
/// changed in the same second. Parts that run one after the other within a
/// second must each see every file as changed.
#[test]
fn a_cache_that_counts_in_whole_seconds_hides_nothing() {
    let cached = |name: &str| {
        format!(
            r#"mkdir -p out
now=$(stat -c %Y lib/add.sh)
if [ "$(cat out/add.second 2>/dev/null)" != "$now" ]; then cp lib/add.sh out/add.sh; echo "$now" > out/add.second; fi
. ./out/add.sh
t tests/{name}.t::adds "$(add 1 2)" 3
"#
        )
    };
    let names: Vec<String> = (0..12).map(|n| format!("add{n:02}")).collect();
    let texts: Vec<(String, String)> =
        names.iter().map(|name| (format!("tests/{name}.t"), cached(name))).collect();
    let mut files: Vec<(&str, &str)> =
        FILES.iter().copied().filter(|(path, _)| *path != "tests/add.t").collect();
    files.extend(texts.iter().map(|(path, text)| (path.as_str(), text.as_str())));
    let repo = Repo::oracle(&files, ORACLE);
    let fork = repo.fork("a");
    if !watches(&repo) {
        return;
    }
    write(&fork, "lib/add.sh", "add() { echo $(($1 + $2 + 1)); }\n");
    // Whether they fail now depends on the second this test writes in; that they are all run does not.
    let (_, check) = quick(&repo, &fork);
    assert_eq!(check["parts"], serde_json::json!({"ran": 12, "of": 13}), "every part that uses lib/add.sh");
}

#[test]
fn a_new_baseline_keeps_what_the_difference_cannot_reach() {
    let repo = repo();
    if !watches(&repo) {
        return;
    }
    let first = repo.ok(&["quick", "--record"]);
    assert_eq!(first["checks"][0]["recorded"], 2);
    assert_eq!(first["checks"][0]["parts"], 2);
    assert_eq!(first["checks"][0]["tests"], 3);
    assert_eq!(repo.ok(&["quick", "--record"])["checks"][0]["recorded"], 2, "known already: the same answer");

    repo.write("lib/sub.sh", "sub() { echo $(($1 - $2)); } # tidied\n");
    repo.commit("tidy");
    repo.ok(&["baseline", "HEAD", "--as", "owner"]);
    let second = repo.ok(&["quick", "--record"]);
    assert_eq!(second["checks"][0]["recorded"], 1, "only the part that reads lib/sub.sh is run again");
    assert_eq!(second["checks"][0]["parts"], 2);

    // And the map that was kept is still right.
    let fork = repo.fork("a");
    write(&fork, "lib/add.sh", "add() { echo 0; }\n");
    let (code, check) = quick(&repo, &fork);
    assert_eq!((code, parts(&check)), (1, vec!["tests/add.t"]));
}

#[test]
fn where_nothing_can_be_watched_everything_is_run() {
    let repo = repo();
    let fork = repo.fork("a");
    write(&fork, "lib/add.sh", "add() { echo $(($1 + $2 + 1)); }\n");
    let out = Command::new(env!("CARGO_BIN_EXE_temsel"))
        .current_dir(&fork)
        .args(["quick", "--json"])
        .env("TEMSEL_HOME", &repo.home)
        .env("TEMSEL_UNWATCHED", "1")
        .output()
        .unwrap();
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{json}");
    let check = &json["checks"][0];
    assert_eq!(check["selection"], "whole");
    assert_eq!(check["why"], "this system cannot note what a test reads");
    assert_eq!(check["status"], "fail");
    assert_eq!(check["failures"][0]["test"], "tests/add.t::adds");
    assert_eq!((text(&check["failures"][0]["expected"]), text(&check["failures"][0]["actual"])), ("3", "4"));
    assert_eq!(json["complete"], true);
}

#[test]
fn a_check_without_parts_is_named_and_not_run() {
    let oracle = format!("{ORACLE}\n[[check]]\nname = \"lint\"\nrun = \"false\"\n");
    let repo = Repo::oracle(&FILES, &oracle);
    let fork = repo.fork("a");
    let out = repo.temsel_in(&fork, &["quick"]);
    assert_eq!(out.code, 0, "{}", out.raw);
    assert_eq!(out.json["not_asked"], serde_json::json!(["lint"]));
    assert_eq!(out.json["complete"], false);
    let none = repo.temsel_in(&fork, &["quick", "lint"]);
    assert_eq!(none.code, 2, "{}", none.raw);
    assert!(text(&none.json["error"]).contains("parts"));
}
