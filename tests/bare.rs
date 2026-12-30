//! `temsel` with nothing after it, in a repository that never heard of Temsel:
//! no `temsel.toml`, no key, no baseline.

mod common;

use common::{Repo, git, text};
use serde_json::Value;
use std::process::Command;

/// A library, tests that print TAP, and a Makefile that says how to run them.
const FILES: [(&str, &str); 5] = [
    ("lib.sh", "add() { echo $(($1 + $2)); }\nsub() { echo $(($1 - $2)); }\n"),
    (
        "tests/run.sh",
        r##". ./lib.sh
n=0
fail=0
t() {
  n=$((n + 1))
  if [ "$2" = "$3" ]; then echo "ok $n - $1"; else echo "not ok $n - $1"; echo "# got $2, want $3"; fail=1; fi
}
t adds "$(add 1 2)" 3
t subtracts "$(sub 5 2)" 3
echo "1..$n"
exit $fail
"##,
    ),
    ("Makefile", "test:\n\t@sh tests/run.sh\n"),
    ("README.md", "A calculator.\n"),
    (".gitignore", "/out\n"),
];

struct Out {
    code: i32,
    json: Value,
    raw: String,
}

/// Runs `temsel` with these arguments and variables, in a home of its own.
fn temsel(repo: &Repo, args: &[&str], env: &[(&str, &str)]) -> Out {
    let mut command = Command::new(env!("CARGO_BIN_EXE_temsel"));
    command.current_dir(&repo.root).args(args).env("TEMSEL_HOME", &repo.home);
    for name in ["TEMSEL_JSON", "TEMSEL_VIEW", "TEMSEL_AS", "TEMSEL_KEY"] {
        command.env_remove(name);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    let out = command.output().unwrap();
    let raw = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    Out {
        code: out.status.code().unwrap_or(-1),
        json: serde_json::from_slice(&out.stdout).unwrap_or(Value::Null),
        raw,
    }
}

fn look(repo: &Repo) -> Out {
    temsel(repo, &[], &[])
}

fn names(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap_or_else(|| text(&name["test"])))
        .collect()
}

fn codes(out: &Out) -> Vec<&str> {
    out.json["reasons"].as_array().unwrap().iter().map(|reason| text(&reason["code"])).collect()
}

/// Whether this machine can note what a command reads.
fn watches(repo: &Repo) -> bool {
    temsel(repo, &["doctor"], &[]).json["watch"] == true
}

fn break_sub(repo: &Repo) {
    repo.write("lib.sh", "add() { echo $(($1 + $2)); }\nsub() { echo $(($1 - $2 - 1)); }\n");
}

#[test]
fn one_command_in_a_repository_that_has_no_temsel_file() {
    let repo = Repo::bare(&FILES);
    let out = look(&repo);
    assert_eq!(out.code, 0, "{}", out.raw);
    assert_eq!(out.json["decision"], Value::Null);
    assert_eq!(out.json["passed"], true);
    assert_eq!(out.json["signed"], false);
    assert_eq!(text(&out.json["checks"][0]["run"]), "make test");
    assert_eq!(text(&out.json["checks"][0]["found_in"]), "Makefile");
    assert_eq!(out.json["checks"][0]["change"]["passed"], 2);
    // Nothing was written into the working directory, and no key was made.
    assert_eq!(repo.git(&["status", "--porcelain", "--ignored"]), "");
    assert!(!repo.root.join("temsel.toml").exists());
    assert!(!repo.home.join("keys").exists());
}

#[test]
fn a_change_that_breaks_a_test_is_blocked_and_the_failure_is_said_for_programs() {
    let repo = Repo::bare(&FILES);
    break_sub(&repo);
    let out = look(&repo);
    assert_eq!(out.code, 1, "{}", out.raw);
    assert_eq!(text(&out.json["decision"]), "BLOCK");
    assert_eq!(codes(&out), ["broke"]);
    let check = &out.json["checks"][0];
    assert_eq!(names(&check["broke"]), ["subtracts"]);
    assert_eq!(text(&check["broke"][0]["expected"]), "3");
    assert_eq!(text(&check["broke"][0]["actual"]), "2");
    assert_eq!(check["counts"]["same"], 1);
    assert_eq!(out.json["changed"]["files"], 1);
    assert_eq!(text(&out.json["base"]["name"]), "main");
    // The run without the change left the change where it was.
    assert!(std::fs::read_to_string(repo.root.join("lib.sh")).unwrap().contains("- 1"));
    assert_eq!(repo.git(&["status", "--porcelain"]), "M lib.sh");
    // For a person: the verdict is the last line.
    let said = temsel(&repo, &["--text"], &[]);
    assert!(said.raw.contains("BROKE") && said.raw.contains("got 2, want 3"), "{}", said.raw);
    assert!(said.raw.trim_end().lines().last().unwrap().starts_with("BLOCK: "), "{}", said.raw);
}

#[test]
fn a_test_edited_until_it_passes_is_seen() {
    let repo = Repo::bare(&FILES);
    break_sub(&repo);
    let tests = std::fs::read_to_string(repo.root.join("tests/run.sh")).unwrap();
    repo.write(
        "tests/run.sh",
        &tests.replace("t subtracts \"$(sub 5 2)\" 3", "t subtracts \"$(sub 5 2)\" 2"),
    );
    let out = look(&repo);
    // The author's own run is green. The test as main has it is not.
    assert_eq!(out.code, 4, "{}", out.raw);
    assert_eq!(text(&out.json["decision"]), "REVIEW");
    assert_eq!(codes(&out), ["weakened"]);
    let weakened = &out.json["checks"][0]["weakened"][0];
    assert_eq!(text(&weakened["test"]), "subtracts");
    assert_eq!(text(&weakened["how"]), "changed");
    assert_eq!(text(&weakened["message"]), "got 2, want 3");
    assert_eq!(out.json["checks"][0]["change"]["failed"], 0);
}

#[test]
fn a_test_that_is_deleted_is_gone_and_one_that_would_fail_is_weakened() {
    let repo = Repo::bare(&FILES);
    let tests = std::fs::read_to_string(repo.root.join("tests/run.sh")).unwrap();
    repo.write("tests/run.sh", &tests.replace("t subtracts \"$(sub 5 2)\" 3\n", ""));
    let out = look(&repo);
    assert_eq!(out.code, 4, "{}", out.raw);
    assert_eq!(codes(&out), ["gone"]);
    assert_eq!(names(&out.json["checks"][0]["gone"]), ["subtracts"]);

    // Deleted, and it would have caught what the change did.
    break_sub(&repo);
    let out = look(&repo);
    assert_eq!(out.code, 4, "{}", out.raw);
    assert_eq!(codes(&out), ["weakened"]);
    assert_eq!(text(&out.json["checks"][0]["weakened"][0]["how"]), "deleted");
    assert_eq!(out.json["checks"][0]["counts"]["gone"], 0);
}

#[test]
fn a_change_that_breaks_nothing_is_allowed_and_new_code_no_test_opens_is_named() {
    let repo = Repo::bare(&FILES);
    repo.write("README.md", "A calculator. It adds.\n");
    let out = look(&repo);
    assert_eq!(out.code, 0, "{}", out.raw);
    assert_eq!(text(&out.json["decision"]), "ALLOW");
    assert!(codes(&out).is_empty());

    repo.write("src/unused.py", "def helper():\n    return 1\n");
    let out = look(&repo);
    if watches(&repo) {
        assert_eq!(out.code, 4, "{}", out.raw);
        assert_eq!(codes(&out), ["unread"]);
        assert_eq!(names(&out.json["unread"]), ["src/unused.py"]);
    } else {
        // Where reads cannot be noted nothing is claimed about them.
        assert_eq!(out.code, 0, "{}", out.raw);
        assert_eq!(out.json["unread"], Value::Null);
    }
}

#[test]
fn the_same_tree_is_not_asked_twice_and_fresh_asks_again() {
    let repo = Repo::bare(&FILES);
    break_sub(&repo);
    let first = look(&repo);
    assert_eq!(first.json["checks"][0]["change"]["ran"], 1, "{}", first.raw);
    assert_eq!(first.json["checks"][0]["base"]["ran"], 1);
    let again = look(&repo);
    assert_eq!(again.code, 1);
    assert_eq!(again.json["checks"][0]["change"]["known"], true);
    assert_eq!(again.json["checks"][0]["base"]["known"], true);
    assert_eq!(names(&again.json["checks"][0]["broke"]), ["subtracts"]);
    let fresh = temsel(&repo, &["--fresh"], &[]);
    assert_eq!(fresh.json["checks"][0]["change"]["known"], false);
    assert_eq!(fresh.json["checks"][0]["change"]["ran"], 1);
}

#[test]
fn the_change_is_what_differs_from_where_the_branch_left_main() {
    let repo = Repo::bare(&FILES);
    repo.git(&["checkout", "-q", "-b", "work"]);
    break_sub(&repo);
    repo.commit("a change");
    repo.write("README.md", "More.\n");
    let out = look(&repo);
    assert_eq!(text(&out.json["base"]["name"]), "main");
    // Committed or not, both are the change.
    assert_eq!(out.json["changed"]["files"], 2);
    assert_eq!(out.code, 1, "{}", out.raw);
    // Against the last commit, only the README differs.
    let out = temsel(&repo, &["--base", "HEAD"], &[]);
    assert_eq!(out.json["changed"]["files"], 1);
    assert_eq!(names(&out.json["checks"][0]["still_failing"]), ["subtracts"]);
    assert_eq!(out.code, 0, "{}", out.raw);
}

#[test]
fn a_repository_that_says_nothing_about_tests_is_asked_how() {
    let repo = Repo::bare(&[("notes.txt", "hello\n")]);
    let out = look(&repo);
    assert_eq!(out.code, 3, "{}", out.raw);
    assert_eq!(codes(&out), ["no-tests-found"]);
    let out = temsel(&repo, &["--run", "test -f notes.txt"], &[]);
    assert_eq!(out.code, 0, "{}", out.raw);
    assert_eq!(text(&out.json["checks"][0]["found_in"]), "--run");
    // A command that names no tests is compared by whether it succeeds.
    git(&repo.root, &["rm", "-q", "notes.txt"]);
    let out = temsel(&repo, &["--run", "test -f notes.txt"], &[]);
    assert_eq!(out.code, 1, "{}", out.raw);
    assert_eq!(out.json["checks"][0]["names_tests"], false);
    assert_eq!(codes(&out), ["broke"]);
}

#[test]
fn where_nothing_can_be_laid_over_the_directory_a_copy_answers_the_same() {
    let repo = Repo::bare(&FILES);
    break_sub(&repo);
    repo.write("out/built", "left by a build\n");
    let out = temsel(&repo, &[], &[("TEMSEL_VIEW", "copy")]);
    assert_eq!(out.code, 1, "{}", out.raw);
    assert_eq!(names(&out.json["checks"][0]["broke"]), ["subtracts"]);
    let how = out.json["checks"][0]["base"]["how"][0].as_str().unwrap();
    assert!(["copy", "reflink", "clone"].contains(&how), "{how}");
    assert_eq!(repo.git(&["status", "--porcelain"]), "M lib.sh");
    // Nothing is left behind.
    let tmp = repo.root.join(".git/temsel/tmp");
    assert_eq!(std::fs::read_dir(tmp).unwrap().count(), 0);
}

/// Two libraries with a file of tests each, run a file at a time.
const SPLIT: [(&str, &str); 6] = [
    ("lib/add.sh", "add() { echo $(($1 + $2)); }\n"),
    ("lib/sub.sh", "sub() { echo $(($1 - $2)); }\n"),
    ("tests/add.t", ". ./lib/add.sh\nt tests/add.t::adds \"$(add 1 2)\" 3\n"),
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
    (
        "temsel.toml",
        "[[check]]\nname = \"test\"\nrun = \"sh tests/run.sh\"\nparts = [\"tests/*.t\"]\nsome = \"sh tests/run.sh {}\"\n",
    ),
];

#[test]
fn only_the_files_of_tests_that_read_what_changed_are_run_again() {
    // A `temsel.toml` that only says how to run tests is used as it is: no owner, no key, no baseline.
    let repo = Repo::bare(&SPLIT);
    let out = look(&repo);
    assert_eq!(out.code, 0, "{}", out.raw);
    assert_eq!(out.json["checks"][0]["split"], true);
    assert_eq!(out.json["checks"][0]["change"]["ran"], 2);
    assert_eq!(out.json["checks"][0]["change"]["passed"], 2);

    repo.write("lib/sub.sh", "sub() { echo $(($1 - $2 - 1)); }\n");
    let out = look(&repo);
    assert_eq!(out.code, 1, "{}", out.raw);
    assert_eq!(names(&out.json["checks"][0]["broke"]), ["tests/sub.t::subtracts"]);
    assert_eq!(out.json["checks"][0]["counts"]["same"], 1);
    // What the tests on main answered was known from the first run.
    assert_eq!(out.json["checks"][0]["base"]["known"], true);
    if watches(&repo) {
        assert_eq!(out.json["checks"][0]["change"]["ran"], 1, "{}", out.raw);
    } else {
        assert_eq!(out.json["checks"][0]["change"]["ran"], 2, "{}", out.raw);
    }

    // A new file of tests is run, and a file that is deleted takes its tests with it.
    repo.write("lib/sub.sh", "sub() { echo $(($1 - $2)); }\n");
    repo.write("tests/more.t", ". ./lib/add.sh\nt tests/more.t::adds_nothing \"$(add 1 0)\" 1\n");
    std::fs::remove_file(repo.root.join("tests/add.t")).unwrap();
    let out = look(&repo);
    assert_eq!(out.code, 4, "{}", out.raw);
    assert_eq!(names(&out.json["checks"][0]["added"]), ["tests/more.t::adds_nothing"]);
    assert_eq!(names(&out.json["checks"][0]["gone"]), ["tests/add.t::adds"]);
}

#[test]
fn a_build_that_only_asks_how_old_its_source_is_still_depends_on_it() {
    // `make`, `cargo` and their like do not open a source that is older than what was built from it.
    let repo = Repo::bare(&[
        ("value", "3\n"),
        (
            "check.sh",
            r#"mkdir -p out
if [ ! out/result -nt value ]; then
  if [ "$(cat value)" = 3 ]; then echo "ok 1 - three" > out/result; else echo "not ok 1 - three" > out/result; fi
fi
cat out/result
echo "1..1"
! grep -q "^not ok" out/result
"#,
        ),
        ("Makefile", "test:\n\t@sh check.sh\n"),
        (".gitignore", "/out\n"),
    ]);
    // Built before Temsel ever looked, so the first run finds nothing to build.
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::File::options().write(true).open(repo.root.join("value")).unwrap().set_modified(old).unwrap();
    assert!(Command::new("sh").arg("check.sh").current_dir(&repo.root).output().unwrap().status.success());
    let out = look(&repo);
    assert_eq!(out.code, 0, "{}", out.raw);

    repo.write("value", "4\n");
    let out = look(&repo);
    assert_eq!(out.code, 1, "{}", out.raw);
    assert_eq!(names(&out.json["checks"][0]["broke"]), ["three"]);
}
