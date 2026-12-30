#!/usr/bin/env python3
"""Reads what replay.py wrote and says: how long, how much was run, what was missed."""
import json, shlex, statistics, sys

rows = [json.loads(line) for line in open(sys.argv[1])]
rows.sort(key=lambda r: r["step"])
steps = [r for r in rows if "quick" in r]
by_step = {r["step"]: r for r in rows}


def part_of(test):
    return test.split("::")[0].split(":")[0]


kinds = {"nothing": 0, "some": 0, "whole": 0}
quick_ms, whole_ms, shares, missed, differ = [], [], [], [], 0
for r in steps:
    q = r["quick"]["checks"][0]
    after = r.get("after_tests") or by_step.get(r["step"] + 1, {}).get("tests")
    if after is None:
        continue
    whole = r.get("after_ms") or by_step[r["step"] + 1]["whole_ms"]
    quick_ms.append(r["quick_ms"])
    whole_ms.append(whole)
    ran, of = q["parts"]["ran"], q["parts"]["of"]
    kinds["nothing" if ran == 0 else "whole" if q["selection"] == "whole" else "some"] += 1
    shares.append(ran / of if of else 0)
    before = r["tests"]
    # `ran` names at most 50 parts; the command that was run names them all.
    ran_parts = {p["part"] for p in q.get("ran", [])} | set(shlex.split(q.get("run", "")))
    for test in set(before) | set(after):
        if "(skipped)" in test:
            continue
        a, b = before.get(test), after.get(test)
        if a == b:
            continue
        differ += 1
        if b is None:
            continue  # gone: nothing to run
        if q["selection"] == "whole" or part_of(test) in ran_parts:
            continue
        missed.append((r["step"], r.get("change", ""), test, a, b))
n = len(quick_ms)
print(f"steps: {n}")
print(f"  ran nothing: {kinds['nothing']}, some parts: {kinds['some']}, everything: {kinds['whole']}")
print(f"quick, seconds: median {statistics.median(quick_ms)/1000:.2f}, mean {statistics.mean(quick_ms)/1000:.2f}, max {max(quick_ms)/1000:.2f}")
print(f"whole, seconds: median {statistics.median(whole_ms)/1000:.2f}, mean {statistics.mean(whole_ms)/1000:.2f}")
print(f"all steps together: quick {sum(quick_ms)/1000:.0f} s, whole {sum(whole_ms)/1000:.0f} s, {sum(whole_ms)/max(1,sum(quick_ms)):.1f} times")
some = [(a, b) for a, b, r in zip(quick_ms, whole_ms, steps) if 0 < r["quick"]["checks"][0]["parts"]["ran"] and r["quick"]["checks"][0]["selection"] != "whole"]
if some:
    print(f"where some parts ran ({len(some)} steps): quick median {statistics.median(a for a, _ in some)/1000:.2f} s, whole median {statistics.median(b for _, b in some)/1000:.2f} s")
print(f"share of parts run: median {100*statistics.median(shares):.0f}%, mean {100*statistics.mean(shares):.0f}%")
record = [r["record_ms"] for r in steps if r["record"].get("recorded")]
if record:
    print(f"noting what parts read, when a baseline moved ({len(record)} times): median {statistics.median(record)/1000:.1f} s, max {max(record)/1000:.1f} s")
print(f"tests whose result differs between before and after: {differ}; of these not run by quick: {len(missed)}")
for m in missed[:40]:
    print("  MISSED", m)
