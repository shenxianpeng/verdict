//! The service of docs/hub.md, seen from agents in clones of their own.

#![cfg(all(any(target_arch = "x86_64", target_arch = "aarch64"), target_os = "linux"))]

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// Each check reads one directory.
const CONFIG: &str = r#"
[check.a]
run = "! grep -Hn BAD a/* | sed 's/:.*/:1:1: error: BAD/' | grep ."
[check.b]
run = "! grep -n BAD b/*"
[check.slow]
run = "sleep $(cat slow)"
timeout = 2
"#;

struct World {
    dir: TempDir,
    token: String,
    port: u16,
    hub: Option<Child>,
}

impl World {
    /// A repository, and a service with one token that may hold 200 changes.
    fn new(config: &str) -> Self {
        let dir = tempfile::Builder::new().prefix("temsel-test-").tempdir_in("/var/tmp").unwrap();
        let mut world = World { dir, token: String::new(), port: 0, hub: None };
        fs::create_dir_all(world.path("origin/main")).unwrap();
        world.git("origin/main", &["init", "-q", "-b", "main"]);
        world.write("origin/main/temsel.toml", config);
        for (path, text) in [("a/0", ""), ("b/0", ""), ("slow", "0")] {
            world.write(&format!("origin/main/{path}"), text);
        }
        world.commit("origin/main");
        world.clone("hub");
        world.token = world.add_token("lab");
        world.start();
        world
    }

    fn path(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[track_caller]
    fn git(&self, at: &str, arguments: &[&str]) -> String {
        let out =
            Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com"]).args(arguments).current_dir(self.path(at)).output().unwrap();
        assert!(out.status.success(), "{arguments:?} {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    fn commit(&self, at: &str) {
        self.git(at, &["add", "-A"]);
        self.git(at, &["commit", "-q", "-m", "x"]);
    }

    fn clone(&self, name: &str) {
        self.git(".", &["clone", "-q", self.path("origin/main").to_str().unwrap(), name]);
    }

    fn command(&self, at: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_temsel"));
        command.current_dir(self.path(at));
        for name in ["TEMSEL_AGENT", "TEMSEL_MODEL", "TEMSEL_PROTOCOL", "TEMSEL_URL", "TEMSEL_TOKEN"] {
            command.env_remove(name);
        }
        command
    }

    fn add_token(&self, name: &str) -> String {
        let out = self.command("hub").args(["token", "add", name, "--most", "200"]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().into()
    }

    /// On the port that it had before, if any.
    fn start(&mut self) {
        let mut hub = self.command("hub").args(["hub", "--jobs", "4", "--listen", &format!("127.0.0.1:{}", self.port)]).stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(hub.stdout.take().unwrap()).read_line(&mut line).unwrap();
        self.hub = Some(hub);
        let port = line.split("http://127.0.0.1:").nth(1).unwrap_or_else(|| panic!("{line:?}"));
        self.port = port.split(',').next().unwrap().parse().unwrap();
    }

    fn kill(&mut self) {
        let mut hub = self.hub.take().unwrap();
        hub.kill().unwrap();
        hub.wait().unwrap();
    }

    fn remote(&self, at: &str, token: &str) -> Command {
        let mut command = self.command(at);
        command.env("TEMSEL_URL", format!("http://127.0.0.1:{}", self.port)).env("TEMSEL_TOKEN", token);
        command
    }

    #[track_caller]
    fn ask(&self, at: &str, arguments: &[&str]) -> (i32, Value) {
        let out = self.remote(at, &self.token).args(["--protocol", "1"]).args(arguments).output().unwrap();
        read(&out)
    }

    /// Hands in the working tree of a clone with one more file.
    #[track_caller]
    fn submit(&self, at: &str, path: &str, text: &str) -> String {
        if !self.path(at).exists() {
            self.clone(at);
        }
        self.write(&format!("{at}/{path}"), text);
        let (code, answer) = self.ask(at, &["submit", "--agent", at]);
        assert_eq!((code, &answer["result"]), (0, &json!("queued")), "{answer}");
        answer["change"].as_str().unwrap().into()
    }

    #[track_caller]
    fn wait(&self, at: &str, change: &str, code: i32, result: &str, action: &str) -> Value {
        let (got, answer) = self.ask(at, &["wait", change, "--timeout", "60"]);
        assert_eq!((got, &answer["result"], &answer["next"]["action"]), (code, &json!(result), &json!(action)), "{answer}");
        answer
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if let Some(mut hub) = self.hub.take() {
            let _ = hub.kill();
            let _ = hub.wait();
        }
    }
}

/// The exit code and the answer, which must fit the schema.
#[track_caller]
fn read(out: &Output) -> (i32, Value) {
    let text = String::from_utf8_lossy(&out.stdout);
    let answer: Value = serde_json::from_str(&text).unwrap_or_else(|_| panic!("{text}{}", String::from_utf8_lossy(&out.stderr)));
    let schema = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/protocol/temsel-1.schema.json")).unwrap();
    assert!(jsonschema::draft202012::is_valid(&serde_json::from_str(&schema).unwrap(), &answer), "{answer}");
    (out.status.code().unwrap(), answer)
}

#[test]
fn changes_are_judged_and_nothing_is_merged() {
    let w = World::new(CONFIG);
    let good = w.submit("one", "a/1", "fine");
    let bad = w.submit("two", "a/2", "BAD");
    assert_eq!(w.wait("one", &good, 0, "passed", "done")["change"], json!(good));
    let answer = w.wait("two", &bad, 1, "refused", "fix");
    assert_eq!((&answer["checks"][0]["name"], &answer["checks"][0]["problems"][0]["file"]), (&json!("a"), &json!("a/2")));

    let log = w.remote("two", &w.token).args(["log", answer["checks"][0]["log"].as_str().unwrap()]).output().unwrap();
    assert!(String::from_utf8_lossy(&log.stdout).contains("a/2:1:1: error: BAD"));
    let status = w.remote("two", &w.token).arg("status").output().unwrap();
    assert!(String::from_utf8_lossy(&status.stdout).starts_with("0 waiting"));
    let text = w.remote("two", &w.token).args(["wait", &bad]).output().unwrap();
    assert_eq!(text.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&text.stdout).contains("REFUSED, it breaks a\n  a/2:1:1: error: BAD"));

    assert_eq!(w.git("origin/main", &["rev-list", "--count", "--all"]).trim(), "1");
    assert_eq!(w.git("hub", &["for-each-ref", "refs/temsel/next", "refs/heads"]).lines().count(), 1);

    // Main moves, and a change that was made before conflicts with it.
    w.write("origin/main/a/3", "main");
    w.commit("origin/main");
    w.git("hub", &["fetch", "-q"]);
    let conflict = w.submit("three", "a/3", "main");
    w.wait("three", &conflict, 0, "passed", "done");
    let conflict = w.submit("one", "a/3", "other");
    let answer = w.wait("one", &conflict, 1, "conflict", "merge");
    assert_eq!((&answer["files"], &answer["next"]["ref"]), (&json!(["a/3"]), &json!("origin/main")));
}

#[test]
fn who_may_ask_for_what() {
    let w = World::new(CONFIG);
    let change = w.submit("one", "a/1", "fine");
    let other = w.add_token("other");
    for (token, part) in [("nosuch", "token"), (other.as_str(), "no change")] {
        let out = w.remote("one", token).args(["--protocol", "1", "wait", &change]).output().unwrap();
        let (code, answer) = read(&out);
        assert_eq!((code, &answer["result"]), (2, &json!("error")));
        assert!(answer["note"].as_str().unwrap().contains(part), "{answer}");
    }
    assert!(w.command("hub").args(["token", "remove", "other"]).status().unwrap().success());
    let (_, answer) = read(&w.remote("one", &other).args(["--protocol", "1", "submit", "--agent", "x"]).output().unwrap());
    assert!(answer["note"].as_str().unwrap().contains("token"));
    // The token itself is nowhere to be found.
    let kept = Command::new("grep").args(["-rlF", &w.token]).arg(w.path("hub/.git/temsel")).output().unwrap();
    assert!(kept.stdout.is_empty());

    w.git("one", &["remote", "set-url", "origin", "https://example.com/some/thing"]);
    let (code, answer) = w.ask("one", &["submit", "--agent", "one"]);
    assert_eq!(code, 2);
    assert!(answer["note"].as_str().unwrap().contains("not for some/thing"), "{answer}");

    let out = w.command("hub").args(["hub", "--listen", "0.0.0.0:0"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("not on this computer"));

    // What no client of ours sends.
    let post = |body: &str| {
        let mut to = TcpStream::connect(("127.0.0.1", w.port)).unwrap();
        write!(
            to,
            "POST /v1/repos/origin/main/changes HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{body}",
            w.token,
            body.len()
        )
        .unwrap();
        let mut text = String::new();
        to.read_to_string(&mut text).unwrap();
        text.split(' ').nth(1).unwrap().to_string()
    };
    let order = |commit: &str| json!({ "key": "k", "agent": "a", "topic": "t", "commit": commit }).to_string();
    let zeros = "0".repeat(40);
    for (body, status) in [(String::new(), "400"), (order("main"), "400"), (order(&zeros), "409"), (order(&zeros) + "\nnot a bundle", "400")] {
        assert_eq!(post(&body), status, "{body}");
    }
}

#[test]
fn an_agent_with_a_token_of_its_own_is_verified() {
    let w = World::new(CONFIG);
    let token = |name: &str| {
        let out = w.command("hub").args(["token", "add", name, "--one-agent"]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let (alice, bob) = (token("alice"), token("bob"));
    let list = w.command("hub").args(["token", "list"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&list.stdout), "alice: up to 30 changes, one agent\nbob: up to 30 changes, one agent\nlab: up to 200 changes\n");
    let ask = |token: &str, arguments: &[&str]| read(&w.remote("one", token).args(["--protocol", "1"]).args(arguments).output().unwrap());
    let submit = |token: &str, agent: &str, topic: &str| ask(token, &["submit", "--agent", agent, "--topic", topic]);

    // The name of another agent, or a new one for more places, is not taken.
    w.clone("one");
    w.write("one/slow", "1");
    let (code, first) = submit(&alice, "alice", "t");
    assert_eq!((code, &first["submitter"]), (0, &json!({ "token": "alice", "agent": "alice", "verified": true })));
    for name in ["alice", "bob-2", "bob/x", "Bob"] {
        let (code, answer) = submit(&bob, name, "t");
        assert_eq!((code, &answer["result"], &answer["next"]["action"]), (2, &json!("error"), &json!("stop")));
        assert!(answer["note"].as_str().unwrap().contains("for the agent bob, not for"), "{answer}");
    }
    // Whoever shares a token can say any name, and the answer says so.
    let (_, claimed) = submit(&w.token, "alice", "t");
    assert_eq!(claimed["submitter"], json!({ "token": "lab", "agent": "alice", "verified": false }));
    // The change of the real one was not replaced by any of these.
    let change = first["change"].as_str().unwrap();
    let (code, answer) = ask(&alice, &["wait", change, "--timeout", "60"]);
    assert_eq!((code, &answer["result"], &answer["submitter"]["verified"]), (0, &json!("passed"), &json!(true)), "{answer}");
    assert_eq!(ask(&bob, &["wait", change]).0, 2);

    // Being known makes nothing easier.
    w.write("one/a/1", "BAD");
    let (_, bad) = submit(&alice, "alice", "t");
    let (code, answer) = ask(&alice, &["wait", bad["change"].as_str().unwrap(), "--timeout", "60"]);
    assert_eq!((code, &answer["result"]), (1, &json!("refused")), "{answer}");
    w.write("one/a/1", "fine");
    w.write("one/temsel.toml", "[check.b]\nrun = \"true\"\n");
    let (_, rules) = submit(&alice, "alice", "t");
    let (code, answer) = ask(&alice, &["wait", rules["change"].as_str().unwrap(), "--timeout", "60"]);
    assert_eq!((code, &answer["result"]), (5, &json!("needs_approval")), "{answer}");

    // What was proved stays so when the token is gone and another one has its name.
    assert!(w.command("hub").args(["token", "remove", "alice"]).status().unwrap().success());
    assert_eq!(ask(&alice, &["wait", change]).0, 2);
    let shared = w.add_token("alice");
    assert_eq!(ask(&shared, &["wait", change]).1["submitter"]["verified"], json!(true));
    assert_eq!(submit(&shared, "alice", "new").1["submitter"]["verified"], json!(false));
}

#[test]
fn a_clone_can_be_behind_or_ahead_of_the_service() {
    let w = World::new(CONFIG);
    w.clone("behind");
    for n in 1..=2 {
        w.write(&format!("origin/main/b/{n}"), "");
        w.commit("origin/main");
    }
    // The service looks every 30 seconds, so it does not know what this one knows.
    let ahead = w.submit("ahead", "a/1", "fine");
    let behind = w.submit("behind", "a/2", "fine");
    for (at, change) in [("ahead", &ahead), ("behind", &behind)] {
        w.wait(at, change, 0, "passed", "done");
    }
    // A clone without history can still hand in what it has of main.
    let (code, _) = w.ask("ahead", &["submit", "--agent", "x", "--rev", "origin/main"]);
    assert_eq!(code, 0);
    w.git("behind", &["checkout", "-q", "--orphan", "alien"]);
    w.commit("behind");
    let (code, answer) = w.ask("behind", &["submit", "--agent", "x"]);
    assert_eq!(code, 2);
    assert!(answer["note"].as_str().unwrap().contains("no history in common"), "{answer}");
}

#[test]
fn no_result_is_nobodys_fault() {
    let mut w = World::new(CONFIG);
    let hangs = w.submit("one", "slow", "60");
    let good = w.submit("two", "a/2", "fine");
    let answer = w.wait("one", &hangs, 3, "unknown", "retry");
    assert_eq!((&answer["checks"][0]["name"], &answer["checks"][0]["note"]), (&json!("slow"), &json!("no result after 2 s")));
    w.wait("two", &good, 0, "passed", "done");
    // Main itself hangs. That is not an incident.
    w.write("origin/main/slow", "60");
    w.commit("origin/main");
    w.kill();
    w.start();
    let change = w.submit("three", "a/3", "fine");
    let answer = w.wait("three", &change, 3, "unknown", "retry");
    assert_eq!(answer["note"], json!("origin/main gives no result either"));
}

#[test]
fn time_that_was_slept_does_not_count() {
    let w = World::new(&CONFIG.replace("timeout = 2", "timeout = 4"));
    let change = w.submit("one", "slow", "2");
    let hub = w.hub.as_ref().unwrap().id();
    let started = |hub: u32| {
        let all = Command::new("ps").args(["-eo", "pid=,ppid=,args="]).output().unwrap();
        let all = String::from_utf8(all.stdout).unwrap();
        let rows: Vec<Vec<&str>> = all.lines().map(|line| line.split_whitespace().collect()).collect();
        let mut family = vec![hub.to_string()];
        for _ in 0..8 {
            let more: Vec<_> =
                rows.iter().filter(|r| family.iter().any(|p| p == r[1]) && !family.iter().any(|p| p == r[0])).map(|r| r[0].to_string()).collect();
            family.extend(more);
        }
        let sleeps = rows.iter().any(|r| family.iter().any(|p| p == r[0]) && r[2..] == ["sleep", "2"]);
        sleeps.then_some(family)
    };
    let end = Instant::now() + Duration::from_secs(30);
    let family = loop {
        if let Some(family) = started(hub) {
            break family;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(20));
    };
    // As when a computer sleeps: nothing runs, and the clock goes on. The check
    // goes on later than the service, which finds it far too late.
    let signal = |name: &str, to: &[String]| Command::new("kill").arg(name).args(to).stderr(Stdio::null()).status().unwrap().success();
    // Only the service must be there. A process of another check may have ended.
    assert!(signal("-STOP", &family[..1]));
    signal("-STOP", &family[1..]);
    std::thread::sleep(Duration::from_secs(7));
    assert!(signal("-CONT", &family[..1]));
    std::thread::sleep(Duration::from_millis(500));
    signal("-CONT", &family[1..]);
    w.wait("one", &change, 0, "passed", "done");
    let log = Command::new("sh").arg("-c").arg("ls | wc -l").current_dir(w.path("hub/.git/temsel/logs")).output().unwrap();
    // Three checks, and the one that was slept through once more.
    assert_eq!(String::from_utf8(log.stdout).unwrap().trim(), "4");
}

#[test]
fn main_says_what_is_checked() {
    let w = World::new(CONFIG);
    w.clone("one");
    w.write("one/temsel.toml", "[check.b]\nrun = \"true\"\n");
    let drops = w.submit("one", "a/1", "BAD");
    w.wait("one", &drops, 1, "refused", "fix");
    let harmless = w.submit("one", "a/1", "fine");
    let answer = w.wait("one", &harmless, 5, "needs_approval", "leave");
    assert_eq!((&answer["reasons"][0]["code"], &answer["reasons"][0]["file"]), (&json!("gate_changed"), &json!("temsel.toml")));
}

#[test]
fn a_change_is_not_blamed_for_another() {
    // Fails only with both, and neither gets into main.
    let w = World::new("[check.a]\nrun = \"test ! -e a/1 || test ! -e a/2\"\n[check.first]\nrun = \"sleep $(cat slow)\"\n");
    let blocks = w.submit("zero", "slow", "3");
    let changes = [w.submit("one", "a/1", ""), w.submit("two", "a/2", "")];
    w.wait("zero", &blocks, 0, "passed", "done");
    for (at, change) in ["one", "two"].iter().zip(&changes) {
        w.wait(at, change, 0, "passed", "done");
    }
}

#[test]
fn main_is_repaired_from_outside() {
    let mut w = World::new(CONFIG);
    w.write("origin/main/a/0", "BAD");
    w.commit("origin/main");
    w.kill();
    w.start();
    let first = w.submit("one", "b/1", "");
    let answer = w.wait("one", &first, 4, "repair", "repair");
    assert_eq!((&answer["incident"], &answer["next"]["ref"]), (&json!("i-1"), &json!("origin/main")));
    w.clone("fixer");
    w.write("fixer/a/0", "good");
    let (code, answer) = w.ask("fixer", &["submit", "--agent", "one", "--repairs", "i-1"]);
    assert_eq!(code, 0, "{answer}");
    let repair = answer["change"].as_str().unwrap().to_string();
    w.wait("fixer", &repair, 0, "passed", "done");
    // It is not in main yet, so all wait, and nobody is asked again.
    let (code, answer) = w.ask("one", &["wait", &first, "--timeout", "1"]);
    assert_eq!((code, &answer["result"], &answer["incident"]), (5, &json!("queued"), &json!("i-1")));
    w.write("origin/main/a/0", "good");
    w.commit("origin/main");
    w.git("hub", &["fetch", "-q"]);
    w.wait("one", &first, 0, "passed", "done");
}

/// A command that prints each answer when it comes, as it runs in the background.
struct Told {
    process: Child,
    from: BufReader<ChildStdout>,
}

impl Told {
    fn new(w: &World, at: &str, arguments: &[&str]) -> Self {
        let mut process = w.remote(at, &w.token).args(["--protocol", "1"]).args(arguments).stdout(Stdio::piped()).spawn().unwrap();
        Told { from: BufReader::new(process.stdout.take().unwrap()), process }
    }

    fn next(&mut self) -> Value {
        let mut line = String::new();
        self.from.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"))
    }

    /// The exit code, once it ended without another word.
    #[track_caller]
    fn end(mut self) -> i32 {
        let mut rest = String::new();
        self.from.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "");
        self.process.wait().unwrap().code().unwrap()
    }
}

#[test]
fn answers_come_without_asking_again() {
    let mut w = World::new(&CONFIG.replace("timeout = 2", "timeout = 20"));
    let slow = w.submit("one", "slow", "3");
    // They come while the first one is checked, so in the next batch.
    std::thread::sleep(Duration::from_millis(500));
    w.clone("two");
    w.write("two/a/2", "BAD");
    let mut two = Told::new(&w, "two", &["submit", "--agent", "two", "--watch"]);
    let queued = two.next();
    assert_eq!(queued["result"], "queued", "{queued}");
    let bad = queued["change"].as_str().unwrap().to_string();
    let mut both = Told::new(&w, "two", &["watch", &bad, &slow, &bad]);
    // Neither the service nor the one that watches must be there all the time.
    w.kill();
    std::thread::sleep(Duration::from_secs(1));
    w.start();
    let refused = two.next();
    assert_eq!((&refused["change"], &refused["result"], &refused["next"]["action"]), (&json!(bad), &json!("refused"), &json!("fix")));
    assert_eq!(refused["checks"][0]["problems"][0]["file"], "a/2");
    assert_eq!(refused["submitter"], json!({ "token": "lab", "agent": "two", "verified": false }));
    assert_eq!(two.end(), 1);
    let mut answers = [both.next(), both.next()].map(|answer| (answer["change"].clone(), answer["result"].clone()));
    answers.sort_by_key(|(change, _)| change.to_string());
    assert_eq!(answers, [(json!(slow), json!("passed")), (json!(bad), json!("refused"))]);
    assert_eq!(both.end(), 1);
    // What was answered before is said at once.
    let mut late = Told::new(&w, "one", &["watch", &slow]);
    assert_eq!(late.next()["result"], "passed");
    assert_eq!(late.end(), 0);

    let other = w.add_token("other");
    let (code, answer) = read(&w.remote("two", &other).args(["--protocol", "1", "watch", &bad]).output().unwrap());
    assert_eq!((code, &answer["result"]), (2, &json!("error")));
}

#[test]
fn an_answer_comes_at_once() {
    let w = World::new(CONFIG);
    let change = w.submit("one", "slow", "1");
    let mut told = Told::new(&w, "one", &["watch", &change]);
    assert_eq!(told.next()["result"], "passed");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let db = rusqlite::Connection::open(w.path("hub/.git/temsel/queue.db")).unwrap();
    let finished: f64 = db.query_row("SELECT finished FROM changes", [], |row| row.get(0)).unwrap();
    assert!(now - finished < 2.0, "{}", now - finished);
}

#[test]
fn who_watches_is_asked_to_repair_main() {
    let mut w = World::new(CONFIG);
    w.write("origin/main/a/0", "BAD");
    w.commit("origin/main");
    w.kill();
    w.start();
    let first = w.submit("one", "b/1", "");
    w.git("one", &["checkout", "-q", "-b", "other"]);
    let second = w.submit("one", "b/2", "");
    let mut told = Told::new(&w, "one", &["watch", &first, &second]);
    // Once, though two changes wait for it. Nothing else can come, so it ends.
    let answer = told.next();
    assert_eq!((&answer["result"], &answer["incident"]), (&json!("repair"), &json!("i-1")));
    assert_eq!(told.end(), 4);
}

#[test]
fn watching_ends_at_some_time() {
    let mut w = World::new(&CONFIG.replace("timeout = 2", "timeout = 20"));
    let change = w.submit("one", "slow", "15");
    let mut told = Told::new(&w, "one", &["watch", &change, "--timeout", "1"]);
    assert_eq!(told.next()["result"], "queued");
    assert_eq!(told.end(), 5);
    w.kill();
    let mut told = Told::new(&w, "one", &["watch", &change, "--timeout", "1"]);
    let answer = told.next();
    assert_eq!((&answer["result"], &answer["next"]["command"]), (&json!("unknown"), &json!(["temsel", "watch", change])));
    assert_eq!(told.end(), 3);
}

#[test]
fn a_service_that_is_gone_is_no_error_of_the_agent() {
    let mut w = World::new(CONFIG);
    let change = w.submit("one", "a/1", "fine");
    w.kill();
    let (code, answer) = w.ask("one", &["wait", &change, "--timeout", "1"]);
    assert_eq!((code, &answer["result"], &answer["next"]["command"]), (3, &json!("unknown"), &json!(["temsel", "wait", change])));
    w.start();
    w.wait("one", &change, 0, "passed", "done");
}

/// With TEMSEL_LONG_TESTS 100 agents and 20 kills, which takes a minute.
/// .github/workflows/arm64.yml asks for that.
#[test]
fn killed_while_agents_ask() {
    let (all, times): (usize, u64) = if std::env::var_os("TEMSEL_LONG_TESTS").is_some() { (100, 20) } else { (20, 4) };
    let mut w = World::new(CONFIG);
    w.clone("agents");
    w.git("agents", &["config", "user.name", "t"]);
    w.git("agents", &["config", "user.email", "t@example.com"]);
    // A commit for each. One of ten is bad.
    for n in 1..=all {
        w.git("agents", &["checkout", "-q", "--detach", "origin/main"]);
        w.write(&format!("agents/{}/{n}", if n % 2 == 0 { "a" } else { "b" }), if n % 10 < 2 && n % 20 < 10 { "BAD" } else { "fine" });
        w.commit("agents");
        w.git("agents", &["branch", &format!("agent-{n}")]);
    }
    let bad = |n: usize| n % 10 < 2 && n % 20 < 10;
    let (at, port, mut hub) = (w.path("hub"), w.port, w.hub.take().unwrap());
    let temsel = |arguments: &[&str]| w.remote("agents", &w.token).args(["--protocol", "1"]).args(arguments).output();
    let answered = AtomicUsize::new(0);
    let (hub, answers) = std::thread::scope(|scope| {
        let agents: Vec<_> = (1..=all)
            .map(|n| {
                let (temsel, answered) = (&temsel, &answered);
                scope.spawn(move || {
                    std::thread::sleep(Duration::from_millis(100) * n as u32);
                    let name = format!("agent-{n}");
                    let (_, answer) = read(&temsel(&["submit", "--agent", &name, "--rev", &name, "--topic", &name]).unwrap());
                    let change = answer["change"].as_str().unwrap_or_else(|| panic!("{answer}")).to_string();
                    let answer = loop {
                        let (_, answer) = read(&temsel(&["wait", &change, "--timeout", "20"]).unwrap());
                        let nothing = answer["result"] == "unknown" && answer.get("change").is_none();
                        if answer["result"] != "queued" && !nothing {
                            break answer;
                        }
                    };
                    answered.fetch_add(1, Relaxed);
                    (n, change[2..].parse().unwrap(), answer["result"].as_str().unwrap().to_string())
                })
            })
            .collect();
        let answered = &answered;
        let killer = scope.spawn(move || {
            for kills in 0..times {
                // First while changes come in, and then just after an answer, so while
                // others of the same batch get theirs.
                let before = answered.load(Relaxed);
                std::thread::sleep(Duration::from_millis(150 + (kills * 373) % 700));
                while kills >= times / 2 && answered.load(Relaxed) == before && before < all {
                    std::thread::sleep(Duration::from_millis(5));
                }
                hub.kill().unwrap();
                hub.wait().unwrap();
                let mut new = Command::new(env!("CARGO_BIN_EXE_temsel"));
                new.current_dir(&at).args(["hub", "--jobs", "4", "--listen", &format!("127.0.0.1:{port}")]).stdout(Stdio::piped());
                hub = new.spawn().unwrap();
                let mut line = String::new();
                BufReader::new(hub.stdout.take().unwrap()).read_line(&mut line).unwrap();
                assert!(line.contains("http://"), "{line:?}");
            }
            hub
        });
        let answers: Vec<(usize, i64, String)> = agents.into_iter().map(|agent| agent.join().unwrap()).collect();
        (killer.join().unwrap(), answers)
    });
    w.hub = Some(hub);
    for (n, _, result) in &answers {
        assert_eq!(result, if bad(*n) { "refused" } else { "passed" }, "agent {n}");
    }
    // Each agent has one change, however often it had to ask.
    let mut ids: Vec<_> = answers.iter().map(|(_, id, _)| *id).collect();
    ids.sort();
    assert_eq!(ids, (1..=all as i64).collect::<Vec<_>>());
}
