#!/usr/bin/env python3
"""reach.py MAP.json [PREFIX…]

Reads the notes `temsel quick` keeps for a baseline (.git/temsel/quick/*.json)
and says, for every file that some part read, how many parts a change of that
file alone would reach, and how long those parts took when they were noted.
Nothing is run: this is what the notes say, not a timing.
"""
import json, statistics, sys

m = json.load(open(sys.argv[1]))
prefixes = tuple(sys.argv[2:])
paths = m["paths"]
parts = m["parts"]
reach, cost = {}, {}
for name, part in parts.items():
    for i in part["reads"]:
        p = paths[i]
        reach[p] = reach.get(p, 0) + 1
        cost[p] = cost.get(p, 0) + part["ms"]
files = [p for p in reach if not prefixes or p.startswith(prefixes)]
directories = {p.rsplit("/", 1)[0] for p in paths if "/" in p}
files = [p for p in files if p not in directories and p not in parts]
n = len(parts)
total = sum(part["ms"] for part in parts.values())
print(f"parts: {n}; alone they took {total / 1000:.0f} s in all")
print(f"files that some part opened{' under ' + ', '.join(prefixes) if prefixes else ''}: {len(files)}")
for low, high, label in [(1, 1, "1 part"), (2, 5, "2 to 5 parts"), (6, n // 10, "up to a tenth of the parts"),
                         (n // 10 + 1, n // 2, "up to half"), (n // 2 + 1, n, "more than half")]:
    chosen = [p for p in files if low <= reach[p] <= high]
    if chosen:
        ms = statistics.median(cost[p] for p in chosen)
        print(f"  reached by {label}: {len(chosen)} files ({100 * len(chosen) / len(files):.0f}%), "
              f"their parts took {ms / 1000:.1f} s (median)")
print("most read:")
for p in sorted(files, key=lambda p: -reach[p])[:8]:
    print(f"  {reach[p]:4d} parts  {p}")
