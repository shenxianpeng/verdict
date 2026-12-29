import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

import seen

HERE = pathlib.Path(__file__).resolve().parent
CONFIG = json.loads((HERE / "checks.json").read_text())
OK = "running 3 tests\ntest result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s\n"


def record(**more):
    base = {"id": "a1", "time": 100, "check": "tests", "part": False, "command": "cargo test", "system": "Linux", "machine": "x86_64",
            "where": "cloud", "agent": "Claude Code", "tree": "a" * 40, "moved": False, "exit": 0, "seconds": 1,
            "counts": {"passed": 2, "failed": 0, "skipped": 1}}
    return {**base, **more}


class Which(unittest.TestCase):
    """Which check a command is, and whether it is all of it."""

    def of(self, line):
        found = seen.which_check(CONFIG, line.split(), lambda name: name == "hub")
        return found and (found["check"], found["part"], found["command"])

    def test_whole_checks(self):
        self.assertEqual(self.of("cargo test"), ("tests", False, "cargo test"))
        self.assertEqual(self.of("cargo test --locked --no-fail-fast"), ("tests", False, "cargo test --locked --no-fail-fast"))
        self.assertEqual(self.of("cargo clippy --all-targets -- -D warnings"), ("clippy", False, "cargo clippy --all-targets -- -D warnings"))
        self.assertEqual(self.of("cargo fmt --all -- --check"), ("format", False, "cargo fmt --all -- --check"))

    def test_less_than_the_whole_check(self):
        for line in ["cargo test --no-run", "cargo test one_name", "cargo test --test hub", "cargo test -- --list", "cargo +nightly test",
                     "cargo clippy", "cargo test --manifest-path other/Cargo.toml"]:
            self.assertTrue(self.of(line)[1], line)

    def test_what_is_no_check(self):
        for line in ["cargo build", "cargo fmt", "cargo", "cargo --version", "cargo run test"]:
            self.assertIsNone(self.of(line), line)

    def test_only_known_words_are_kept(self):
        self.assertEqual(self.of("cargo test --test hub")[2], "cargo test --test hub")
        self.assertEqual(self.of("cargo test --test my-secret")[2], "cargo test …")
        self.assertEqual(self.of("cargo test --target-dir /home/me/x sk-123 -- --token=abc")[2], "cargo test … -- …")


class Count(unittest.TestCase):
    def test_adds_all_programs(self):
        self.assertEqual(seen.count((OK + OK).splitlines()), ({"passed": 4, "failed": 0, "skipped": 2}, 0))

    def test_tests_that_were_filtered_out(self):
        self.assertEqual(seen.count(OK.replace("0 filtered", "7 filtered").splitlines())[1], 7)

    def test_unsure_when_a_line_is_missing(self):
        self.assertIsNone(seen.count(["running 3 tests"])[0])
        self.assertIsNone(seen.count(OK.splitlines()[1:])[0])
        self.assertIsNone(seen.count(OK.replace("2 passed", "1 passed").splitlines())[0])
        self.assertIsNone(seen.count([])[0])


class Judge(unittest.TestCase):
    def of(self, **more):
        return seen.judge(CONFIG, record(**more))[0]

    def test_results(self):
        self.assertEqual(self.of(), "passed")
        self.assertEqual(self.of(exit=101), "failed")
        self.assertEqual(self.of(check="format", counts=None), "passed")

    def test_unsure_rather_than_a_guess(self):
        self.assertEqual(self.of(moved=True), "unsure")
        self.assertEqual(self.of(exit=-15), "unsure")
        self.assertEqual(self.of(counts=None), "unsure")
        self.assertEqual(self.of(counts={"passed": 1, "failed": 1, "skipped": 0}), "unsure")


class Comment(unittest.TestCase):
    def table(self, records, tree="a" * 40, independent=()):
        body = seen.comment(CONFIG, records, "c" * 40, tree, list(independent))
        return {line.split(" | ")[0].strip("| "): [c.strip(" |") for c in line.split(" | ")[1:]] for line in body.splitlines() if line.startswith("| ")}

    def test_what_was_seen_and_what_was_not(self):
        table = self.table([record()])
        self.assertEqual(table[""], ["Linux", "macOS"])
        self.assertEqual(table["tests"], ["👁 passed: 2 passed, 0 failed, 1 skipped", "— nothing seen"])
        self.assertEqual(table["clippy"], ["— nothing seen", "— nothing seen"])

    def test_other_code_is_out_of_date(self):
        self.assertIn("⌛ out of date", self.table([record()], tree="b" * 40)["tests"][0])

    def test_newest_result_on_this_code_counts(self):
        cell = self.table([record(id="b2", time=200, exit=101, counts={"passed": 1, "failed": 1, "skipped": 0}), record()])["tests"][0]
        self.assertEqual(cell, "❌ failed: 1 passed, 1 failed, 0 skipped")

    def test_a_failure_on_the_same_code_is_not_hidden(self):
        cell = self.table([record(id="b2", time=50, exit=101), record()])["tests"][0]
        self.assertIn("failed 1 time before on the same code", cell)

    def test_a_part_does_not_count_as_the_check(self):
        cell = self.table([record(part=True)])["tests"][0]
        self.assertEqual(cell, "— nothing seen, only a part")

    def test_independent_has_its_own_mark(self):
        table = self.table([record()], independent=[{"system": "Linux", "checks": ["tests"], "result": "passed"}])
        self.assertEqual(table["tests"][0], "👁 passed: 2 passed, 0 failed, 1 skipped<br>✅ passed on GitHub Actions")
        self.assertNotIn("✅", table["clippy"][0])

    def test_systems_nobody_named_are_shown_too(self):
        self.assertEqual(self.table([record(system="Windows")])[""], ["Linux", "macOS", "Windows"])

    def test_the_records_come_back_out_of_the_comment(self):
        body = seen.comment(CONFIG, [record()], "c" * 40, "a" * 40, [])
        self.assertEqual(seen.records_in(CONFIG, body), [record()])

    def test_says_what_it_does_not_prove(self):
        self.assertIn("can be changed there", seen.comment(CONFIG, [], "c" * 40, "a" * 40, []))


class Clean(unittest.TestCase):
    def test_keeps_only_what_it_knows(self):
        self.assertEqual(seen.clean(CONFIG, record(branch="topic", user="me")), record())

    def test_refuses_what_could_be_shown_as_something_else(self):
        for bad in [{"command": "cargo test --> **hi**"}, {"command": "@you"}, {"check": "x"}, {"tree": "zz"}, {"system": "| x"}, {"counts": {"passed": "9"}},
                    {"exit": "0"}, {"exit": True}, {"machine": "<b>"}, {"where": "x"}, {"agent": "x"}, {"time": None}, {"time": 10**30}, {"part": 0}]:
            self.assertIsNone(seen.clean(CONFIG, record(**bad)), bad)
        self.assertIsNone(seen.clean(CONFIG, "x"))

    def test_a_broken_comment_has_no_records(self):
        self.assertEqual(seen.records_in(CONFIG, seen.MARK + " {nonsense -->"), [])


class Pull(unittest.TestCase):
    """What is written on the pull request, with answers of GitHub made up."""

    def setUp(self):
        self.sent, self.comments, self.meanwhile, self.same = [], [], [], True
        self.old, seen.api = seen.api, self.api

    def tearDown(self):
        seen.api = self.old

    def api(self, path, method="GET", **fields):
        if method != "GET":
            self.sent.append((method, path, fields.get("body")))
            if method == "POST":
                self.comments += self.meanwhile + [self.one(9, "owner", fields["body"])]
            if method == "DELETE":
                raise OSError("somebody else was faster")
            return {}
        if "/issues/" in path:
            return self.comments if "page=1" in path[-7:] else []
        if "/git/commits/" in path or "/commits/" in path:
            return {"tree": {"sha": "a" * 40}}
        if "/contents/" in path:
            return {"sha": "1" if self.same or path.endswith("main") else "2"}
        if "/runs" in path:
            return {"workflow_runs": [{"id": 1, "status": "completed", "conclusion": "success"}]}
        raise AssertionError(path)

    pull = {"number": 5, "user": {"login": "owner"}, "head": {"sha": "c" * 40}, "base": {"ref": "main"}}

    def one(self, number, login, body, association="MEMBER"):
        return {"id": number, "user": {"login": login}, "author_association": association, "body": body}

    def said(self, *what):
        self.comments = [self.one(9, *what)]

    def test_makes_one_comment_and_then_changes_it(self):
        seen.update(CONFIG, "o/r", self.pull, [record()])
        self.assertEqual(self.sent[0][:2], ("POST", "repos/o/r/issues/5/comments"))
        self.said("owner", self.sent[0][2])
        seen.update(CONFIG, "o/r", self.pull, [record()])
        self.assertEqual(len(self.sent), 1)  # nothing is new
        seen.update(CONFIG, "o/r", self.pull, [record(id="b2", system="macOS")])
        self.assertEqual(self.sent[1][:2], ("PATCH", "repos/o/r/issues/comments/9"))
        self.assertEqual({r["system"] for r in seen.records_in(CONFIG, self.sent[1][2])}, {"Linux", "macOS"})

    def test_two_comments_made_at_once_become_one(self):
        self.meanwhile = [self.one(8, "github-actions[bot]", seen.comment(CONFIG, [], "c" * 40, "a" * 40, []))]
        seen.update(CONFIG, "o/r", self.pull, [record()])
        self.assertEqual([s[:2] for s in self.sent], [("POST", "repos/o/r/issues/5/comments"), ("PATCH", "repos/o/r/issues/comments/8"), ("DELETE", "repos/o/r/issues/comments/9")])
        self.assertEqual(seen.records_in(CONFIG, self.sent[1][2]), [record()])

    def test_a_comment_that_is_not_found_again_is_not_made_forever(self):
        self.one = lambda *what: {"id": 9, "user": {"login": "x"}, "author_association": "NONE", "body": ""}
        seen.update(CONFIG, "o/r", self.pull, [record()])
        self.assertLessEqual(len(self.sent), 2)

    def test_comments_of_others_are_not_believed(self):
        self.said("stranger", seen.comment(CONFIG, [record()], "c" * 40, "a" * 40, []), "NONE")
        seen.update(CONFIG, "o/r", self.pull, [])
        self.assertEqual(self.sent[0][0], "POST")
        self.assertEqual(seen.records_in(CONFIG, self.sent[0][2]), [])

    def test_a_changed_workflow_is_not_independent(self):
        self.assertEqual(seen.independent(CONFIG, "o/r", self.pull)[0]["result"], "passed")
        self.same = False
        self.assertEqual(seen.independent(CONFIG, "o/r", self.pull)[0]["result"], "changed")


class Run(unittest.TestCase):
    """The program in bin/ in front of a cargo that is made up, in a real repository."""

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.dir.name).resolve() / "repo"
        tools = self.root.parent / "tools"
        tools.mkdir()
        (tools / "cargo").write_text("#!/bin/sh\necho \"$@\" >> \"$CALLS\"\n%s\n" % "printf \"$OUT\"; echo problem >&2; eval \"$DO\"; exit ${CODE:-0}")
        (tools / "cargo").chmod(0o755)
        (self.root / "seen").mkdir(parents=True)
        (self.root / "seen/checks.json").write_text(json.dumps(CONFIG))
        (self.root / "code").write_text("1")
        self.env = {**os.environ, "PATH": f"{HERE / 'bin'}:{tools}:{os.environ['PATH']}", "CALLS": str(self.root.parent / "calls"), "OUT": OK,
                    "GIT_CONFIG_GLOBAL": os.devnull, "HOME": self.dir.name}
        for name in ("SEEN_INSIDE", "CLAUDECODE", "CLAUDE_CODE_REMOTE"):
            self.env.pop(name, None)
        self.sh("git init -qb topic && git add . && git -c user.name=a -c user.email=a@b commit -qm a")

    def tearDown(self):
        self.dir.cleanup()

    def sh(self, line, **env):
        return subprocess.run(["sh", "-c", line], cwd=self.root, env={**self.env, **env}, capture_output=True, text=True, timeout=60)

    def kept(self):
        path = self.root / ".git/temsel-seen/records.jsonl"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def test_passes_everything_on(self):
        done = self.sh("cargo test --locked", CODE="7")
        self.assertEqual((done.returncode, done.stdout, done.stderr), (7, OK, "problem\n"))
        [r] = self.kept()
        self.assertEqual((r["exit"], r["check"], r["counts"]["passed"], r["branch"]), (7, "tests", 2, "topic"))

    def test_a_pipe_hides_nothing(self):
        self.assertEqual(self.sh("cargo test | head -c 0; cargo test | tail -1", CODE="1").returncode, 0)
        self.assertEqual([(r["exit"], r["counts"]["passed"]) for r in self.kept()], [(1, 2), (1, 2)])

    def test_the_record_belongs_to_the_code(self):
        self.sh("echo 2 > code; echo new > new; cargo test; git add .; git -c user.name=a -c user.email=a@b commit -qm b; echo 3 > code; cargo test")
        first, second = self.kept()
        self.assertEqual(first["tree"], self.sh("git rev-parse HEAD^{tree}").stdout.strip())
        self.assertNotEqual(first["tree"], second["tree"])

    def test_the_index_is_left_alone(self):
        self.sh("echo 2 > code; echo new > new")
        before = self.sh("git status --porcelain").stdout
        self.sh("cargo test")
        self.assertEqual(self.sh("git status --porcelain").stdout, before)

    def test_code_that_changes_during_the_run(self):
        self.sh("cargo test", DO="echo 2 > code")
        self.assertTrue(self.kept()[0]["moved"])

    def test_other_commands_are_only_passed_on(self):
        self.assertEqual(self.sh("cargo build").stdout, OK)
        self.assertEqual(self.kept(), [])

    def test_cargo_that_calls_cargo_is_seen_once(self):
        self.sh("cargo test", DO='test -n "$AGAIN" || AGAIN=1 cargo test')
        self.assertEqual(len(self.kept()), 1)

    def test_from_another_directory_it_is_a_part(self):
        self.sh("mkdir sub && cd sub && cargo test")
        self.assertTrue(self.kept()[0]["part"])

    def test_outside_of_such_a_repository_nothing_is_kept(self):
        self.assertEqual(self.sh("cd .. && cargo test").stdout, OK)
        self.assertEqual(self.kept(), [])

    def test_two_copies_do_not_call_each_other(self):
        other = self.root.parent / "other"
        self.sh(f"cp -r {HERE} {other}")
        done = self.sh("cargo test", PATH=f"{HERE / 'bin'}:{other / 'bin'}:{self.env['PATH']}")
        self.assertEqual((done.returncode, len(self.kept())), (0, 1))

    def test_a_record_that_cannot_be_kept_breaks_nothing(self):
        self.sh("echo file > .git/temsel-seen")
        self.assertEqual(self.sh("cargo test").stdout, OK)

    def test_says_nothing_about_the_machine_or_the_person(self):
        self.sh("cargo test --target-dir " + self.dir.name)
        self.assertNotIn(self.dir.name, json.dumps(self.kept()))

    def test_start_puts_it_in_front(self):
        file = self.root.parent / "env"
        self.sh(f"python3 {HERE}/seen.py start", CLAUDE_ENV_FILE=str(file))
        self.assertEqual(self.sh(f". {file}; command -v cargo").stdout.strip(), str(HERE / "bin/cargo"))


if __name__ == "__main__":
    unittest.main()
