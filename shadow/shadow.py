#!/usr/bin/env python3
"""Checks each push to a repository on GitHub with Verdict too, and compares the
answer with that of the CI it has. Only reads from that repository.

    shadow.py run WORK RESULTS --since 2026-12-28T00:00:00Z [--until ...]
    shadow.py pending RESULTS --since ... [--until ...]
    shadow.py report RESULTS
"""

import argparse
import collections
import json
import os
import pathlib
import re
import shutil
import subprocess
import time

REPO = "cpp-linter/cpp-linter-rs"
# Runs for each push, whatever files it changes.
WORKFLOW = "pre-commit-hooks.yml"
# A job of that CI, and the checks that do the same.
SAME = {"cargo-tools": {"clippy", "format"}, "test (ubuntu-latest)": {"test"}}
INDEX = "clang-tools-manager/static-binaries-index.json"
HERE = pathlib.Path(__file__).resolve().parent
VERDICT = os.environ.get("VERDICT", str(HERE.parent / "target/release/verdict"))


def sh(*command, cwd=None, ok=True):
    done = subprocess.run(command, cwd=cwd, capture_output=True, text=True)
    if ok and done.returncode:
        raise SystemExit(f"{' '.join(command)[:300]}: {done.stderr.strip()[-1000:]}")
    return done


def api(path, key):
    found = []
    for page in range(1, 100):
        separator = "&" if "?" in path else "?"
        part = json.loads(sh("gh", "api", f"repos/{REPO}/{path}{separator}per_page=100&page={page}").stdout)[key]
        found += part
        if len(part) < 100:
            return found


def pushes(since, until):
    """The first finished run for each commit, oldest first."""
    found = {}
    for run in api(f"actions/workflows/{WORKFLOW}/runs?created={since}..{until}", "workflow_runs"):
        if run["status"] == "completed" and run["event"] in ("pull_request", "push"):
            before = found.get(run["head_sha"])
            if not before or run["created_at"] < before["created_at"]:
                found[run["head_sha"]] = run
    return sorted(found.values(), key=lambda run: run["created_at"])


def jobs(commit):
    """How each job that has a counterpart ended, or None while one still runs."""
    said = {}
    for job in sorted(api(f"commits/{commit}/check-runs?filter=all", "check_runs"), key=lambda job: job["id"]):
        if job["name"] not in SAME:
            continue
        if job["status"] != "completed":
            return None
        seconds = 0
        if job["conclusion"] in ("success", "failure"):
            start, end = (time.mktime(time.strptime(job[at], "%Y-%m-%dT%H:%M:%SZ")) for at in ("started_at", "completed_at"))
            seconds = end - start
        entry = said.setdefault(job["name"], {"seconds": 0, "attempts": []})
        entry["seconds"] += seconds
        entry["attempts"].append(job["conclusion"])
    return said


class Shadow:
    """A copy of the repository, with a verdict.toml added to its main branch."""

    def __init__(self, work, index):
        self.repo = pathlib.Path(work).resolve() / "repo"
        self.index = index
        self.fetched = set()
        if not self.repo.exists():
            sh("git", "clone", "-q", f"https://github.com/{REPO}", str(self.repo))
            self.git("config", "user.name", "shadow")
            self.git("config", "user.email", "shadow@localhost")
            self.git("update-ref", "refs/shadow/main", "refs/remotes/origin/main")
            # Verdict prefers origin/main to main, and here main is not that of GitHub.
            self.git("remote", "remove", "origin")
        self.git("fetch", "-q", f"https://github.com/{REPO}", "+refs/heads/main:refs/shadow/main")

    def git(self, *command, ok=True):
        return sh("git", *command, cwd=self.repo, ok=ok).stdout.strip()

    def have(self, commit):
        if sh("git", "cat-file", "-e", f"{commit}^{{commit}}", cwd=self.repo, ok=False).returncode:
            return sh("git", "fetch", "-q", f"https://github.com/{REPO}", commit, cwd=self.repo, ok=False).returncode == 0
        return True

    def main_at(self, run):
        if run["event"] == "push":
            return self.git("rev-parse", f"{run['head_sha']}^")
        return self.git("rev-list", "--first-parent", "-1", f"--before={run['created_at']}", "refs/shadow/main")

    def dependencies(self, commit):
        """The checks have no network, so what Cargo.lock names must be there before."""
        lock = self.git("rev-parse", f"{commit}:Cargo.lock")
        if lock in self.fetched:
            return
        self.git("checkout", "-q", "--detach", "-f", commit)
        self.git("clean", "-qffdx")
        # This runs outside of the sandbox, and both can name programs to start.
        for name in (".cargo", "rust-toolchain", "rust-toolchain.toml"):
            path = self.repo / name
            shutil.rmtree(path) if path.is_dir() and not path.is_symlink() else path.unlink(missing_ok=True)
        done = sh("cargo", "fetch", "-q", "--locked", cwd=self.repo, ok=False)
        if done.returncode:
            # What a check says then is the answer.
            print("cargo fetch:", done.stderr.strip()[-300:], flush=True)
        self.fetched.add(lock)

    def verdict(self, *command):
        return sh(VERDICT, *command, cwd=self.repo, ok=False)

    def ask(self, main, commits):
        """What Verdict says of these commits, handed in together on this main."""
        for commit in [main, *commits]:
            self.dependencies(commit)
        self.git("checkout", "-q", "-f", "-B", "main", main)
        self.git("clean", "-qffdx")
        (self.repo / "verdict.toml").write_text((HERE / "verdict.toml").read_text())
        (self.repo / INDEX).write_bytes(self.index)
        self.git("add", "-f", "verdict.toml", INDEX)
        # The same commit each time, so that nothing looks new.
        when = {"GIT_AUTHOR_DATE": "2026-01-01T00:00:00Z", "GIT_COMMITTER_DATE": "2026-01-01T00:00:00Z"}
        subprocess.run(["git", "commit", "-qm", "Add verdict.toml"], cwd=self.repo, check=True, env={**os.environ, **when})
        # Nothing that Verdict accepted before was merged, so each round starts anew.
        self.git("update-ref", "-d", "refs/verdict/next")
        for file in (self.repo / ".git/verdict").glob("queue.db*"):
            file.unlink()
        ids = {}
        for commit in commits:
            done = self.verdict("submit", "--agent", commit, "--topic", commit, "--rev", commit)
            if done.returncode:
                raise SystemExit(f"submit {commit}: {done.stdout[-500:]} {done.stderr[-1000:]}")
            ids[commit] = re.match(r"c-\d+", done.stdout)[0]
        served = self.verdict("serve", "--until-idle")
        numbers = re.search(r"(\d+) checks run, (\d+) reused, ([\d.]+) s", served.stdout)
        if served.returncode or not numbers:
            raise SystemExit(f"serve: {served.stdout[-500:]} {served.stderr[-1000:]}")
        said = {}
        for commit, name in ids.items():
            done = self.verdict("wait", name, "--timeout", "0", "--json")
            if done.returncode in (0, 1):
                said[commit] = json.loads(done.stdout)
            else:
                said[commit] = {"end": "main_broken", "text": self.verdict("status").stdout}
        return said, dict(checks=int(numbers[1]), reused=int(numbers[2]), cpu=float(numbers[3]))


def agrees(ci, said):
    """Of each job: True, False, or None when one of the two did not say."""
    result = {}
    for job, checks in SAME.items():
        ends = ci.get(job, {}).get("attempts", [])
        ended = [end for end in ends if end in ("success", "failure")]
        if not ended or said["end"] not in ("accepted", "refused"):
            result[job] = None
        elif said["end"] == "accepted":
            result[job] = ended[-1] == "success"
        elif said.get("check") in checks:
            result[job] = ended[-1] == "failure"
        else:
            # A refusal names one check, so the others are not known.
            result[job] = None
    return result


def pending(arguments):
    results = pathlib.Path(arguments.results)
    done = {json.loads(line)["commit"] for line in results.read_text().splitlines()} if results.exists() else set()
    until = arguments.until or time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    todo = [push for push in pushes(arguments.since, until) if push["head_sha"] not in done]
    print(len(todo), "new pushes", flush=True)
    return todo


def run(arguments):
    results = pathlib.Path(arguments.results)
    todo = pending(arguments)
    if not todo:
        return
    shadow = Shadow(arguments.work, pathlib.Path(arguments.index).read_bytes())
    rounds = collections.OrderedDict()
    for push in todo:
        commit = push["head_sha"]
        ci = jobs(commit)
        if ci is None:
            continue
        if arguments.only_failed and not any("failure" in job["attempts"] for job in ci.values()):
            continue
        if not shadow.have(commit):
            print(commit, "is gone from GitHub", flush=True)
            continue
        main = shadow.main_at(push)
        # Two pushes to one branch are not two changes: the later one can repair the earlier.
        number = 0
        while any(other["head_branch"] == push["head_branch"] for other, _ in rounds.get((main, number), [])):
            number += 1
        rounds.setdefault((main, number), []).append((push, ci))
    for (main, _), group in rounds.items():
        commits = [push["head_sha"] for push, _ in group]
        said, cost = shadow.ask(main, commits)
        for push, ci in group:
            commit = push["head_sha"]
            answer, alone, more = said[commit], None, None
            doubtful = answer["end"] == "conflict" or False in agrees(ci, answer).values()
            if doubtful and len(group) > 1:
                # Perhaps only because of another change in the round.
                alone, more = shadow.ask(main, [commit])
                alone = alone[commit]
            line = dict(
                commit=commit,
                branch=push["head_branch"],
                event=push["event"],
                created=push["created_at"],
                main=main,
                together=len(group),
                ci=ci,
                verdict=answer,
                alone=alone,
                agrees=agrees(ci, alone or answer),
                # Of the whole round, on its first line.
                cost=cost,
                cost_alone=more,
            )
            cost = None
            with results.open("a") as file:
                file.write(json.dumps(line) + "\n")
            last = alone or answer
            print(push["created_at"], commit[:8], push["head_branch"][:40], last["end"], last.get("check") or "", {k: v["attempts"] for k, v in ci.items()}, line["agrees"], flush=True)


def report(arguments):
    lines = [json.loads(line) for line in pathlib.Path(arguments.results).read_text().splitlines()]
    count = collections.Counter()
    differ = []
    for line in lines:
        for job, same in line["agrees"].items():
            count[job, same] += 1
            if same is False:
                differ.append((job, line))
    costs = [cost for line in lines for cost in (line["cost"], line["cost_alone"]) if cost]
    seconds = sum(job["seconds"] for line in lines for job in line["ci"].values())
    print(f"{len(lines)} pushes, {len(costs)} rounds")
    for job in SAME:
        print(f"{job}: {count[job, True]} agree, {count[job, False]} differ, {count[job, None]} cannot be compared")
    print(f"{sum(c['checks'] for c in costs)} checks run, {sum(c['reused'] for c in costs)} reused, {sum(c['cpu'] for c in costs):.0f} s of CPU")
    print(f"The two jobs of the CI took {seconds:.0f} s on the clock, but do more: the tests run with each version of LLVM")
    print(f"Changes that did not get a yes or no: {collections.Counter((line['alone'] or line['verdict'])['end'] for line in lines)}")
    for job, line in differ:
        said = line["alone"] or line["verdict"]
        print(f"\nDIFFERS {job}: {line['commit']} {line['branch']} ({line['created']})")
        print(f"  CI: {line['ci'][job]['attempts']}; Verdict: {said['end']} {said.get('check') or ''}")
        for finding in said.get("findings", [])[:3]:
            print(f"  {finding['place']} {finding['message'][:300]}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    actions = parser.add_subparsers(required=True)
    for name, act in (("pending", pending), ("run", run)):
        action = actions.add_parser(name)
        if act is run:
            action.add_argument("work")
        action.add_argument("results")
        action.add_argument("--since", required=True)
        action.add_argument("--until")
        action.set_defaults(act=act)
    # `run` is the last one.
    action.add_argument("--index", required=True, help="the static-binaries-index.json that its CI would download")
    action.add_argument("--only-failed", action="store_true", help="only pushes that one of the jobs failed on")
    action = actions.add_parser("report")
    action.add_argument("results")
    action.set_defaults(act=report)
    arguments = parser.parse_args()
    arguments.act(arguments)


if __name__ == "__main__":
    main()
