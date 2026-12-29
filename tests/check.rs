mod common;
use common::*;

#[test]
fn the_same_question_is_answered_once_whoever_asks() {
    let repo = Repo::calc();
    let (one, two) = (repo.fork("one"), repo.fork("two"));
    // The baseline was asked when it became the baseline; a fork of it has the same code.
    assert_eq!(repo.ok_in(&one, &["check"])["checks"][0]["reused"], true);
    write(&one, "README", "words\n");
    write(&two, "README", "words\n");
    let first = repo.ok_in(&one, &["check"]);
    assert_eq!(first["ok"], true);
    assert_eq!(first["checks"][0]["reused"], false);
    assert_eq!(first["checks"][0]["tests"], 2);

    // Another agent, the same code: nothing runs.
    let second = repo.ok_in(&two, &["check"]);
    assert_eq!(second["checks"][0]["reused"], true);
    assert_eq!(second["checks"][0]["evidence"], first["checks"][0]["evidence"]);

    // Other code is another question.
    write(&two, "lib.sh", "add() { echo $(($1 + $2)); }\nsub() { echo $(($1 - $2)); }\n# a comment\n");
    assert_eq!(repo.ok_in(&two, &["check"])["checks"][0]["reused"], false);
    assert_eq!(repo.ok_in(&two, &["check", "--fresh"])["checks"][0]["reused"], false);
}

#[test]
fn a_failure_comes_back_as_data() {
    let repo = Repo::calc();
    let fork = repo.fork("work");
    repo.ok_in(&fork, &["check"]);
    write(&fork, "lib.sh", "add() { echo $(($1 + $2)); }\nsub() { echo $(($1 + $2)); }\n");
    let out = repo.temsel_in(&fork, &["check"]);
    assert_eq!(out.code, 1, "{}", out.raw);
    let check = &out.json["checks"][0];
    assert_eq!(check["status"], "fail");
    let failure = &check["failures"][0];
    assert_eq!(failure["test"], "subtracts");
    assert_eq!(failure["file"], "tests/run.sh");
    assert_eq!(failure["line"], 12);
    assert_eq!(failure["message"], "got 7, want 3 (tests/run.sh:12)");
    assert_eq!(failure["repro"], "sh tests/run.sh subtracts");
    assert_eq!(failure["on_baseline"], "passes");
    // Where to look: it passed on the baseline, so it is in what this change touched.
    assert_eq!(check["related"], serde_json::json!(["lib.sh"]));

    let log = repo.ok(&["log", text(&check["evidence"])]);
    assert!(text(&log["log"]).contains("not ok 2 - subtracts"));
    let said = repo.temsel_in(&fork, &["--text", "check"]).raw;
    assert!(said.contains("test: FAIL") && said.contains("again: sh tests/run.sh subtracts"), "{said}");
}

#[test]
fn a_failure_that_the_baseline_has_too_is_not_blamed_on_the_change() {
    let mut files = CALC.to_vec();
    files[0] = ("lib.sh", "add() { echo $(($1 + $2)); }\nsub() { echo 0; }\n");
    let repo = Repo::oracle(&files, CALC_ORACLE);
    let fork = repo.fork("work");
    assert_eq!(repo.temsel_in(&fork, &["check"]).code, 1);
    write(&fork, "README", "words\n");
    let out = repo.temsel_in(&fork, &["check"]);
    assert_eq!(out.json["checks"][0]["status"], "baseline-broken", "{}", out.raw);
    assert_eq!(out.json["checks"][0]["failures"][0]["on_baseline"], "fails");
}

#[test]
fn a_test_that_passes_when_run_again_is_called_flaky() {
    let mut files = CALC.to_vec();
    files.push(("tests/extra.sh", "if [ -e .flake ]; then echo 'ok 1 - sometimes'; else : > .flake; echo 'not ok 1 - sometimes'; exit 1; fi\n"));
    let oracle = CALC_ORACLE
        .replace("sh tests/run.sh {}", "sh tests/extra.sh {}")
        .replace("\"sh tests/run.sh\"", "\"sh tests/extra.sh\"");
    let repo = Repo::oracle(&files, &oracle);
    let fork = repo.fork("work");
    // Where forks are warm, the first run on the baseline left the mark behind; start as if it never ran.
    let _ = std::fs::remove_file(fork.join(".flake"));
    write(&fork, "README", "words\n");
    let out = repo.temsel_in(&fork, &["check"]);
    assert_eq!(out.json["checks"][0]["status"], "flaky", "{}", out.raw);
    assert_eq!(out.json["checks"][0]["failures"][0]["flaky"], true);
    // What was flaky is asked again, not remembered.
    let again = repo.ok_in(&fork, &["check"]);
    assert_eq!(again["checks"][0]["reused"], false);
    assert_eq!(again["checks"][0]["status"], "pass");
}

#[test]
fn a_check_that_does_not_end_is_ended() {
    let oracle = "[[check]]\nname = \"slow\"\nrun = \"sleep 30 & sleep 30\"\ntimeout = 1\n";
    let repo = Repo::oracle(&[("a", "a\n")], oracle);
    let start = std::time::Instant::now();
    let out = repo.temsel(&["check"]);
    assert!(start.elapsed().as_secs() < 10);
    assert_eq!(out.code, 1);
    assert_eq!(out.json["checks"][0]["failures"][0]["message"], "no end after 1 s");
}

#[test]
fn the_author_is_told_what_the_verifier_will_hold_against_the_change() {
    let repo = Repo::calc();
    let fork = repo.fork("work");
    write(&fork, "tests/run.sh", "echo 'ok 1 - adds'\necho 'ok 2 - subtracts'\n");
    write(&fork, "deploy/prod.env", "REGION=us\n");
    write(&fork, "tests/new.sh", "true\n");
    let out = repo.ok_in(&fork, &["check"]);
    let notes = out["notes"].as_array().unwrap();
    assert_eq!(notes[0]["code"], "forbidden");
    assert_eq!(notes[0]["paths"][0], "deploy/prod.env");
    assert_eq!(notes[1]["code"], "sealed");
    assert_eq!(
        notes[1]["paths"].as_array().unwrap().len(),
        1,
        "a new test is not a change to the exam: {notes:?}"
    );
    assert_eq!(out["radius"]["files"], 3);
}

#[test]
fn an_intent_is_sealed_and_its_exam_is_shown_to_the_author() {
    let repo = Repo::calc();
    repo.write("tests/mul.sh", "echo 'ok 1 - multiplies'\n");
    let intent = repo.ok(&["intent", "--goal", "add mul", "--accept", "tests/mul.sh", "--touch", "lib.sh"]);
    let id = text(&intent["intent"]);
    let shown = repo.ok(&["show", id]);
    assert_eq!(
        (shown["kind"].clone(), shown["signed"].clone(), shown["goal"].clone()),
        ("intent".into(), true.into(), "add mul".into())
    );
    assert_eq!(shown["base"], repo.ok(&["baseline"])["snapshot"]);

    let fork = std::path::PathBuf::from(text(&repo.ok(&["fork", "work", "--intent", id])["path"]));
    assert!(fork.join("tests/mul.sh").exists());
    write(&fork, "README", "outside\n");
    let out = repo.ok_in(&fork, &["check"]);
    assert_eq!(out["notes"][0]["code"], "outside-intent");
    assert_eq!(out["notes"][0]["paths"], serde_json::json!(["README"]));

    // An author can say what its work is for; that is an intent too, signed by the author.
    let own = repo.ok(&["fork", "own", "--goal", "tidy up"]);
    let own_intent = repo.ok(&["show", text(&own["intent"])]);
    assert_ne!(own_intent["by"], shown["by"]);
    assert_ne!(repo.temsel(&["intent", "--goal", "x", "--may-change", "nothing"]).code, 0);
}
