#!/usr/bin/env python3
"""Notes which checks an agent really ran, and shows them on its pull request.

    seen.py run PROGRAM ...       run it, and note it if it is a check (bin/ does this)
    seen.py start                 when Claude Code starts: put bin/ in front of PATH
    seen.py show                  what was seen for the code as it is now
    seen.py tell                  write it on the pull request of this branch
    seen.py refresh REPO BRANCH   the same without this machine, for the workflow

docs/seen.md says what this proves and what it does not. Needs git and Python 3.9,
and gh to write on a pull request.
"""

import json
import os
import pathlib
import platform
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import uuid

HERE = pathlib.Path(__file__).resolve().parent
MARK = "<!-- temsel-seen"
SYSTEMS = {"Linux": "Linux", "Darwin": "macOS", "Windows": "Windows"}
MOST = 60  # records in one comment

# --- what a command is, and how it ended


def which_check(config, argv, is_test):
    """The check that this command is, whether it is less than all of it, and the
    command without any word that is not known: it is shown in public."""
    program, args = argv[0], argv[1:]
    sub = next((a for a in args if not a.startswith(("-", "+"))), None)
    for name, check in config["checks"].items():
        if check["run"] != f"{program} {sub}" or check.get("only_with", sub) not in args:
            continue
        rest = list(args)
        rest.remove(sub)
        needs, harmless = check.get("needs", []), check["harmless"]
        whole = [a for a in rest if a in needs or a not in harmless] == needs
        words, at = [program, sub], 0
        while at < len(rest):
            if rest[at] == "--test" and at + 1 < len(rest) and is_test(rest[at + 1]):
                words += rest[at : at + 2]
                at += 1
            elif rest[at] in needs or rest[at] in harmless or rest[at] == "--":
                words.append(rest[at])
            elif words[-1] != "…":
                words.append("…")
            at += 1
        return {"check": name, "part": not whole, "command": " ".join(words)}
    return None


RUNNING = re.compile(r"running (\d+) tests?$")
RESULT = re.compile(r"test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out")


def count(lines):
    """How many tests passed, failed and were skipped, or None if that is not sure,
    and how many were filtered out."""
    said, sums = 0, [0] * 5
    programs = results = 0
    for line in lines:
        if found := RUNNING.match(line):
            programs, said = programs + 1, said + int(found[1])
        elif found := RESULT.match(line):
            results, sums = results + 1, [a + int(b) for a, b in zip(sums, found.groups())]
    passed, failed, skipped, measured, filtered = sums
    sure = programs and programs == results and said == passed + failed + skipped + measured
    return ({"passed": passed, "failed": failed, "skipped": skipped} if sure else None), filtered


def judge(config, record):
    """passed, failed or unsure, and why it is unsure."""
    counts = record["counts"]
    if record["moved"]:
        return "unsure", "the code changed during the run"
    if record["exit"] < 0:
        return "unsure", "the run was stopped"
    if record["exit"]:
        return "failed", ""
    if config["checks"][record["check"]].get("counts"):
        if not counts:
            return "unsure", "the number of tests could not be read"
        if counts["failed"]:
            return "unsure", "failed tests, but no error at the end"
    return "passed", ""


# --- running a check


def git(*args, cwd=None, **env):
    done = subprocess.run(["git", *args], cwd=cwd, env={**os.environ, **env}, capture_output=True, text=True, check=True)
    return done.stdout.strip()


def tree_of(root):
    """What git would call the files as they are now: with changes and new files
    that are not committed, without ignored ones."""
    with tempfile.TemporaryDirectory() as temporary:
        index = pathlib.Path(temporary) / "index"
        real = pathlib.Path(root, git("rev-parse", "--git-path", "index", cwd=root))
        if real.exists():
            shutil.copy2(real, index)  # so that git need not read all files
        git("add", "-A", cwd=root, GIT_INDEX_FILE=str(index))
        return git("write-tree", cwd=root, GIT_INDEX_FILE=str(index))


def store(root):
    return pathlib.Path(root, git("rev-parse", "--git-common-dir", cwd=root)) / "temsel-seen"


def real(program):
    """The program itself: not a file like bin/cargo, of this or any other copy."""
    for place in os.environ.get("PATH", "").split(os.pathsep):
        path = shutil.which(program, path=place) if place else None
        if path:
            with open(path, "rb") as file:
                if b"temsel-seen" not in file.read(200):
                    return path
    sys.exit(f"{program}: not found")


def about_to_run(argv):
    """The start of a record, or None if this is no check of a repository with this program."""
    if os.environ.get("SEEN_INSIDE"):
        return None
    try:
        root = git("rev-parse", "--show-toplevel")
        config = json.loads(pathlib.Path(root, "seen/checks.json").read_text(encoding="utf-8"))
        found = which_check(config, argv, lambda name: re.fullmatch(r"\w+", name) and pathlib.Path(root, "tests", name + ".rs").exists())
        if not found:
            return None
        if pathlib.Path.cwd().resolve() != pathlib.Path(root).resolve():
            found["part"] = True
        return {"root": root, "tree": tree_of(root), **found}
    except (OSError, ValueError, LookupError, subprocess.CalledProcessError):
        return None


def passed_on(source, lines):
    """Hands the output on, and keeps the lines about tests. If nobody reads the
    output any more, as after `| head`, the check still runs to its end."""
    out = sys.stdout.buffer
    for line in source:
        text = line.decode(errors="replace").rstrip()
        if RUNNING.match(text) or RESULT.match(text):
            lines.append(text)
        if out:
            try:
                out.write(line)
                out.flush()
            except OSError:
                out = None
                os.dup2(os.open(os.devnull, os.O_WRONLY), 1)


def run(argv):
    path = real(argv[0])
    start = about_to_run(argv)
    if not start:
        if os.name != "nt":
            os.execv(path, argv)
        return subprocess.run([path, *argv[1:]]).returncode
    began, lines = time.time(), []
    child = subprocess.Popen([path, *argv[1:]], stdout=subprocess.PIPE, env={**os.environ, "SEEN_INSIDE": "1"})
    signal.signal(signal.SIGINT, signal.SIG_IGN)  # the child gets it too, and ends
    signal.signal(signal.SIGTERM, lambda *_: child.terminate())
    reader = threading.Thread(target=passed_on, args=(child.stdout, lines), daemon=True)
    reader.start()
    code = child.wait()
    reader.join(10)  # something the check left behind may hold the output open
    try:
        keep(start, code, lines, time.time() - began)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"temsel-seen: this run was not noted: {type(error).__name__}", file=sys.stderr)
    return 128 - code if code < 0 else code


def keep(start, code, lines, seconds):
    root = start.pop("root")
    counts, filtered = count(lines)
    record = {
        "id": uuid.uuid4().hex[:12],
        "time": int(time.time()),
        **start,
        "part": start["part"] or filtered > 0,
        "system": SYSTEMS.get(platform.system(), "other"),
        "machine": platform.machine(),
        "where": "cloud" if os.environ.get("CLAUDE_CODE_REMOTE") == "true" else "local",
        "agent": "Claude Code" if os.environ.get("CLAUDECODE") else "",
        "moved": tree_of(root) != start["tree"],
        "exit": code,
        "counts": counts,
        "seconds": round(seconds),
        "branch": git("branch", "--show-current", cwd=root),  # not shown, see clean()
    }
    folder = store(root)
    folder.mkdir(exist_ok=True)
    with open(folder / "records.jsonl", "a", encoding="utf-8") as file:
        file.write(json.dumps(record) + "\n")


# --- the comment


def clean(config, record):
    """The record with only what may be shown, or None. Comments can be edited, so
    what is in them is looked at as closely."""
    whole = lambda value: type(value) is int and abs(value) < 10**11
    text = lambda pattern: lambda value: isinstance(value, str) and re.fullmatch(pattern, value) is not None
    one_of = lambda *values: lambda value: isinstance(value, str) and value in values
    counts = lambda value: value is None or isinstance(value, dict) and set(value) == {"passed", "failed", "skipped"} and all(whole(v) and v >= 0 for v in value.values())
    fields = {
        "id": text(r"\w{1,32}"),
        "time": whole,
        "check": one_of(*config["checks"]),
        "part": lambda value: type(value) is bool,
        "command": text(r"[\w .=…-]{1,300}"),
        "system": one_of(*SYSTEMS.values(), "other"),
        "machine": text(r"\w{1,20}"),
        "where": one_of("cloud", "local"),
        "agent": one_of("Claude Code", ""),
        "tree": text(r"[0-9a-f]{40,64}"),
        "moved": lambda value: type(value) is bool,
        "exit": whole,
        "seconds": whole,
        "counts": counts,
    }
    if not isinstance(record, dict) or not all(name in record and fits(record[name]) for name, fits in fields.items()):
        return None
    if "--" in record["command"].replace(" --", " "):
        return None  # could end the hidden part of the comment
    return {name: record[name] for name in fields}


def records_in(config, body):
    found = re.search(re.escape(MARK) + r" (.*) -->", body)
    try:
        records = json.loads(found[1]) if found else []
    except ValueError:
        return []
    return [r for r in (clean(config, r) for r in records) if r] if isinstance(records, list) else []


def numbers(record):
    return "{passed} passed, {failed} failed, {skipped} skipped".format(**record["counts"]) if record["counts"] else ""


def result(config, record):
    state, why = judge(config, record)
    more = why or numbers(record) or (f"exit code {record['exit']}" if state == "failed" else "")
    return state + (f": {more}" if more else "")


def cell(config, records, tree, others):
    """One check on one system: what was seen, then what others say."""
    whole = sorted((r for r in records if not r["part"]), key=lambda r: r["time"])
    here = [r for r in whole if r["tree"] == tree]
    if here:
        state = judge(config, here[-1])[0]
        said = {"passed": "👁", "failed": "❌", "unsure": "❔"}[state] + " " + result(config, here[-1])
        failures = sum(judge(config, r)[0] == "failed" for r in here[:-1])
        if failures and state != "failed":
            said += f"; failed {failures} time{'s' if failures > 1 else ''} before on the same code"
    elif whole:
        said = f"⌛ out of date, the code is not the same any more. Was {judge(config, whole[-1])[0]}"
    else:
        said = "— nothing seen" + (", only a part" if records else "")
    marks = {"passed": "✅ passed on GitHub Actions", "failed": "❌ failed on GitHub Actions", "running": "⏳ running on GitHub Actions",
             "changed": "❔ this change alters the workflow, so GitHub Actions does not count"}
    return "<br>".join([said] + [marks[o["result"]] for o in others if o["result"] in marks])


def table(config, records, tree, independent):
    systems = config["systems"] + sorted({r["system"] for r in records} - set(config["systems"]))
    lines = ["| | " + " | ".join(systems) + " |", "|---" * (len(systems) + 1) + "|"]
    for check in config["checks"]:
        cells = [
            cell(config, [r for r in records if (r["check"], r["system"]) == (check, system)], tree,
                 [o for o in independent if o["system"] == system and check in o["checks"]])
            for system in systems
        ]
        lines.append(f"| {check} | " + " | ".join(cells) + " |")
    return lines


def comment(config, records, head, tree, independent):
    records = sorted(records, key=lambda r: (r["tree"] == tree, r["time"]), reverse=True)[:MOST]
    lines = [f"{MARK} {json.dumps(records)} -->", f"**Checks that were really run, for {head[:10]}**", ""]
    lines += table(config, records, tree, independent) + [""]
    if records:
        lines += [f"<details><summary>{len(records)} runs</summary>", "", "| when (UTC) | command | where | result | code |", "|---|---|---|---|---|"]
        for r in records:
            when = time.strftime("%Y-%m-%d %H:%M", time.gmtime(r["time"]))
            by = (r["agent"] or "not by a known agent") + f", {r['where']}, {r['system']} {r['machine']}"
            what = result(config, r) + (" (only a part)" if r["part"] else "")
            lines.append(f"| {when} | `{r['command']}` | {by} | {what}, {r['seconds']} s | {'this' if r['tree'] == tree else 'other'} |")
        lines += ["", "</details>", ""]
    lines += [
        "👁 seen: noted while the command ran, on the machine of the agent. That catches a run that never happened, "
        "but the notes can be changed there, so it is no proof. ✅ independent: run again by GitHub, merged with the base branch. "
        "[More](https://github.com/temsel/temsel/blob/main/docs/seen.md)",
        "",
        "---",
        "_Generated by [Claude Code](https://claude.ai/code)_",
    ]
    return "\n".join(lines) + "\n"


# --- GitHub


def api(path, method="GET", **fields):
    done = subprocess.run(["gh", "api", "-X", method, path, *(["--input", "-"] if fields else [])],
                          input=json.dumps(fields) if fields else None, capture_output=True, text=True, encoding="utf-8", timeout=30)
    if done.returncode:
        raise OSError(done.stderr.strip()[:300])
    return json.loads(done.stdout or "null")


def independent(config, repo, pull):
    """What GitHub Actions says about this commit, if the change left the workflow as it is."""
    head, base, found = pull["head"]["sha"], pull["base"]["ref"], []
    for one in config["independent"]:
        name = one["workflow"]
        runs = api(f"repos/{repo}/actions/workflows/{name}/runs?head_sha={head}&event=pull_request")["workflow_runs"]
        if not runs:
            continue
        newest = max(runs, key=lambda r: r["id"])
        state = "running" if newest["status"] != "completed" else {"success": "passed", "failure": "failed"}.get(newest["conclusion"], "none")
        file = lambda ref: api(f"repos/{repo}/contents/.github/workflows/{name}?ref={ref}")["sha"]
        if file(head) != file(base):
            state = "changed"
        found.append({"system": one["system"], "checks": one["checks"], "result": state})
    return found


def update(config, repo, pull, mine, again=True):
    """Puts these records on the pull request, next to those that are there."""
    comments, page = [], 1
    while more := api(f"repos/{repo}/issues/{pull['number']}/comments?per_page=100&page={page}"):
        comments, page = comments + more, page + 1
    ours = [
        c
        for c in comments
        if c["body"].startswith(MARK)
        # Who opened a pull request from this repository may write to it.
        and (c["user"]["login"] in ("github-actions[bot]", pull["user"]["login"]) or c["author_association"] in ("OWNER", "MEMBER", "COLLABORATOR"))
    ]
    records = {r["id"]: r for c in ours for r in records_in(config, c["body"])}
    records.update({r["id"]: r for r in (clean(config, r) for r in mine) if r})
    head = pull["head"]["sha"]
    body = comment(config, list(records.values()), head, api(f"repos/{repo}/git/commits/{head}")["tree"]["sha"], independent(config, repo, pull))
    if not ours:
        api(f"repos/{repo}/issues/{pull['number']}/comments", "POST", body=body)
        # The agent and the workflow both come right after a pull request is opened.
        return update(config, repo, pull, mine, again=False) if again else None
    if ours[0]["body"].strip() != body.strip():
        api(f"repos/{repo}/issues/comments/{ours[0]['id']}", "PATCH", body=body)
    for double in ours[1:]:
        try:
            api(f"repos/{repo}/issues/comments/{double['id']}", "DELETE")
        except OSError:
            pass  # the other one has done it


def pull_of(repo, branch):
    """The open pull request of a branch of this same repository."""
    pulls = api(f"repos/{repo}/pulls?state=open&per_page=100&head={repo.split('/')[0]}:{branch}")
    return next((p for p in pulls if p["head"]["ref"] == branch and (p["head"]["repo"] or {}).get("full_name") == repo), None)


def seen_here(root):
    path = store(root) / "records.jsonl"
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()] if path.exists() else []


def tell(root, config):
    branch = git("branch", "--show-current", cwd=root)
    mine = [r for r in seen_here(root) if r.get("branch") == branch]
    if not branch or not mine:
        return
    now = [git("rev-parse", "HEAD", cwd=root), mine[-1]["id"]]
    told = store(root) / "told.json"
    if told.exists() and json.loads(told.read_text()) == now:
        return
    repo = re.sub(r"(\.git)?/?$", "", git("remote", "get-url", "origin", cwd=root))
    repo = "/".join(re.split(r"[/:]", repo)[-2:])
    pull = pull_of(repo, branch)
    if pull:
        update(config, repo, pull, mine)
        if pull["head"]["sha"] == now[0]:
            told.write_text(json.dumps(now))


def main(command, *args):
    if command == "run":
        return run(args)
    if command == "start":
        # Claude Code runs this file before each command.
        if file := os.environ.get("CLAUDE_ENV_FILE"):
            with open(file, "a") as out:
                out.write("export PATH='%s':\"$PATH\"\n" % str(HERE / "bin").replace("'", "'\\''"))
        return 0
    if command == "refresh":
        repo, branch = args
        pull = pull_of(repo, branch)
        if pull:
            update(json.loads((HERE / "checks.json").read_text(encoding="utf-8")), repo, pull, [])
        return 0
    root = git("rev-parse", "--show-toplevel", cwd=HERE)
    config = json.loads(pathlib.Path(root, "seen/checks.json").read_text(encoding="utf-8"))
    if command == "show":
        print("\n".join(table(config, [r for r in (clean(config, r) for r in seen_here(root)) if r], tree_of(root), [])))
    elif command == "tell":
        try:
            tell(root, config)
        except (OSError, LookupError, ValueError, subprocess.SubprocessError) as error:
            print(f"temsel-seen: the pull request was not told: {error}", file=sys.stderr)
            return 1  # Claude Code goes on
    else:
        sys.exit(__doc__)
    return 0


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    sys.exit(main(*sys.argv[1:]))
