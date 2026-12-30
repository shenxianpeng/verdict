mod common;
use common::*;

const ORACLE: &str = r#"
[[check]]
name = "test"
run = "sh check.sh"

[[probe]]
name = "healthy"
run = "sh probe.sh"

[[probe]]
name = "p95"
run = "cat latency"
measure = "stdout"
max = 200

[merge]
branch = "main"
"#;

#[test]
fn what_is_refuted_after_the_merge_moves_the_baseline_back() {
    // The probe looks at the world: here, a file outside the repository that stands for production.
    let repo = Repo::bare(&[("check.sh", "echo 'ok 1 - works'\n"), ("latency", "120\n")]);
    let world = repo.home.parent().unwrap().join("world");
    std::fs::write(&world, "up\n").unwrap();
    repo.write("probe.sh", &format!("grep -q \"$(cat needs 2>/dev/null || echo up)\" {}\n", sh_path(&world)));
    let repo = Repo::oracle_on(repo, ORACLE);
    let first = repo.ok(&["baseline"]);
    let seen = repo.ok(&["observe"]);
    assert_eq!(seen["ok"], true, "{seen}");
    assert_eq!(seen["claims"][1]["detail"], "120 (the most it may be is 200)");

    // A change that every check lets in, and that production does not like.
    let fork = repo.fork("work");
    write(&fork, "needs", "blue-green\n");
    write(&fork, "latency", "260\n");
    let claim = text(&repo.ok_in(&fork, &["propose"])["claim"]).to_string();
    assert_eq!(repo.temsel(&["verify", &claim]).json["decision"], "ALLOW");
    let merged = repo.ok(&["merge", &claim]);
    assert_eq!(repo.git(&["rev-parse", "main"]), text(&merged["commit"]), "the branch follows the baseline");
    assert!(repo.root.join("needs").exists());

    let out = repo.temsel(&["observe"]);
    assert_eq!(out.code, 1, "{}", out.raw);
    let claims = out.json["claims"].as_array().unwrap();
    assert_eq!(
        (claims[0]["property"].clone(), claims[0]["status"].clone()),
        ("drift:healthy".into(), "refuted".into())
    );
    assert_eq!(claims[1]["status"], "refuted");
    // What was found is an object like any other.
    assert_eq!(repo.ok(&["show", text(&claims[0]["claim"])])["property"], "drift:healthy");

    let back = repo.ok(&["observe", "--rollback"]);
    assert_eq!(
        back["rolled_back"]["baseline"], first["snapshot"],
        "the same content is the same snapshot again"
    );
    assert_eq!(repo.ok(&["baseline"])["snapshot"], first["snapshot"]);
    // Nothing is rewritten: the merge is still in the history, and a new commit undoes it.
    assert_eq!(repo.git(&["rev-list", "--count", &format!("{}..main", text(&merged["commit"]))]), "1");
    assert!(!repo.root.join("needs").exists());
    assert_eq!(repo.ok(&["observe"])["ok"], true);
}

#[test]
fn the_oracle_can_be_asked_again_and_a_rollback_needs_somewhere_to_go() {
    let repo = Repo::oracle(
        &[("check.sh", "echo 'ok 1 - works'\n")],
        "[[check]]\nname = \"test\"\nrun = \"sh check.sh\"\n",
    );
    assert_eq!(repo.temsel(&["observe"]).code, 2, "no probes");
    let seen = repo.ok(&["observe", "--oracle"]);
    assert_eq!(seen["claims"][0]["property"], "drift:check:test");
    assert_eq!(repo.temsel(&["rollback"]).code, 2);
    repo.ok(&["id", "new", "nobody"]);
    assert_eq!(repo.temsel(&["observe", "--oracle", "--as", "nobody"]).code, 2);
}
