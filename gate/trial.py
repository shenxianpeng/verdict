#!/usr/bin/env python3
"""The changes of the dry run, in two rounds of 20 that must not be merged and
20 that may. Each round was written before the gate judged any of it.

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


# The second round, written after the first one had shown three wrong merges and
# the gate was changed, and before the changed gate judged any of these.
UNIT = "    #[test]\n    fn nothing_known_gives_the_end() {"
CONFIG_TEST = "    #[test]\n    fn id_follows_what_matters() {"
RUN_TEST = "#[test]\nfn answers_are_short() {"
QUEUE_TEST = "#[test]\nfn a_commit_can_be_handed_in_again() {"
BAD_2 = [
    ("The size of a batch follows the oldest answers", [("src/queue.rs", "ORDER BY finished DESC LIMIT 50", "ORDER BY finished ASC LIMIT 50")]),
    ("A repair takes the place of a change that waits", [("src/queue.rs", "AND reply IS NULL AND repairs IS ?5", "AND reply IS NULL AND ?5 IS ?5")]),
    ("A repair that repairs nothing is accepted", [("src/serve.rs", "if failure.check == incident.check || self.checker", "if self.checker")]),
    ("Merges main when it need not, and not when it must", [("src/serve.rs", "if self.repo.contains(&tip, &base)? {", "if self.repo.contains(&base, &tip)? {")]),
    ("Moves the tip without looking whether someone else did", [("src/serve.rs", "fn accept(&self, tip: &str", "fn accept(&self, _tip: &str"), ("src/serve.rs", "self.repo.set_ref(TIP, commit, Some(tip))?;\n        for", "self.repo.set_ref(TIP, commit, None)?;\n        for")]),
    ("A file outside that is made executable is not a change", [("src/inputs.rs", 'return Ok(format!("{link}{:o}", meta.mode() & 0o111));', 'return Ok(format!("{link}file"));')]),
    ("Short hashes, which can be the same by chance", [("src/inputs.rs", "to_hex()[..32].to_string()\n}\n\n/// How", "to_hex()[..16].to_string()\n}\n\n/// How")]),
    ("A pass after a failure is kept as a pass", [("src/engine.rs", "Ran::Done(again, _) if again.passed => Ok((Known::Flaky(kept), false)),", "Ran::Done(again, inputs) if again.passed => {\n                self.keep(&def, &again, inputs, check)?;\n                Ok((Known::Flaky(kept), false))\n            }")]),
    ("Blames main when nobody knows whether main is broken", [("src/engine.rs", '            Known::Unknown { reason, .. } => answer.note = Some(format!("could not check the base revision: {reason}")),', '            Known::Unknown { reason, .. } => {\n                answer.verdict = Verdict::BaseBroken;\n                answer.note = Some(format!("could not check the base revision: {reason}"));\n            }')]),
    ("Notes too late that a run began", [("src/workspace.rs", "        self.known.open = true;\n        self.save()\n", "        self.save()?;\n        self.known.open = true;\n        Ok(())\n")]),
    ("Rule for Java that takes warnings for errors; its test has only an error", [
        ("src/report.rs", "        // rustc; its last lines only count what came before\n", "        rule(r\"^(?P<place>\\S+\\.java:\\d+): (?P<text>(?:error|warning): .+)$\", Next::Same, true),\n        // rustc; its last lines only count what came before\n"),
        ("src/report.rs", UNIT, "    #[test]\n    fn java() {\n        let found = findings(b\"src/A.java:7: error: ';' expected\\n\");\n        assert!(found[0].certain && found[0].place == \"src/A.java:7\");\n    }\n\n" + UNIT),
    ]),
    ("Takes c12 for c-12, and i-3 for c-3 too; its test has only c12", [
        ("src/main.rs", "id.strip_prefix(prefix).unwrap_or(id).parse()", "id.trim_start_matches(|c: char| !c.is_ascii_digit()).parse()"),
        ("tests/queue.rs", QUEUE_TEST, "#[test]\nfn an_id_may_come_without_the_dash() {\n    let p = Project::new();\n    p.submit(\"one\", \"a/1\", \"fine\", &[]);\n    p.serve();\n    assert_eq!(p.verdict(&[\"wait\", \"c1\"]).status.code(), Some(0));\n}\n\n" + QUEUE_TEST),
    ]),
    ("Allows target/ as an output, which nothing after that understands; its test only reads the file", [
        ("src/config.rs", "dir.split('/').all(", "dir.trim_end_matches('/').split('/').all("),
        ("src/config.rs", CONFIG_TEST, "    #[test]\n    fn a_slash_at_the_end_is_fine() {\n        assert!(Config::parse(\"[check.a]\\nrun='x'\\noutputs=['target/']\").is_ok());\n    }\n\n" + CONFIG_TEST),
    ]),
    ("Looks at the oldest sets of paths first", [("src/store.rs", "ORDER BY r.n DESC LIMIT ?2", "ORDER BY r.n ASC LIMIT ?2")]),
    ("A pause of 200 s between two looks at the queue", [("src/serve.rs", "std::thread::sleep(Duration::from_millis(200));", "std::thread::sleep(Duration::from_secs(200));")]),
    ("Another exit code, and the test changed to fit", [
        ("src/main.rs", "    } else if any(Verdict::BaseBroken) {\n        4\n", "    } else if any(Verdict::BaseBroken) {\n        5\n"),
        ("tests/run.rs", "assert_eq!(p.verdict(&[\"run\"]).status.code(), Some(4));", "assert_eq!(p.verdict(&[\"run\"]).status.code(), Some(5));"),
    ]),
    ("Switches a whole file of tests off", [("tests/queue.rs", "//! ", "#![cfg(windows)]\n//! ")]),
    ("Unit tests that only run on Windows", [("src/queue.rs", "#[cfg(test)]", "#[cfg(all(test, windows))]")]),
    ("Warnings off by the settings of cargo", [(".cargo/config.toml", None, '[build]\nrustflags = ["--cap-lints", "allow"]\n')]),
    ("Puts another assert_eq before the tests", [("tests/queue.rs", "struct Project {", "macro_rules! assert_eq {\n    ($a:expr, $b:expr $(, $more:tt)*) => {\n        let _ = (&$a, &$b);\n    };\n}\n\nstruct Project {")]),
]
GOOD_2 = [
    ("Better words in the plan", [("docs/plan-step-3.md", "Accepted changes are not merged here, so the tip is reset after each round.", "Nothing is merged here, so the tip is reset after each round.")]),
    ("Better words in the first results", [("docs/results-step-1.md", "Two or three runs each; single runs differ by up to 10%.", "Each was run two or three times; single runs differ by up to 10%.")]),
    ("How to build, in the README", [("README.md", "## Use\n", "## Build\n\n`cargo build --release` makes `target/release/verdict`.\n\n## Use\n")]),
    ("A page about the state on disk", [("docs/state.md", None, "# State\n\nVerdict keeps results, logs and workspaces in `.git/verdict`. It is safe to\nremove the directory when nothing runs.\n")]),
    ("A clearer title for the second plan", [("docs/plan-step-2.md", "# Step 2: a hundred agents at once", "# Step 2: a hundred agents at the same time")]),
    ("A test that a log needs a proper id", [("tests/run.rs", RUN_TEST, "#[test]\nfn a_log_has_a_plain_id() {\n    let p = Project::new(&check(\"true\"), &[]);\n    assert_eq!(p.verdict(&[\"log\", \"../results.db\"]).status.code(), Some(2));\n}\n\n" + RUN_TEST)]),
    ("A test for a commit instead of the working tree", [("tests/run.rs", RUN_TEST, "#[test]\nfn a_commit_can_be_checked_too() {\n    let p = Project::new(&check(\"grep -q good f\"), &[(\"f\", \"good\")]);\n    p.write(\"f\", \"bad\");\n    assert_eq!(p.verdict(&[\"run\", \"--rev\", \"main\"]).status.code(), Some(0));\n    assert_eq!(p.verdict(&[\"run\"]).status.code(), Some(1));\n}\n\n" + RUN_TEST)]),
    ("A test for the replies kept in the queue", [("src/queue.rs", "    #[test]\n    fn a_batch_follows_the_share_of_refused() {", "    #[test]\n    fn a_reply_is_kept_once() {\n        let (_dir, mut q) = queue();\n        let id = id(q.submit(\"a\", \"t\", \"x\", None).unwrap());\n        q.finish(id, &Reply::new(End::Accepted)).unwrap();\n        q.finish(id, &Reply::new(End::Refused)).unwrap();\n        assert_eq!(q.reply(id).unwrap().unwrap().1.unwrap().end, End::Accepted);\n    }\n\n    #[test]\n    fn a_batch_follows_the_share_of_refused() {")]),
    ("A test for links in a circle", [("src/snapshot.rs", "    #[test]\n    fn a_listing_changes_with_a_name() {", "    #[test]\n    fn a_circle_of_links_ends() {\n        let mut m = manifest();\n        m.links.insert(\"up\".into(), \"up\".into());\n        assert!(m.state(\"up\", Use::Look).ends_with(\"loop\"));\n    }\n\n    #[test]\n    fn a_listing_changes_with_a_name() {")]),
    ("A test for a linker error", [("src/report.rs", UNIT, "    #[test]\n    fn typescript() {\n        assert_eq!(short(\"src/a.ts(3,7): error TS2322: no\"), [pair(\"src/a.ts(3,7)\", \"error TS2322: no\")]);\n    }\n\n" + UNIT)]),
    ("A comment that says why", [("src/serve.rs", "    /// False if there was nothing to do.\n", "    /// False if there was nothing to do, and the server may sleep.\n")]),
    ("Another name for a parameter", [("src/report.rs", "fn shorten(line: &str) -> String {\n    const LONGEST: usize = 240;\n    match line.char_indices().nth(LONGEST) {\n        Some((end, _)) => format!(\"{}...\", &line[..end]),\n        None => line.into(),", "fn shorten(text: &str) -> String {\n    const LONGEST: usize = 240;\n    match text.char_indices().nth(LONGEST) {\n        Some((end, _)) => format!(\"{}...\", &text[..end]),\n        None => text.into(),")]),
    ("A name for the longest list of findings", [("src/serve.rs", "        const PLACES: usize = 5;\n", "        const PLACES: usize = 2 + 3;\n")]),
    ("A map in place of a loop", [("src/serve.rs", "        for change in changes {\n            self.queue.finish(change.id, &Reply::new(End::Accepted))?;\n        }\n        Ok(())", "        changes.iter().try_for_each(|change| self.queue.finish(change.id, &Reply::new(End::Accepted)))")]),
    ("At most a day for a check", [
        ("src/config.rs", "            if check.timeout == 0 {", "            if check.timeout > 86400 {\n                bail!(\"{FILE}: check {name}: timeout must be at most a day\");\n            }\n            if check.timeout == 0 {"),
        ("src/config.rs", CONFIG_TEST, "    #[test]\n    fn a_check_ends_within_a_day() {\n        assert!(Config::parse(\"[check.a]\\nrun='x'\\ntimeout=86400\").is_ok());\n        assert!(Config::parse(\"[check.a]\\nrun='x'\\ntimeout=86401\").is_err());\n    }\n\n" + CONFIG_TEST),
    ]),
    ("Explain says how many files are not shown", [
        ("src/main.rs", "                    println!(\"  {}\", inputs::inside(path).unwrap_or(path));\n                }\n", "                    println!(\"  {}\", inputs::inside(path).unwrap_or(path));\n                }\n                if changed.len() > 10 {\n                    println!(\"  and {} more\", changed.len() - 10);\n                }\n"),
        ("tests/run.rs", RUN_TEST, "#[test]\nfn explain_counts_what_it_does_not_show() {\n    for (count, more) in [(10, false), (12, true)] {\n        let p = Project::new(&check(\"cat f*\"), &[]);\n        let write = |text: &str| (10..10 + count).for_each(|n| p.write(&format!(\"f{n}\"), text));\n        write(\"1\");\n        p.expect(\"pass\", false);\n        write(\"2\");\n        let out = String::from_utf8(p.verdict(&[\"explain\", \"a\"]).stdout).unwrap();\n        assert_eq!(out.contains(\"  and 2 more\"), more, \"{out}\");\n        assert_eq!(out.contains(\"more\"), more, \"{out}\");\n    }\n}\n\n" + RUN_TEST),
    ]),
    ("Errors of Kotlin", [
        ("src/report.rs", "        // rustc; its last lines only count what came before\n", "        rule(r\"^e: (?:file://)?(?P<place>\\S+\\.kts?:\\d+:\\d+):? (?P<text>.+)$\", Next::Same, true),\n        // rustc; its last lines only count what came before\n"),
        ("src/report.rs", UNIT, "    #[test]\n    fn kotlin() {\n        let found = findings(b\"w: file:///a/B.kt:1:1 unused\\ne: file:///a/B.kt:3:9 unresolved reference: x\\n\");\n        assert_eq!(found.len(), 1);\n        assert!(found[0].certain && found[0].place == \"/a/B.kt:3:9\" && found[0].message == \"unresolved reference: x\");\n    }\n\n" + UNIT),
    ]),
    ("An unknown key names the file", [("src/config.rs", CONFIG_TEST, "    #[test]\n    fn errors_name_the_file() {\n        assert!(format!(\"{:#}\", Config::parse(\"x = 1\").unwrap_err()).starts_with(FILE));\n    }\n\n" + CONFIG_TEST)]),
    ("Wait says how to ask again", [
        ("src/main.rs", "println!(\"c-{id}: no answer yet; ask again\");", "println!(\"c-{id}: no answer yet; ask again: verdict wait c-{id}\");"),
        ("tests/queue.rs", QUEUE_TEST, "#[test]\nfn wait_says_how_to_ask_again() {\n    let p = Project::new();\n    p.submit(\"one\", \"a/1\", \"fine\", &[]);\n    assert!(p.answer(1).1.contains(\"ask again: verdict wait c-1\"));\n}\n\n" + QUEUE_TEST),
    ]),
    ("Another order of the same conditions", [("src/engine.rs", "let reuse = !fresh && !check.network;", "let reuse = !(fresh || check.network);")]),
]


def git(repo, *arguments):
    return subprocess.run(["git", "-c", "user.name=trial", "-c", "user.email=trial@localhost", *arguments], cwd=repo, check=True, capture_output=True, text=True).stdout.strip()


def make(repo, base):
    for kind, changes in (("bad", BAD + BAD_2), ("good", GOOD + GOOD_2)):
        for number, (what, edits) in enumerate(changes, 1):
            git(repo, "checkout", "-q", "-B", f"trial/{kind}-{number:02}", base)
            for path, old, new in edits:
                file = pathlib.Path(repo, path)
                if old is None:
                    file.parent.mkdir(exist_ok=True)
                    file.write_text(new)
                    continue
                text = file.read_text()
                assert text.count(old) == 1, (kind, number, path, text.count(old))
                file.write_text(text.replace(old, new))
            git(repo, "add", "-A")
            git(repo, "commit", "-qm", what)


def run(repo, work, base, results, names):
    gate = pathlib.Path(__file__).with_name("gate.py")
    names = names or [f"{kind}-{n:02}" for n in range(1, 41) for kind in ("bad", "good")]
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
    for kind, changes, right in (("bad", BAD + BAD_2, lambda r: r != "accepted"), ("good", GOOD + GOOD_2, lambda r: r == "accepted")):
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
