mod common;
use common::*;

#[test]
fn init_writes_an_oracle_that_names_the_owner() {
    let repo = Repo::bare(&[("Cargo.toml", "[package]\nname = \"x\"\n")]);
    let out = repo.ok(&["init"]);
    let config = std::fs::read_to_string(repo.root.join("temsel.toml")).unwrap();
    assert!(config.contains("cargo test"), "{config}");
    assert!(config.contains(text(&out["owner"])));
    // Nothing counts until it is committed and made the baseline.
    assert_ne!(repo.temsel(&["fork"]).code, 0);
}

#[test]
fn only_an_owner_moves_the_baseline() {
    let repo = Repo::new(&[("a.txt", "one\n")]);
    repo.write("a.txt", "two\n");
    let commit = repo.commit("two");
    repo.ok(&["id", "new", "mallory"]);
    let out = repo.temsel(&["baseline", "HEAD", "--as", "mallory"]);
    assert_eq!(out.code, 2, "{}", out.raw);
    let moved = repo.ok(&["baseline", "HEAD"]);
    assert_eq!(text(&moved["commit"]), commit);
    assert_eq!(repo.ok(&["baseline"])["snapshot"], moved["snapshot"]);
}

#[test]
fn a_fork_has_the_baselines_files_and_changes_nothing_else() {
    let repo = Repo::new(&[("src/a.txt", "one\n"), ("run.sh", "#!/bin/sh\necho hi\n")]);
    let fork = repo.fork("work");
    assert_eq!(std::fs::read_to_string(fork.join("src/a.txt")).unwrap(), "one\n");
    // git works there, and sees a clean tree.
    assert_eq!(git(&fork, &["status", "--porcelain"]), "");

    write(&fork, "src/a.txt", "changed\n");
    write(&fork, "new.txt", "new\n");
    assert_eq!(std::fs::read_to_string(repo.root.join("src/a.txt")).unwrap(), "one\n");
    let other = repo.fork("other");
    assert_eq!(std::fs::read_to_string(other.join("src/a.txt")).unwrap(), "one\n");
    assert!(!other.join("new.txt").exists());

    assert_eq!(repo.ok(&["forks"]).as_array().unwrap().len(), 2);
    repo.ok(&["drop", "work"]);
    assert!(!fork.exists());
    assert_eq!(repo.ok(&["forks"]).as_array().unwrap().len(), 1);
    assert_ne!(repo.temsel(&["fork", "other"]).code, 0, "a name is used once");
}

#[test]
fn a_snapshot_is_named_by_its_content() {
    let repo = Repo::new(&[("a.txt", "one\n")]);
    let (one, two) = (repo.fork("one"), repo.fork("two"));
    let base = repo.ok(&["baseline"]);
    assert_eq!(repo.ok_in(&one, &["snapshot"])["snapshot"], base["snapshot"]);

    write(&one, "a.txt", "changed\n");
    write(&two, "a.txt", "changed\n");
    let first = repo.ok_in(&one, &["snapshot"]);
    assert_ne!(first["snapshot"], base["snapshot"]);
    assert_eq!(
        first["snapshot"],
        repo.ok_in(&two, &["snapshot"])["snapshot"],
        "two agents with the same code have the same snapshot"
    );
    let shown = repo.ok(&["show", &text(&first["snapshot"])[..10]]);
    assert_eq!(shown["kind"], "snapshot");
    assert_eq!(shown["tree"], first["tree"]);
}

#[test]
fn what_a_build_left_behind_comes_along_but_is_not_part_of_the_snapshot() {
    let repo = Repo::new(&[("a.txt", "one\n"), (".gitignore", "/out\n")]);
    let fork = repo.fork("work");
    write(&fork, "out/built", "expensive\n");
    assert_eq!(repo.ok_in(&fork, &["snapshot"])["snapshot"], repo.ok(&["baseline"])["snapshot"]);
}

#[test]
fn every_way_to_fork_gives_the_same_files() {
    let repo = Repo::new(&[("src/a.txt", "one\n"), ("bin/run", "#!/bin/sh\n")]);
    for way in ["copy", "overlay"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_temsel"))
            .current_dir(&repo.root)
            .args(["fork", way])
            .env("TEMSEL_HOME", &repo.home)
            .env("TEMSEL_FORK", way)
            .output()
            .unwrap();
        if way == "overlay" && !out.status.success() {
            continue; // not root, or not Linux
        }
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let fork: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let path = std::path::PathBuf::from(text(&fork["path"]));
        assert_eq!(std::fs::read_to_string(path.join("src/a.txt")).unwrap(), "one\n");
        assert_eq!(git(&path, &["status", "--porcelain"]), "", "{way}");
        write(&path, "src/a.txt", "changed\n");
        assert_eq!(git(&path, &["status", "--porcelain"]), "M src/a.txt", "{way}");
        repo.ok(&["drop", way]);
        assert!(!path.join("src").exists());
    }
}

#[test]
fn a_commit_whose_own_oracle_fails_is_not_a_baseline() {
    let repo = Repo::bare(&[("check.sh", "echo 'not ok 1 - works'\nexit 1\n")]);
    let owner = text(&repo.ok(&["id", "new", "owner"])["key"]).to_string();
    repo.write("temsel.toml", &format!("[[check]]\nname = \"test\"\nrun = \"sh check.sh\"\n[trust]\nowners = [\"{owner}\"]\nverifiers = [\"{owner}\"]\n"));
    repo.ok(&["init"]);
    repo.commit("the oracle");
    let out = repo.temsel(&["baseline", "HEAD"]);
    assert_eq!(out.code, 1, "{}", out.raw);
    assert_eq!(out.json["failures"][0]["failure"]["test"], "works");
    assert_ne!(repo.temsel(&["baseline"]).code, 0, "there is still none");

    repo.write("check.sh", "echo 'ok 1 - works'\n");
    repo.commit("repaired");
    assert_eq!(repo.ok(&["baseline", "HEAD"])["good"], true);
}

#[test]
fn what_was_built_with_its_path_inside_still_works_in_a_fork() {
    // As a compiler does that writes where its sources are into what it builds.
    let check = "mkdir -p out\n[ -e out/where ] || pwd > out/where\n[ \"$(cat out/where)\" = \"$(pwd)\" ] && echo 'ok 1 - found' || { echo 'not ok 1 - found'; exit 1; }\n";
    let repo = Repo::oracle(
        &[("check.sh", check), (".gitignore", "/out\n")],
        "[[check]]\nname = \"test\"\nrun = \"sh check.sh\"\n",
    );
    assert_eq!(repo.ok(&["baseline", "HEAD"])["good"], true);
    let fork = repo.fork("work");
    write(&fork, "README", "words\n");
    // Either the fork's commands run where the baseline's did, or the fork starts without what was built.
    let out = repo.temsel_in(&fork, &["check"]);
    assert_eq!(out.json["ok"], true, "{}", out.raw);
    let claim = text(&repo.ok_in(&fork, &["propose"])["claim"]).to_string();
    assert_eq!(repo.temsel(&["verify", &claim]).json["decision"], "ALLOW");
    repo.ok(&["merge", &claim]);
    let next = repo.fork("next");
    write(&next, "README", "more words\n");
    assert_eq!(repo.temsel_in(&next, &["check"]).json["ok"], true);
}
