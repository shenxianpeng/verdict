//! What docs/plan-step-2.md says of the queue, seen from the command line.

#![cfg(all(any(target_arch = "x86_64", target_arch = "aarch64"), target_os = "linux"))]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use tempfile::TempDir;

struct Project {
    _dir: TempDir,
    root: PathBuf,
}

/// Each check reads one directory.
const CONFIG: &str = r#"
[check.a]
run = "cat a/*; ! grep -n BAD a/*"
[check.b]
run = "cat b/*; ! grep -n BAD b/*"
"#;

impl Project {
    fn new() -> Self {
        let dir = tempfile::Builder::new().prefix("temsel-test-").tempdir_in("/var/tmp").unwrap();
        let project = Project { root: dir.path().join("repo"), _dir: dir };
        fs::create_dir_all(&project.root).unwrap();
        project.git(&["init", "-q", "-b", "main"]);
        project.write("temsel.toml", CONFIG);
        project.write("a/0", "");
        project.write("b/0", "");
        project.commit();
        project
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn git(&self, arguments: &[&str]) -> String {
        let out = self.command("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com"]).args(arguments).output().unwrap();
        assert!(out.status.success(), "{arguments:?} {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "x"]);
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command.current_dir(&self.root).env_remove("TEMSEL_AGENT");
        command
    }

    fn temsel(&self, arguments: &[&str]) -> Output {
        self.command(env!("CARGO_BIN_EXE_temsel")).args(arguments).output().unwrap()
    }

    /// Hands in one file on top of `main`, and puts the working tree back.
    fn submit(&self, agent: &str, path: &str, text: &str, more: &[&str]) -> Output {
        self.write(path, text);
        let out = self.temsel(&[&["submit", "--agent", agent], more].concat());
        self.git(&["checkout", "-q", "."]);
        self.git(&["clean", "-qfd"]);
        out
    }

    fn serve(&self) -> String {
        let out = self.temsel(&["serve", "--until-idle"]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    /// The exit code and the text for a change.
    fn answer(&self, id: usize) -> (i32, String) {
        let out = self.temsel(&["wait", &format!("c-{id}"), "--timeout", "0"]);
        (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap())
    }

    fn accepted(&self, path: &str) -> bool {
        self.command("git").args(["cat-file", "-e", &format!("refs/temsel/next:{path}")]).output().unwrap().status.success()
    }
}

#[test]
fn good_changes_are_checked_together() {
    let p = Project::new();
    p.serve();
    for n in 1..=12 {
        assert!(p.submit(&format!("agent-{n}"), &format!("a/{n}"), "fine", &[]).status.success());
    }
    assert_eq!(p.answer(1).0, 5);
    // One run of `a` for all of them, and one of `b`, which none of them touches.
    assert!(p.serve().starts_with("2 checks run"));
    for n in 1..=12 {
        assert_eq!(p.answer(n).0, 0);
        assert!(p.accepted(&format!("a/{n}")));
    }
    // The branch and the working tree of the user are left alone.
    assert_eq!(p.git(&["rev-list", "--count", "main"]).trim(), "1");
    assert_eq!(p.git(&["status", "--short"]), "");
}

#[test]
fn only_the_guilty_are_refused() {
    let p = Project::new();
    for n in 1..=10 {
        let (dir, text) = (if n % 2 == 0 { "a" } else { "b" }, if [3, 4, 8].contains(&n) { "BAD" } else { "fine" });
        p.submit(&format!("agent-{n}"), &format!("{dir}/{n}"), text, &[]);
    }
    p.serve();
    for n in 1..=10 {
        let (code, text) = p.answer(n);
        assert_eq!(code, i32::from([3, 4, 8].contains(&n)), "{text}");
        assert_eq!(p.accepted(&format!("{}/{n}", if n % 2 == 0 { "a" } else { "b" })), code == 0);
        if code == 1 {
            assert!(text.contains(if n % 2 == 0 { "breaks a" } else { "breaks b" }) && text.contains("BAD") && text.lines().count() <= 8, "{text}");
        }
    }
    // Repaired, it goes in.
    p.submit("agent-3", "b/3", "fine", &[]);
    p.serve();
    assert!(p.accepted("b/3"));
}

#[test]
fn the_writer_of_the_line_is_asked_first() {
    let p = Project::new();
    p.write("temsel.toml", "[check.a]\nrun = '! grep -Hn BAD a/0 | sed \"s/BAD/ error: bad/\" | grep .'\n");
    let lines =
        |change: Option<(usize, &str)>| (0..100).map(|n| change.filter(|c| c.0 == n).map_or(format!("{n}\n"), |c| format!("{}\n", c.1))).collect::<String>();
    p.write("a/0", &lines(None));
    p.commit();
    for n in 1..=8 {
        p.submit(&format!("agent-{n}"), "a/0", &lines(Some((n * 10, if n == 5 { "BAD" } else { "fine" }))), &[]);
    }
    // All eight, none of them, the fifth alone, and the other seven.
    let said = p.serve();
    assert!(said.starts_with("4 checks run"), "{said}");
    for n in 1..=8 {
        assert_eq!(p.answer(n).0, i32::from(n == 5));
    }
}

#[test]
fn changes_that_break_only_together() {
    let p = Project::new();
    p.write("temsel.toml", "[check.a]\nrun = 'test $(ls a | wc -l) -le 4'\n");
    p.commit();
    for n in 1..=6 {
        p.submit(&format!("agent-{n}"), &format!("a/{n}"), "", &[]);
    }
    p.serve();
    let codes: Vec<_> = (1..=6).map(|n| p.answer(n).0).collect();
    assert_eq!(codes, [0, 0, 0, 1, 1, 1]);
    assert!(p.answer(4).1.contains("found when merged after c-1, c-2, c-3"), "{}", p.answer(4).1);
}

#[test]
fn a_conflict_costs_no_run() {
    let p = Project::new();
    p.submit("one", "a/0", "one", &[]);
    p.serve();
    p.submit("two", "a/0", "two", &[]);
    assert!(p.serve().starts_with("0 checks run"));
    let (code, text) = p.answer(2);
    assert!(code == 1 && text.contains("CONFLICT") && text.contains("a/0"), "{text}");
}

#[test]
fn a_change_cannot_stop_the_queue() {
    let p = Project::new();
    p.submit("one", "temsel.toml", "not toml", &[]);
    p.submit("two", "a/2", "fine", &[]);
    p.serve();
    assert!(p.answer(1).0 == 1 && p.answer(1).1.contains("temsel.toml"), "{}", p.answer(1).1);
    assert_eq!(p.answer(2).0, 0);
}

#[test]
fn one_agent_repairs_a_broken_main() {
    let p = Project::new();
    p.serve();
    // Pushed past the queue.
    p.write("a/broken", "BAD");
    p.commit();
    for n in 1..=5 {
        p.submit(&format!("agent-{n}"), &format!("{}/{n}", if n < 4 { "a" } else { "b" }), "fine", &[]);
    }
    p.serve();
    let asked: Vec<_> = (1..=5).filter(|n| p.answer(*n).0 == 4).collect();
    assert_eq!(asked, [1]);
    assert!(p.answer(1).1.contains("a/broken") && p.answer(1).1.contains("--repairs i-1"), "{}", p.answer(1).1);
    // Nobody is blamed, nothing is merged and nothing is run.
    assert!((2..=5).all(|n| p.answer(n).0 == 5) && !p.accepted("b/5"));
    assert!(p.serve().starts_with("0 checks run"));

    // One that does not repair it is refused, and the same agent is asked again.
    p.submit("agent-1", "a/more", "fine", &["--repairs", "i-1"]);
    p.serve();
    assert_eq!((p.answer(6).0, p.answer(1).0), (1, 4));
    p.submit("agent-1", "a/broken", "fine", &["--repairs", "i-1"]);
    assert_eq!(p.answer(1).0, 5);
    p.serve();
    assert!([1, 2, 3, 4, 5, 7].iter().all(|n| p.answer(*n).0 == 0));
    assert_eq!(p.submit("agent-1", "a/z", "", &["--repairs", "i-1"]).status.code(), Some(2));
}

#[test]
fn main_can_be_repaired_past_the_queue_too() {
    let p = Project::new();
    p.write("a/broken", "BAD");
    p.commit();
    p.submit("one", "b/1", "fine", &[]);
    p.serve();
    assert_eq!(p.answer(1).0, 4);
    p.write("a/broken", "fine");
    p.commit();
    p.serve();
    assert_eq!(p.answer(1).0, 0);
}

#[test]
fn an_agent_is_told_when_it_has_too_many() {
    let p = Project::new();
    for n in 1..=3 {
        assert!(p.submit("one", &format!("a/{n}"), "", &["--topic", &n.to_string()]).status.success());
    }
    let out = p.submit("one", "a/4", "", &["--topic", "4"]);
    assert_eq!(out.status.code(), Some(5));
    assert!(String::from_utf8(out.stdout).unwrap().contains("3 of your changes wait already"));
    // A newer one for the same topic takes the place of the older one.
    assert!(p.submit("one", "a/5", "", &["--topic", "3"]).status.success());
    assert!(p.answer(3).1.contains("replaced"));
}

#[test]
fn a_commit_can_be_handed_in_again() {
    let p = Project::new();
    for _ in 0..2 {
        assert!(p.temsel(&["submit", "--agent", "a", "--rev", "main"]).status.success());
    }
    p.serve();
    assert_eq!((p.answer(1).0, p.answer(2).0), (1, 0));
}
