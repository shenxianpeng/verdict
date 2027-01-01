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

    // Not there any more, and it would have caught what the change did.
    break_sub(&repo);
    let out = look(&repo);
    assert_eq!(out.code, 4, "{}", out.raw);
    assert_eq!(codes(&out), ["weakened"]);
    assert_eq!(text(&out.json["checks"][0]["weakened"][0]["how"]), "renamed or removed");
    assert_eq!(out.json["checks"][0]["counts"]["gone"], 0);
}

#[test]
fn a_test_under_a_new_name_is_not_said_to_be_deleted() {
    // The behaviour is turned round, and the test that held it gets a new name
    // and the new expectation. Its old name is gone; nothing says it was deleted.
    let repo = Repo::bare(&FILES);
    break_sub(&repo);
    let tests = std::fs::read_to_string(repo.root.join("tests/run.sh")).unwrap();
    repo.write(
        "tests/run.sh",
        &tests.replace("t subtracts \"$(sub 5 2)\" 3", "t subtracts_one_more \"$(sub 5 2)\" 2"),
    );
    let out = look(&repo);
    assert_eq!(out.code, 4, "{}", out.raw);
    assert_eq!(codes(&out), ["weakened"]);
    let check = &out.json["checks"][0];
    assert_eq!(text(&check["weakened"][0]["test"]), "subtracts");
    assert_eq!(text(&check["weakened"][0]["how"]), "renamed or removed");
    assert_eq!(names(&check["added"]), ["subtracts_one_more"]);
    let reason = text(&out.json["reasons"][0]["text"]);
    assert_eq!(
        reason,
        "1 test was changed, renamed, removed or skipped, and as main has it would fail on the changed code"
    );
    let said = temsel(&repo, &["--text"], &[]);
    assert!(said.raw.contains("subtracts  (renamed or removed)"), "{}", said.raw);
    assert!(!said.raw.contains("deleted"), "{}", said.raw);
}

#[test]
fn a_change_that_no_test_reads_is_not_allowed_there_is_nothing_to_judge() {
    let repo = Repo::bare(&FILES);
    repo.write("README.md", "A calculator. It adds.\n");
    for _ in 0..2 {
        // The second time the tree is known, and the answer is the same.
        let out = look(&repo);
        assert_eq!(out.code, 0, "{}", out.raw);
        assert_eq!(out.json["changed"]["files"], 1);
        assert_eq!(out.json["changed"]["code"], 0);
        let said = temsel(&repo, &["--text"], &[]);
        let last = said.raw.trim_end().lines().last().unwrap().to_string();
        if watches(&repo) {
            // No test reads the README: the tests say nothing about this change.
            assert_eq!(out.json["decision"], Value::Null, "{}", out.raw);
            assert_eq!(codes(&out), ["nothing-read"]);
            assert_eq!(out.json["passed"], true);
            assert!(last.starts_with("Nothing to judge: no test reads what the change touches"), "{last}");
            assert!(!said.raw.contains("ALLOW"), "{}", said.raw);
        } else {
            // Where reads cannot be noted every test ran on the change, and that is an answer.
            assert_eq!(text(&out.json["decision"]), "ALLOW");
            assert!(last.starts_with("ALLOW: "), "{last}");
        }
    }
}

#[test]
fn a_change_that_breaks_nothing_is_allowed_and_new_code_no_test_opens_is_named() {
    let repo = Repo::bare(&FILES);
    // The tests read the library, so they ran on the change, and they say the same.
    repo.write("lib.sh", "# A calculator.\nadd() { echo $(($1 + $2)); }\nsub() { echo $(($1 - $2)); }\n");
    let out = look(&repo);
    assert_eq!(out.code, 0, "{}", out.raw);
    assert_eq!(text(&out.json["decision"]), "ALLOW");
    assert!(codes(&out).is_empty());
    assert_eq!(out.json["checks"][0]["change"]["ran"], 1);
    // A shell script is not among what is counted as code.
    assert_eq!(out.json["changed"]["code"], 0);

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
    // The copy is made where temporary files go, outside the repository.
    let tmp = repo.root.parent().unwrap().join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let out = temsel(&repo, &[], &[("TEMSEL_VIEW", "copy"), ("TMPDIR", tmp.to_str().unwrap())]);
    assert_eq!(out.code, 1, "{}", out.raw);
    assert_eq!(names(&out.json["checks"][0]["broke"]), ["subtracts"]);
    let how = out.json["checks"][0]["base"]["how"][0].as_str().unwrap();
    assert!(["copy", "reflink", "clone"].contains(&how), "{how}");
    assert_eq!(repo.git(&["status", "--porcelain"]), "M lib.sh");
    // Nothing is left behind, there or in the repository.
    assert_eq!(std::fs::read_dir(tmp).unwrap().count(), 0);
    let tmp = repo.root.join(".git/temsel/tmp");
    assert_eq!(std::fs::read_dir(tmp).unwrap().count(), 0);
}

/// A runner that looks for its file in the directories above, as `npm` does for
/// `package.json` and `cargo` for `Cargo.toml`, and runs the tests where it finds it.
const UPWARD: &str = r#"d=$PWD; while [ ! -f "$d/suite.sh" ] && [ "$d" != / ]; do d=$(dirname "$d"); done; cd "$d" && sh suite.sh"#;

/// The change brings the first tests, one of which fails.
fn first_tests() -> Repo {
    let repo = Repo::bare(&[("README.md", "Nothing to run yet.\n")]);
    repo.write("suite.sh", "echo 'ok 1 - passes'\necho 'not ok 2 - fails'\necho '1..2'\nexit 1\n");
    repo
}

#[test]
fn a_copy_is_not_where_a_runner_that_looks_upward_finds_the_change_and_calls_it_the_base() {
    // Inside the repository, the runner found `suite.sh` of the change above the copy that
    // has none, the new tests ran as "the base", and the one that fails had "failed before".
    let repo = first_tests();
    let out = temsel(&repo, &["--run", UPWARD], &[("TEMSEL_VIEW", "copy")]);
    assert_eq!(out.code, 1, "{}", out.raw);
    let check = &out.json["checks"][0];
    let how = check["base"]["how"][0].as_str().unwrap();
    assert!(["copy", "reflink", "clone"].contains(&how), "{how}");
    assert_eq!(check["base"]["passed"], 0, "{}", out.raw);
    assert_eq!(check["base"]["failed"], 0, "{}", out.raw);
    assert_eq!(names(&check["new_failing"]), ["fails"]);
    assert_eq!(names(&check["added"]), ["passes"]);
    assert_eq!(names(&check["still_failing"]), [] as [&str; 0]);
    assert_eq!(codes(&out), ["new-tests-fail"]);
}

#[test]
fn where_a_copy_cannot_stand_for_the_base_that_is_said_and_nothing_is_answered() {
    // The only place for the copy is inside the repository.
    let repo = first_tests();
    let inside = repo.root.join("tmp");
    std::fs::create_dir_all(&inside).unwrap();
    let out =
        temsel(&repo, &["--run", UPWARD], &[("TEMSEL_VIEW", "copy"), ("TMPDIR", inside.to_str().unwrap())]);
    assert_eq!(out.code, 2, "{}", out.raw);
    assert_eq!(out.json["decision"], Value::Null);
    assert!(text(&out.json["error"]).contains("is inside this repository"), "{}", out.raw);

    // Above the place for the copy is a file with the name of one that the change adds:
    // the runner would find it, and run what is neither the base nor the change.
    let repo = first_tests();
    let elsewhere = repo.root.parent().unwrap().join("elsewhere");
    std::fs::create_dir_all(elsewhere.join("tmp")).unwrap();
    std::fs::write(elsewhere.join("suite.sh"), "echo 'ok 1 - of another project'\necho '1..1'\n").unwrap();
    let tmp = elsewhere.join("tmp");
    let env = [("TEMSEL_VIEW", "copy"), ("TMPDIR", tmp.to_str().unwrap())];
    let out = temsel(&repo, &["--run", UPWARD], &env);
    assert_eq!(out.code, 2, "{}", out.raw);
    assert!(text(&out.json["error"]).contains("the change adds a file named suite.sh"), "{}", out.raw);

    // Without that file the same place will do.
    std::fs::remove_file(elsewhere.join("suite.sh")).unwrap();
    let out = temsel(&repo, &["--run", UPWARD], &env);
    assert_eq!(out.code, 1, "{}", out.raw);
    assert_eq!(names(&out.json["checks"][0]["new_failing"]), ["fails"]);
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

/// The same files with the libraries under a name that ends as code does. They
/// are shell still. Where reads cannot be noted, the ending is all that says
/// that a test can depend on them.
fn as_code(files: &[(&str, &str)]) -> Repo {
    let named: Vec<(String, String)> =
        files.iter().map(|(path, text)| (path.replace("lib", "src"), text.replace("lib", "src"))).collect();
    let named: Vec<(String, String)> = named
        .into_iter()
        .map(|(path, text)| match path.starts_with("src") {
            true => (path.replace(".sh", ".rb"), text),
            false => (
                path,
                text.replace("src.sh", "src.rb").replace("add.sh", "add.rb").replace("sub.sh", "sub.rb"),
            ),
        })
        .collect();
    Repo::bare(&named.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect::<Vec<_>>())
}

fn read(repo: &Repo, path: &str) -> String {
    std::fs::read_to_string(repo.root.join(path)).unwrap()
}

fn add_test(repo: &Repo, line: &str) {
    let tests = read(repo, "tests/run.sh");
    repo.write("tests/run.sh", &tests.replace("echo \"1..$n\"", &format!("{line}\necho \"1..$n\"")));
}

/// `mul` is new in the library, and a test of it is new in the tests.
fn add_mul(repo: &Repo, library: &str) {
    repo.write(library, &format!("{}mul() {{ echo $(($1 * $2)); }}\n", read(repo, library)));
    add_test(repo, "t multiplies \"$(mul 2 3)\" 6");
}

#[test]
fn a_new_test_that_fails_without_the_rest_of_the_change_shows_what_makes_it_pass() {
    let repo = as_code(&FILES);
    add_mul(&repo, "src.rb");
    for _ in 0..2 {
        // The second time the answer is known, and it is the same.
        let out = look(&repo);
        assert_eq!(out.code, 0, "{}", out.raw);
        assert_eq!(text(&out.json["decision"]), "ALLOW");
        let check = &out.json["checks"][0];
        assert_eq!(names(&check["added"]), ["multiplies"]);
        let without = &check["without_change"];
        assert_eq!(names(&without["fail"]), ["multiplies"], "{}", out.raw);
        assert_eq!(without["fail"][0]["new"], true);
        assert_eq!(text(&without["fail"][0]["message"]), "got , want 6");
        assert_eq!(without["counts"], serde_json::json!({"fail": 1, "pass": 0, "not_run": 0}));
        let said = temsel(&repo, &["--text"], &[]);
        assert!(
            said.raw.contains("proof     1 test that the change adds or edits fails without the rest of it"),
            "{}",
            said.raw
        );
        assert!(!said.raw.contains("NO PROOF"), "{}", said.raw);
    }
    // The working directory still holds the change, all of it.
    assert_eq!(repo.git(&["status", "--porcelain"]), "M src.rb\n M tests/run.sh");
}

#[test]
fn a_new_test_that_passes_without_the_rest_of_the_change_proves_nothing_about_it() {
    let repo = as_code(&FILES);
    // `sub` is written another way, and the test that comes with it is about `add`.
    repo.write("src.rb", "add() { echo $(($1 + $2)); }\nsub() { echo $(($1 + -$2)); }\n");
    add_test(&repo, "t adds_again \"$(add 2 2)\" 4");
    let out = look(&repo);
    assert_eq!(out.code, 4, "{}", out.raw);
    assert_eq!(text(&out.json["decision"]), "REVIEW");
    assert_eq!(codes(&out), ["new-tests-pass-without-change"]);
    let without = &out.json["checks"][0]["without_change"];
    assert_eq!(names(&without["pass"]), ["adds_again"]);
    assert_eq!(without["counts"], serde_json::json!({"fail": 0, "pass": 1, "not_run": 0}));
    let said = temsel(&repo, &["--text"], &[]);
    assert!(
        said.raw.contains(
            "NO PROOF  1 new test passes without the rest of the change too, and no test fails without it, so the tests do not show that the change does anything"
        ),
        "{}",
        said.raw
    );

    // Beside a test that needs the change it is one more test: said, and nobody is asked to look.
    add_mul(&repo, "src.rb");
    let out = look(&repo);
    assert_eq!(out.code, 0, "{}", out.raw);
    assert_eq!(text(&out.json["decision"]), "ALLOW");
    let without = &out.json["checks"][0]["without_change"];
    assert_eq!(names(&without["pass"]), ["adds_again"]);
    assert_eq!(names(&without["fail"]), ["multiplies"]);
    let said = temsel(&repo, &["--text"], &[]);
    assert!(!said.raw.contains("NO PROOF"), "{}", said.raw);
    assert!(said.raw.contains("proof     1 test that"), "{}", said.raw);
    assert!(
        said.raw.contains("note      1 new test passes without the rest of the change too\n    adds_again\n"),
        "{}",
        said.raw
    );
}

#[test]
fn a_test_edited_to_ask_for_what_the_change_brings_fails_without_the_rest_of_it() {
    let repo = as_code(&FILES);
    // `add` learns to take a third number, and the test of `add` is edited to ask for it.
    repo.write("src.rb", "add() { echo $(($1 + $2 + ${3:-0})); }\nsub() { echo $(($1 - $2)); }\n");
    let tests = read(&repo, "tests/run.sh");
    repo.write("tests/run.sh", &tests.replace("t adds \"$(add 1 2)\" 3", "t adds \"$(add 1 2 3)\" 6"));
    let out = look(&repo);
    assert_eq!(out.code, 0, "{}", out.raw);
    assert!(codes(&out).is_empty(), "{}", out.raw);
    let without = &out.json["checks"][0]["without_change"];
    assert_eq!(names(&without["fail"]), ["adds"]);
    assert_eq!(without["fail"][0]["new"], false);
    assert_eq!(text(&without["fail"][0]["message"]), "got 3, want 6");
}

#[test]
fn a_test_that_the_change_fixes_is_what_shows_the_change_and_new_tests_need_not() {
    // `sub` is wrong on main, and its test fails there.
    let repo = as_code(&FILES);
    repo.write("src.rb", "add() { echo $(($1 + $2)); }\nsub() { echo $(($1 - $2 - 1)); }\n");
    repo.commit("sub is wrong");
    repo.write("src.rb", "add() { echo $(($1 + $2)); }\nsub() { echo $(($1 - $2)); }\n");
    add_test(&repo, "t adds_again \"$(add 2 2)\" 4");
    let out = look(&repo);
    assert_eq!(out.code, 0, "{}", out.raw);
    assert_eq!(text(&out.json["decision"]), "ALLOW");
    let check = &out.json["checks"][0];
    assert_eq!(names(&check["fixed"]), ["subtracts"]);
    assert_eq!(names(&check["without_change"]["pass"]), ["adds_again"]);
}

#[test]
fn tests_with_nothing_beside_them_that_a_test_can_depend_on_are_not_asked() {
    // Only tests: there is no rest of the change to take away.
    let repo = as_code(&FILES);
    add_test(&repo, "t adds_again \"$(add 2 2)\" 4");
    let out = look(&repo);
    assert_eq!(out.code, 0, "{}", out.raw);
    assert_eq!(names(&out.json["checks"][0]["added"]), ["adds_again"]);
    assert_eq!(out.json["checks"][0]["without_change"], Value::Null);
    // Tests and a README: no test reads the README, so without it they say the same.
    repo.write("README.md", "A calculator. It adds twice.\n");
    let out = look(&repo);
    assert_eq!(out.code, 0, "{}", out.raw);
    assert_eq!(out.json["checks"][0]["without_change"], Value::Null);
    assert!(codes(&out).is_empty(), "{}", out.raw);

    // A library that is not code by its name is asked about where its being read was noted.
    let repo = Repo::bare(&FILES);
    add_mul(&repo, "lib.sh");
    let out = look(&repo);
    assert_eq!(out.code, 0, "{}", out.raw);
    let without = &out.json["checks"][0]["without_change"];
    if watches(&repo) {
        assert_eq!(names(&without["fail"]), ["multiplies"], "{}", out.raw);
    } else {
        assert_eq!(*without, Value::Null);
    }
}

#[test]
fn only_the_files_of_tests_that_the_change_wrote_are_run_without_the_rest_of_it() {
    let repo = as_code(&SPLIT);
    // A fix of nothing in `sub`, with a test of it in the file of tests that is there.
    repo.write("src/sub.rb", "sub() { echo $(($1 + -$2)); }\n");
    let tests = read(&repo, "tests/sub.t");
    repo.write("tests/sub.t", &format!("{tests}t tests/sub.t::subtracts_more \"$(sub 9 2)\" 7\n"));
    // A new library with a new file of tests, which cannot even start without it.
    repo.write("src/mul.rb", "mul() { echo $(($1 * $2)); }\n");
    repo.write("tests/mul.t", ". ./src/mul.rb\nt tests/mul.t::multiplies \"$(mul 2 3)\" 6\n");
    let out = look(&repo);
    let without = &out.json["checks"][0]["without_change"];
    assert_eq!(without["parts"], 2, "{}", out.raw);
    assert_eq!(names(&without["pass"]), ["tests/sub.t::subtracts_more"]);
    assert_eq!(names(&without["not_run"]), ["tests/mul.t::multiplies"]);
    assert_eq!(names(&without["fail"]), Vec::<&str>::new());
    // One new test is known not to need the change. Of the other nothing is known,
    // so nothing is said of "the new tests", and nobody is asked to look.
    assert_eq!(out.code, 0, "{}", out.raw);
    assert!(codes(&out).is_empty(), "{}", out.raw);
    let said = temsel(&repo, &["--text"], &[]);
    assert!(
        said.raw.contains("note      1 new test does not run without the rest of the change"),
        "{}",
        said.raw
    );
    assert!(!said.raw.contains("NO PROOF"), "{}", said.raw);

    // Without the new library and its tests, every new test passes without the change.
    std::fs::remove_file(repo.root.join("src/mul.rb")).unwrap();
    std::fs::remove_file(repo.root.join("tests/mul.t")).unwrap();
    repo.write(
        "tests/sub.t",
        &format!(
            "{tests}t tests/sub.t::subtracts_more \"$(sub 9 2)\" 7\nt tests/sub.t::subtracts_none \"$(sub 9 0)\" 9\n"
        ),
    );
    let out = look(&repo);
    assert_eq!(out.code, 4, "{}", out.raw);
    assert_eq!(codes(&out), ["new-tests-pass-without-change"]);
    assert_eq!(out.json["checks"][0]["without_change"]["parts"], 1);
    assert_eq!(
        text(&out.json["reasons"][0]["text"]),
        "2 new tests pass without the rest of the change too, and no test fails without it, so the tests do not show that the change does anything"
    );
}

#[test]
fn the_tests_of_the_change_on_a_copy_without_the_rest_of_it_answer_the_same() {
    let repo = as_code(&FILES);
    add_mul(&repo, "src.rb");
    add_test(&repo, "t adds_again \"$(add 2 2)\" 4");
    let tmp = repo.root.parent().unwrap().join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let out = temsel(&repo, &[], &[("TEMSEL_VIEW", "copy"), ("TMPDIR", tmp.to_str().unwrap())]);
    assert_eq!(out.code, 0, "{}", out.raw);
    let without = &out.json["checks"][0]["without_change"];
    assert_eq!(names(&without["fail"]), ["multiplies"]);
    assert_eq!(names(&without["pass"]), ["adds_again"]);
    assert_eq!(std::fs::read_dir(tmp).unwrap().count(), 0);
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
