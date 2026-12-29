mod common;
use common::*;
use serde_json::Value;
use std::path::Path;

/// The oracle only tests small numbers. The falsifier is a stand-in for a
/// model or a fuzzer: a script that writes down what else it would try.
fn oracle(falsifier: &str) -> String {
    format!(
        "[[check]]\nname = \"test\"\nrun = \"sh check.sh\"\n\n[[falsifier]]\nname = \"prober\"\nrun = \"sh {falsifier}\"\n"
    )
}

const FILES: [(&str, &str); 3] = [
    ("lib.sh", "double() { echo $(($1 * 2)); }\n"),
    (
        "check.sh",
        ". ./lib.sh\n[ \"$(double 2)\" = 4 ] && echo 'ok 1 - doubles' || { echo 'not ok 1 - doubles'; exit 1; }\n",
    ),
    (
        "probe.sh",
        r#"cat > "$TEMSEL_OBJECTIONS" <<'END'
{"why": "double 3 is no longer 6", "run": "sh extra.sh", "files": {"extra.sh": ". ./lib.sh\n[ \"$(double 3)\" = 6 ]\n"}}
{"why": "a claim that is false on the baseline too", "run": "false"}
{"why": "a claim that is true of both", "run": "true"}
{"run": "true", "files": {"../outside": "x"}}
not an objection at all
END
"#,
    ),
];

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
fn an_objection_counts_only_as_a_command_that_fails_on_the_change() {
    let repo = Repo::oracle(&FILES, &oracle("probe.sh"));
    // Passes the oracle's one test, and is wrong: 2 + 2 is 4 as well.
    let wrong = repo.fork("wrong");
    write(&wrong, "lib.sh", "double() { echo $(($1 + 2)); }\n");
    let verdict_one = verdict(&repo, &wrong);
    assert_eq!(ruling(&verdict_one, "check:test")["status"], "holds");
    assert_eq!(verdict_one["decision"], "BLOCK", "{verdict_one}");
    let found = ruling(&verdict_one, "falsifier:prober");
    assert_eq!(found["code"], "objection-stands");
    assert_eq!(found["detail"], "1 of 3 objections pass on the baseline and fail on the change");
    assert_eq!(found["failures"][0]["test"], "double 3 is no longer 6");
    assert_eq!(found["failures"][0]["repro"], "sh extra.sh");
    assert!(
        !wrong.join("extra.sh").exists() && !repo.root.join("extra.sh").exists(),
        "its files are gone again"
    );

    // The same objections against a change that is right: none stands, and that is all a falsifier can say.
    let right = repo.fork("right");
    write(&right, "lib.sh", "double() { echo $(($1 + $1)); }\n");
    let verdict_two = verdict(&repo, &right);
    assert_eq!(verdict_two["decision"], "ALLOW", "{verdict_two}");
    assert_eq!(ruling(&verdict_two, "falsifier:prober")["detail"], "3 objections, and none stood");
}

#[test]
fn a_falsifier_that_cannot_run_is_not_a_yes() {
    let repo = Repo::oracle(&FILES, &oracle("missing.sh"));
    let fork = repo.fork("work");
    write(&fork, "lib.sh", "double() { echo $(($1 + $1)); }\n");
    let verdict = verdict(&repo, &fork);
    assert_eq!(verdict["decision"], "REVIEW", "{verdict}");
    assert_eq!(ruling(&verdict, "falsifier:prober")["code"], "did-not-run");
}
