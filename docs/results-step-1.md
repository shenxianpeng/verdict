# Step 1: what was measured

2026-12-27, one machine with 4 cores. The gate was: 40 planted errors, none
missed because of reuse, and at most 10% more time on compile-type checks.

## Planted errors: met

Random one-line edits in fmt (10 checks, one for each of 10 tests) and
cpp-linter-rs (5 checks: two groups of unit tests, integration tests, clippy,
rustfmt). After each edit, `verdict run`, and the same commands on a separate
copy, outside Verdict, with the project's own code built from nothing.

| Round | Edits | Broke something | Checks | Reused | Failures missed | False failures |
| --- | --- | --- | --- | --- | --- | --- |
| 1, fmt | 49 | 20 | 490 | 357 (73%) | 0 of 65 | 0 |
| 1, cpp-linter-rs | 27 | 20 | 135 | 32 (24%) | 0 of 70 | 0 |
| 2, fmt | 42 | 20 | 420 | 320 (76%) | 0 of 68 | 0 |
| 2, cpp-linter-rs | 32 | 20 | 160 | 21 (13%) | 0 of 73 | 0 |

Round 2 used the final program, which follows commands in another way.

A first try at round 2 was stopped: it missed clippy failures in 7 edits. An
experiment with a build that did not follow commands had kept a result with
no inputs in the same store. Results now belong to one build of the program,
and a run with no inputs is not kept.

Seven tests of cpp-linter-rs were left out, because they need the real network
or the real list of released binaries; a made-up list was used to build.
Both projects ran with `trust_stat = true`.

## Extra time: not fully met

Builds from nothing, with nothing reused, against the same command run directly.

| Check | Direct | Verdict | Extra |
| --- | --- | --- | --- |
| fmt format-test | 10.3 s | 10.8 s | 4% |
| cpp-linter-rs unit tests | 70.8 s | 77.1 s | 9% |
| fmt ranges-test | 6.9 s | 7.6 s | 10% |
| fmt args-test | 6.4 s | 7.2 s | 13% |
| cpp-linter-rs clippy | 44.5 s | 50.7 s | 14% |

Two or three runs each; single runs differ by up to 10%. For clippy, Verdict's
time leaves out about 1 s to set up. Isolation costs nothing that shows. The
rest is one process switch for each path, 1.2 million in clippy, and more than
half of them are `readlink`. Not following it would bring clippy to about 5%,
but a changed link could then go unseen, so it stays.
