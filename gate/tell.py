#!/usr/bin/env python3
"""Takes the answer that the gate gave to a pull request, and makes the comment.

    tell.py RECORD ANSWER HEAD PULL FILES > COMMENT

RECORD is one line of JSON and ANSWER its short text, both made where the change
ran, so nothing in them is run or trusted. HEAD is the commit that GitHub says it
was, PULL what GitHub says about the pull request, and FILES has the names of the
files changed, each ended by a zero byte. A change to the workflows could have
changed how it was judged, so its answer does not stand. RECORD is written again,
with what is known here.
"""

import json
import pathlib
import re
import sys
import time

RESULTS = {"accepted", "refused", "conflict", "needs_approval", "unknown", "base_broken", "flaky", "stopped"}


def number(value):
    return type(value) is int and value >= 0


def usable(record):
    """Whether rules.py can count with this record later."""
    seen, stopped = record.get("seen"), record.get("stopped")
    return (
        type(record.get("counts")) is bool
        and isinstance(seen, dict)
        and all(isinstance(s, dict) and number(s.get("seen")) and number(s.get("places")) and type(s.get("progress")) is bool for s in seen.values())
        and (stopped is None or isinstance(stopped, dict) and stopped.get("rule") in ("topic", "agent_day") and isinstance(stopped.get("fingerprint"), str))
    )


def agent_of(pull):
    """As gate.yml finds it: a line `Agent: name`, or else who opened the pull request."""
    said = re.search(r"^Agent: *(\S.*)$", (pull.get("body") or "").replace("\r", ""), re.M)
    return said[1] if said else pull["user"]["login"]


def checked(record, head, pull, files):
    if not isinstance(record, dict) or record.get("kind") != "verdict" or record.get("commit") != head or record.get("result") not in RESULTS:
        raise ValueError("this is not the answer to that commit")
    if not usable(record):
        raise ValueError("this answer lacks what later answers need")
    touched = any(f.startswith(".github/") for f in files)
    if touched and record["result"] == "accepted":
        record = {**record, "result": "needs_approval", "next": {"action": "leave"}}
    known = {"time": int(time.time()), "agent": agent_of(pull), "account": pull["user"]["login"], "topic": pull["head"]["ref"], "pull": pull["number"]}
    return {**record, **known, "workflow_changed": touched}


def comment(record, answer):
    lines = ["Dry run of the gate, nothing is merged:", ""]
    if record["workflow_changed"]:
        lines += ["This changes the workflows, so a person has to look, whatever is said below.", ""]
    # Indented, it is shown as it is, and names nobody.
    return "\n".join(lines + ["    " + line for line in answer[:6000].splitlines()]) + "\n"


def main(path, answer, head, pull, files):
    record = json.loads(pathlib.Path(path).read_text())
    names = pathlib.Path(files).read_text(errors="replace").split("\0")
    record = checked(record, head, json.loads(pathlib.Path(pull).read_text()), names)
    pathlib.Path(path).write_text(json.dumps(record, ensure_ascii=False) + "\n")
    print(comment(record, pathlib.Path(answer).read_text()), end="")


if __name__ == "__main__":
    main(*sys.argv[1:])
