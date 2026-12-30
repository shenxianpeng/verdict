#!/usr/bin/env python3
"""Breaks one line of source at a time and asks: does `temsel quick` see every
test that the whole check sees failing?

usage: mutants.py REPO TEMSEL_HOME N OUT.jsonl SEED SOURCE_GLOB...
The baseline is the one the repository has now. Nothing is ever pushed.
"""
import fnmatch, json, os, random, re, subprocess, sys, time

repo, home, n, out, seed = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4], int(sys.argv[5])
globs = sys.argv[6:]
T = os.environ.get("T", "/home/user/temsel/target/release/temsel")
env = dict(os.environ, TEMSEL_HOME=home)


def temsel(*args, cwd=repo, ok=(0,)):
    start = time.time()
    done = subprocess.run([T, *args, "--json"], cwd=cwd, env=env, capture_output=True, text=True)
    if done.returncode not in ok:
        raise SystemExit(f"temsel {args}: {done.returncode} {done.stdout}{done.stderr}")
    return json.loads(done.stdout), int((time.time() - start) * 1000)


SWAPS = [
    (r" == ", " != "), (r" != ", " == "), (r" < ", " >= "), (r" > ", " <= "), (r" <= ", " > "), (r" >= ", " < "),
    (r" \+ ", " - "), (r" - ", " + "), (r" \* ", " + "), (r" and ", " or "), (r" or ", " and "),
    (r"\bTrue\b", "False"), (r"\bFalse\b", "True"), (r" is not None", " is None"), (r" is None", " is not None"),
    (r"\bnot ", ""), (r"^(\s*)return (?!None)\S.*$", r"\1return None"),
    (r"^(\s*)if (.+):\s*$", r"\1if not (\2):"), (r"\b(\d+)\b", lambda m: str(int(m.group(1)) + 1)),
    (r"^(\s+)[A-Za-z_][\w.]* = .*[^,(\[{]$", r"\1pass"), (r"\[0\]", "[-1]"), (r"\.append\(", ".insert(0, "),
]


def mutate(line, rng):
    order = SWAPS[:]
    rng.shuffle(order)
    for pattern, to in order:
        found = list(re.finditer(pattern, line))
        if found:
            at = rng.choice(found)
            new = at.expand(to) if isinstance(to, str) else to(at)
            return line[:at.start()] + new + line[at.end():]
    return None


files = subprocess.run(["git", "ls-files"], cwd=repo, capture_output=True, text=True).stdout.split("\n")
sources = sorted(f for f in files if any(fnmatch.fnmatch(f, g) for g in globs))
rng = random.Random(seed)
base, _ = temsel("fork", "mbase")
check, _ = temsel("check", "test", cwd=base["path"], ok=(0, 1))
evidence, _ = temsel("show", check["checks"][0]["evidence"])
before = {t for t, o in evidence.get("tests", {}).items() if o == "fail"}
lines = {f: open(os.path.join(base["path"], f), encoding="utf-8", errors="replace").read().split("\n") for f in sources}
temsel("drop", "mbase")
temsel("quick", "--record")

done = sum(1 for _ in open(out)) if os.path.exists(out) else 0
log = open(out, "a")
made = 0
while made < n:
    file = rng.choice(sources)
    number = rng.randrange(len(lines[file]))
    old = lines[file][number]
    if not old.strip() or old.strip().startswith(("#", '"', "'", "import ", "from ")):
        continue
    new = mutate(old, rng)
    if new is None or new == old:
        continue
    made += 1
    if made <= done:
        continue
    fork, _ = temsel("fork", f"m{made}")
    path = fork["path"]
    text = lines[file][:]
    text[number] = new
    open(os.path.join(path, file), "w", encoding="utf-8").write("\n".join(text))
    quick, quick_ms = temsel("quick", cwd=path, ok=(0, 1))
    whole, whole_wall = temsel("check", "test", "--fresh", cwd=path, ok=(0, 1))
    shown, _ = temsel("show", whole["checks"][0]["evidence"])
    temsel("drop", f"m{made}")
    q = quick["checks"][0]
    whole_fails = sorted(t for t, o in shown.get("tests", {}).items() if o == "fail" and t not in before)
    whole_fails += [f["test"] for f in shown.get("failures", []) if f["test"] not in shown.get("tests", {}) and f["test"] not in before]
    quick_fails = sorted(f["test"] for f in q["failures"])
    missed = sorted(set(whole_fails) - set(quick_fails)) if q["selection"] == "reads" else []
    row = {
        "n": made, "file": file, "line": number + 1, "old": old.strip()[:100], "new": new.strip()[:100],
        "quick_ms": quick_ms, "quick_run_ms": q.get("ms", 0), "whole_ms": shown["ms"], "whole_wall_ms": whole_wall,
        "parts": q["parts"], "tests": q["tests"], "selection": q["selection"], "status": q["status"],
        "whole_fails": len(whole_fails), "quick_fails": len(quick_fails), "missed": missed,
        "flaky": shown.get("flaky", []), "extra": sorted(set(quick_fails) - set(whole_fails))[:5],
    }
    log.write(json.dumps(row) + "\n")
    log.flush()
    print(made, file, number + 1, "quick", quick_ms, "whole", shown["ms"], q["parts"], "fails", len(whole_fails), len(quick_fails), "MISSED" if missed else "", flush=True)
