#!/usr/bin/env python3
"""Reads what mutants.py wrote: did quick see every failure the whole check saw?"""
import json, statistics, sys

rows = [json.loads(line) for line in open(sys.argv[1])]
# A test that failed and passed when the whole check ran it again alone is flaky: not the broken line.
flaky = [(r["n"], t) for r in rows for t in r["missed"] if t in r["flaky"]]
for r in rows:
    r["missed"] = [t for t in r["missed"] if t not in r["flaky"]]
n = len(rows)
broke = [r for r in rows if r["whole_fails"]]
missed = [r for r in rows if r["missed"]]
nothing = [r for r in rows if r["parts"]["ran"] == 0]
whole = [r for r in rows if r["selection"] == "whole"]
print(f"broken lines: {n}")
print(f"  the whole check saw a new failure for {len(broke)} of them; quick saw the same tests fail for {len(broke) - len(missed)}, missed some for {len(missed)}")
print(f"  failing tests in all: whole {sum(r['whole_fails'] for r in rows)}, quick {sum(r['quick_fails'] for r in rows)}, missed {sum(len(r['missed']) for r in rows)}")
print(f"  quick ran nothing for {len(nothing)} (whole check failed for {sum(1 for r in nothing if r['whole_fails'])} of these), everything for {len(whole)}")
q = [r["quick_ms"] for r in rows]
w = [r["whole_ms"] for r in rows]
print(f"quick, seconds: median {statistics.median(q)/1000:.2f}, mean {statistics.mean(q)/1000:.2f}, max {max(q)/1000:.2f}")
print(f"whole, seconds: median {statistics.median(w)/1000:.2f}, mean {statistics.mean(w)/1000:.2f}")
print(f"all together: quick {sum(q)/1000:.0f} s, whole {sum(w)/1000:.0f} s, {sum(w)/sum(q):.1f} times")
shares = [r["parts"]["ran"] / r["parts"]["of"] for r in rows]
print(f"share of parts run: median {100*statistics.median(shares):.0f}%, mean {100*statistics.mean(shares):.0f}%")
fb = [r for r in broke]
if fb:
    print(f"where something broke ({len(fb)}): quick median {statistics.median(r['quick_ms'] for r in fb)/1000:.2f} s, whole median {statistics.median(r['whole_ms'] for r in fb)/1000:.2f} s")
print(f"left aside as flaky (failed in the whole check, passed when run again alone): {flaky}")
extra = [r for r in rows if r["extra"]]
print(f"quick reported a failure the whole check did not have: {len(extra)}")
for r in missed + extra:
    print("  ", r["n"], r["file"], r["line"], r["old"], "=>", r["new"], r["missed"][:5], r["extra"][:5], r["flaky"])
