"""What the gate decides without running anything. docs/gate.md has the rules."""

import fnmatch
import hashlib
import re

ORDINARY, STRICT, PERSON = "ordinary", "strict", "person"
# The first pattern that fits. What fits none needs a person.
LEVELS = [
    ("docs/gate.md", PERSON),
    ("docs/*.md", ORDINARY),
    ("README.md", ORDINARY),
    ("tests/*.rs", ORDINARY),
    ("src/main.rs", ORDINARY),
    # What decides whether a change passes.
    ("src/*.rs", STRICT),
]
GATE = ["gate/*", "temsel.toml", ".github/*", "shadow/*", "docs/gate.md", "rustfmt.toml", "clippy.toml", ".cargo/*", "rust-toolchain*"]
DEPENDENCIES = ["Cargo.toml", "Cargo.lock", "build.rs"]

SAME_IN_A_ROW = 3
SAME_IN_A_DAY = 5
DAY = 24 * 3600
REVERTS_IN_A_WEEK = 2


def fits(path, patterns):
    return any(fnmatch.fnmatchcase(path, pattern) for pattern in patterns)


def level(paths):
    """The strictest level of these files, and why a person is needed."""
    found, reasons = ORDINARY, []
    for path in paths:
        mine = next((level for pattern, level in LEVELS if fnmatch.fnmatchcase(path, pattern)), PERSON)
        if mine == PERSON:
            if fits(path, DEPENDENCIES):
                code, message = "dependency_changed", "changes what is built or depended on"
            elif fits(path, GATE):
                code, message = "gate_changed", "changes the gate itself"
            else:
                code, message = "unknown_file", "no rule says how risky this file is"
            reasons.append({"code": code, "message": message, "file": path})
        found = max(found, mine, key=[ORDINARY, STRICT, PERSON].index)
    return found, reasons


# --- tests that got weaker


def items(text):
    """The items of a file that rustfmt has formatted, each with its attributes
    and comments. An item ends at a line that closes it without indentation."""
    found, now = [], []
    for line in text.splitlines():
        if not line.strip() and not now:
            continue
        now.append(line)
        if re.match(r"(?!//|#)\S.*[;}]$|[})\]]+;?$", line):
            found.append("\n".join(now))
            now = []
    return found + (["\n".join(now)] if now else [])


def test_module(text):
    """The lines of `mod tests` in a source file, as (first, last, text), or None."""
    lines = text.splitlines()
    for at, line in enumerate(lines):
        if re.match(r"mod \w+ \{$", line) and at and lines[at - 1] == "#[cfg(test)]":
            end = next((n for n in range(at, len(lines)) if lines[n] == "}"), len(lines) - 1)
            return at, end + 1, "\n".join(line.removeprefix("    ") for line in lines[at + 1 : end])
    return None


def weakened(path, before, after):
    """What of the tests in a file is not there any more as it was."""

    def tests(text):
        if path.startswith("tests/"):
            return items(text)
        module = test_module(text)
        return items(module[2]) if module else []

    old, new = tests(before or ""), tests(after or "")
    plain = lambda item: re.match(r"(pub )?use ", item)
    reasons = []
    for item in old:
        if not plain(item) and item not in new:
            name = re.search(r"\b(?:fn|struct|impl|const|static|mod|enum)\b[^({;=]*", item)
            reasons.append(f"{name.group(0).strip() if name else item.splitlines()[0]} was changed or removed")
    for item in new:
        # A macro of the same name, or an attribute for the whole file, changes tests from outside.
        if item not in old and re.search(r"^\s*(macro_rules!|#!\[)", item, re.M):
            reasons.append(f"{item.splitlines()[0]} can change what other tests do")
    return [{"code": "test_weakened", "message": reason, "file": path} for reason in reasons]


SKIPS = re.compile(r"#!?\[(?:cfg_attr\(.*)?(?:allow|expect|ignore|mutants::skip|rustfmt::skip|cfg)\b")


def skips(path, added):
    """New lines that switch a check off for some code."""
    return [
        {"code": "test_weakened", "message": f"switches a check off: {line.strip()}", "file": path}
        for line in added
        if SKIPS.search(line) and "cfg(test)" not in line
    ]


# --- what changed


def hunks(diff):
    """The hunks of `git diff -U0` of one file: first new line, count, old lines, new lines, text."""
    found = []
    for line in diff.splitlines():
        start = re.match(r"@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@", line)
        if start:
            found.append({"at": int(start[1]), "count": int(start[2] or 1), "old": [], "new": [], "text": [line]})
        elif found:
            found[-1]["text"].append(line)
            if line[:1] in "+-":
                found[-1]["new" if line[0] == "+" else "old"].append(line[1:])
    return found


def says_nothing(hunk):
    """Only blank lines, comments and imports, which the compiler looks after."""
    return all(re.match(r"\s*(//.*|(pub )?use .*;|mod \w+;)?$", line) for line in hunk["old"] + hunk["new"])


def literals(hunk):
    """Other values for what new lines write out: line number, old line, new line.
    Not the text of messages, which few tests look at, but an empty one is often
    what is used when there is nothing."""
    token = re.compile(r"""//.*|r(#*)".*?"\1|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])'|\b(?:true|false)\b|(?<![\w.])\d[\d_]*(?![\w])""")
    for number, line in enumerate(hunk["new"], hunk["at"]):
        for found in token.finditer(line):
            old = found[0]
            if old in ("true", "false"):
                new = "false" if old == "true" else "true"
            elif old == '""':
                new = '"x"'
            elif old[0].isdigit():
                new = str(int(old.replace("_", "")) + 1)
            else:
                continue
            yield number, line, line[: found.start()] + new + line[found.end() :]


# --- the same error again


def fingerprint(place, message):
    """The idea of the protocol, not its value: that needs BLAKE3, which Python does not have."""
    file = re.sub(r"(:\d+)+$", "", place)
    plain = re.sub(r"0x[0-9a-fA-F]+|/var/tmp/\S+|\b(?=[a-f]*\d)[0-9a-f]{8,}\b|\d+", "#", f"{file} {message}")
    return "gate1:" + hashlib.sha256(plain.encode()).hexdigest()[:16]


def account_of(record):
    """Who GitHub says it was. Records from before 2026-12-30 have only the name that the agent gave."""
    return record.get("account") or record.get("agent")


def since_release(records, **which):
    """The records of a topic, or of an account, after a person last released it."""
    (key, value), = which.items()
    mine = [r for r in records if (account_of(r) if key == "account" else r.get(key)) == value]
    last = max((n for n, r in enumerate(mine) if r["kind"] == "release"), default=-1)
    return mine[last + 1 :]


def stopped_before(records, topic):
    for record in since_release(records, topic=topic):
        if (record.get("stopped") or {}).get("rule") == "topic":
            return record["stopped"]
    return None


def count(records, account, topic, problems, now):
    """How often each error of this answer came in a row, and whether to stop.

    The name that an agent gives itself plays no part: with a new one it would
    start again. In a row is on one branch, whoever pushes to it. In a day is on
    all branches of the account, so a new branch does not help for long either."""
    places = {}
    for problem in problems:
        places[problem["fingerprint"]] = places.get(problem["fingerprint"], 0) + 1
    verdicts = [r for r in since_release(records, topic=topic) if r["kind"] == "verdict" and r["counts"]]
    before = verdicts[-1]["seen"] if verdicts else {}
    seen, stopped = {}, None
    day = [r for r in since_release(records, account=account) if r["kind"] == "verdict" and r["counts"] and now - r["time"] < DAY]
    for key, number in places.items():
        last = before.get(key)
        fewer = bool(last) and number < last["places"]
        seen[key] = {"seen": 1 if not last or fewer else last["seen"] + 1, "places": number, "progress": fewer}
        total = sum(1 for r in day if key in r["seen"] and not r["seen"][key]["progress"]) + (not fewer)
        if seen[key]["seen"] >= SAME_IN_A_ROW:
            stopped = stopped or {"rule": "topic", "fingerprint": key}
        elif total >= SAME_IN_A_DAY:
            stopped = stopped or {"rule": "agent_day", "fingerprint": key}
    return seen, stopped
