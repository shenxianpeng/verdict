# Step 3: next to the CI of cpp-linter-rs

**Goal:** for two weeks, check each push to cpp-linter-rs with Verdict too, and
compare the answer with that of the CI it has.

## The gate, fixed before the two weeks

- Every difference between the two answers is explained.
- None of them is a fault of Verdict that is still there at the end.

From 2026-12-28 08:00 UTC to 2027-01-11 08:00 UTC.

## What is compared

| Job of its CI | Checks of Verdict |
|---|---|
| `cargo-tools` | `clippy` and `format`, the same commands |
| `test (ubuntu-latest)` | `test`: the same tests, once, with the clang tools of the machine |

Not covered, so a failure there is a difference that this explains:

- tests that need the network or the `.git` directory, 11 of 435;
- the tests on Windows, and with each other version of LLVM;
- everything else its CI does: packages, docs, benchmarks, pre-commit hooks.

A refusal names one check. The job that belongs to another check is then not
compared.

## How

`shadow/shadow.py` looks for finished runs of its CI every two hours, from a
scheduled workflow in this repository. Nothing is written to cpp-linter-rs, and
none of its people sees anything of this.

- A push is checked as its CI does: merged with main as it was at that time.
- Pushes on the same main are handed in together, so batches are tried too. A
  change that then gets another answer than from the CI is asked once more
  alone, and that answer counts. Both are kept.
- `verdict.toml` and the index of clang binaries, which its CI downloads for
  each run, are added in a commit on the local main.
- One line for each push goes to `results.jsonl` on the branch
  `shadow-results`. `shadow.py report` counts and lists the differences.

Accepted changes are not merged here, so the tip is reset after each round.
What a queue that really merges does to main is not part of this step.

## Tried on the past

Of all pushes since 2026-10-20, one of the two jobs failed on 13. Verdict refused
12 of them. The other one passes with the first version of LLVM and fails only
with another, which is not covered.

On the 41 pushes of the last week, all of them good, both gave the same answer:
41 times for `cargo-tools`, and 31 times for the tests, which its CI skipped on
the other 10. No good push was refused.
