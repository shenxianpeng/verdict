#!/usr/bin/env python3
"""Takes the answer that the gate gave to a pull request, and makes the comment.

    tell.py RECORD ANSWER HEAD FILES > COMMENT

RECORD is one line of JSON and ANSWER its short text, both made where the change
ran, so nothing in them is run or trusted. HEAD is the commit that GitHub says it
was, and FILES has the names of the files changed, one in a line. A change to the
workflows could have changed how it was judged, so its answer does not stand.
RECORD is written again, with what is known here.
"""

import json
import pathlib
import sys

RESULTS = {"accepted", "refused", "conflict", "needs_approval", "unknown", "base_broken", "flaky", "stopped"}


def checked(record, head, files):
    if record.get("kind") != "verdict" or record.get("commit") != head or record.get("result") not in RESULTS:
        raise ValueError("this is not the answer to that commit")
    touched = sorted(f for f in files if f.startswith(".github/"))
    if touched and record["result"] == "accepted":
        record = {**record, "result": "needs_approval", "next": {"action": "leave"}}
    return {**record, "workflow_changed": bool(touched)}


def comment(record, answer):
    lines = ["Dry run of the gate, nothing is merged:", ""]
    if record["workflow_changed"]:
        lines += ["This changes the workflows, so a person has to look, whatever is said below.", ""]
    # Indented, it is shown as it is, and names nobody.
    return "\n".join(lines + ["    " + line for line in answer[:6000].splitlines()]) + "\n"


def main(path, answer, head, files):
    record = checked(json.loads(pathlib.Path(path).read_text()), head, pathlib.Path(files).read_text().splitlines())
    pathlib.Path(path).write_text(json.dumps(record, ensure_ascii=False) + "\n")
    print(comment(record, pathlib.Path(answer).read_text()), end="")


if __name__ == "__main__":
    main(*sys.argv[1:])
