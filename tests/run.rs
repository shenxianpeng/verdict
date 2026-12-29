//! What docs/plan-step-1.md says must hold, seen from the command line.

#![cfg(all(any(target_arch = "x86_64", target_arch = "aarch64"), target_os = "linux"))]

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

struct Project {
    _dir: TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl Project {
    /// A repository with one commit on `main`, and a home of its own.
    fn new(config: &str, files: &[(&str, &str)]) -> Self {
        let dir = tempfile::Builder::new().prefix("temsel-test-").tempdir_in("/var/tmp").unwrap();
        let project = Project { root: dir.path().join("repo"), home: dir.path().join("home"), _dir: dir };
        fs::create_dir_all(&project.root).unwrap();
        fs::create_dir_all(&project.home).unwrap();
        project.write("temsel.toml", config);
        for (path, text) in files {
            project.write(path, text);
        }
        project.git(&["init", "-q", "-b", "main"]);
        project.commit();
        project
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn git(&self, arguments: &[&str]) {
        let done = self.command("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com"]).args(arguments).status().unwrap();
        assert!(done.success());
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "x"]);
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command.current_dir(&self.root).env("HOME", &self.home);
        command
    }

    fn temsel(&self, arguments: &[&str]) -> Output {
        self.command(env!("CARGO_BIN_EXE_temsel")).args(arguments).output().unwrap()
    }

    /// The answer about the only check, or about the first one.
    fn run(&self) -> Value {
        let out = self.temsel(&["run", "--json"]);
        let text = String::from_utf8_lossy(&out.stdout);
        let answers: Value = serde_json::from_str(&text).unwrap_or_else(|_| panic!("{text}{}", String::from_utf8_lossy(&out.stderr)));
        answers[0].clone()
    }

    #[track_caller]
    fn expect(&self, verdict: &str, reused: bool) -> Value {
        let answer = self.run();
        let log = answer["log"].as_str().map(|id| self.temsel(&["log", id]).stdout).unwrap_or_default();
        assert_eq!(
            (answer["verdict"].as_str().unwrap(), answer["reused"].as_bool().unwrap()),
            (verdict, reused),
            "{answer}\n{}",
            String::from_utf8_lossy(&log)
        );
        answer
    }
}

fn check(run: &str) -> String {
    format!("[check.a]\nrun = '''{run}'''\n")
}

#[test]
fn runs_again_only_for_what_it_read() {
    let p = Project::new(&check("cat used"), &[("used", "1"), ("other", "1")]);
    p.expect("pass", false);
    p.expect("pass", true);
    p.write("other", "2");
    p.expect("pass", true);
    p.write("used", "2");
    p.expect("pass", false);
    p.write("used", "1");
    p.expect("pass", true);
}

#[test]
fn a_file_that_was_not_there_is_an_input() {
    let p = Project::new(&check("test ! -e missing/file"), &[]);
    p.expect("pass", false);
    p.write("missing/other", "");
    p.expect("pass", true);
    p.write("missing/file", "");
    p.expect("yours", false);
}

#[test]
fn the_names_in_a_directory_are_an_input() {
    let p = Project::new(&check("test $(ls dir | wc -l) = 1"), &[("dir/a", "1")]);
    p.expect("pass", false);
    p.write("dir/a", "2");
    p.expect("pass", true);
    p.write("dir/b", "");
    p.expect("yours", false);
}

#[test]
fn a_file_is_an_input_under_any_name() {
    for run in [
        "ln -s src made; grep -q good made/f; test ! -e made/new",
        "ln -s $PWD/src/f made; grep -q good made; test ! -e src/new",
        "ln src/f made; grep -q good made; test ! -e src/new",
        "mv src made; grep -q good made/f; test ! -e made/new",
        "cp -r src made; grep -q good made/f; test ! -e made/new",
        "cd src; grep -q good ./../src/f; test ! -e new",
        "cd src; grep -q good /proc/self/cwd/f; test ! -e new",
        "exec 5<src; grep -q good /work/src/f; test ! -e /work/src/new",
        "grep -q good link/f; test ! -e link/new",
    ] {
        let p = Project::new(&check(&format!("set -e; {run}")), &[("src/f", "good"), ("other/f", "good")]);
        std::os::unix::fs::symlink("src", p.root.join("link")).unwrap();
        p.commit();
        p.expect("pass", false);
        p.write("other/f", "bad");
        assert_eq!(p.run()["reused"], true, "{run}");
        p.write("src/f", "bad");
        assert_eq!(p.run()["verdict"], "yours", "{run}");
        p.write("src/f", "good");
        p.write("src/new", "");
        assert_eq!(p.run()["verdict"], "yours", "{run}");
    }
}

#[test]
fn a_size_is_an_input_unless_the_check_says_otherwise() {
    let p = Project::new(&check("test $(stat -c %s f) -lt 9"), &[("f", "1")]);
    p.expect("pass", false);
    p.write("f", "much more than that");
    p.expect("yours", false);

    let p = Project::new(&(check("test -e f; test ! -x f; cat g") + "trust_stat = true\n"), &[("f", "1"), ("g", "")]);
    p.expect("pass", false);
    p.write("f", "2");
    p.expect("pass", true);
    fs::set_permissions(p.root.join("f"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    assert_eq!(p.run()["reused"], false);
    p.write("g", "2");
    p.expect("pass", false);
}

#[test]
fn where_a_link_leads_is_an_input() {
    let p = Project::new(&check("ln -s link made; grep -q good made/f"), &[("one/f", "good"), ("two/f", "bad")]);
    std::os::unix::fs::symlink("one", p.root.join("link")).unwrap();
    p.commit();
    p.expect("pass", false);
    fs::remove_file(p.root.join("link")).unwrap();
    std::os::unix::fs::symlink("two", p.root.join("link")).unwrap();
    p.expect("yours", false);
}

#[test]
fn a_program_is_an_input() {
    let script = |text: &str| format!("#!/bin/sh\n{text}\n");
    let p = Project::new(&check("./tool"), &[("tool", &script("true"))]);
    p.git(&["update-index", "--chmod=+x", "tool"]);
    let executable = |path: &Path| {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    executable(&p.root.join("tool"));
    p.expect("pass", false);
    p.write("tool", &script("false"));
    p.expect("yours", false);

    // One outside the repository, shown because the check names it.
    let p = Project::new("[check.a]\nrun = '$HOME/tools/t'\nhome = ['tools']\n", &[]);
    fs::create_dir(p.home.join("tools")).unwrap();
    let tool = p.home.join("tools/t");
    fs::write(&tool, script("true")).unwrap();
    executable(&tool);
    p.expect("pass", false);
    p.expect("pass", true);
    fs::write(&tool, script("exit 3")).unwrap();
    assert_eq!(p.run()["reused"], false);
}

#[test]
fn the_rest_of_the_machine_is_out_of_reach() {
    let p = Project::new("", &[]);
    fs::write(p.home.join("secret"), "x").unwrap();
    let outside = tempfile::tempdir_in("/var/tmp").unwrap();
    let run = format!(
        "test ! -e {home}/secret && test ! -e {repo}/temsel.toml && ! touch {out}/x && ! touch /x \
         && test -w $HOME && echo x > /tmp/x && test $(ls -d /proc/[0-9]* | wc -l) -lt 9 \
         && ! grep -q -v -e lo: -e '|' /proc/net/dev && ! unshare -Um true && echo x > /dev/null",
        home = p.home.display(),
        repo = p.root.display(),
        out = outside.path().display()
    );
    p.write("temsel.toml", &check(&run));
    p.expect("pass", false);
    assert!(!outside.path().join("x").exists());
    assert_eq!(p.git_status(), "M temsel.toml");
}

impl Project {
    fn git_status(&self) -> String {
        String::from_utf8(self.command("git").args(["status", "--short"]).output().unwrap().stdout).unwrap().trim().into()
    }
}

#[test]
fn a_failure_that_does_not_come_back_is_flaky() {
    let p = Project::new("[check.a]\nrun = 'test -e state/x || { touch state/x; exit 1; }'\noutputs = ['state']\n", &[("state/.keep", "")]);
    p.expect("flaky", false);
    assert_eq!(p.temsel(&["run", "--fresh"]).status.code(), Some(0));
    // It is not kept as a pass, or as a failure.
    p.expect("pass", false);
}

#[test]
fn whose_fault() {
    let p = Project::new(&check("cat errors; test ! -s errors"), &[("errors", "a.c:1:1: error: old\n")]);
    p.git(&["checkout", "-q", "-b", "change"]);
    p.write("other", "");
    p.expect("base_broken", false);
    assert_eq!(p.temsel(&["run"]).status.code(), Some(4));
    // The old problem on another line, and a new one.
    p.write("errors", "a.c:5:1: error: old\nb.c:1:1: error: new\n");
    let answer = p.expect("yours", false);
    assert_eq!(answer["findings"].as_array().unwrap().len(), 1);
    assert_eq!(answer["findings"][0]["message"], "error: new");
    assert_eq!(p.temsel(&["run"]).status.code(), Some(1));
    p.write("errors", "");
    p.expect("pass", false);
}

#[test]
fn no_answer_is_not_kept() {
    let p = Project::new("[check.a]\nrun = 'sleep 60'\ntimeout = 1\n", &[]);
    p.expect("unknown", false);
    p.expect("unknown", false);
    assert_eq!(p.temsel(&["run"]).status.code(), Some(3));
    p.write("temsel.toml", &check("kill -9 $$"));
    p.expect("unknown", false);
    p.expect("unknown", false);
}

#[test]
fn processes_that_ask_together_run_once() {
    let p = Project::new(&check("sleep 1; cat f"), &[("f", "")]);
    let answers: Vec<Value> = std::thread::scope(|scope| {
        let asked: Vec<_> = (0..4).map(|_| scope.spawn(|| p.run())).collect();
        asked.into_iter().map(|a| a.join().unwrap()).collect()
    });
    assert_eq!(answers.iter().filter(|a| a["reused"] == false).count(), 1, "{answers:?}");
}

#[test]
fn outputs_are_kept_with_what_they_came_from() {
    // Like a build tool that trusts its own output: it reads `f` only once.
    let run = "test -e out/f || cp f out/f; cat g; grep -q good out/f";
    let p = Project::new(&format!("[check.a]\nrun = '{run}'\noutputs = ['out']\n"), &[("f", "good"), ("g", "1"), ("out/.keep", "")]);
    p.expect("pass", false);
    p.write("g", "2");
    p.expect("pass", false);
    // The last run did not read `f`, but its answer came from it.
    p.write("f", "changed");
    assert_eq!(p.run()["reused"], false);
}

#[test]
fn a_run_starts_from_the_repository() {
    let p = Project::new(&check("test ! -e junk; r=$?; grep -q good f || r=1; echo > junk; echo > f; cat n; exit $r"), &[("f", "good"), ("n", "1")]);
    p.expect("pass", false);
    p.write("n", "2");
    p.expect("pass", false);
}

#[test]
fn an_edit_right_after_git_add_is_seen() {
    let p = Project::new(&check("grep -q good f"), &[("f", "good")]);
    // Git looks at whole seconds, and here nothing but the content differs.
    let past = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_millis();
    std::thread::sleep(std::time::Duration::from_millis(1020 - past() as u64));
    p.write("f", "GOOD");
    fs::remove_file(p.root.join(".git/index")).unwrap();
    p.git(&["add", "-A"]);
    p.write("f", "good");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    p.expect("pass", false);
}

#[test]
fn a_check_with_the_network_always_runs() {
    let p = Project::new("[check.a]\nrun = 'true'\nnetwork = true\n", &[]);
    p.expect("pass", false);
    p.expect("pass", false);
}

#[test]
fn audit_finds_what_the_trace_cannot_see() {
    // The clock is not a file.
    let p = Project::new(&check("test $(date +%s) -lt $(cat until)"), &[]);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    p.write("until", &(now + 3).to_string());
    p.expect("pass", false);
    assert_eq!(p.temsel(&["audit"]).status.code(), Some(0));
    std::thread::sleep(std::time::Duration::from_secs(4));
    p.expect("pass", true);
    assert_eq!(p.temsel(&["audit"]).status.code(), Some(3));
    p.expect("yours", false);
}

#[test]
fn answers_are_short() {
    let p = Project::new(&check("for i in $(seq 500); do echo a$i.c:1:1: error: bad; done; exit 1"), &[]);
    let out = String::from_utf8(p.temsel(&["run"]).stdout).unwrap();
    assert!(out.lines().count() <= 8 && out.contains("a1.c:1:1: error: bad") && out.contains("and 497 more"), "{out}");
    let explained = String::from_utf8(p.temsel(&["explain", "a"]).stdout).unwrap();
    assert!(explained.contains("reused"), "{explained}");
}

#[test]
fn a_shared_cache_is_not_an_input() {
    let run = "cat n; echo x >> $TEMSEL_CACHE/f; test $(wc -l < $TEMSEL_CACHE/f) = COUNT";
    let config = |count| format!("[check.a]\nrun = '{}'\ncache = true\n", run.replace("COUNT", count));
    let p = Project::new(&config("1"), &[("n", "1")]);
    p.expect("pass", false);
    p.expect("pass", true);
    // Another check, and it finds what the first one left.
    p.write("temsel.toml", &config("2").replace("check.a", "check.b"));
    p.expect("pass", false);
}
