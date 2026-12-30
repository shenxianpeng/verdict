//! A change that must work on Linux, macOS and Windows is shown to work on
//! each, by someone who ran the oracle there. These tests have one machine:
//! `TEMSEL_TEST_OS` makes it stand for the others, in a repository of its own
//! that shares nothing with the verifier's but the two files that are carried.

mod common;
use common::*;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The system these tests really run on, and the two others.
fn here() -> &'static str {
    std::env::consts::OS
}

fn others() -> Vec<&'static str> {
    ["linux", "macos", "windows"].into_iter().filter(|os| *os != here()).collect()
}

struct World {
    repo: Repo,
    /// A directory outside the repository, where the witnesses work.
    away: PathBuf,
}

/// The calculator, to be shown on all three systems, with a witness key for each of the other two.
/// `policy` is the `[policy]` table; `more` is put before it.
fn world(policy: &str, more: &str) -> World {
    let repo = Repo::bare(&CALC);
    let mut witnesses = String::new();
    for os in others() {
        let key = repo.ok(&["id", "new", &format!("w-{os}")])["key"].as_str().unwrap().to_string();
        witnesses.push_str(&format!("{os} = [\"{key}\"]\n"));
    }
    let oracle = format!(
        "{CALC_ORACLE}\n{more}\n[platforms]\nrequired = [\"linux\", \"macos\", \"windows\"]\n\n[policy]\n{policy}\n\n[trust.witnesses]\n{witnesses}"
    );
    let repo = Repo::oracle_on(repo, &oracle);
    let away = repo.home.parent().unwrap().join("away");
    World { repo, away }
}

impl World {
    /// A fork with this `lib.sh`, proposed. The claim.
    fn propose(&self, name: &str, lib: &str) -> String {
        let fork = self.repo.fork(name);
        write(&fork, "lib.sh", lib);
        text(&self.repo.ok_in(&fork, &["propose", "-m", name])["claim"]).to_string()
    }

    fn pack(&self, claims: &[&str]) -> PathBuf {
        let file = self.away.join("asked.questions");
        std::fs::create_dir_all(&self.away).unwrap();
        let mut args = vec!["pack"];
        args.extend(claims);
        args.extend(["-o", file.to_str().unwrap()]);
        self.repo.ok(&args);
        file
    }

    /// The machine of another system: an empty repository that gets the questions and nothing else.
    fn machine(&self, os: &str) -> PathBuf {
        let dir = self.away.join(os);
        if !dir.exists() {
            std::fs::create_dir_all(&dir).unwrap();
            git(&dir, &["init", "-q"]);
            git(&dir, &["config", "core.autocrlf", "false"]);
        }
        dir
    }

    fn witness_as(&self, os: &str, key: &str, questions: &Path, more: &[(&str, &str)]) -> Out {
        let answers = self.away.join(format!("{os}.answers"));
        let mut env = vec![("TEMSEL_TEST_OS", os)];
        env.extend(more);
        self.repo.temsel_with(
            &self.machine(os),
            &env,
            &["witness", questions.to_str().unwrap(), "--as", key, "-o", answers.to_str().unwrap()],
        )
    }

    /// The witness of a system answers; the file with its answers.
    fn witness(&self, os: &str, questions: &Path) -> PathBuf {
        let out = self.witness_as(os, &format!("w-{os}"), questions, &[]);
        assert_eq!(out.code, 0, "{}", out.raw);
        assert_eq!(out.json["os"], os, "{}", out.raw);
        self.away.join(format!("{os}.answers"))
    }
}

fn rulings<'a>(verdict: &'a Value, property: &str, os: &str) -> Vec<&'a Value> {
    verdict["rulings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["property"] == property && r["platform"].as_str().unwrap_or("") == os)
        .collect()
}

fn line<'a>(verdict: &'a Value, os: &str) -> &'a Value {
    verdict["platforms"]
        .as_array()
        .unwrap()
        .iter()
        .find(|line| line["os"] == os)
        .unwrap_or_else(|| panic!("no line for {os}: {verdict}"))
}

const GOOD: &str =
    "add() { echo $(($1 + $2)); }\nsub() { echo $(($1 - $2)); }\nmul() { echo $(($1 * $2)); }\n";

#[test]
fn a_system_that_nobody_ran_the_oracle_on_is_never_allow() {
    let world = world("allow_unwatched = true", "");
    let claim = world.propose("work", GOOD);
    let out = world.repo.temsel(&["verify", &claim]);
    assert_eq!(out.code, 4, "{}", out.raw);
    let verdict = out.json;
    assert_eq!(verdict["decision"], "REVIEW", "{verdict}");
    // Here it was run, and holds; the verdict says where each ruling is from.
    assert_eq!(rulings(&verdict, "check:test", here())[0]["status"], "holds", "{verdict}");
    let mine = line(&verdict, here());
    assert_eq!(
        (&mine["ran"], &mine["status"], &mine["required"]),
        (&true.into(), &"holds".into(), &true.into())
    );
    for os in others() {
        let missing = rulings(&verdict, "platform", os);
        assert_eq!(missing.len(), 1, "{verdict}");
        assert_eq!((&missing[0]["status"], &missing[0]["code"]), (&"unknown".into(), &"not-run".into()));
        let theirs = line(&verdict, os);
        assert_eq!((&theirs["ran"], &theirs["status"]), (&false.into(), &"unknown".into()), "{verdict}");
    }
    assert!(text(&verdict["next"][0]).contains("temsel pack"), "{verdict}");
    // And nothing goes in on it.
    assert_ne!(world.repo.temsel(&["merge", &claim]).code, 0);

    let said = world.repo.temsel(&["--text", "verify", &claim]).raw;
    for os in others() {
        assert!(said.contains(&format!("{os:<8} not run")), "{said}");
        assert!(said.contains(&format!("unknown platform on {os} [not-run]")), "{said}");
    }
}

#[test]
fn what_witnesses_on_the_other_systems_answer_lets_it_in() {
    let world = world("allow_unwatched = true", "");
    let claim = world.propose("work", GOOD);
    let questions = world.pack(&[&claim]);
    let mut args = vec!["verify".to_string(), claim.clone()];
    for os in others() {
        let answers = world.witness(os, &questions);
        args.extend(["--with".to_string(), answers.to_str().unwrap().to_string()]);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let verdict = world.repo.ok(&args);
    assert_eq!(verdict["decision"], "ALLOW", "{verdict}");
    let keys = world.repo.ok(&["id", "list"]);
    for os in others() {
        let ruling = rulings(&verdict, "check:test", os);
        assert_eq!(ruling.len(), 1, "{verdict}");
        assert_eq!(ruling[0]["status"], "holds");
        assert_eq!(ruling[0]["detail"], "2 tests");
        // The evidence is the witness's own, for the change and for the baseline, and says where it is from.
        let theirs = line(&verdict, os);
        let key = keys.as_array().unwrap().iter().find(|k| k["name"] == format!("w-{os}")).unwrap();
        assert_eq!(theirs["by"], serde_json::json!([key["key"]]), "{verdict}");
        assert_eq!(
            (&theirs["ran"], &theirs["status"], &theirs["required"]),
            (&true.into(), &"holds".into(), &true.into())
        );
        let evidence = world.repo.ok(&["show", text(&ruling[0]["evidence"][0])]);
        assert_eq!((&evidence["os"], &evidence["by"]), (&os.into(), &key["key"]), "{evidence}");
        // What the run printed came along.
        assert!(
            text(&world.repo.ok(&["log", text(&ruling[0]["evidence"][0])])["log"]).contains("ok 1 - adds")
        );
    }
    world.repo.ok(&["merge", &claim]);
    // The answers are kept: asked again without the files, the verdict would be the same.
    let again = world.propose("more", &format!("{GOOD}neg() {{ echo $((0 - $1)); }}\n"));
    assert_eq!(world.repo.temsel(&["verify", &again]).json["decision"], "REVIEW");
}

/// Works everywhere but on Windows.
const NOT_ON_WINDOWS: &str = "add() { if [ \"$TEMSEL_TEST_OS\" = windows ]; then echo 0; else echo $(($1 + $2)); fi; }\nsub() { echo $(($1 - $2)); }\n";

#[test]
fn what_fails_on_one_system_blocks_and_says_where() {
    if here() == "windows" {
        // The system that fails must be another than the verifier's own for this test.
        return;
    }
    let world = world("allow_unwatched = true", "[env]\npass = [\"TEMSEL_TEST_OS\"]\n");
    let claim = world.propose("work", NOT_ON_WINDOWS);
    let questions = world.pack(&[&claim]);
    let mut args = vec!["verify".to_string(), claim.clone()];
    for os in others() {
        let answers = world.witness(os, &questions);
        args.extend(["--with".to_string(), answers.to_str().unwrap().to_string()]);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = world.repo.temsel(&args);
    assert_eq!(out.code, 1, "{}", out.raw);
    let verdict = out.json;
    assert_eq!(verdict["decision"], "BLOCK", "{verdict}");
    assert_eq!(rulings(&verdict, "check:test", here())[0]["status"], "holds");
    let failed = rulings(&verdict, "check:test", "windows");
    assert_eq!((&failed[0]["status"], &failed[0]["code"]), (&"refuted".into(), &"fails".into()), "{verdict}");
    assert_eq!(failed[0]["failures"][0]["test"], "adds");
    assert_eq!(line(&verdict, "windows")["status"], "refuted");
    assert_eq!(line(&verdict, here())["status"], "holds");
    // The author is told which system to look at, and how to see it again.
    let next = text(&verdict["next"][0]);
    assert!(
        next.contains("repair adds") && next.contains("on windows") && next.contains("sh tests/run.sh adds"),
        "{next}"
    );
}

#[test]
fn a_witness_speaks_for_its_own_system_and_for_no_other() {
    let world = world("allow_unwatched = true", "");
    let claim = world.propose("work", GOOD);
    let questions = world.pack(&[&claim]);
    let (first, second) = (others()[0], others()[1]);
    // The witness of one system has no word on another, and a key that the baseline does not name has none at all.
    let out = world.witness_as(second, &format!("w-{first}"), &questions, &[]);
    assert_ne!(out.code, 0, "{}", out.raw);
    assert!(out.raw.contains("neither a verifier nor a witness"), "{}", out.raw);
    world.repo.ok(&["id", "new", "stranger"]);
    assert_ne!(world.witness_as(first, "stranger", &questions, &[]).code, 0);
    // A witness rules on nothing.
    let out = world.repo.temsel(&["verify", &claim, "--as", &format!("w-{first}")]);
    assert!(out.raw.contains("not a verifier"), "{}", out.raw);

    // One system answered: the other is still unknown.
    let answers = world.witness(first, &questions);
    let verdict = world.repo.temsel(&["verify", &claim, "--with", answers.to_str().unwrap()]).json;
    assert_eq!(verdict["decision"], "REVIEW", "{verdict}");
    assert_eq!(line(&verdict, first)["status"], "holds");
    assert_eq!(rulings(&verdict, "platform", second)[0]["code"], "not-run");

    // Answers that were changed on the way are not taken.
    let bytes = std::fs::read_to_string(&answers).unwrap();
    let forged = world.away.join("forged.answers");
    std::fs::write(&forged, bytes.replace("\"passed\":true", "\"passed\":false")).unwrap();
    let out = world.repo.temsel(&["verify", &claim, "--with", forged.to_str().unwrap()]);
    assert_eq!(out.code, 2, "{}", out.raw);
    assert!(out.raw.contains("signature is wrong"), "{}", out.raw);
}

#[test]
fn a_run_that_nobody_watched_is_weaker_and_the_policy_says_whether_it_counts() {
    let (first, second) = (others()[0], others()[1]);
    // What is run here is let in either way: this is about the other two, and only the first is let in unwatched.
    for (allowed, decision) in
        [(format!("\"{first}\""), "REVIEW"), (format!("\"{first}\", \"{second}\""), "ALLOW")]
    {
        let world = world(&format!("allow_unwatched = [\"{}\", {allowed}]", here()), "");
        let claim = world.propose("work", GOOD);
        let questions = world.pack(&[&claim]);
        let mut args = vec!["verify".to_string(), claim.clone()];
        for os in others() {
            // As on a machine that cannot watch what it runs.
            let out = world.witness_as(os, &format!("w-{os}"), &questions, &[("TEMSEL_UNWATCHED", "1")]);
            assert_eq!(out.code, 0, "{}", out.raw);
            assert_eq!(out.json["watched"], false);
            assert!(out.raw.contains("\"watched\":false"), "{}", out.raw);
            args.extend([
                "--with".to_string(),
                world.away.join(format!("{os}.answers")).to_str().unwrap().to_string(),
            ]);
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let verdict = world.repo.temsel(&args).json;
        assert_eq!(verdict["decision"], decision, "{verdict}");
        // Let in or not, the verdict never shows it as equal to a watched run.
        for os in others() {
            assert_eq!(line(&verdict, os)["watched"], false, "{verdict}");
            assert_eq!(rulings(&verdict, "egress", os)[0]["code"], "not-watched", "{verdict}");
        }
        assert_eq!(rulings(&verdict, "egress", first)[0]["status"], "holds");
        let status = if decision == "ALLOW" { "holds" } else { "unknown" };
        assert_eq!(rulings(&verdict, "egress", second)[0]["status"], status, "{verdict}");
        assert_eq!(rulings(&verdict, "check:test", second)[0]["status"], "holds");
    }
}

#[test]
fn an_intent_can_ask_for_a_system_that_the_baseline_does_not() {
    let repo = Repo::calc();
    let other = others()[0];
    assert_ne!(repo.temsel(&["intent", "--goal", "x", "--platform", "macOS"]).code, 0);
    let intent = repo.ok(&["intent", "--goal", "multiply", "--platform", other]);
    assert_eq!(intent["platforms"], serde_json::json!([other]));
    let fork = PathBuf::from(text(&repo.ok(&["fork", "work", "--intent", text(&intent["intent"])])["path"]));
    write(&fork, "lib.sh", GOOD);
    let claim = text(&repo.ok_in(&fork, &["propose"])["claim"]).to_string();
    let verdict = repo.temsel(&["verify", &claim]).json;
    assert_eq!(verdict["decision"], "REVIEW", "{verdict}");
    assert_eq!(rulings(&verdict, "platform", other)[0]["code"], "not-run");

    // Without such an intent nothing changed: one system, and no word about others.
    let fork = repo.fork("plain");
    write(&fork, "lib.sh", GOOD);
    let claim = text(&repo.ok_in(&fork, &["propose"])["claim"]).to_string();
    let verdict = repo.ok(&["verify", &claim]);
    assert_eq!(verdict["decision"], "ALLOW", "{verdict}");
    assert_eq!(verdict["platforms"].as_array().unwrap().len(), 1);
    assert_eq!(
        (&line(&verdict, here())["required"], &line(&verdict, here())["status"]),
        (&false.into(), &"holds".into())
    );
}

#[test]
fn claims_judged_as_one_are_asked_about_as_one() {
    let world = world("allow_unwatched = true", "");
    let a = world.propose("a", GOOD);
    let b = world.propose("b", &format!("neg() {{ echo $((0 - $1)); }}\n{}", CALC[0].1));
    // First here: that says which of them hold together, and so which tree to ask the others about.
    let out = world.repo.temsel(&["verify", &a, &b]);
    assert_eq!(out.code, 4, "{}", out.raw);
    let questions = world.pack(&[&a, &b]);
    let mut args = vec!["verify".to_string(), a.clone(), b.clone()];
    for os in others() {
        let answers = world.witness(os, &questions);
        args.extend(["--with".to_string(), answers.to_str().unwrap().to_string()]);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = world.repo.ok(&args);
    assert_eq!(out["claims"][0]["decision"], "ALLOW", "{out}");
    assert_eq!(out["claims"][1]["decision"], "ALLOW", "{out}");
    let verdict = world.repo.ok(&["show", text(&out["claims"][0]["verdict"])]);
    assert_eq!(verdict["platforms"].as_array().unwrap().len(), 3, "{verdict}");
    world.repo.ok(&["merge", &a, &b]);
}

#[test]
fn the_author_is_not_asked_what_only_another_system_can_answer() {
    let other = others()[0];
    let oracle =
        format!("{CALC_ORACLE}\n[[check]]\nname = \"there\"\nrun = \"exit 1\"\non = [\"{other}\"]\n");
    let repo = Repo::oracle(&CALC, &oracle);
    let fork = repo.fork("a");
    write(&fork, "lib.sh", GOOD);
    let out = repo.temsel_in(&fork, &["check"]);
    assert_eq!(out.code, 0, "{}", out.raw);
    assert_eq!(out.json["elsewhere"], serde_json::json!(["there"]));
    assert_eq!(out.json["checks"].as_array().unwrap().len(), 1);
    // Where it is for, it is asked, and says what it says.
    let out = repo.temsel_with(&fork, &[("TEMSEL_TEST_OS", other)], &["check"]);
    assert_eq!(out.code, 1, "{}", out.raw);
    assert_eq!(out.json["checks"].as_array().unwrap().len(), 2);
}
