//! Many claims at once: the oracle runs on what they give together.
mod common;
use common::*;
use serde_json::Value;
use std::path::Path;

fn propose(repo: &Repo, fork: &Path) -> String {
    text(&repo.ok_in(fork, &["propose"])["claim"]).to_string()
}

fn line<'a>(answer: &'a Value, claim: &str) -> &'a Value {
    answer["claims"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["claim"] == claim)
        .unwrap_or_else(|| panic!("no line for {claim}: {answer}"))
}

/// A project where every `use*.sh` must run, so that changes in different files can break each other.
fn repo() -> Repo {
    let mut files = CALC.to_vec();
    files.push(("use.sh", ". ./lib.sh\nadd 1 2\n"));
    files[1] = (
        "tests/run.sh",
        ". ./lib.sh\nfor f in use*.sh; do sh \"$f\" >/dev/null 2>&1 && echo \"ok - $f\" || echo \"not ok - $f\"; done\nfor f in use*.sh; do sh \"$f\" >/dev/null 2>&1 || exit 1; done\n",
    );
    Repo::oracle(&files, CALC_ORACLE)
}

#[test]
fn the_good_ones_go_in_together_and_the_bad_one_is_found() {
    let repo = repo();
    let mut claims = Vec::new();
    for i in 0..5 {
        let fork = repo.fork(&format!("good{i}"));
        write(&fork, &format!("use_{i}.sh"), &format!(". ./lib.sh\nadd {i} 1\n"));
        claims.push(propose(&repo, &fork));
    }
    // One that breaks the exam, one that rewrites it, one that touches what nobody may.
    let bad = repo.fork("bad");
    write(&bad, "use_bad.sh", ". ./lib.sh\nno_such_function\n");
    let bad = propose(&repo, &bad);
    let cheat = repo.fork("cheat");
    write(&cheat, "tests/run.sh", "echo 'ok - use.sh'\n");
    let cheat = propose(&repo, &cheat);
    let forbidden = repo.fork("forbidden");
    write(&forbidden, "deploy/now.sh", "echo now\n");
    let forbidden = propose(&repo, &forbidden);

    let mut all: Vec<&str> = claims.iter().map(String::as_str).collect();
    all.insert(2, &bad);
    all.insert(4, &cheat);
    all.push(&forbidden);
    let mut args = vec!["verify"];
    args.extend(&all);
    let out = repo.temsel(&args);
    assert_eq!(out.code, 1, "{}", out.raw);
    let answer = out.json;
    assert_eq!(answer["together"].as_array().unwrap().len(), 5, "{answer}");
    for claim in &claims {
        assert_eq!(line(&answer, claim)["decision"], "ALLOW", "{answer}");
    }
    assert_eq!(line(&answer, &bad)["decision"], "BLOCK", "{answer}");
    assert!(text(&line(&answer, &bad)["why"]).contains("check:test"), "{answer}");
    assert_eq!(line(&answer, &forbidden)["decision"], "BLOCK", "{answer}");
    // Rewriting the exam is for a person to look at, alone.
    assert_eq!(line(&answer, &cheat)["decision"], Value::Null, "{answer}");
    assert!(text(&line(&answer, &cheat)["why"]).contains("oracle-changed"), "{answer}");
    // Eight claims, and far fewer runs of the oracle than eight.
    assert!(answer["runs"].as_u64().unwrap() <= 5, "{answer}");

    // The verdict of each says with whom it holds, and holds for no one of them alone.
    let verdict = repo.ok(&["show", text(&line(&answer, &claims[0])["verdict"])]);
    assert_eq!(verdict["together"].as_array().unwrap().len(), 5, "{verdict}");
    let alone = repo.temsel(&["merge", &claims[0]]);
    assert_eq!(alone.code, 2, "{}", alone.raw);
    assert!(alone.raw.contains("with them or not at all"), "{}", alone.raw);
    let some = repo.temsel(&["merge", &claims[0], &claims[1]]);
    assert_eq!(some.code, 2, "{}", some.raw);
    let with_bad = repo.temsel(&["merge", &claims[0], &claims[1], &claims[2], &claims[3], &claims[4], &bad]);
    assert_eq!(with_bad.code, 2, "{}", with_bad.raw);

    let mut args = vec!["merge"];
    args.extend(claims.iter().map(String::as_str));
    let merged = repo.ok(&args);
    let commit = text(&merged["commit"]);
    assert_eq!(repo.ok(&["baseline"])["commit"], merged["commit"]);
    // One commit for each, each naming its author and its verdict.
    let log = repo.git(&["log", "--format=%B", &format!("{}..{commit}", "HEAD")]);
    assert_eq!(log.matches("Temsel-Claim: ").count(), 5, "{log}");
    assert_eq!(log.matches("Temsel-Together: 5 claims").count(), 5, "{log}");
    for i in 0..5 {
        repo.git(&["cat-file", "-e", &format!("{commit}:use_{i}.sh")]);
    }
    // The next fork has them all, and the one that was blocked can try again on top of them.
    let next = repo.fork("next");
    assert!(next.join("use_4.sh").exists());
    assert!(!next.join("use_bad.sh").exists());
}

#[test]
fn each_fine_and_wrong_together_lets_the_first_in() {
    let repo = repo();
    let (rename, user) = (repo.fork("rename"), repo.fork("user"));
    write(&rename, "lib.sh", "plus() { echo $(($1 + $2)); }\nsub() { echo $(($1 - $2)); }\n");
    write(&rename, "use.sh", ". ./lib.sh\nplus 1 2\n");
    write(&user, "use2.sh", ". ./lib.sh\nadd 3 4\n");
    let (first, second) = (propose(&repo, &rename), propose(&repo, &user));
    let out = repo.temsel(&["verify", &first, &second]);
    assert_eq!(out.code, 1, "{}", out.raw);
    assert_eq!(line(&out.json, &first)["decision"], "ALLOW", "{}", out.raw);
    assert_eq!(line(&out.json, &second)["decision"], "BLOCK", "{}", out.raw);
    // The verdict on the second says on top of what it fails.
    let verdict = repo.ok(&["show", text(&line(&out.json, &second)["verdict"])]);
    assert_eq!(verdict["together"], serde_json::json!([first, second]), "{verdict}");
    assert_eq!(
        verdict["rulings"].as_array().unwrap().iter().find(|r| r["property"] == "check:test").unwrap()["failures"]
            [0]["test"],
        "use2.sh"
    );
    // One alone is a plain verdict, and merges as one.
    repo.ok(&["merge", &first]);
}

#[test]
fn an_author_among_them_cannot_rule() {
    let repo = repo();
    let other = text(&repo.ok(&["id", "new", "other"])["key"]).to_string();
    let _ = other;
    let (one, two) = (repo.fork("one"), repo.fork("two"));
    write(&one, "use_1.sh", ". ./lib.sh\nadd 1 1\n");
    write(&two, "use_2.sh", ". ./lib.sh\nadd 2 2\n");
    let (first, second) = (propose(&repo, &one), propose(&repo, &two));
    let author = text(&repo.ok(&["show", &first])["by"]).to_string();
    let name = repo
        .ok(&["id", "list"])
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["key"] == author.as_str())
        .map(|k| text(&k["name"]).to_string())
        .unwrap();
    let out = repo.temsel(&["verify", &first, &second, "--as", &name]);
    assert_eq!(out.code, 2, "{}", out.raw);
    assert!(out.raw.contains("cannot rule") || out.raw.contains("not a verifier"), "{}", out.raw);
}
