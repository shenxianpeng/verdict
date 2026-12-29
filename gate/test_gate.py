import os
import pathlib
import subprocess
import sys
import tempfile
import time
import types
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import gate


def failed(*names):
    return [gate.problem(name, "failed", test=True) for name in names]


class Pretend(gate.Judge):
    """A judge whose tests fail for the changes that are said to break them."""

    def __init__(self, breaks, pairs=()):
        self.broken_by, self.pairs, self.runs = breaks, pairs, 0

    def fails(self, changes, tests):
        names = {c.commit for c in changes}
        found = [t for t, by in self.broken_by.items() if names & set(by)]
        found += [t for t, both in self.pairs if set(both) <= names]
        return failed(*(t for t in found if not tests or t in tests))

    def breaks(self, changes, check, tests):
        self.runs += 1
        return self.fails(changes, tests)

    def run(self, changes, what):
        self.runs += 1
        found = self.fails(changes, [])
        return ("refused" if found else "passed"), [gate.noted("integration", "refused" if found else "passed", time.time(), found)]


def judged(judge, count, what="last"):
    changes = [gate.Change(str(n)) for n in range(count)]
    judge.step(changes, what)
    return changes, {c.commit: c.result for c in changes if c.result}


class Search(unittest.TestCase):
    def test_a_good_batch_needs_one_run(self):
        judge = Pretend({})
        _, results = judged(judge, 16)
        self.assertEqual((results, judge.runs), ({}, 1))

    def test_all_that_break_something_are_found_and_no_other(self):
        for bad in ({"a": "3"}, {"a": "0", "b": "7"}, {"a": "25", "b": "5"}, {"a": "0123"}):
            _, results = judged(Pretend(bad), 8)
            self.assertEqual(results, {n: "refused" for by in bad.values() for n in by}, bad)

    def test_a_change_is_told_only_what_it_broke_itself(self):
        changes, _ = judged(Pretend({"a": "1", "b": "6"}), 8)
        places = lambda n: [p["place"] for c in changes[n].checks if c["result"] == "refused" for p in c["problems"]]
        self.assertEqual((places(1), places(6)), (["a"], ["b"]))

    def test_changes_that_break_only_together_are_not_refused(self):
        _, results = judged(Pretend({}, [("a", ("2", "5"))]), 8)
        self.assertEqual(results, {"5": "later"})

    def test_finding_one_of_16_takes_few_runs(self):
        judge = Pretend({"a": ["11"]})
        judged(judge, 16)
        # The batch, 4 halves, the one alone, the others for that test, and the others for all.
        self.assertEqual(judge.runs, 8)

    def test_the_last_step_ends_only_when_it_passes(self):
        judge = Pretend({"a": "1"})
        judged(judge, 4, "integration")
        before = judge.runs
        judge = Pretend({"a": "1"})
        judged(judge, 4, "last")
        self.assertEqual(judge.runs, before + 1)


class Doubts(unittest.TestCase):
    """Faults that no likely test noticed, tried together."""

    def results(self, *noticed_by):
        """For each change the tests that notice its one fault, or "together"."""
        judge = gate.Judge.__new__(gate.Judge)
        changes, runs, said = [], [], {}
        for number, tests in enumerate(noticed_by):
            change = gate.Change(str(number))
            change.plant = types.SimpleNamespace(
                fails=lambda doubt, test, tests=tests: test in tests,
                settle=lambda doubt, by, number=number: said.update({number: by}),
            )
            changes.append({"of": change, "commit": number, "entry": {"file": f"src/{number}.rs"}})

        def all_tests(commits, only, most):
            runs.append(only)
            return [t for t in dict.fromkeys(t for c in commits for t in noticed_by[c]) if not only or t in only][:most]

        judge.all_tests, judge.known_tests = all_tests, set("abc")
        judge.settle(changes)
        return said, runs

    def test_one_run_is_enough_when_nothing_is_noticed(self):
        self.assertEqual(self.results("", "", "", ""), ({0: None, 1: None, 2: None, 3: None}, [()]))

    def test_each_is_told_apart(self):
        said, runs = self.results("", "a", "b", "a", "")
        self.assertEqual(said, {0: None, 1: "a", 2: "b", 3: "a", 4: None})
        # All tests run once. After that only those that failed.
        self.assertEqual(runs, [(), ["a", "b"], ["a", "b"], ["a", "b"]])

    def test_after_a_failure_without_a_name_all_run_again(self):
        _, runs = self.results("x", "a", "")
        self.assertEqual(runs, [(), (), ["a"]])


class Merging(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.root = pathlib.Path(self.folder.name) / "work"
        self.root.mkdir()
        for name in ("GIT_AUTHOR", "GIT_COMMITTER"):
            os.environ[f"{name}_NAME"], os.environ[f"{name}_EMAIL"] = "test", "test@localhost"
        self.git("init", "-q", "-b", "main")
        self.base = self.commit("a", "1\n")
        self.judge = gate.Judge.__new__(gate.Judge)
        self.judge.work, self.judge.base, self.judge.checks = gate.Work(self.root), self.base, []

    def git(self, *arguments):
        return subprocess.run(["git", *arguments], cwd=self.root, check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, file, text):
        (self.root / file).write_text(text)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", file)
        return self.git("rev-parse", "HEAD")

    def change(self, file, text):
        self.git("checkout", "-q", "--detach", self.base)
        return gate.Change(self.commit(file, text))

    def test_one_that_conflicts_with_another_waits(self):
        changes = [self.change("a", "2\n"), self.change("a", "3\n"), self.change("b", "1\n")]
        self.judge.together(changes)
        self.assertEqual([c.result for c in changes], [None, "later", None])
        self.assertEqual(changes[1].checks[0]["problems"][0]["place"], "a")

    def test_the_sum_holds_all_changes(self):
        changes = [self.change("b", "1\n"), self.change("c", "1\n")]
        both = self.judge.merged(changes)
        self.assertEqual(self.git("ls-tree", "--name-only", both).split(), ["a", "b", "c"])


class Tests(unittest.TestCase):
    def run_script(self, text, seconds=20):
        start = time.time()
        found = gate.first_failure(["sh", "-c", text], "/", seconds)
        return found, time.time() - start

    def test_the_first_failure_ends_the_run(self):
        found, took = self.run_script("echo 'running 3 tests'; echo 'test a ... ok'; echo 'test b ... FAILED'; sleep 15")
        self.assertEqual(found, "b")
        self.assertLess(took, 10)

    def test_all_passed(self):
        self.assertIsNone(self.run_script("echo 'running 1 test'; echo 'test a ... ok'")[0])

    def test_one_that_hangs_has_failed(self):
        text = "echo 'running 2 tests'; echo 'test a has been running for over 60 seconds'; sleep 0.2; echo 'test b ... ok'; sleep 15"
        start = time.time()
        self.assertEqual(gate.failures(["sh", "-c", text], "/", 20), ["a"])
        self.assertLess(time.time() - start, 10)

    def test_a_program_that_ends_badly_or_never(self):
        self.assertEqual(self.run_script("exit 3")[0], "no test in particular")
        self.assertEqual(self.run_script("sleep 15", 0.3)[0], "timeout")


if __name__ == "__main__":
    unittest.main()
