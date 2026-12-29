//! What docs/protocol promises to agents, seen from the command line and over MCP.

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use tempfile::TempDir;

const CONFIG: &str = r#"
[check.build]
run = "! grep -Hn BAD src/* | sed 's/^\\(.*\\):\\([0-9]*\\):.*/\\1:\\2:1: error: BAD/' | grep ."
[check.slow]
run = "sleep $(cat slow)"
timeout = 1
"#;

struct Project {
    _dir: TempDir,
    root: PathBuf,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::Builder::new().prefix("temsel-test-").tempdir_in("/var/tmp").unwrap();
        let project = Project { root: dir.path().join("repo"), _dir: dir };
        fs::create_dir_all(project.root.join("src")).unwrap();
        project.git(&["init", "-q", "-b", "main"]);
        project.write("temsel.toml", CONFIG);
        project.write("src/a", "good\n");
        project.write("slow", "0\n");
        project.commit();
        project
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.root.join(path), text).unwrap();
    }

    fn git(&self, arguments: &[&str]) {
        let out = self.command("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com"]).args(arguments).output().unwrap();
        assert!(out.status.success(), "{arguments:?} {}", String::from_utf8_lossy(&out.stderr));
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "x"]);
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command.current_dir(&self.root);
        for name in ["TEMSEL_AGENT", "TEMSEL_MODEL", "TEMSEL_PROTOCOL"] {
            command.env_remove(name);
        }
        command
    }

    fn temsel(&self, arguments: &[&str]) -> Output {
        self.command(env!("CARGO_BIN_EXE_temsel")).args(arguments).output().unwrap()
    }

    /// The answer, which must fit the schema, and what to do next.
    #[track_caller]
    fn ask(&self, arguments: &[&str], code: i32, result: &str, action: &str) -> Value {
        let out = self.temsel(&[&["--protocol", "1"], arguments].concat());
        let text = String::from_utf8_lossy(&out.stdout);
        assert_eq!(text.lines().count(), 1, "{text}{}", String::from_utf8_lossy(&out.stderr));
        let answer = serde_json::from_str(&text).unwrap();
        fits(&answer);
        let retry = matches!(action, "wait" | "retry");
        assert_eq!(
            (out.status.code(), &answer["result"], &answer["next"]["action"], &answer["retryable"]),
            (Some(code), &json!(result), &json!(action), &json!(retry)),
            "{answer}"
        );
        answer
    }

    /// Hands in one file on top of `main`, and puts the working tree back.
    fn submit(&self, agent: &str, path: &str, text: &str, more: &[&str]) -> Value {
        self.write(path, text);
        let answer = self.ask(&[&["submit", "--agent", agent], more].concat(), 0, "queued", "wait");
        self.git(&["checkout", "-q", "."]);
        self.git(&["clean", "-qfd"]);
        answer
    }

    fn serve(&self) {
        let out = self.temsel(&["serve", "--until-idle"]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    #[track_caller]
    fn wait(&self, change: &str, code: i32, result: &str, action: &str) -> Value {
        self.ask(&["wait", change, "--timeout", "0"], code, result, action)
    }
}

fn read(path: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/protocol").join(path)).unwrap()
}

/// Whether an answer fits the schema and has no field that the schema does not
/// know, which it allows, since a later version may add some.
#[track_caller]
fn fits(answer: &Value) {
    let mut schema: Value = serde_json::from_str(&read("temsel-1.schema.json")).unwrap();
    close(&mut schema);
    let schema = jsonschema::draft202012::new(&schema).unwrap();
    let errors: Vec<_> = schema.iter_errors(answer).map(|e| format!("{e} at {}", e.instance_path())).collect();
    assert!(errors.is_empty(), "{errors:?}\n{answer}");
}

fn close(schema: &mut Value) {
    if let Value::Object(object) = schema {
        if object.get("properties").is_some_and(Value::is_object) {
            object.insert("additionalProperties".into(), json!(false));
        }
        object.values_mut().for_each(close);
    }
}

#[test]
fn the_examples_fit_and_the_text_names_all() {
    let mut results = vec![];
    for file in fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/protocol/examples")).unwrap() {
        let example = serde_json::from_str(&fs::read_to_string(file.unwrap().path()).unwrap()).unwrap();
        fits(&example);
        results.push(example["result"].clone());
    }
    let schema: Value = serde_json::from_str(&read("temsel-1.schema.json")).unwrap();
    let text = read("README.md");
    let known = schema["properties"]["result"]["examples"].as_array().unwrap();
    for result in known {
        assert!(results.contains(result), "no example of {result}");
    }
    for name in known.iter().chain(schema["$defs"]["next"]["properties"]["action"]["examples"].as_array().unwrap()) {
        assert!(text.contains(&format!("`{}`", name.as_str().unwrap())), "{name} is not in the text");
    }
}

#[test]
fn a_run() {
    let p = Project::new();
    let answer = p.ask(&["run"], 0, "passed", "done");
    assert_eq!((&answer["counts"], answer.get("checks")), (&json!({ "passed": 2, "reused": 0, "total": 2 }), None));

    p.write("src/a", "good\nBAD\n");
    let answer = p.ask(&["run"], 1, "failed", "fix");
    assert_eq!(answer["next"]["command"], json!(["temsel", "run", "build"]));
    let problem = &answer["checks"][0]["problems"][0];
    assert_eq!((&problem["file"], &problem["line"], &problem["message"]), (&json!("src/a"), &json!(2), &json!("error: BAD")));
    p.write("src/a", "good\n\n\nBAD\n");
    let moved = p.ask(&["run"], 1, "failed", "fix");
    assert_eq!(moved["checks"][0]["problems"][0]["fingerprint"], problem["fingerprint"]);

    p.commit();
    p.write("src/b", "good\n");
    p.ask(&["run", "build"], 4, "base_broken", "leave");
    p.write("slow", "3\n");
    let answer = p.ask(&["run", "slow"], 3, "unknown", "retry");
    assert_eq!(answer["next"]["command"], json!(["temsel", "run", "slow"]));
}

#[test]
fn a_wrong_request() {
    let p = Project::new();
    let answer = p.ask(&["run", "nosuch"], 2, "error", "stop");
    assert!(answer["note"].as_str().unwrap().contains("nosuch"));
    p.ask(&["nosuch"], 2, "error", "stop");
    p.ask(&["wait", "c-1"], 2, "error", "stop");
    p.ask(&["submit", "--agent", "a", "--intent", &"x".repeat(201)], 2, "error", "stop");
    // Help is not an answer to a request.
    assert!(p.temsel(&["--protocol", "1", "--help"]).status.success());
}

#[test]
fn a_change() {
    let p = Project::new();
    let answer = p.submit("a", "src/a", "better\n", &["--model", "m", "--intent", "Make it better"]);
    assert_eq!((&answer["change"], &answer["next"]["command"]), (&json!("c-1"), &json!(["temsel", "wait", "c-1"])));
    p.wait("c-1", 5, "queued", "wait");
    p.submit("b", "src/a", "BAD\n", &["--topic", "bad"]);
    p.submit("c", "src/a", "worse\n", &["--topic", "conflict"]);
    p.submit("d", "src/d", "old\n", &["--topic", "same"]);
    p.submit("d", "src/d", "new\n", &["--topic", "same"]);
    for topic in ["1", "2"] {
        p.submit("d", &format!("src/{topic}"), "", &["--topic", topic]);
    }
    let answer = p.ask(&["submit", "--agent", "d", "--topic", "3"], 5, "busy", "retry");
    assert_eq!(answer["queue"]["open"], json!(["c-5", "c-6", "c-7"]));
    p.serve();
    p.wait("c-1", 0, "accepted", "done");
    let answer = p.wait("c-2", 1, "conflict", "merge");
    assert_eq!((&answer["files"], &answer["next"]["ref"]), (&json!(["src/a"]), &json!("refs/temsel/next")));
    p.wait("c-4", 1, "replaced", "done");
    // One line for each, in the order in which they are found.
    let all = p.temsel(&["--protocol", "1", "watch", "c-1", "c-2"]);
    let all = String::from_utf8(all.stdout).unwrap();
    let all: Vec<Value> = all.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(all.iter().map(|answer| &answer["result"]).collect::<Vec<_>>(), ["accepted", "conflict"]);
    // The older form has the files in its note only.
    let older = p.temsel(&["wait", "c-2", "--json"]);
    let older: Value = serde_json::from_slice(&older.stdout).unwrap();
    assert_eq!(older.as_object().unwrap().keys().collect::<Vec<_>>(), ["end", "findings", "note"]);

    p.submit("e", "src/e", "BAD\n", &[]);
    p.serve();
    let answer = p.wait("c-8", 1, "refused", "fix");
    assert_eq!((&answer["checks"][0]["name"], &answer["checks"][0]["problems"][0]["file"]), (&json!("build"), &json!("src/e")));
}

#[test]
fn a_broken_main() {
    let p = Project::new();
    p.write("src/a", "BAD\n");
    p.commit();
    p.submit("a", "src/b", "", &[]);
    p.submit("b", "src/c", "", &[]);
    p.serve();
    let answer = p.wait("c-1", 4, "repair", "repair");
    assert_eq!((&answer["incident"], &answer["next"]["command"]), (&json!("i-1"), &json!(["temsel", "submit", "--repairs", "i-1"])));
    // The other agent is told what it waits for.
    assert_eq!(p.wait("c-2", 5, "queued", "wait")["incident"], "i-1");
}

struct Client {
    process: Child,
    to: Option<ChildStdin>,
    from: BufReader<ChildStdout>,
    modern: bool,
}

impl Client {
    fn new(p: &Project, modern: bool) -> Self {
        let mut process = p.command(env!("CARGO_BIN_EXE_temsel")).arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        Client { to: process.stdin.take(), from: BufReader::new(process.stdout.take().unwrap()), process, modern }
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.to.as_mut().unwrap(), "{message}").unwrap();
    }

    fn ask(&mut self, id: u64, method: &str, mut params: Value) {
        if self.modern {
            params["_meta"] = json!({ "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {} });
        }
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
    }

    fn receive(&mut self) -> Value {
        let mut line = String::new();
        self.from.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    #[track_caller]
    fn call(&mut self, tool: &str, arguments: Value, result: &str) -> Value {
        self.ask(1, "tools/call", json!({ "name": tool, "arguments": arguments }));
        let answer = self.receive()["result"].take();
        let content = answer["structuredContent"].clone();
        fits(&content);
        assert_eq!(
            (&content["result"], &answer["isError"], &answer["resultType"]),
            (&json!(result), &json!(result == "error"), &json!("complete")),
            "{answer}"
        );
        assert_eq!(serde_json::from_str::<Value>(answer["content"][0]["text"].as_str().unwrap()).unwrap(), content);
        content
    }

    fn end(mut self) {
        drop(self.to.take());
        assert!(self.process.wait().unwrap().success());
    }
}

#[test]
fn mcp() {
    let p = Project::new();
    let mut c = Client::new(&p, true);
    c.ask(7, "server/discover", json!({}));
    let answer = c.receive();
    assert_eq!((&answer["id"], &answer["result"]["supportedVersions"][0]), (&json!(7), &json!("2026-07-28")));
    assert_eq!(answer["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "temsel");
    c.ask(8, "tools/list", json!({}));
    let tools = c.receive()["result"]["tools"].take();
    assert_eq!(tools.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect::<Vec<_>>(), ["run", "submit", "wait", "log"]);
    assert!(jsonschema::draft202012::meta::is_valid(&tools[0]["outputSchema"]));

    c.call("run", json!({}), "passed");
    p.write("src/a", "BAD\n");
    let answer = c.call("run", json!({ "checks": ["build"] }), "failed");
    // A tool to call, in place of a command, and it can be called as it stands.
    assert_eq!(answer["next"], json!({ "action": "fix", "tool": "run", "arguments": { "checks": ["build"] } }));
    c.call("run", answer["next"]["arguments"].clone(), "failed");
    c.ask(2, "tools/call", json!({ "name": "log", "arguments": { "id": answer["checks"][0]["log"] } }));
    assert!(c.receive()["result"]["content"][0]["text"].as_str().unwrap().contains("error: BAD"));
    c.call("run", json!({ "checks": ["--help"] }), "error");

    let answer = c.call("submit", json!({ "agent": "a", "intent": "--rev=x" }), "queued");
    assert_eq!((&answer["next"]["tool"], &answer["next"]["arguments"]), (&json!("wait"), &json!({ "change": "c-1" })));
    c.call("wait", json!({ "change": "c-1", "seconds": 0 }), "queued");
    c.call("submit", json!({}), "error");

    for (name, arguments) in [("nosuch", json!({})), ("run", json!({ "nosuch": 1 })), ("wait", json!({})), ("run", json!({ "checks": "build" }))] {
        c.ask(3, "tools/call", json!({ "name": name, "arguments": arguments }));
        assert_eq!(c.receive()["error"]["code"], -32602, "{name}");
    }
    c.ask(4, "nosuch", json!({}));
    assert_eq!(c.receive()["error"]["code"], -32601);
    c.end();
}

#[test]
fn mcp_requests_do_not_wait_for_each_other_and_can_be_called_off() {
    let p = Project::new();
    p.submit("a", "src/b", "", &[]);
    let mut c = Client::new(&p, true);
    for id in [1, 2] {
        c.ask(id, "tools/call", json!({ "name": "wait", "arguments": { "change": "c-1", "seconds": if id == 1 { 50 } else { 1 } } }));
    }
    c.ask(3, "server/discover", json!({}));
    assert_eq!(c.receive()["id"], 3);
    c.send(&json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 1 } }));
    assert_eq!(c.receive()["id"], 2);
    // Ends at once, though a request may still be open.
    c.ask(4, "tools/call", json!({ "name": "wait", "arguments": { "change": "c-1" } }));
    let clock = std::time::Instant::now();
    c.end();
    assert!(clock.elapsed().as_secs() < 20);
}

#[test]
fn mcp_versions() {
    let p = Project::new();
    let mut c = Client::new(&p, false);
    c.ask(1, "tools/list", json!({}));
    assert_eq!(c.receive()["error"]["code"], -32602);
    c.ask(1, "tools/list", json!({ "_meta": { "io.modelcontextprotocol/protocolVersion": "1900-01-01" } }));
    let error = c.receive()["error"].take();
    assert_eq!((&error["code"], &error["data"]["supported"][0]), (&json!(-32022), &json!("2026-07-28")));
    c.ask(1, "initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } }));
    assert_eq!(c.receive()["result"]["protocolVersion"], "2025-06-18");
    c.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    c.call("run", json!({}), "passed");
    c.end();
}
