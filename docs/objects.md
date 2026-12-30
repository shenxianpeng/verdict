# Objects

Everything Temsel knows is an object: canonical JSON (keys sorted, no spaces),
named by the BLAKE3 hash of its bytes. An object never changes. Code trees are
git trees, named by git.

They live in `.git/temsel/` of the repository (of the main one, for
worktrees): `objects/` by id, `logs/` for what runs printed, `index/` to find
objects by what they are about, `refs/baseline` for the one pointer that moves,
with a log of every move.

`temsel show ID` prints any object, with `signed: true` if its signature is
right. A prefix of an id is enough where it is unique.

All objects have `temsel` (the format, 2 now; what format 1 wrote is still
read) and `kind`. All but snapshots have
`by` (an Ed25519 public key) and `sig` over everything else.

## Intent

What a change is for, sealed before the work starts.

```json
{
  "kind": "intent",
  "goal": "Orders of 100.00 or more get 10% off: discount(amount)",
  "base": "3717a4e2…",
  "seal": "b9ab923c…",
  "accept": {"tests/test_discount.py": "ddb01f4a…"},
  "touch": ["shop/**"],
  "may_change": ["api"],
  "platforms": ["windows"],
  "at": 1798584783
}
```

`base` is the snapshot the work starts from. `seal` is a hash over the oracle
as it was then: checks, contracts, budgets and every sealed file. `accept` are
files that say when the work is done, by path and content; the verifier puts
them into the tree before it runs the oracle, whatever the author did to them.
`touch` are the paths the change may touch (empty: any). `may_change` are
contracts that this change is meant to change. `platforms` are systems the
oracle must have been run on for this change, besides those the baseline asks
for.

An intent counts for what it allows (`accept`, `may_change`) only if an owner
signed it. What it asks for on top (`platforms`) counts whoever signed it. An author may seal its own (`temsel fork --goal …`); that records
what it set out to do and allows nothing.

## Snapshot

```json
{"kind": "snapshot", "tree": "144ac858…", "env": "96344af0…", "about": {"arch": "x86_64", "os": "linux", "probe: python3 --version": "Python 3.13.18"}}
```

A git tree and the environment it is run in. It has no author and no time:
the same code in the same environment is the same snapshot, whoever names it.
The baseline is a pointer to one.

## Claim

```json
{"kind": "claim", "snapshot": "…", "base": "…", "intent": "…", "property": "satisfies", "parts": ["…", "…"], "note": "Add discount", "at": 1798584790, "by": "ed25519:…", "sig": "…"}
```

"This snapshot has this property." `temsel propose` makes one claim for the
whole change (`satisfies`) and one for each property the oracle names
(`scope`, `oracle`, `check:test`, `contract:api`, `egress`, …), which are its
`parts`. After a merge, `temsel observe` makes claims about the baseline
(`drift:…`).

## Evidence

```json
{
  "kind": "evidence",
  "key": "c23cac2a…",
  "property": "check:test",
  "tree": "0a21cf94…", "env": "96344af0…",
  "os": "linux", "arch": "x86_64",
  "question": "5be0a7c1…",
  "run": "python3 -m pytest -q -rA",
  "exit": 0, "ms": 417, "passed": true,
  "tests": {"tests/test_cart.py::test_total_counts_quantity": "pass"},
  "count": 6,
  "failures": [{"test": "…", "file": "…", "line": 12, "message": "…", "repro": "…"}],
  "flaky": [],
  "watched": true, "opens": true, "hidden": true,
  "egress": ["203.0.113.7:443"],
  "secrets": ["~/.ssh/id_ed25519"],
  "log": "04aee1cc…",
  "at": 1798584791, "by": "ed25519:…", "sig": "…"
}
```

One run of one command. `key` is the hash of the question: the property, the
command, the files it reads (the whole tree, or those matching the check's
`inputs`), the environment, and how it was watched. The same question is
answered once: whoever asks it again gets this object, if its signer is someone
whose word counts for them. For a verdict that is verifiers only; an author's
evidence helps authors and settles nothing.

`os` is the system it was run on: `linux`, `macos` or `windows`. `question` is
the key without the machine in it: the same on every system, so that the
answers of several systems to one question are found side by side
([platforms.md](platforms.md)). Both are the signer's word, as all of it is.

`watched`, `opens`, `hidden` say what could be seen of the run: attempts to
connect, every file it opened, and whether the machine's secrets were out of
its reach. `egress` and `secrets` are what it reached. `log` is everything it
printed (`temsel log ID`).

Evidence of a flaky run or of one that did not end is never used again.

## Verdict

```json
{
  "kind": "verdict",
  "claim": "d44f433b…",
  "baseline": "3717a4e2…",
  "tree": "9f0c…",
  "decision": "ALLOW",
  "radius": {"class": "small", "files": 2, "lines": 15, "paths": ["shop/cart.py", "tests/test_discount.py"]},
  "rulings": [
    {"property": "check:test", "platform": "linux", "status": "holds", "detail": "6 tests", "evidence": ["…", "…"]},
    {"property": "check:test", "platform": "macos", "status": "holds", "detail": "6 tests", "evidence": ["…", "…"]},
    {"property": "contract:api", "platform": "linux", "status": "holds", "code": "changed-as-intended", "detail": "+discount(amount)"}
  ],
  "platforms": [
    {"os": "linux", "required": true, "ran": true, "status": "holds", "watched": true, "by": ["ed25519:…"], "env": "96344af0…"},
    {"os": "macos", "required": true, "ran": true, "status": "holds", "watched": false, "by": ["ed25519:…"], "env": "1c04e2f9…"}
  ],
  "together": [],
  "next": ["temsel merge d44f433bb0b4"],
  "at": 1798584792, "by": "ed25519:…", "sig": "…"
}
```

The ruling over one claim against one baseline. `tree` is what would land: the
change merged with the baseline as it is now. Each ruling is `holds`,
`refuted` or `unknown`, with the evidence on both sides (the change's run and
the baseline's). The decision follows from them and from nothing else: any
`refuted` is `BLOCK`, else any `unknown` is `REVIEW`, else `ALLOW`.

A ruling that comes from a run has `platform`: the system of that run. One
without it is true of the change wherever it runs (`scope`, `radius`, …).
`platforms` has one line for each system the verdict speaks about: the one
the verifier is on, and every other that the baseline or the intent asks for.
`ran` is whether the oracle was run there at all, `status` the worst of the
rulings about it (`unknown` when nothing ran), `watched` whether every run
there was watched, `by` who ran it. A line adds nothing to the rulings; it
is them, read by system.

A verdict counts only if its signer is a verifier in the baseline's
`temsel.toml`, is not the claim's author, and `baseline` is the baseline as it
is now. When the baseline moves, every verdict against the old one is history.

`together` names the claims that were judged as one, in the order they land.
Such a verdict holds for all of them at once: `tree` is the baseline with all
of them, and none of them merges alone.

## The merge

`temsel merge` makes a git commit whose tree is the verdict's `tree` and whose
message carries where its leave came from:

```
Add discount(amount): 10% off from 100.00 on

Temsel-Claim: d44f433b…
Temsel-Verdict: 5d5680b3…
Temsel-Author: ed25519:…
Temsel-Intent: 68471b50…
```

and moves the baseline to it, only if the baseline is still the one the
verdict was given against. An approval of a `REVIEW` verdict is an object too,
signed by an owner who is not the author, and is named in the commit.
