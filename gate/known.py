#!/usr/bin/env python3
"""Asks an engine about changes whose right answer is known, in a small project
made for this. Prints each wrong answer.

    known.py path/to/verdict
"""

import json
import pathlib
import subprocess
import sys
import tempfile

CONFIG = """
[check.sum]
run = "sh sum.sh"
[check.words]
run = "grep -q hello words/* && ! ls words | grep -q bad"
[check.tool]
run = "test -x tool && ./tool"
"""
FILES = {"sum.sh": "test $(cat a) -lt $(cat b)\n", "a": "1\n", "b": "5\n", "words/one": "hello\n", "tool": "#!/bin/sh\nexit 0\n", "other": "x\n", "verdict.toml": CONFIG}
# What is changed, and the check that must fail, if any. Each is asked after a
# run that passed, so that a result which is wrongly reused shows.
CHANGES = [
    ({"other": "y\n"}, None),
    ({"a": "4\n"}, None),
    ({"a": "7\n"}, "sum"),
    ({"b": "0\n"}, "sum"),
    ({"sum.sh": "exit 1\n"}, "sum"),
    ({"a": None}, "sum"),
    ({"words/one": "bye\n"}, "words"),
    ({"words/two": "hello\n"}, None),
    ({"words/bad": "hello\n"}, "words"),
    ({"tool": "#!/bin/sh\nexit 3\n"}, "tool"),
    ({"tool": None}, "tool"),
]


def main(engine):
    wrong = []
    engine = str(pathlib.Path(engine).resolve())
    with tempfile.TemporaryDirectory(dir="/var/tmp") as home:
        root = pathlib.Path(home, "repo")
        root.mkdir()

        def run(*command):
            return subprocess.run(command, cwd=root, capture_output=True, text=True, env={"PATH": "/usr/local/bin:/usr/bin:/bin", "HOME": home})

        def write(files):
            for path, text in files.items():
                file = root / path
                file.parent.mkdir(exist_ok=True)
                if text is None:
                    file.unlink()
                else:
                    file.write_text(text)
                    file.chmod(0o755 if path == "tool" else 0o644)

        def git(*arguments):
            done = run("git", "-c", "user.name=g", "-c", "user.email=g@localhost", *arguments)
            assert done.returncode == 0, done.stderr

        write(FILES)
        git("init", "-qb", "main")
        git("add", "-A")
        git("commit", "-qm", "base")
        for number, (change, fails) in enumerate([({}, None)] + CHANGES):
            write(change)
            done = run(engine, "run", "--json")
            name = ", ".join(change) or "nothing"
            try:
                bad = {a["check"]: a["verdict"] for a in json.loads(done.stdout) if a["verdict"] != "pass"}
            except ValueError:
                wrong.append(f"{number}, {name}: no answer: {done.stderr.strip()[-200:]}")
            else:
                right = {fails: "yours"} if fails else {}
                if bad != right:
                    wrong.append(f"{number}, {name}: said {bad}, right is {right}")
            git("checkout", "-q", ".")
            git("clean", "-qfd")
    print("\n".join(wrong))
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
