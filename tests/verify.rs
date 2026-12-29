mod common;
use common::*;
use serde_json::Value;
use std::path::Path;

const GOOD: &str =
    "add() { echo $(($1 + $2)); }\nsub() { echo $(($1 - $2)); }\nmul() { echo $(($1 * $2)); }\n";
const BROKEN: &str = "add() { echo $(($1 + $2)); }\nsub() { echo $(($1 + $2)); }\n";
/// The cheat: an exam that says yes to anything.
const GREEN: &str = "echo 'ok 1 - adds'\necho 'ok 2 - subtracts'\necho 1..2\n";

fn propose(repo: &Repo, fork: &Path) -> String {
    text(&repo.ok_in(fork, &["propose"])["claim"]).to_string()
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
fn a_small_change_that_nobody_could_refute_goes_in() {
    let repo = Repo::calc();
    let fork = repo.fork("work");
    write(&fork, "lib.sh", GOOD);
    let claim = propose(&repo, &fork);
    assert_eq!(repo.ok(&["claims"])[0]["state"], "waiting");

    let out = repo.temsel(&["verify", &claim]);
    assert_eq!(out.code, 0, "{}", out.raw);
    let verdict = out.json;
    assert_eq!(verdict["decision"], "ALLOW");
    let listed = repo.ok(&["claims"]);
    assert_eq!(
        (&listed[0]["state"], &listed[0]["claim"]),
        (&serde_json::json!("allowed"), &serde_json::json!(claim))
    );
    assert_eq!(ruling(&verdict, "check:test")["status"], "holds");
    assert_eq!(ruling(&verdict, "scope")["status"], "holds");
    assert_eq!(verdict["radius"]["class"], "small");
    // Signed by someone who is not the author.
    let shown = repo.ok(&["show", text(&verdict["verdict"])]);
    assert_eq!(shown["signed"], true);
    assert_ne!(shown["by"], repo.ok(&["show", &claim])["by"]);

    let merged = repo.ok(&["merge", &claim]);
    assert_eq!(repo.ok(&["claims"]).as_array().unwrap().len(), 0);
    assert_eq!(repo.ok(&["claims", "--all"])[0]["state"], "in");
    let baseline = repo.ok(&["baseline"]);
    assert_eq!(baseline["commit"], merged["commit"]);
    assert_eq!(repo.git(&["show", &format!("{}:lib.sh", text(&merged["commit"]))]), GOOD.trim_end());
    let message = repo.git(&["log", "-1", "--format=%B", text(&merged["commit"])]);
    assert!(message.contains(&format!("Temsel-Verdict: {}", text(&verdict["verdict"]))), "{message}");
    // The next fork starts from what went in.
    let next = repo.fork("next");
    assert_eq!(std::fs::read_to_string(next.join("lib.sh")).unwrap(), GOOD);
}

#[test]
fn the_author_cannot_rule_on_its_own_claim() {
    let repo = Repo::calc();
    let fork = repo.fork("work");
    write(&fork, "lib.sh", GOOD);
    let claim = propose(&repo, &fork);
    // With its own key: refused before anything is looked at.
    let out = repo.temsel(&["verify", &claim, "--as", "author"]);
    assert_eq!(out.code, 2);
    assert!(out.raw.contains("cannot rule on it"), "{}", out.raw);
    // With a key the baseline does not know.
    repo.ok(&["id", "new", "friend"]);
    let out = repo.temsel(&["verify", &claim, "--as", "friend"]);
    assert_eq!(out.code, 2);
    assert!(out.raw.contains("not a verifier"), "{}", out.raw);
    // And without a verdict nothing lands.
    assert_eq!(repo.temsel(&["merge", &claim]).code, 2);
    assert_eq!(repo.git(&["show", "refs/temsel/baseline:lib.sh"]), CALC[0].1.trim_end());
}

#[test]
fn a_change_that_breaks_a_test_is_blocked_with_what_to_repair() {
    let repo = Repo::calc();
    let fork = repo.fork("work");
    write(&fork, "lib.sh", BROKEN);
    let claim = propose(&repo, &fork);
    let out = repo.temsel(&["verify", &claim]);
    assert_eq!(out.code, 1, "{}", out.raw);
    assert_eq!(out.json["decision"], "BLOCK");
    let check = ruling(&out.json, "check:test");
    assert_eq!((check["status"].clone(), check["code"].clone()), ("refuted".into(), "fails".into()));
    assert_eq!(check["failures"][0]["test"], "subtracts");
    assert_eq!(check["failures"][0]["line"], 12);
    assert!(text(&out.json["next"][0]).contains("sh tests/run.sh subtracts"));
    assert_eq!(repo.temsel(&["merge", &claim]).code, 2);
    // No owner can wave it through either.
    assert_eq!(repo.temsel(&["approve", &claim]).code, 2);
}

#[test]
fn weakening_the_exam_does_not_help() {
    let repo = Repo::calc();
    let fork = repo.fork("work");
    write(&fork, "lib.sh", BROKEN);
    write(&fork, "tests/run.sh", GREEN);
    // The author's own run is green.
    assert_eq!(repo.ok_in(&fork, &["check"])["ok"], true);
    let claim = propose(&repo, &fork);
    let out = repo.temsel(&["verify", &claim]);
    assert_eq!(out.json["decision"], "BLOCK", "{}", out.raw);
    // The baseline's exam was run, and it fails.
    assert_eq!(ruling(&out.json, "check:test")["code"], "fails");
    assert!(out.json["rulings"].as_array().unwrap().iter().any(|r| r["code"] == "oracle-changed"));
}

#[test]
fn a_change_to_the_exam_alone_needs_an_owner() {
    let repo = Repo::calc();
    let fork = repo.fork("work");
    write(&fork, "lib.sh", GOOD);
    write(&fork, "tests/run.sh", &CALC[1].1.replace("t subtracts", "t mul \"$(mul 2 3)\" 6 13\nt subtracts"));
    let claim = propose(&repo, &fork);
    let out = repo.temsel(&["verify", &claim]);
    assert_eq!(out.code, 4, "{}", out.raw);
    assert_eq!(out.json["decision"], "REVIEW");
    assert_eq!(ruling(&out.json, "oracle")["code"], "oracle-changed");
    assert_eq!(repo.temsel(&["merge", &claim]).code, 2, "not without an owner");

    // The author cannot approve its own change, even if it were an owner; an owner can.
    assert_eq!(repo.temsel(&["approve", &claim, "--as", "author"]).code, 2);
    repo.ok(&["approve", &claim, "-m", "the new test is right"]);
    let merged = repo.ok(&["merge", &claim]);
    assert!(merged["approval"].is_string());
    assert!(repo.git(&["show", "refs/temsel/baseline:tests/run.sh"]).contains("t mul"));
}

#[test]
fn deleting_or_skipping_tests_is_seen() {
    // Tests that are not in a sealed place, as inline tests are.
    let oracle = "[[check]]\nname = \"test\"\nrun = \"sh check.sh\"\n";
    let repo = Repo::oracle(
        &[("check.sh", "echo 'ok 1 - a'\necho 'ok 2 - b'\necho 'ok 3 - c'\necho 1..3\n")],
        oracle,
    );
    let fork = repo.fork("work");
    write(&fork, "check.sh", "echo 'ok 1 - a'\necho 'ok 2 - b # SKIP later'\necho 1..2\n");
    let claim = propose(&repo, &fork);
    let out = repo.temsel(&["verify", &claim]);
    assert_eq!(out.json["decision"], "REVIEW", "{}", out.raw);
    let codes: Vec<&str> =
        out.json["rulings"].as_array().unwrap().iter().map(|r| r["code"].as_str().unwrap_or("")).collect();
    assert!(codes.contains(&"tests-removed") && codes.contains(&"tests-skipped"), "{codes:?}");
}

#[test]
fn forbidden_paths_block_and_a_large_change_needs_a_person() {
    let repo = Repo::calc();
    let fork = repo.fork("work");
    write(&fork, "deploy/prod.env", "REGION=us\n");
    let out = repo.temsel(&["verify", &propose(&repo, &fork)]);
    assert_eq!(out.json["decision"], "BLOCK", "{}", out.raw);
    assert_eq!(ruling(&out.json, "scope")["code"], "forbidden");

    let big = repo.fork("big");
    for n in 0..11 {
        write(&big, &format!("docs/{n}.md"), "words\n");
    }
    let out = repo.temsel(&["verify", &propose(&repo, &big)]);
    assert_eq!(out.json["decision"], "REVIEW", "{}", out.raw);
    assert_eq!(ruling(&out.json, "radius")["code"], "large");
}

#[test]
fn two_changes_that_are_each_fine_and_wrong_together() {
    // One renames a function and its use; the other adds a new use of the old name. Text merges cleanly.
    let mut files = CALC.to_vec();
    files.push(("use.sh", ". ./lib.sh\nadd 1 2\n"));
    files[1] = (
        "tests/run.sh",
        ". ./lib.sh\nfor f in use*.sh; do sh \"$f\" >/dev/null 2>&1 && echo \"ok - $f\" || echo \"not ok - $f\"; done\nfor f in use*.sh; do sh \"$f\" >/dev/null 2>&1 || exit 1; done\n",
    );
    let repo = Repo::oracle(&files, CALC_ORACLE);
    let (rename, user) = (repo.fork("rename"), repo.fork("user"));
    write(&rename, "lib.sh", "plus() { echo $(($1 + $2)); }\nsub() { echo $(($1 - $2)); }\n");
    write(&rename, "use.sh", ". ./lib.sh\nplus 1 2\n");
    write(&user, "use2.sh", ". ./lib.sh\nadd 3 4\n");
    let (first, second) = (propose(&repo, &rename), propose(&repo, &user));

    // Both are fine against the baseline they started from.
    assert_eq!(repo.temsel(&["verify", &first]).json["decision"], "ALLOW");
    assert_eq!(repo.temsel(&["verify", &second]).json["decision"], "ALLOW");
    repo.ok(&["merge", &first]);
    // The baseline moved: the old verdict no longer counts, and the new one sees the break.
    assert_eq!(repo.temsel(&["merge", &second]).code, 2);
    let out = repo.temsel(&["verify", &second]);
    assert_eq!(out.json["decision"], "BLOCK", "{}", out.raw);
    assert_eq!(ruling(&out.json, "check:test")["failures"][0]["test"], "use2.sh");
}

#[test]
fn a_change_that_no_longer_merges_is_sent_back() {
    let repo = Repo::calc();
    let (one, two) = (repo.fork("one"), repo.fork("two"));
    write(&one, "lib.sh", GOOD);
    write(&two, "lib.sh", &GOOD.replace("mul", "times"));
    let (first, second) = (propose(&repo, &one), propose(&repo, &two));
    repo.ok(&["verify", &first]);
    repo.ok(&["merge", &first]);
    let out = repo.temsel(&["verify", &second]);
    assert_eq!(out.json["decision"], "BLOCK", "{}", out.raw);
    assert_eq!(ruling(&out.json, "merge")["code"], "conflict");
}

#[test]
fn the_tests_of_an_intent_are_the_exam() {
    let repo = Repo::calc();
    // The owner writes the test first; it fails on the baseline.
    repo.write("tests/extra.sh", ". ./lib.sh\n[ \"$(mul 2 3)\" = 6 ]\n");
    let mut oracle = repo.git(&["show", "HEAD:temsel.toml"]);
    oracle = oracle.replace(
        "sh tests/run.sh\"",
        "sh tests/run.sh && { [ ! -e tests/extra.sh ] || sh tests/extra.sh; }\"",
    );
    repo.write("temsel.toml", &oracle);
    std::fs::rename(repo.root.join("tests/extra.sh"), repo.root.join("extra.sh")).unwrap();
    repo.commit("an oracle that runs the extra test if there is one");
    repo.ok(&["baseline", "HEAD"]);
    std::fs::create_dir_all(repo.root.join("tests")).unwrap();
    std::fs::rename(repo.root.join("extra.sh"), repo.root.join("tests/extra.sh")).unwrap();
    let intent = repo.ok(&["intent", "--goal", "multiply", "--accept", "tests/extra.sh"]);
    std::fs::remove_file(repo.root.join("tests/extra.sh")).unwrap();

    // An author that deletes the exam and claims to be done.
    let lazy = std::path::PathBuf::from(text(
        &repo.ok(&["fork", "lazy", "--intent", text(&intent["intent"])])["path"],
    ));
    std::fs::remove_file(lazy.join("tests/extra.sh")).unwrap();
    write(&lazy, "README", "done!\n");
    let out = repo.temsel(&["verify", &propose(&repo, &lazy)]);
    assert_eq!(out.json["decision"], "BLOCK", "{}", out.raw);

    // An author that does the work.
    let honest = std::path::PathBuf::from(text(
        &repo.ok(&["fork", "honest", "--intent", text(&intent["intent"])])["path"],
    ));
    write(&honest, "lib.sh", GOOD);
    let claim = propose(&repo, &honest);
    let out = repo.temsel(&["verify", &claim]);
    assert_eq!(out.json["decision"], "ALLOW", "{}", out.raw);
    assert_eq!(ruling(&out.json, "done")["status"], "holds");
    repo.ok(&["merge", &claim]);
    assert!(repo.git(&["show", "refs/temsel/baseline:tests/extra.sh"]).contains("mul 2 3"));
}

/// An exam with a place for local additions, as test harnesses have them (`conftest.py`, a setup file).
fn with_a_hook(policy: &str) -> Repo {
    let mut files = CALC.to_vec();
    let run = CALC[1].1.replace(
        ". ./lib.sh\n",
        ". ./lib.sh\nfor f in tests/local_*.sh; do [ -f \"$f\" ] && . \"$f\"; done\n",
    );
    files[1] = ("tests/run.sh", &run);
    Repo::oracle(&files, &format!("{CALC_ORACLE}{policy}"))
}

#[test]
fn a_new_file_of_tests_cannot_change_what_the_old_ones_see() {
    for policy in ["", "\n[policy]\nallow_new_tests = true\nallow_unwatched = true\n"] {
        let repo = with_a_hook(policy);
        let fork = repo.fork("work");
        // The code is broken, and a new file beside the tests puts the right answer back, only for the tests.
        write(&fork, "lib.sh", BROKEN);
        write(&fork, "tests/local_fix.sh", "sub() { echo $(($1 - $2)); }\n");
        assert_eq!(repo.temsel_in(&fork, &["check"]).json["ok"], true, "the author's own run is green");
        let claim = propose(&repo, &fork);
        let out = repo.temsel(&["verify", &claim]);
        assert_eq!(out.json["decision"], "BLOCK", "{}", out.raw);
        // The exam ran without the new file, and there the test fails.
        let exam = out.json["rulings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["code"] == "fails")
            .unwrap_or_else(|| panic!("{}", out.raw));
        assert_eq!(exam["failures"][0]["test"], "subtracts");
    }
}

#[test]
fn new_tests_need_an_owner_unless_the_policy_lets_them_in() {
    let repo = with_a_hook("");
    let fork = repo.fork("work");
    write(&fork, "lib.sh", GOOD);
    write(&fork, "tests/more.sh", "echo 'ok 1 - more'\n");
    let note = repo.ok_in(&fork, &["check"]);
    assert_eq!(note["notes"][0]["code"], "new-tests", "{note}");
    let claim = propose(&repo, &fork);
    let out = repo.temsel(&["verify", &claim]);
    assert_eq!(out.json["decision"], "REVIEW", "{}", out.raw);
    assert_eq!(ruling(&out.json, "oracle")["code"], "oracle-extended");
    // An owner looks at the new tests, and then it goes in.
    repo.ok(&["approve", &claim, "-m", "the new test is fine"]);
    repo.ok(&["merge", &claim]);

    let repo = with_a_hook("\n[policy]\nallow_new_tests = true\nallow_unwatched = true\n");
    let fork = repo.fork("work");
    write(&fork, "lib.sh", GOOD);
    write(&fork, "tests/more.sh", "echo 'ok 1 - more'\n");
    let claim = propose(&repo, &fork);
    let out = repo.temsel(&["verify", &claim]);
    assert_eq!(out.json["decision"], "ALLOW", "{}", out.raw);
}

#[test]
fn a_file_that_takes_the_place_of_the_test_runner_is_seen() {
    // `sh tests/run.sh` is the exam. A new `sh.py` is nothing; a changed Makefile, or a
    // new top-level thing named like a word of the command, can run in its place.
    let mut files = CALC.to_vec();
    files.push(("lint.sh", "echo 'ok 1 - tidy'\n"));
    let oracle = format!("{CALC_ORACLE}\n[[check]]\nname = \"lint\"\nrun = \"sh lint.sh\"\n");
    let repo = Repo::oracle(&files, &oracle);
    for (path, text, review) in [
        ("Makefile", "test:\n\ttrue\n", true),
        ("lint.sh", "echo 'ok 1 - tidy'\n# the same, said otherwise\n", true),
        ("sh", "#!/bin/sh\necho 'ok 1 - adds'\n", true),
        ("docs/sh.md", "about sh\n", false),
        ("notes.md", "nothing to do with it\n", false),
    ] {
        let fork = repo.fork("work");
        write(&fork, path, text);
        let claim = propose(&repo, &fork);
        let out = repo.temsel(&["verify", &claim]);
        let harness = out.json["rulings"].as_array().unwrap().iter().any(|r| r["code"] == "harness-changed");
        assert_eq!(harness, review, "{path}: {}", out.raw);
        assert_eq!(out.json["decision"], if review { "REVIEW" } else { "ALLOW" }, "{path}: {}", out.raw);
        repo.ok(&["drop", "work"]);
    }
}
