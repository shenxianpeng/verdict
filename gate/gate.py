#!/usr/bin/env python3
"""Decides whether a change to this repository may be merged. docs/gate.md has the rules.

    gate.py judge WORK HEAD --base main --agent NAME [--topic T] [--model M] [--intent WHY]
    gate.py after WORK MERGED --base BEFORE [--ref REF] [--blame WHY]
    gate.py release RECORDS --agent NAME --topic T --by WHO
    gate.py report RECORDS

WORK is a clone of the repository that belongs to the gate alone. Everything
that decides is taken from the base, never from the change: this program, the
checks in temsel.toml, and the engine. Nothing here pushes; `judge` only
answers, and `after` moves a local ref when --ref names one.
"""

import argparse
import hashlib
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import time
import traceback

import rules

HERE = pathlib.Path(__file__).resolve().parent
MOST_PLANTED = 50
MUTANT_JOBS = int(os.environ.get("GATE_JOBS", "3"))
EXIT = {"accepted": 0, "refused": 1, "conflict": 1, "needs_approval": 3, "unknown": 3, "base_broken": 4, "flaky": 3, "stopped": 6}
ACTION = {"accepted": "none", "refused": "fix", "conflict": "rebase", "needs_approval": "leave", "unknown": "retry", "base_broken": "wait", "flaky": "wait", "stopped": "stop"}


def sh(*command, cwd=None, ok=True, timeout=1800, **env):
    done = subprocess.run([str(c) for c in command], cwd=cwd, capture_output=True, text=True, errors="replace", timeout=timeout, env={**os.environ, **env})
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

    def names(self):
        """The tests that a run would run: those listed, without the ignored ones."""

        def listed(*more):
            done = sh("cargo", "test", "--offline", "--locked", "--", "--list", *more, cwd=self.root)
            return set(re.findall(r"^(\S+): test$", done.stdout, re.M))

        return listed() - listed("--ignored")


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


def problem(place, message, **more):
    return {"place": place, "message": message[:400], "fingerprint": rules.fingerprint(place, message), **more}


def errors(log):
    """What went wrong in a run of cargo test."""
    found = [problem(at, text) for text, at in re.findall(r"^(error(?:\[E\d+\])?: .+)\n\s*--> (\S+)", log, re.M)]
    if not found:
        panics = dict(re.findall(r"^thread '([^']+)'.* panicked at \S+\n(.+)", log, re.M))
        found = [problem(name, panics.get(name, "failed"), test=True) for name in dict.fromkeys(re.findall(r"^test (\S+) \.\.\. FAILED$", log, re.M))]
    return found or [problem("", "\n".join(log.strip().splitlines()[-3:]), coarse=True)]


class Judge:
    def __init__(self, work, base):
        self.work, self.base = work, work.commit(base)
        work.git("checkout", "-q", "--force", "--detach", self.base)
        work.git("update-ref", "refs/heads/main", self.base)
        # A clone would otherwise compare with the main of where it came from.
        work.git("update-ref", "-d", "refs/remotes/origin/main")
        self.before = Tree(work, "base", self.base)
        self.engine = self.build(self.before)
        self.checks, self.reasons, self.tested = [], [], {"planted": 0, "caught": [], "missed": [], "exempt": []}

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
        self.checks.append({"name": name, "result": result, "reused": False, "millis": int((time.time() - start) * 1000), "problems": list(problems), **more})
        return result

    def by_engine(self, commit, fresh):
        """The checks of temsel.toml. The first one that does not pass ends it."""
        start = time.time()
        done = sh(self.engine, "run", "--json", "--rev", commit, *(["--fresh"] if fresh else []), cwd=self.work.root, ok=False)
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
        again = tree.tests(*which)
        if not again:
            return self.note(name, "flaky", start, first)
        # A test that fails on main says nothing about the change, however it fails.
        same = lambda p: p["place"] if p.get("test") else p["fingerprint"]
        old = {same(p) for p in self.before.tests(*which)}
        mine = [p for p in again if same(p) not in old]
        return self.note(name, "refused", start, mine) if mine else self.note(name, "base_broken", start, again)

    def judge(self, change, exempt=()):
        """The result of a change, and the commit that would be merged."""
        merged, files = self.work.merge(self.base, change, f"Merge {change[:12]}")
        if not merged:
            self.note("merge", "conflict", time.time(), [problem(f, "conflicts with main") for f in files])
            return "conflict", None
        paths = [p for p in self.work.git("diff", "--name-only", "--no-renames", self.base, merged).splitlines() if p]
        self.level, self.reasons = rules.level(paths)
        for path in (p for p in paths if p.endswith(".rs")):
            old, new = self.work.show(self.base, path), self.work.show(merged, path)
            self.reasons += rules.weakened(path, old, new)
            diff = rules.hunks(self.work.git("diff", "-U0", self.base, merged, "--", path))
            self.reasons += rules.skips(path, [line for hunk in diff for line in hunk["new"]])
        judged = self.work.with_files_of(merged, self.base, "temsel.toml")
        result = self.run(judged, paths, exempt)
        if result == "passed":
            result = "needs_approval" if self.reasons else "accepted"
        return result, merged

    def run(self, judged, paths, exempt):
        result = self.by_engine(judged, self.level != rules.ORDINARY)
        if result != "passed":
            return result
        if all(p.endswith(".md") for p in paths):
            return "passed"
        after = Tree(self.work, "after", judged)
        result = self.outside("integration", after, "--test", "*")
        if result != "passed":
            return result
        gone = self.before.names() - after.names()
        self.reasons += [{"code": "test_weakened", "message": f"test {name} does not run any more"} for name in sorted(gone)]
        if any(p.startswith("tests/") for p in paths):
            after.move(self.work.with_files_of(judged, self.base, "tests"))
            start = time.time()
            old = after.tests("--test", "*")
            self.note("old_tests", "failed" if old else "passed", start, old)
            if old:
                self.reasons.append({"code": "test_weakened", "message": f"the tests of main fail with this change: {old[0]['place']}"})
            after.move(judged)
        result = self.noticed(judged, after, paths, exempt)
        if result != "passed":
            return result
        if self.level != rules.ORDINARY and any(p.startswith("src/") for p in paths):
            start = time.time()
            wrong = sh(sys.executable, HERE / "known.py", self.build(after), ok=False)
            problems = [problem("known", line) for line in wrong.stdout.splitlines() if line] if wrong.returncode else []
            return self.note("known_answers", "refused" if problems else "passed", start, problems)
        return "passed"

    # --- would the tests notice if the change were wrong?

    def noticed(self, judged, after, paths, exempt):
        start = time.time()
        sources = [p for p in paths if p.startswith("src/") and p.endswith(".rs")]
        diffs = {p: self.work.git("diff", "-U0", self.base, judged, "--", p) for p in sources}
        if not any(diffs.values()):
            return "passed"
        patch = after.root / "target/change.diff"
        patch.write_text(self.work.git("diff", self.base, judged, "--", *sources) + "\n")
        out = after.root / "target/planted"
        shutil.rmtree(out, ignore_errors=True)
        common = ["cargo", "mutants", "--no-config", "--in-diff", patch]
        listed = sh(*common, "--list", "--json", cwd=after.root).stdout
        mutants = json.loads(listed) if listed.strip() else []
        places = [(p, hunk) for p in sources for hunk in self.places(p, diffs[p], judged)]
        literals = [(p, *found) for p, hunk in places for found in rules.literals(hunk)]
        self.tested["planted"] = len(mutants) + len(places) + len(literals)
        if self.tested["planted"] > MOST_PLANTED:
            return self.note("tested", "refused", start, [problem("", f"too large to try whether the tests notice each part: {self.tested['planted']} parts, at most {MOST_PLANTED}; split it")])
        if mutants:
            done = sh(*common, "-o", out, "-j", min(MUTANT_JOBS, len(mutants)), "--baseline", "skip", "--timeout", "150", "--build-timeout", "300", "--", "--offline", "--locked", cwd=after.root, ok=False, timeout=7200)
            if done.returncode not in (0, 2, 3):
                return self.note("tested", "unknown", start, [problem("", f"cargo mutants: {done.stderr.strip()[-300:]}", coarse=True)])
            for outcome in json.loads((out / "mutants.out/outcomes.json").read_text())["outcomes"]:
                if outcome["scenario"] == "Baseline":
                    continue
                self.tell(outcome["scenario"]["Mutant"], outcome["summary"], out / "mutants.out" / outcome["log_path"], exempt)
        for path, hunk in places:
            self.undo(after, path, hunk, exempt)
        for path, line, old, new in literals:
            entry = {"file": path, "line": line, "what": f"replace {old.strip()} with {new.strip()}"}
            self.plant(after, entry, exempt, lambda: self.write_line(after, path, line, old, new))
        missed = [problem(f"{m['file']}:{m['line']}", f"no test notices: {m['what']}", file=m["file"], line=m["line"]) for m in self.tested["missed"]]
        return self.note("tested", "refused" if missed else "passed", start, missed)

    def tell(self, mutant, summary, log, exempt):
        # Its name begins with the place.
        what = re.sub(r"^\S+: ", "", mutant["name"])
        entry = {"file": mutant["file"], "line": mutant["span"]["start"]["line"], "what": what}
        if summary in ("CaughtMutant", "Timeout"):
            by = re.findall(r"^test (\S+) \.\.\. FAILED$", log.read_text(errors="replace"), re.M)
            self.tested["caught"].append({**entry, "by": sorted(set(by))[:3] or ["timeout"]})
        elif summary == "MissedMutant":
            self.miss(entry, exempt)

    def miss(self, entry, exempt):
        if f"{entry['file']}: {entry['what']}" in exempt:
            self.tested["exempt"].append(entry)
            self.reasons.append({"code": "exemption_requested", "message": f"no test notices: {entry['what']}", "file": entry["file"]})
        else:
            self.tested["missed"].append(entry)

    def places(self, path, diff, judged):
        """The changed places of a file that say something and are not tests."""
        module = rules.test_module(self.work.show(judged, path) or "")
        for hunk in rules.hunks(diff):
            if not (rules.says_nothing(hunk) or (module and module[0] <= hunk["at"] - 1 < module[1])):
                yield hunk

    def undo(self, after, path, hunk, exempt):
        """Takes one place back to what it was. If that builds and is another
        program than before, a test must fail."""
        patch = after.root / "target/undo.diff"
        patch.write_text(f"--- a/{path}\n+++ b/{path}\n" + "\n".join(hunk["text"]) + "\n")
        entry = {"file": path, "line": hunk["at"], "what": f"this change undone: {(hunk['new'] or hunk['old'])[0].strip()[:120]}"}
        self.plant(after, entry, exempt, lambda: sh("git", "apply", "-R", "--unidiff-zero", patch, cwd=after.root), same=True)

    def write_line(self, after, path, line, old, new):
        file = after.root / path
        lines = file.read_text().split("\n")
        assert lines[line - 1] == old
        lines[line - 1] = new
        file.write_text("\n".join(lines))

    def plant(self, after, entry, exempt, change, same=False):
        """Changes one thing, and sees whether a test fails."""
        try:
            change()
            if sh("cargo", "test", "--offline", "--locked", "--no-run", cwd=after.root, ok=False).returncode:
                return
            failed = after.tests()
            if failed:
                self.tested["caught"].append({**entry, "by": [p["place"] for p in failed][:3]})
                return
            other = self.program(after) if same else None
        finally:
            sh("git", "checkout", "-q", "--", ".", cwd=after.root)
        if same and other == self.program(after):
            self.tested.setdefault("same", []).append(entry)
        else:
            self.miss(entry, exempt)

    def program(self, tree):
        """The content of the program that a tree makes."""
        sh("cargo", "build", "--release", "--locked", "--offline", cwd=tree.root)
        return hashlib.sha256((tree.root / "target/release/temsel").read_bytes()).hexdigest()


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


def judge(options):
    work, started = Work(options.work), time.time()
    records, topic = work.read(), options.topic or options.head
    change = work.commit(options.head)
    source = {"agent": options.agent, "model": options.model, "intent": options.intent, "verified": False}
    account = options.account or options.agent
    who = {"agent": options.agent, "account": account, "topic": topic, "commit": change, "source": source}
    before = rules.stopped_before(records, topic)
    if before:
        return {"kind": "verdict", "time": int(started), **who, "result": "stopped", "stopped": before, "counts": False, "next": {"action": "stop"}, "seen": {}, "checks": []}
    judge = Judge(work, options.base)
    judge.level = rules.PERSON
    try:
        result, merged = judge.judge(change, options.exempt)
    except Exception as error:  # whatever went wrong here, it says nothing about the change
        traceback.print_exc()
        judge.note("gate", "unknown", started, [problem("", f"{type(error).__name__}: {str(error)[-300:]}", coarse=True)])
        result, merged = "unknown", None
    approval = None
    if result == "needs_approval" and options.approved_by and work.commit(options.approved) == change:
        result, approval = "accepted", {"by": options.approved_by, "commit": change, "time": int(started)}
    problems = [p for check in judge.checks if check["result"] == "refused" for p in check["problems"]]
    counts = result in ("refused", "accepted", "needs_approval")
    seen, stopped = rules.count(records, account, topic, problems, started) if counts else ({}, None)
    for p in problems:
        p["seen"] = seen[p["fingerprint"]]["seen"] if p["fingerprint"] in seen else 0
    action = ACTION["stopped" if stopped else result]
    if action == "fix" and any(c["name"] == "tested" and c["result"] == "refused" for c in judge.checks):
        action = "add_test"
    record = record_of(judge, "verdict", started, **who, merged=merged, level=judge.level, result="stopped" if stopped else result)
    return {**record, "reasons": judge.reasons, "tested": judge.tested, "approval": approval, "stopped": stopped, "counts": counts, "seen": seen, "next": {"action": action}}


def after(options):
    """Runs everything again on what was merged, and takes it back if it is broken."""
    work, started = Work(options.work), time.time()
    merged = work.commit(options.merged)
    judge = Judge(work, options.base)

    def broken(commit):
        judge.level = rules.STRICT
        result = judge.by_engine(commit, True)
        return result if result != "passed" else judge.outside("integration", Tree(work, "after", commit), "--test", "*")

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
        lines.append(f"  tried {tested['planted']} faults in the changed places: {len(tested['caught'])} noticed, {len(tested['missed'])} not, the others do not build")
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
    record = (judge if options.command == "judge" else after)(options)
    Work(options.work).keep(record)
    print(short(record))
    return EXIT.get(record["result"], 0)


if __name__ == "__main__":
    sys.exit(main())
