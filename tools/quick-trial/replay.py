#!/usr/bin/env python3
"""Replays the last N steps of a repository's main line through `temsel quick`.

For each step (what landed on the main line at once): the baseline is the state
before, the change is the state after. Temsel's whole check on the state after
(run when that state becomes the next baseline) is what quick is held against.

usage: replay.py REPO TEMSEL_HOME TOML N OUT.jsonl [BRANCH]
The repository is a local clone; nothing is ever pushed.
"""
import json, os, subprocess, sys, time

repo, home, toml, n, out = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4]), sys.argv[5]
branch = sys.argv[6] if len(sys.argv) > 6 else "origin/HEAD"
T = os.environ.get("T", "/home/user/temsel/target/release/temsel")
env = dict(os.environ, TEMSEL_HOME=home)
env["PATH"] = "/usr/bin:" + env["PATH"] if "venv" not in env["PATH"].split(":")[0] else env["PATH"]


def sh(args, cwd=repo, check=True, **kw):
    done = subprocess.run(args, cwd=cwd, env=env, capture_output=True, text=True, **kw)
    if check and done.returncode != 0:
        raise SystemExit(f"{args}: {done.stdout}{done.stderr}")
    return done


def git(*args, cwd=repo):
    return sh(["git", *args], cwd=cwd).stdout.strip()


def temsel(*args, cwd=repo, ok=(0,)):
    start = time.time()
    done = sh([T, *args, "--json"], cwd=cwd, check=False)
    if done.returncode not in ok:
        raise SystemExit(f"temsel {args}: {done.returncode} {done.stdout}{done.stderr}")
    return json.loads(done.stdout), int((time.time() - start) * 1000)


def with_oracle(commit):
    """A commit that only this clone has: the tree of `commit` and temsel.toml."""
    index = os.path.join(repo, ".git", "trial-index")
    e = dict(env, GIT_INDEX_FILE=index)
    subprocess.run(["git", "read-tree", commit], cwd=repo, env=e, check=True)
    blob = subprocess.run(["git", "hash-object", "-w", toml], cwd=repo, env=e, capture_output=True, text=True, check=True).stdout.strip()
    subprocess.run(["git", "update-index", "--add", "--cacheinfo", f"100644,{blob},temsel.toml"], cwd=repo, env=e, check=True)
    tree = subprocess.run(["git", "write-tree"], cwd=repo, env=e, capture_output=True, text=True, check=True).stdout.strip()
    e.update(GIT_AUTHOR_NAME="trial", GIT_AUTHOR_EMAIL="trial@example.com", GIT_COMMITTER_NAME="trial", GIT_COMMITTER_EMAIL="trial@example.com")
    return subprocess.run(["git", "commit-tree", tree, "-m", f"trial: {commit}"], cwd=repo, env=e, capture_output=True, text=True, check=True).stdout.strip()


commits = git("rev-list", "--first-parent", "-n", str(n + 1), branch).split()[::-1]
states = [with_oracle(c) for c in commits]
done = set()
if os.path.exists(out):
    done = {json.loads(line)["step"] for line in open(out)}
log = open(out, "a")
whole = None
for i, state in enumerate(states):
    if i in done and i + 1 in done or (i == len(states) - 1 and i in done):
        whole = None
        continue
    base, base_ms = temsel("baseline", state, "--as", "owner", "--even-if-broken", ok=(0, 1))
    fork, _ = temsel("fork", f"r{i}")
    path = fork["path"]
    check, _ = temsel("check", "test", cwd=path, ok=(0, 1))
    evidence, _ = temsel("show", check["checks"][0]["evidence"])
    row = {
        "step": i, "commit": commits[i], "subject": git("log", "-1", "--format=%s", commits[i])[:80],
        "whole_ms": evidence["ms"], "whole_reused": check["checks"][0]["reused"], "baseline_ms": base_ms,
        "tests": evidence.get("tests", {}), "whole_passed": evidence["passed"],
        "whole_failures": [f["test"] for f in evidence.get("failures", [])],
    }
    if i + 1 < len(states):
        record, record_ms = temsel("quick", "--record", cwd=path)
        changed = [line.split("\t") for line in git("diff", "--name-status", "--no-renames", state, states[i + 1]).splitlines()]
        gone = [p for s, p in changed if s == "D"]
        there = [p for s, p in changed if s != "D"]
        for p in gone:
            os.remove(os.path.join(path, p))
        for at in range(0, len(there), 200):
            git("checkout", states[i + 1], "--", *there[at:at + 200], cwd=path)
        quick, quick_ms = temsel("quick", cwd=path, ok=(0, 1))
        row.update(record=record["checks"][0], record_ms=record_ms, changed=changed, quick=quick, quick_ms=quick_ms,
                   change=git("log", "-1", "--format=%s", commits[i + 1])[:80])
        if os.environ.get("REPLAY_AFTER", "1") == "1":
            # The whole check on the same tree, in the same fork: what the author would wait for without quick.
            # Without this, the whole check that makes the next baseline stands for it.
            after, after_wall = temsel("check", "test", "--fresh", cwd=path, ok=(0, 1))
            shown, _ = temsel("show", after["checks"][0]["evidence"])
            row.update(after_ms=shown["ms"], after_wall_ms=after_wall, after_tests=shown.get("tests", {}),
                       after_flaky=shown.get("flaky", []))
    temsel("drop", f"r{i}")
    log.write(json.dumps(row) + "\n")
    log.flush()
    q = row.get("quick", {}).get("checks", [{}])[0]
    print(i, commits[i][:8], "whole", row.get("after_ms") or evidence["ms"], "quick", row.get("quick_ms"), q.get("status"), q.get("parts"), row.get("change", "")[:50], flush=True)
