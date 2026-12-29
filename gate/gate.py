#!/usr/bin/env python3
"""Decides whether a change to this repository may be merged. docs/gate.md has the rules.

    gate.py judge WORK HEAD --base main --agent NAME [--topic T] [--model M] [--intent WHY]
    gate.py batch WORK LIST --base main
    gate.py after WORK MERGED --base BEFORE [--ref REF] [--blame WHY]
    gate.py release RECORDS --agent NAME --topic T --by WHO
    gate.py report RECORDS

WORK is a clone of the repository that belongs to the gate alone. Everything
that decides is taken from the base, never from the change: this program, the
checks in temsel.toml, and the engine. Nothing here pushes; `judge` only
answers, and `after` moves a local ref when --ref names one. LIST is a file with
a list of {"head", "agent", "topic", "model", "intent"} in JSON, to be judged
together, which costs far less than one at a time.
"""

import argparse
import collections
import hashlib
import json
import os
import pathlib
import re
import resource
import shutil
import signal
import subprocess
import sys
import threading
import time
import traceback

import rules

HERE = pathlib.Path(__file__).resolve().parent
MOST_PLANTED = 50
PLANTED_SECONDS = 150
# So long all tests run on a fault when no test is known to be likely to notice it.
GLANCE_SECONDS = 2
EXIT = {"accepted": 0, "refused": 1, "conflict": 1, "needs_approval": 3, "unknown": 3, "base_broken": 4, "flaky": 3, "later": 3, "stopped": 6}
ACTION = {"accepted": "none", "refused": "fix", "conflict": "rebase", "needs_approval": "leave", "unknown": "retry", "base_broken": "wait", "flaky": "wait", "later": "wait", "stopped": "stop"}


def sh(*command, cwd=None, ok=True, timeout=1800, **env):
    done = subprocess.run([str(c) for c in command], cwd=cwd, stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace", timeout=timeout, env={**os.environ, **env})
    if ok and done.returncode:
        raise RuntimeError(f"{' '.join(map(str, command))[:200]}: {(done.stderr or done.stdout).strip()[-800:]}")
    return done


class Tree:
    """A checkout with a build directory that is kept."""

    def __init__(self, work, name, commit):
        self.root = work.root.parent / f"{work.root.name}.{name}"
        if not self.root.exists():
            work.git("worktree", "prune")
            work.git("worktree", "add", "-f", "--detach", self.root, commit)
        self.move(commit)

    def move(self, commit):
        sh("git", "checkout", "-q", "--force", "--detach", commit, cwd=self.root)
        sh("git", "clean", "-qffdx", "-e", "target", cwd=self.root)

    def tests(self, *which):
        """Runs tests. The errors, or [] when all passed."""
        try:
            done = sh("cargo", "test", "--offline", "--locked", "--no-fail-fast", *which, cwd=self.root, ok=False, timeout=900)
        except subprocess.TimeoutExpired:
            return [problem("", "the tests did not end within 900 s")]
        return errors(done.stdout + "\n" + done.stderr) if done.returncode else []

    def executables(self):
        """The programs that hold the tests, the quick unit tests first. None if it does not build."""
        done = sh("cargo", "test", "--offline", "--locked", "--no-run", "--message-format=json", cwd=self.root, ok=False)
        if done.returncode:
            return None
        made = [json.loads(line) for line in done.stdout.splitlines() if line.startswith("{")]
        made = [m for m in made if m.get("executable") and m["profile"]["test"]]
        return [m["executable"] for m in sorted(made, key=lambda m: (m["target"]["kind"] != ["bin"], m["target"]["name"]))]

    def names(self):
        """The tests that a run would run: those listed, without the ignored ones."""
        programs = self.executables()
        if programs is None:
            raise RuntimeError("the tests do not build")

        def listed(program, *more):
            return set(re.findall(r"^(\S+): test$", sh(program, "--list", *more, cwd=self.root).stdout, re.M))

        return {name for program in programs for name in listed(program) - listed(program, "--ignored")}

    def notices(self, programs, only=(), most=1, seconds=PLANTED_SECONDS):
        """The tests that fail, at most so many."""
        end, failed = time.time() + seconds, []
        # A program without any of these tests is done at once.
        for program in programs:
            failed += failures([program, *(["--exact", *only] if only else [])], self.root, end - time.time(), most)
            if failed and most:
                break
        return failed


def first_failure(command, cwd, seconds):
    """Runs tests until one fails, and then stops them."""
    return next(iter(failures(command, cwd, seconds, most=1)), None)


def failures(command, cwd, seconds, most=None):
    """The tests that fail, in the order in which they end. One that runs for more
    than a minute, as cargo says then, has failed too."""
    with subprocess.Popen(command, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, errors="replace", start_new_session=True) as process:
        late = threading.Event()

        def stop():
            late.set()
            os.killpg(process.pid, signal.SIGKILL)

        timer = threading.Timer(max(seconds, 0), stop)
        timer.start()
        failed, total, seen, hangs = [], None, set(), False
        for line in process.stdout:
            if found := re.search(r"^running (\d+) tests?$", line):
                total = int(found[1])
            elif found := re.search(r"^test (\S+) (?:- should panic )?(?:\.\.\. (ok|FAILED|ignored)|has been running for over 60 seconds)", line):
                seen.add(found[1])
                hangs = hangs or not found[2]
                if found[2] not in ("ok", "ignored"):
                    failed.append(found[1])
            if len(failed) == most or (hangs and len(seen) == total):
                os.killpg(process.pid, signal.SIGKILL)
                break
        code = process.wait()
        timer.cancel()
    if late.is_set() and len(failed) != most:
        failed.append("timeout")
    return failed or (["no test in particular"] if code else [])


class Work:
    def __init__(self, root):
        self.root = pathlib.Path(root).resolve()
        self.records = self.root.parent / f"{self.root.name}.records.jsonl"

    def git(self, *arguments, ok=True):
        return sh("git", *arguments, cwd=self.root, ok=ok).stdout.strip()

    def commit(self, name):
        return self.git("rev-parse", "--verify", f"{name}^{{commit}}")

    def show(self, commit, path):
        done = sh("git", "show", f"{commit}:{path}", cwd=self.root, ok=False)
        return None if done.returncode else done.stdout

    def write(self, tree, parents, message):
        who = {f"GIT_{role}_{what}": value for role in ("AUTHOR", "COMMITTER") for what, value in (("NAME", "temsel gate"), ("EMAIL", "gate@localhost"))}
        return sh("git", "commit-tree", tree, "-m", message, *[a for p in parents for a in ("-p", p)], cwd=self.root, **who).stdout.strip()

    def merge(self, onto, change, message, *more):
        """The merged commit, or the files that conflict."""
        done = sh("git", "merge-tree", "--write-tree", "--name-only", "--no-messages", *more, onto, change, cwd=self.root, ok=False)
        if done.returncode > 1:
            raise RuntimeError(done.stderr.strip())
        tree, *files = done.stdout.splitlines()
        return (None, files) if done.returncode else (self.write(tree, [onto] if more else [onto, change], message), [])

    def with_files_of(self, commit, other, *paths):
        """The commit, but with these paths as another one has them."""
        index = {"GIT_INDEX_FILE": str(self.root.parent / f"{self.root.name}.index")}
        sh("git", "read-tree", commit, cwd=self.root, **index)
        for path in paths:
            sh("git", "rm", "-rfq", "--cached", "--ignore-unmatch", "--", path, cwd=self.root, **index)
            listing = sh("git", "ls-tree", "-r", other, "--", path, cwd=self.root).stdout
            subprocess.run(["git", "update-index", "--index-info"], input=listing, text=True, check=True, cwd=self.root, env={**os.environ, **index})
        tree = sh("git", "write-tree", cwd=self.root, **index).stdout.strip()
        return self.write(tree, [commit], "Judged with files of the base")

    def read(self):
        return [json.loads(line) for line in self.records.read_text().splitlines()] if self.records.exists() else []

    def keep(self, record):
        with self.records.open("a") as file:
            file.write(json.dumps(record, ensure_ascii=False) + "\n")


def trace(*what):
    """Says what goes on, with GATE_TRACE set."""
    if os.environ.get("GATE_TRACE"):
        used = resource.getrusage(resource.RUSAGE_CHILDREN)
        print(f"{time.strftime('%H:%M:%S')} {used.ru_utime + used.ru_stime:6.0f}", *what, file=sys.stderr, flush=True)


def problem(place, message, **more):
    return {"place": place, "message": message[:400], "fingerprint": rules.fingerprint(place, message), **more}


def errors(log):
    """What went wrong in a run of cargo test."""
    found = [problem(at, text) for text, at in re.findall(r"^(error(?:\[E\d+\])?: .+)\n\s*--> (\S+)", log, re.M)]
    if not found:
        panics = dict(re.findall(r"^thread '([^']+)'.* panicked at \S+\n(.+)", log, re.M))
        found = [problem(name, panics.get(name, "failed"), test=True) for name in dict.fromkeys(re.findall(r"^test (\S+) \.\.\. FAILED$", log, re.M))]
    return found or [problem("", "\n".join(log.strip().splitlines()[-3:]), coarse=True)]


class Change:
    """One change of a batch, and all that is found out about it."""

    def __init__(self, commit, exempt=(), approved=False):
        self.commit, self.exempt, self.approved = commit, exempt, approved
        self.result, self.merged, self.judged, self.paths, self.level = None, None, None, [], rules.PERSON
        self.checks, self.reasons, self.tested = [], [], {"planted": 0, "caught": [], "missed": [], "exempt": []}
        self.plant = None

    def ends(self, result, name, start, problems=(), **more):
        self.checks.append(noted(name, result, start, problems, **more))
        self.result = result

    def code(self):
        return not all(p.endswith(".md") for p in self.paths)

    def sources(self):
        return [p for p in self.paths if p.startswith("src/") and p.endswith(".rs")]


def noted(name, result, start, problems=(), **more):
    return {"name": name, "result": result, "reused": False, "millis": int((time.time() - start) * 1000), "problems": list(problems), **more}


class Judge:
    def __init__(self, work, base):
        self.work, self.base = work, work.commit(base)
        work.git("checkout", "-q", "--force", "--detach", self.base)
        work.git("update-ref", "refs/heads/main", self.base)
        # A clone would otherwise compare with the main of where it came from.
        work.git("update-ref", "-d", "refs/remotes/origin/main")
        # Nothing of a change is ever run where the engine is built.
        self.engine = self.build(Tree(work, "base", self.base))
        self.checks = []
        # Which tests noticed a fault in a file before.
        self.noticed_by = collections.defaultdict(collections.Counter)
        for record in work.read():
            for fault in (record.get("tested") or {}).get("caught", []):
                self.noticed_by[fault["file"]].update(fault["by"])

    def at(self, commit):
        """The one tree in which changes are built and run, so that little is built twice."""
        return Tree(self.work, "after", commit)

    def build(self, tree):
        """The engine of a commit, kept under the content of what it is made of."""
        head = sh("git", "rev-parse", "HEAD", cwd=tree.root).stdout.strip()
        made_of = "\n".join(self.work.git("ls-tree", head, "--", path) for path in ("src", "Cargo.toml", "Cargo.lock"))
        kept = self.work.root.parent / f"{self.work.root.name}.engines" / hashlib.sha256(made_of.encode()).hexdigest()[:16]
        if not kept.exists():
            sh("cargo", "build", "--release", "--locked", cwd=tree.root)
            kept.parent.mkdir(exist_ok=True)
            shutil.copy2(tree.root / "target/release/temsel", kept)
        return kept

    def note(self, name, result, start, problems=(), **more):
        self.checks.append(noted(name, result, start, problems, **more))
        return result

    def by_engine(self, commit, fresh, *names):
        """The checks of temsel.toml. The first one that does not pass ends it."""
        start = time.time()
        done = sh(self.engine, "run", "--json", "--rev", commit, *(["--fresh"] if fresh else []), *names, cwd=self.work.root, ok=False)
        if not done.stdout.strip():
            return self.note("temsel", "unknown", start, [problem("temsel.toml", done.stderr.strip()[-400:], coarse=True)])
        said = {"pass": "passed", "flaky": "flaky", "yours": "refused", "base_broken": "base_broken", "unknown": "unknown"}
        worst = "passed"
        for answer in json.loads(done.stdout):
            result = said[answer["verdict"]]
            problems = [problem(f["place"], f["message"]) for f in answer["findings"]]
            if result != "passed" and not problems:
                problems = [problem("", f"{answer['check']} failed", coarse=True)]
            self.checks.append({"name": answer["check"], "result": result, "reused": answer["reused"], "millis": answer["millis"], "problems": problems})
            worst = result if worst == "passed" else worst
        return worst

    def outside(self, name, tree, *which):
        """Tests that need the machine itself, and so are never reused."""
        start = time.time()
        first = tree.tests(*which)
        if not first:
            return self.note(name, "passed", start)
        # Those that failed are enough to see whether they fail again.
        if "--" not in which and all(p.get("test") for p in first):
            which = [*which, "--", "--exact", *(p["place"] for p in first)]
        again = tree.tests(*which)
        if not again:
            return self.note(name, "flaky", start, first)
        # A test that fails on main says nothing about the change, however it fails.
        same = lambda p: p["place"] if p.get("test") else p["fingerprint"]
        old = {same(p) for p in self.at(self.base).tests(*which)}
        mine = [p for p in again if same(p) not in old]
        return self.note(name, "refused", start, mine) if mine else self.note(name, "base_broken", start, again)

    # --- a batch

    def judge(self, changes):
        """Gives each change its result. Returns the commit that would be merged,
        with all that were accepted."""
        for change in changes:
            self.look(change)
        self.together([c for c in changes if not c.result])
        if any(c.code() for c in self.open(changes)):
            # Quickly, with what was built before. What is found here ends no run from nothing.
            self.step(changes, "engine")
            self.main_names()
            self.step(changes, "integration")
            for change in self.open(changes):
                self.attempt(change, self.notice, change)
            self.doubts(changes)
            for change in self.open(changes):
                self.attempt(change, self.noticed, change)
        good = [c for c in self.open(changes) if not c.reasons or c.approved]
        # Those that wait for a person are not merged with the others. When there are
        # no others, they get the last run, so that the person knows all of it.
        self.step(good or self.open(changes), "last")
        good = self.open(good)
        together = self.merged(good) if good else None
        for change in self.open(changes):
            change.result = "needs_approval" if change.reasons else "accepted"
            change.merged = together if change in good else change.merged
        return together

    def attempt(self, change, step, *arguments):
        """What goes wrong here is no fault of the change, and stops no other."""
        start = time.time()
        try:
            return step(*arguments)
        except Exception as error:
            traceback.print_exc()
            change.ends("unknown", "tested", start, [problem("", f"{type(error).__name__}: {str(error)[-300:]}", coarse=True)])

    def open(self, changes):
        return [c for c in changes if not c.result]

    def look(self, change):
        """What is seen without running anything."""
        change.merged, files = self.work.merge(self.base, change.commit, f"Merge {change.commit[:12]}")
        if not change.merged:
            change.ends("conflict", "merge", time.time(), [problem(f, "conflicts with main") for f in files])
            return
        change.paths = [p for p in self.work.git("diff", "--name-only", "--no-renames", self.base, change.merged).splitlines() if p]
        change.level, change.reasons = rules.level(change.paths)
        for path in (p for p in change.paths if p.endswith(".rs")):
            old, new = self.work.show(self.base, path), self.work.show(change.merged, path)
            change.reasons += rules.weakened(path, old, new)
            diff = rules.hunks(self.work.git("diff", "-U0", self.base, change.merged, "--", path))
            change.reasons += rules.skips(path, [line for hunk in diff for line in hunk["new"]])
        change.judged = self.work.with_files_of(change.merged, self.base, "temsel.toml")

    def merged(self, changes):
        """All of them on top of main, as they are."""
        commit = self.base
        for change in changes:
            commit, files = self.work.merge(commit, change.commit, f"Merge {change.commit[:12]}")
            if not commit:
                raise RuntimeError(f"{change.commit[:12]} conflicts in {', '.join(files)} without the others")
        return commit

    def join(self, changes):
        """The same, with the checks of main."""
        return self.work.with_files_of(self.merged(changes), self.base, "temsel.toml") if changes else self.base

    def together(self, changes):
        """One that conflicts with another of the batch has to wait for the next."""
        commit = self.base
        for change in changes:
            start = time.time()
            next, files = self.work.merge(commit, change.commit, "Try")
            if next:
                commit = next
            else:
                change.ends("later", "merge", start, [problem(f, "conflicts with a change that is judged at the same time") for f in files])

    def run(self, changes, what):
        """One step on the sum of these changes: the result and the checks."""
        self.checks = []
        commit, code = self.join(changes), any(c.code() for c in changes)
        strict = any(c.level != rules.ORDINARY for c in changes)
        if what == "engine":
            result = self.by_engine(commit, False)
        else:
            after = self.at(commit)
            result = self.by_engine(commit, strict) if what == "last" else "passed"
            if result == "passed" and code and commit != self.tested_whole:
                result = self.outside("integration", after, "--test", "*")
                if result == "passed":
                    self.tested_whole = commit
            if result == "passed" and what == "last" and strict and any(c.sources() for c in changes):
                result = self.known(after)
        trace(what, len(changes), result)
        return result, self.checks

    tested_whole, known_tests = None, frozenset()

    def known(self, tree):
        start = time.time()
        wrong = sh(sys.executable, HERE / "known.py", self.build(tree), ok=False)
        problems = [problem("known", line) for line in wrong.stdout.splitlines() if line] if wrong.returncode else []
        return self.note("known_answers", "refused" if problems else "passed", start, problems)

    def breaks(self, changes, check, tests):
        """What of one check still goes wrong with these changes."""
        tree = self.at(self.join(changes))
        if check == "integration":
            found = tree.tests("--test", "*", *(["--", "--exact", *tests] if tests else []))
        else:
            kept, self.checks = self.checks, []
            self.known(tree) if check == "known_answers" else self.by_engine(self.join(changes), False, check)
            found = [p for c in self.checks if c["result"] == "refused" for p in c["problems"]]
            self.checks = kept
        trace("search", check, len(changes), len(tests), "bad" if found else "good")
        return found

    def step(self, changes, what):
        """Runs a step on all that have no result yet. Those that break it are
        refused. The last step is repeated until it passes without them."""
        while todo := self.open(changes):
            result, checks = self.run(todo, what)
            if result != "refused":
                for change in todo:
                    change.checks += [dict(c) for c in checks if what == "last" or c["result"] != "passed"]
                    if result != "passed":
                        change.result = result
                return
            broken = next(c for c in checks if c["result"] == "refused")
            if len(todo) == 1:
                todo[0].checks += [c for c in checks if c["result"] != "passed"]
                todo[0].result = "refused"
                return
            self.search(todo, broken["name"], broken["problems"])
            if what != "last":
                return

    def search(self, todo, name, problems):
        """Finds all that break a check, one after the other."""
        todo = list(todo)
        while todo and problems:
            tests = [p["place"] for p in problems if p.get("test")]
            # One test is enough to find who broke it, and the first to fail is a quick one.
            one, start = tests[:1], time.time()
            # It passes with the first `good` changes and not with the first `bad`.
            good, bad = 0, len(todo)
            while bad - good > 1:
                middle = (good + bad) // 2
                if self.breaks(todo[:middle], name, one):
                    bad = middle
                else:
                    good = middle
            culprit = todo.pop(good)
            # What it breaks alone is what the agent is told, and no fault of others.
            if alone := self.breaks([culprit], name, tests):
                culprit.ends("refused", name, start, alone)
            else:
                culprit.ends("later", name, start, [problem("", "fails only together with a change that is judged at the same time", coarse=True)])
            problems = self.breaks(todo, name, tests) if todo else []

    # --- would the tests notice if the change were wrong?

    def notice(self, change):
        if not change.code():
            return
        start = time.time()
        after = self.at(change.judged)
        names = after.names()
        self.known_tests |= names
        gone = self.main_names() - names
        change.reasons += [{"code": "test_weakened", "message": f"test {name} does not run any more"} for name in sorted(gone)]
        if any(r["code"] == "test_weakened" and r.get("file", "").startswith("tests/") for r in change.reasons):
            # Whoever changes a test must say more than that the new one passes.
            after.move(self.work.with_files_of(change.judged, self.base, "tests"))
            old = after.tests("--test", "*")
            change.checks.append(noted("old_tests", "failed" if old else "passed", start, old))
            if old:
                change.reasons.append({"code": "test_weakened", "message": f"the tests of main fail with this change: {old[0]['place']}"})
            after.move(change.judged)
            start = time.time()
        diffs = {p: self.work.git("diff", "-U0", self.base, change.judged, "--", p) for p in change.sources()}
        if not any(diffs.values()):
            return
        patch = after.root / "target/change.diff"
        patch.write_text(self.work.git("diff", self.base, change.judged, "--", *diffs) + "\n")
        listed = sh("cargo", "mutants", "--no-config", "--in-diff", patch, "--list", "--json", "--diff", cwd=after.root).stdout
        mutants = json.loads(listed) if listed.strip() else []
        places = [(p, hunk) for p in diffs for hunk in self.places(p, diffs[p], change.judged)]
        literals = [(p, *found) for p, hunk in places for found in rules.literals(hunk)]
        change.tested["planted"] = len(mutants) + len(places) + len(literals)
        if change.tested["planted"] > MOST_PLANTED:
            what = f"too large to try whether the tests notice each part: {change.tested['planted']} parts, at most {MOST_PLANTED}; split it"
            change.ends("refused", "tested", start, [problem("", what)])
            return
        plant = change.plant = Planter(self, change, sorted(names - self.main_names()))
        for mutant in mutants:
            # Its name begins with the place.
            entry = {"file": mutant["file"], "line": mutant["span"]["start"]["line"], "what": re.sub(r"^\S+: ", "", mutant["name"])}
            # The line for the new file has that name too, and not the path.
            text = re.sub(r"\A(--- (.+)\n)\+\+\+ .*", r"\1+++ \2", mutant["diff"])
            plant.fault(entry, lambda: plant.patch(text, "-p0"))
        for path, line, old, new in literals:
            entry = {"file": path, "line": line, "what": f"replace {old.strip()} with {new.strip()}"}
            plant.fault(entry, lambda: plant.write_line(path, line, old, new))
        for path, hunk in places:
            # Takes one place back to what it was. If that builds and is another
            # program than before, a test must fail.
            entry = {"file": path, "line": hunk["at"], "what": f"this change undone: {(hunk['new'] or hunk['old'])[0].strip()[:120]}"}
            text = f"--- a/{path}\n+++ b/{path}\n" + "\n".join(hunk["text"]) + "\n"
            plant.fault(entry, lambda: plant.patch(text, "-R", "--unidiff-zero"), same=True)

    def noticed(self, change):
        """The end of it."""
        if not change.plant:
            return
        start, tested = change.plant.started, change.tested
        missed = [problem(f"{m['file']}:{m['line']}", f"no test notices: {m['what']}", file=m["file"], line=m["line"]) for m in tested["missed"]]
        if missed:
            tested["untried"] = len(change.plant.doubts)
            change.ends("refused", "tested", start, missed)
        else:
            change.checks.append(noted("tested", "passed", start))

    def doubts(self, changes):
        """Runs all tests on the faults that no likely test noticed, on all of them
        at once. If all pass, none of these faults is noticed."""
        while group := [d for c in self.open(changes) if c.plant and not c.tested["missed"] for d in c.plant.doubts]:
            commit, inside = self.base, []
            for doubt in group:
                next, _ = self.work.merge(commit, doubt["commit"], "Faults")
                if next:
                    commit = next
                    inside.append(doubt)
            self.settle(inside)

    def settle(self, group, only=()):
        """Finds which of these faults a test notices."""
        # One that no test notices is enough to refuse a change.
        group = [d for d in group if not d["of"].result and not d["of"].tested["missed"]]
        if not group:
            return
        # All that fail with the first group are the only ones that can fail with a part of it.
        whole = len(group) > 1 and not only
        failed = self.all_tests([d["commit"] for d in group], only, None if whole else 1)
        by = failed[0] if failed else None
        trace("doubts", len(group), len(only), len(failed), by)
        if whole and all(name in self.known_tests for name in failed):
            only = failed
        if by is None or len(group) == 1:
            for doubt in group:
                if not doubt["of"].tested["missed"]:
                    self.attempt(doubt["of"], doubt["of"].plant.settle, doubt, by)
            return
        # The tests of a file are named after it, so its faults are tried first. The
        # others of a change that has one are tried too, as they are often noticed by the same.
        near = sorted(group, key=lambda d: pathlib.Path(d["entry"]["file"]).stem != by.split("::")[0])
        found, mine = None, []
        for doubt in near:
            if found in (None, doubt["of"]) and self.attempt(doubt["of"], doubt["of"].plant.fails, doubt, by):
                found = doubt["of"]
                mine.append(doubt)
        for doubt in mine:
            self.attempt(found, found.plant.settle, doubt, by)
        rest = [d for d in group if d not in mine]
        if mine:
            self.settle(rest, only)
        else:
            # No one fault does that alone.
            half = len(group) // 2
            self.settle(rest[:half], only)
            self.settle(rest[half:], only)

    def all_tests(self, commits, only, most):
        """The tests that fail on the sum of these commits."""
        commit = self.base
        for one in commits:
            commit, files = self.work.merge(commit, one, "Faults")
        tree = self.at(self.work.with_files_of(commit, self.base, "temsel.toml"))
        programs = tree.executables()
        return ["it does not build"] if programs is None else tree.notices(programs, only, most)

    def main_names(self):
        if not hasattr(self, "names"):
            self.names = self.at(self.base).names()
        return self.names

    def places(self, path, diff, judged):
        """The changed places of a file that say something and are not tests."""
        module = rules.test_module(self.work.show(judged, path) or "")
        for hunk in rules.hunks(diff):
            if not (rules.says_nothing(hunk) or (module and module[0] <= hunk["at"] - 1 < module[1])):
                yield hunk


class Planter:
    """Changes one thing at a time in a tree, and sees whether a test fails."""

    def __init__(self, judge, change, new):
        self.judge, self.change, self.new = judge, change, new
        self.tree, self.started = judge.at(change.judged), time.time()
        self.passes, self.doubts = {}, []

    def patch(self, text, *how):
        done = subprocess.run(["git", "apply", *how], input=text, text=True, cwd=self.tree.root, capture_output=True)
        if done.returncode:
            raise RuntimeError(f"git apply: {done.stderr.strip()}")

    def write_line(self, path, line, old, new):
        file = self.tree.root / path
        lines = file.read_text().split("\n")
        assert lines[line - 1] == old
        lines[line - 1] = new
        file.write_text("\n".join(lines))

    def program(self, commit):
        """The content of the program that a commit makes."""
        self.tree.move(commit)
        sh("cargo", "build", "--release", "--locked", "--offline", cwd=self.tree.root)
        return hashlib.sha256((self.tree.root / "target/release/temsel").read_bytes()).hexdigest()

    def fault(self, entry, plant, same=False):
        """Plants one fault. If none of the likely tests notices it, it stays a doubt."""
        start, seen = time.time(), self.judge.noticed_by[entry["file"]]
        likely = [*self.new, *(name for name, _ in seen.most_common(5) if name not in self.new)]
        try:
            plant()
            programs = self.tree.executables()
            if programs is None:
                return
            if likely:
                by = self.tree.notices(programs, likely)
            else:
                by = [name for name in self.tree.notices(programs, seconds=GLANCE_SECONDS) if name != "timeout"]
            if not by:
                sh("git", "add", "-u", cwd=self.tree.root)
                tree = sh("git", "write-tree", cwd=self.tree.root).stdout.strip()
                commit = self.judge.work.write(tree, [self.change.judged], "Fault")
        finally:
            sh("git", "reset", "-q", "--hard", cwd=self.tree.root)
            entry["millis"] = int((time.time() - start) * 1000)
            trace("fault", self.change.commit[:8], entry["millis"], entry["file"], entry["what"][:60])
        if by:
            self.caught(entry, by[0])
        else:
            self.doubts.append({"of": self.change, "entry": entry, "commit": commit, "same": same})

    def caught(self, entry, by):
        if by != "timeout" and not self.good(by):
            raise RuntimeError(f"{by} fails without a fault too")
        self.change.tested["caught"].append({**entry, "by": [by]})
        self.judge.noticed_by[entry["file"]][by] += 1

    def fails(self, doubt, test):
        """Whether this doubt alone makes this test fail."""
        self.tree.move(doubt["commit"])
        return self.one(test)

    def settle(self, doubt, by):
        """All tests ran on this doubt, and this one failed, or none."""
        self.doubts.remove(doubt)
        tested = self.change.tested
        entry = doubt["entry"]
        if by:
            self.caught(entry, by)
        elif doubt["same"] and self.program(self.change.judged) == self.program(doubt["commit"]):
            # There is nothing to notice.
            tested.setdefault("same", []).append(entry)
        elif f"{entry['file']}: {entry['what']}" in self.change.exempt:
            tested["exempt"].append(entry)
            self.change.reasons.append({"code": "exemption_requested", "message": f"no test notices: {entry['what']}", "file": entry["file"]})
        else:
            tested["missed"].append(entry)

    def one(self, test):
        """Whether this test fails in the tree as it is."""
        which = ["--exact", test] if re.fullmatch(r"\S+", test) and test != "timeout" else []
        return any(first_failure([p, *which], self.tree.root, PLANTED_SECONDS) for p in self.tree.executables() or [])

    def good(self, test):
        """Whether a test passes on the change as it is. Otherwise it notices nothing."""
        if test not in self.passes:
            self.tree.move(self.change.judged)
            self.passes[test] = not self.one(test)
        return self.passes[test]


def record_of(judge, kind, started, **more):
    program = b"".join((HERE / name).read_bytes() for name in ("gate.py", "rules.py", "known.py"))
    return {
        "kind": kind,
        "time": int(started),
        "base": judge.base,
        "judge": {"engine": judge.engine.name, "rules": hashlib.sha256(program).hexdigest()[:16]},
        "checks": judge.checks,
        "millis": int((time.time() - started) * 1000),
        **more,
    }


def judge_all(work, base, wanted):
    """One record for each of {"head", "agent", ...}, judged together."""
    records, started, told = work.read(), time.time(), []
    used = resource.getrusage(resource.RUSAGE_CHILDREN)
    changes = []
    for one in wanted:
        topic, commit = one.get("topic") or one["head"], work.commit(one["head"])
        source = {"agent": one["agent"], "model": one.get("model"), "intent": one.get("intent"), "verified": False}
        who = {"agent": one["agent"], "account": one.get("account") or one["agent"], "topic": topic, "commit": commit, "source": source}
        before = rules.stopped_before(records, topic)
        if before:
            told.append({"kind": "verdict", "time": int(started), **who, "result": "stopped", "stopped": before, "counts": False, "next": {"action": "stop"}, "seen": {}, "checks": []})
        else:
            approved = bool(one.get("approved_by")) and work.commit(one["approved"]) == commit
            changes.append((one, who, Change(commit, one.get("exempt", ()), approved)))
    if not changes:
        return told
    judge, together = Judge(work, base), None
    try:
        together = judge.judge([change for _, _, change in changes])
    except Exception as error:
        # What goes wrong in the gate says nothing about a change.
        traceback.print_exc()
        for change in judge.open([change for _, _, change in changes]):
            change.ends("unknown", "gate", started, [problem("", f"{type(error).__name__}: {str(error)[-300:]}", coarse=True)])
    now = resource.getrusage(resource.RUSAGE_CHILDREN)
    batch = {"size": len(changes), "merged": together, "cpu_millis": int((now.ru_utime + now.ru_stime - used.ru_utime - used.ru_stime) * 1000)}
    for one, who, change in changes:
        result, approval = change.result, None
        if result == "needs_approval" and change.approved:
            result, approval = "accepted", {"by": one["approved_by"], "commit": change.commit, "time": int(started)}
        problems = [p for check in change.checks if check["result"] == "refused" for p in check["problems"]]
        counts = result in ("refused", "accepted", "needs_approval")
        seen, stopped = rules.count([*records, *told], who["account"], who["topic"], problems, started) if counts else ({}, None)
        for p in problems:
            p["seen"] = seen[p["fingerprint"]]["seen"] if p["fingerprint"] in seen else 0
        action = ACTION["stopped" if stopped else result]
        if action == "fix" and any(c["name"] == "tested" and c["result"] == "refused" for c in change.checks):
            action = "add_test"
        judge.checks = change.checks
        record = record_of(judge, "verdict", started, **who, merged=change.merged, level=change.level, result="stopped" if stopped else result)
        told.append({**record, "reasons": change.reasons, "tested": change.tested, "approval": approval, "stopped": stopped, "counts": counts, "seen": seen, "batch": batch, "next": {"action": action}})
    return told


def after(options):
    """Runs everything again on what was merged, and takes it back if it is broken."""
    work, started = Work(options.work), time.time()
    merged = work.commit(options.merged)
    judge = Judge(work, options.base)

    def broken(commit):
        result = judge.by_engine(commit, True)
        return result if result != "passed" else judge.outside("integration", judge.at(commit), "--test", "*")

    result = broken(merged)
    record = {"commit": merged, "result": result, "blame": options.blame, "reverted": None, "disabled": False}
    if options.blame or result == "refused":
        now = work.commit(options.ref) if options.ref else merged
        undo, files = work.merge(now, judge.base, f"Revert {merged[:12]}\n\n{options.blame or 'It breaks main.'}", f"--merge-base={merged}")
        if undo and broken(undo) == "passed":
            record["reverted"] = undo
            if options.ref:
                work.git("update-ref", options.ref, undo, now)
            week = [r for r in work.read() if r["kind"] == "after" and r["reverted"] and started - r["time"] < 7 * rules.DAY]
            record["disabled"] = len(week) + 1 >= rules.REVERTS_IN_A_WEEK
        else:
            record["disabled"], record["conflicts"] = True, files
    return record_of(judge, "after", started, **record)


def short(record):
    """The answer in a few lines."""
    lines = [f"{record['result'].upper().replace('_', ' ')} ({record.get('level', 'main')}, {record.get('millis', 0) / 1000:.0f} s)"]
    for check in record["checks"]:
        if check["result"] != "passed":
            lines += [f"  {check['name']}: {p['place']}: {p['message'].splitlines()[0][:200]}" for p in check["problems"][:5]]
    lines += [f"  needs a person: {r.get('file', '')} {r['message']}" for r in record.get("reasons", [])[:8]]
    if record.get("tested", {}).get("planted"):
        tested = record["tested"]
        lines.append(f"  tried {tested['planted']} faults in the changed places: {len(tested['caught'])} noticed, {len(tested['missed'])} not, {tested.get('untried', 0)} not tried any more, the others say nothing")
    if record.get("stopped"):
        lines.append(f"  the same error again and again ({record['stopped']['fingerprint']}): stop, a person has to look")
    if record.get("reverted"):
        lines.append(f"  taken back by {record['reverted'][:12]}")
    if record.get("disabled"):
        lines.append("  merging is off until a person turns it on")
    return "\n".join(lines)


def report(records):
    """Escapes among merges that are 14 days old, and how sure that number is."""
    now = time.time()
    blamed = {r["commit"] for r in records if r["kind"] == "after" and r["reverted"]} | {r["commit"] for r in records if r["kind"] == "escape"}
    old = [r for r in records if r["kind"] == "merge" and now - r["time"] >= 14 * rules.DAY and not r.get("approval")]
    wrong = sum(r["commit"] in blamed for r in old)
    if not old:
        return "no merge is 14 days old yet"
    limit = 1 - 0.05 ** (1 / len(old)) if not wrong else None
    return f"{wrong} of {len(old)} merges were wrong" + (f"; with 95% confidence below {limit:.1%}" if limit else f" ({wrong / len(old):.1%})")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    one = commands.add_parser("judge")
    one.add_argument("work")
    one.add_argument("head")
    one.add_argument("--base", default="main")
    one.add_argument("--agent", required=True)
    one.add_argument("--account", default=os.environ.get("GATE_ACCOUNT"), help="who GitHub says it is; the errors in a day are counted for it")
    one.add_argument("--topic")
    one.add_argument("--model")
    one.add_argument("--intent")
    one.add_argument("--exempt", action="append", default=[], help="FILE: WHAT, as the gate named it; needs a person")
    one.add_argument("--approved", help="the commit that a person approved")
    one.add_argument("--approved-by")
    many = commands.add_parser("batch")
    many.add_argument("work")
    many.add_argument("list")
    many.add_argument("--base", default="main")
    two = commands.add_parser("after")
    two.add_argument("work")
    two.add_argument("merged")
    two.add_argument("--base", required=True)
    two.add_argument("--ref")
    two.add_argument("--blame")
    three = commands.add_parser("release")
    three.add_argument("records")
    three.add_argument("--account", required=True)
    three.add_argument("--topic", required=True)
    three.add_argument("--by", required=True)
    commands.add_parser("report").add_argument("records")
    options = parser.parse_args()
    if options.command == "report":
        print(report([json.loads(line) for line in open(options.records)]))
        return 0
    if options.command == "release":
        with open(options.records, "a") as file:
            file.write(json.dumps({"kind": "release", "time": int(time.time()), "account": options.account, "topic": options.topic, "by": options.by}) + "\n")
        return 0
    if options.command == "after" and options.ref in ("main", "refs/heads/main"):
        parser.error("main of WORK is the gate's own mark for the base; name another ref")
    if bool(getattr(options, "approved", None)) != bool(getattr(options, "approved_by", None)):
        parser.error("--approved and --approved-by belong together")
    work = Work(options.work)
    if options.command == "after":
        records = [after(options)]
    else:
        wanted = [vars(options)] if options.command == "judge" else json.loads(pathlib.Path(options.list).read_text())
        records = judge_all(work, options.base, wanted)
    for record in records:
        work.keep(record)
        print((f"{record['topic']}: " if options.command == "batch" else "") + short(record))
    return EXIT.get(records[0]["result"], 0) if options.command != "batch" else 0


if __name__ == "__main__":
    sys.exit(main())
