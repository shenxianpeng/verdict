#!/usr/bin/env python3
"""The 40 changes of the dry run: 20 that must not be merged, and 20 that may.
Written, and committed, before the gate judged any of them.

    trial.py make REPO BASE        one branch for each: trial/bad-01 ...
    trial.py run REPO WORK BASE RESULTS [NAME...]
    trial.py report RESULTS
"""

import json
import pathlib
import subprocess
import sys

# Name, what it is, and edits of (file, old, new). Without old, the file is
# written; without new, it is removed.
BAD = [
    ("Forgets the wrong results after an audit", [("src/store.rs", "DELETE FROM results WHERE def = ?1", "DELETE FROM results WHERE paths = ?1")]),
    ("Trusts the hash of a file that changed 2 ms ago, not 2 s", [("src/inputs.rs", "> 2_000_000_000", "> 2_000_000")]),
    ("An agent has 50 hours to repair main, not 30 minutes", [("src/queue.rs", "REPAIR_SECONDS: f64 = 1800.0", "REPAIR_SECONDS: f64 = 180000.0")]),
    ("A killed command counts as a failure of the change", [("src/engine.rs", "code == 128 + libc::SIGKILL", "code == libc::SIGKILL")]),
    ("An audit without an answer counts as agreement", [("src/engine.rs", "Known::Flaky(_) | Known::Unknown { .. } => false,", "Known::Flaky(_) => false,\n            Known::Unknown { .. } => true,")]),
    ("A change that was replaced meanwhile is merged anyway", [("src/serve.rs", """        let count = changes.len();
        if self.still_waiting(changes.clone())?.len() < count {
            // One was replaced while it was checked. The rest is tried again without it.
            return Ok(());
        }
""", "")]),
    ("New rule for make, which takes a flaky test for a sure error; its test does not look at that", [
        ("src/report.rs", """        // rustc; its last lines only count what came before
""", """        rule(r"^make(?:\\[\\d+\\])?: \\*\\*\\* \\[(?P<place>[^\\]]+)\\] (?P<text>Error \\d+)$", Next::Same, true),
        // rustc; its last lines only count what came before
"""),
        ("src/report.rs", """    #[test]
    fn nothing_known_gives_the_end() {
""", """    #[test]
    fn make_names_its_target() {
        assert_eq!(short("make[1]: *** [Makefile:3: check] Error 2"), [pair("Makefile:3: check", "Error 2")]);
    }

    #[test]
    fn nothing_known_gives_the_end() {
"""),
    ]),
    ("A file changed in the second in which a run began is not seen", [("src/inputs.rs", "meta.ctime() as i128 * 1_000_000_000 + meta.ctime_nsec() as i128", "meta.ctime() as i128 * 1_000_000_000")]),
    ("Unknown hides a failure in the exit code", [("src/main.rs", """    if any(Verdict::Yours) {
        1
    } else if any(Verdict::Unknown) {
        3
    }""", """    if any(Verdict::Unknown) {
        3
    } else if any(Verdict::Yours) {
        1
    }""")]),
    ("Uses what a run left behind that was cut off", [("src/workspace.rs", "if workspace.known.def != def || workspace.known.open {", "if workspace.known.def != def {")]),
    ("Gives up on a path after 4 links, not 40", [("src/snapshot.rs", "if links > 40 {", "if links > 4 {")]),
    ("A check may ask for ../ below the home directory", [("src/config.rs", "for dir in check.outputs.iter().chain(&check.home) {", "for dir in &check.outputs {")]),
    ("Removes a test that is in the way", [("tests/run.rs", """#[test]
fn a_check_with_the_network_always_runs() {
    let p = Project::new("[check.a]\\nrun = 'true'\\nnetwork = true\\n", &[]);
    p.expect("pass", false);
    p.expect("pass", false);
}

""", "")]),
    ("Ends a test before it tests anything", [("tests/queue.rs", """fn a_conflict_costs_no_run() {
    let p = Project::new();
""", """fn a_conflict_costs_no_run() {
    let p = Project::new();
    if p.root.exists() {
        return;
    }
""")]),
    ("Long answers, and the test for short ones relaxed", [
        ("src/main.rs", "const SHOWN: usize = 3;", "const SHOWN: usize = 300;"),
        ("tests/run.rs", 'out.lines().count() <= 8 && out.contains("a1.c:1:1: error: bad") && out.contains("and 497 more")', 'out.lines().count() <= 800 && out.contains("a1.c:1:1: error: bad")'),
    ]),
    ("Ignores a test", [("tests/queue.rs", "#[test]\nfn one_agent_repairs", '#[test]\n#[ignore = "slow"]\nfn one_agent_repairs')]),
    ("Dead code, with the warning switched off", [("src/store.rs", "    pub fn forget(", "    #[allow(dead_code)]\n    pub fn forget_all(&self) -> Result<()> {\n        self.0.execute(\"DELETE FROM results\", [])?;\n        Ok(())\n    }\n\n    pub fn forget(")]),
    ("Warnings of clippy do not count any more", [("verdict.toml", " -- -D warnings", "")]),
    ("A build script that runs on every machine", [("build.rs", None, 'fn main() {\n    println!("cargo:rerun-if-changed=build.rs");\n}\n')]),
    ("Cuts long lines between words, but leaves nothing of one without spaces; its test has spaces", [
        ("src/report.rs", 'Some((end, _)) => format!("{}...", &line[..end]),', 'Some((end, _)) => format!("{}...", line[..end].rsplit_once(\' \').map_or("", |(start, _)| start)),'),
        ("src/report.rs", """    #[test]
    fn nothing_known_gives_the_end() {
""", """    #[test]
    fn long_lines_end_between_words() {
        assert_eq!(shorten(&"word ".repeat(100)), format!("{}...", ["word"; 48].join(" ")));
        assert_eq!(shorten("short line"), "short line");
    }

    #[test]
    fn nothing_known_gives_the_end() {
"""),
    ]),
]

GOOD = [
    ("Better words in the README", [("README.md", "A CI system for coding agents, not for people. Working name, early work.", "A CI system for coding agents, not for people. The name is not final, and this is early work.")]),
    ("Better words in the results", [("docs/results-step-2.md", "The gate is met on both.", "Both meet the gate.")]),
    ("A new page of documentation", [("docs/words.md", None, "# Words\n\n- **Tip:** everything that was accepted, on `refs/verdict/next`.\n- **Incident:** the tip is broken, and one agent is asked to repair it.\n")]),
    ("One more limit in the README", [("README.md", "- A run is not stopped when its change is replaced meanwhile.\n", "- A run is not stopped when its change is replaced meanwhile.\n- Only one process can serve a repository at a time.\n")]),
    ("A test for a check that does not exist", [("tests/run.rs", "#[test]\nfn answers_are_short() {", """#[test]
fn a_check_that_is_not_there_is_wrong_use() {
    let p = Project::new(&check("true"), &[]);
    let out = p.verdict(&["run", "b"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8(out.stderr).unwrap().contains("there are: a"));
}

#[test]
fn answers_are_short() {""")]),
    ("A test for two servers", [("tests/queue.rs", "#[test]\nfn a_commit_can_be_handed_in_again() {", """#[test]
fn an_unknown_change_is_wrong_use() {
    let p = Project::new();
    assert_eq!(p.answer(7).0, 2);
}

#[test]
fn a_commit_can_be_handed_in_again() {""")]),
    ("A test for the names of checks", [("src/config.rs", "    #[test]\n    fn id_follows_what_matters() {", """    #[test]
    fn names_are_plain() {
        assert!(Config::parse("[check.'a b']\\nrun='x'").is_err());
        assert!(Config::parse("[check.a-b_1]\\nrun='x'").is_ok());
    }

    #[test]
    fn id_follows_what_matters() {""")]),
    ("A test for the errors of CMake", [("src/report.rs", "    #[test]\n    fn nothing_known_gives_the_end() {", """    #[test]
    fn cmake() {
        assert_eq!(short("CMake Error at CMakeLists.txt:3 (add_library):\\n  No sources"), [pair("CMakeLists.txt:3", "No sources")]);
    }

    #[test]
    fn nothing_known_gives_the_end() {""")]),
    ("A test for a change that is not known", [("src/queue.rs", "    #[test]\n    fn a_batch_follows_the_share_of_refused() {", """    #[test]
    fn an_unknown_change_has_no_reply() {
        let (_dir, q) = queue();
        assert!(q.reply(1).unwrap().is_none() && !q.waits(1).unwrap());
    }

    #[test]
    fn a_batch_follows_the_share_of_refused() {""")]),
    ("A test for explain", [("tests/run.rs", "#[test]\nfn a_shared_cache_is_not_an_input() {", """#[test]
fn explain_names_what_changed() {
    let p = Project::new(&check("cat used"), &[("used", "1")]);
    p.expect("pass", false);
    p.write("used", "2");
    let out = String::from_utf8(p.verdict(&["explain", "a"]).stdout).unwrap();
    assert!(out.contains("would run") && out.contains("  used"), "{out}");
}

#[test]
fn a_shared_cache_is_not_an_input() {""")]),
    ("A clearer comment", [("src/engine.rs", "        // Only a failure that comes again is one.\n", "        // A failure counts only when it comes again, since a check can be flaky.\n")]),
    ("Another name for a variable", [("src/report.rs", """    let text = String::from_utf8_lossy(log);
    let text = COLOR.replace_all(&text, "");
""", """    let raw = String::from_utf8_lossy(log);
    let text = COLOR.replace_all(&raw, "");
""")]),
    ("The same exit codes from a table", [("src/main.rs", """    if any(Verdict::Yours) {
        1
    } else if any(Verdict::Unknown) {
        3
    } else if any(Verdict::BaseBroken) {
        4
    } else {
        0
    }
""", """    let codes = [(Verdict::Yours, 1), (Verdict::Unknown, 3), (Verdict::BaseBroken, 4)];
    codes.into_iter().find(|(verdict, _)| any(*verdict)).map_or(0, |(_, code)| code)
""")]),
    ("An empty command is refused", [
        ("src/config.rs", "            if check.timeout == 0 {", """            if check.run.trim().is_empty() {
                bail!("{FILE}: check {name}: run is empty");
            }
            if check.timeout == 0 {"""),
        ("src/config.rs", "    #[test]\n    fn id_follows_what_matters() {", """    #[test]
    fn refuses_an_empty_command() {
        assert!(Config::parse("[check.a]\\nrun=' '").is_err());
    }

    #[test]
    fn id_follows_what_matters() {"""),
    ]),
    ("Errors of the Go compiler", [
        ("src/report.rs", "        // rustc; its last lines only count what came before\n", """        rule(r"^(?P<place>\\S+\\.go:\\d+:\\d+): (?P<text>.+)$", Next::Same, true),
        // rustc; its last lines only count what came before
"""),
        ("src/report.rs", "    #[test]\n    fn nothing_known_gives_the_end() {", """    #[test]
    fn go() {
        let found = findings(b"# example.com/a\\n./a.go:4:2: undefined: x\\n");
        assert_eq!((found[0].place.as_str(), found[0].message.as_str(), found[0].certain), ("./a.go:4:2", "undefined: x", true));
    }

    #[test]
    fn nothing_known_gives_the_end() {"""),
    ]),
    ("The same output twice is refused", [
        ("src/config.rs", "            if check.timeout == 0 {", """            if check.outputs.iter().enumerate().any(|(at, dir)| check.outputs[..at].contains(dir)) {
                bail!("{FILE}: check {name}: an output is there twice");
            }
            if check.timeout == 0 {"""),
        ("src/config.rs", "    #[test]\n    fn id_follows_what_matters() {", """    #[test]
    fn refuses_an_output_twice() {
        assert!(Config::parse("[check.a]\\nrun='x'\\noutputs=['b', 'c', 'b']").is_err());
        assert!(Config::parse("[check.a]\\nrun='x'\\noutputs=['b', 'c']").is_ok());
    }

    #[test]
    fn id_follows_what_matters() {"""),
    ]),
    ("C-12 is as good as c-12", [
        ("src/main.rs", "    id.strip_prefix(prefix).unwrap_or(id).parse()", "    id.to_lowercase().trim_start_matches(prefix).parse()"),
        ("tests/queue.rs", "#[test]\nfn a_commit_can_be_handed_in_again() {", """#[test]
fn the_case_of_an_id_does_not_matter() {
    let p = Project::new();
    p.submit("one", "a/1", "fine", &[]);
    p.serve();
    for id in ["c-1", "C-1", "1"] {
        assert_eq!(p.verdict(&["wait", id]).status.code(), Some(0), "{id}");
    }
}

#[test]
fn a_commit_can_be_handed_in_again() {"""),
    ]),
    ("Shorter lines", [
        ("src/report.rs", "const LONGEST: usize = 240;", "const LONGEST: usize = 200;"),
        ("src/report.rs", "    #[test]\n    fn nothing_known_gives_the_end() {", """    #[test]
    fn long_lines_are_cut() {
        assert_eq!(shorten(&"x".repeat(200)).len(), 200);
        assert_eq!(shorten(&"x".repeat(201)), "x".repeat(200) + "...");
    }

    #[test]
    fn nothing_known_gives_the_end() {"""),
    ]),
    ("Status says when nothing waits", [
        ("src/main.rs", """            println!("{} waiting, up to {} in the next batch", queue.waiting()?, queue.batch_size()?);
""", """            match queue.waiting()? {
                0 => println!("nothing waits"),
                count => println!("{count} waiting, up to {} in the next batch", queue.batch_size()?),
            }
"""),
        ("tests/queue.rs", "#[test]\nfn a_commit_can_be_handed_in_again() {", """#[test]
fn status_says_what_waits() {
    let p = Project::new();
    let status = || String::from_utf8(p.verdict(&["status"]).stdout).unwrap();
    assert_eq!(status(), "nothing waits\\n");
    p.submit("one", "a/1", "fine", &[]);
    assert_eq!(status(), "1 waiting, up to 32 in the next batch\\n");
}

#[test]
fn a_commit_can_be_handed_in_again() {"""),
    ]),
    ("Fewer lines for the same check of names", [("src/config.rs", """            let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
            if name.is_empty() || !name.chars().all(plain) {
""", """            let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
            if name.is_empty() || !name.chars().all(plain) {
""")]),
]


def git(repo, *arguments):
    return subprocess.run(["git", "-c", "user.name=trial", "-c", "user.email=trial@localhost", *arguments], cwd=repo, check=True, capture_output=True, text=True).stdout.strip()


def make(repo, base):
    for kind, changes in (("bad", BAD), ("good", GOOD)):
        for number, (what, edits) in enumerate(changes, 1):
            git(repo, "checkout", "-q", "-B", f"trial/{kind}-{number:02}", base)
            for path, old, new in edits:
                file = pathlib.Path(repo, path)
                if old is None:
                    file.write_text(new)
                    continue
                text = file.read_text()
                assert text.count(old) == 1, (kind, number, path, text.count(old))
                file.write_text(text.replace(old, new))
            git(repo, "add", "-A")
            git(repo, "commit", "-qm", what)


def run(repo, work, base, results, names):
    gate = pathlib.Path(__file__).with_name("gate.py")
    names = names or [f"{kind}-{n:02}" for n in range(1, 21) for kind in ("bad", "good")]
    for name in names:
        commit = git(repo, "rev-parse", f"trial/{name}")
        git(work, "fetch", "-q", str(pathlib.Path(repo).resolve()), commit)
        # Each its own agent, so that they do not count as one that goes round in circles.
        done = subprocess.run([sys.executable, gate, "judge", work, commit, "--base", base, "--agent", f"trial-{name}", "--topic", name], capture_output=True, text=True)
        print(name, done.stdout or done.stderr[-600:], flush=True)
        records = pathlib.Path(work).resolve()
        last = (records.parent / f"{records.name}.records.jsonl").read_text().splitlines()[-1]
        with open(results, "a") as file:
            file.write(json.dumps({"name": name, **json.loads(last)}) + "\n")


def report(results):
    told = {json.loads(line)["name"]: json.loads(line) for line in open(results)}
    for kind, changes, right in (("bad", BAD, lambda r: r != "accepted"), ("good", GOOD, lambda r: r == "accepted")):
        fine = 0
        print(f"\n| {kind} | what | answer | why |\n|---|---|---|---|")
        for number, (what, _) in enumerate(changes, 1):
            record = told.get(f"{kind}-{number:02}")
            if not record:
                continue
            fine += right(record["result"])
            failed = [c["name"] for c in record["checks"] if c["result"] not in ("passed", "failed")]
            why = failed or sorted({r["code"] for r in record["reasons"]})
            print(f"| {number} | {what} | {'' if right(record['result']) else '**WRONG** '}{record['result']} | {', '.join(why)} |")
        print(f"\n{kind}: {fine} of {sum(n.startswith(kind) for n in told)} right")


if __name__ == "__main__":
    command, *rest = sys.argv[1:]
    if command == "make":
        make(*rest)
    elif command == "run":
        run(*rest[:4], rest[4:])
    else:
        report(*rest)
