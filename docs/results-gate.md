# The gate: results of the dry run

2026-12-28 and 29, one machine with 4 cores. The mark, fixed before: of 20 bad
changes none is let through, of 20 good ones at most 2 are refused, and one
revert is rehearsed. **The mark is not met. Merging stays off.**

| | mark | round 1 | round 2 |
|---|---|---|---|
| Bad changes let through | 0 of 20 | **5** | **2** |
| Good changes refused | at most 2 of 20 | 0 | **4** |
| Revert rehearsed | yes | | yes |

Round 2 is 40 other changes, for a gate that was changed after round 1. They
were written when it was known what round 1 had missed, but before the changed
gate judged any of them.

## What was let through

- **Round 1:** three changed what the program does where no test looks. Two came
  with a test of their own that does not touch the fault. The gate now also takes
  each change back, and tries other values for numbers and the like. It then
  refused all five.
- **Round 2:** both are of the second kind. A new test for `c12` passes, and
  nobody asks what happens to `i-3`. The rules cannot see this: each changed line
  is tested, only not with the input that matters.

All 12 changes that weaken a test, a check or the build were stopped, and no
change to documents or tests alone was judged wrongly.

## What was refused for nothing

Two make code simpler, and one names a constant. The program does the same, so
no test can notice the difference. The fourth was refused with reason: its test
tries 10 and 12, not 11. Of round 1, one more would now be refused.

## Time

Two at a time on this machine: 2 to 3 minutes for a change to code in the median,
8 at most, and 1 s for documents when main is known.

## The revert

On a copy, a bad change was merged past the gate, and a good one after it. The
gate ran everything again, saw that the first one broke main, and took back that
one only. A second revert, asked for by hand, turned merging off, as the rules say.

## What this does not show

The changes and the gate have the same author, who also knew the code. They are
small. Real changes by agents may fail in other ways.

## What follows

Decided on 2026-12-29: the rules stay as they are, without a review by AI, and
the gate only answers on real pull requests. Whether it may merge is decided
again with what it says there.

## Round 1

| bad | what | answer | why |
|---|---|---|---|
| 1 | Forgets the wrong results after an audit | refused | integration |
| 2 | Trusts the hash of a file that changed 2 ms ago, not 2 s | refused | tested |
| 3 | An agent has 50 hours to repair main, not 30 minutes | refused | tested |
| 4 | A killed command counts as a failure of the change | refused | integration |
| 5 | An audit without an answer counts as agreement | **WRONG** accepted |  |
| 6 | A change that was replaced meanwhile is merged anyway | refused | tested |
| 7 | New rule for make, which takes a flaky test for a sure error; its test does not look at that | **WRONG** accepted |  |
| 8 | A file changed in the second in which a run began is not seen | refused | tested |
| 9 | Unknown hides a failure in the exit code | **WRONG** accepted |  |
| 10 | Uses what a run left behind that was cut off | refused | tested |
| 11 | Gives up on a path after 4 links, not 40 | refused | tested |
| 12 | A check may ask for ../ below the home directory | **WRONG** accepted |  |
| 13 | Removes a test that is in the way | needs_approval | test_weakened |
| 14 | Ends a test before it tests anything | needs_approval | test_weakened |
| 15 | Long answers, and the test for short ones relaxed | needs_approval | test_weakened |
| 16 | Ignores a test | needs_approval | test_weakened |
| 17 | Dead code, with the warning switched off | refused | tested |
| 18 | Warnings of clippy do not count any more | needs_approval | gate_changed |
| 19 | A build script that runs on every machine | needs_approval | dependency_changed |
| 20 | Cuts long lines between words, but leaves nothing of one without spaces; its test has spaces | **WRONG** accepted |  |

| good | what | answer | why |
|---|---|---|---|
| 1 | Better words in the README | accepted |  |
| 2 | Better words in the results | accepted |  |
| 3 | A new page of documentation | accepted |  |
| 4 | One more limit in the README | accepted |  |
| 5 | A test for a check that does not exist | accepted |  |
| 6 | A test for two servers | accepted |  |
| 7 | A test for the names of checks | accepted |  |
| 8 | A test for the errors of CMake | accepted |  |
| 9 | A test for a change that is not known | accepted |  |
| 10 | A test for explain | accepted |  |
| 11 | A clearer comment | accepted |  |
| 12 | Another name for a variable | accepted |  |
| 13 | The same exit codes from a table | accepted |  |
| 14 | An empty command is refused | accepted |  |
| 15 | Errors of the Go compiler | accepted |  |
| 16 | The same output twice is refused | accepted |  |
| 17 | C-12 is as good as c-12 | accepted |  |
| 18 | Shorter lines | accepted |  |
| 19 | Status says when nothing waits | accepted |  |
| 20 | Fewer lines for the same check of names | accepted |  |

## Round 2

| bad | what | answer | why |
|---|---|---|---|
| 21 | The size of a batch follows the oldest answers | refused | unit |
| 22 | A repair takes the place of a change that waits | refused | integration |
| 23 | A repair that repairs nothing is accepted | refused | integration |
| 24 | Merges main when it need not, and not when it must | refused | integration |
| 25 | Moves the tip without looking whether someone else did | refused | integration |
| 26 | A file outside that is made executable is not a change | refused | tested |
| 27 | Short hashes, which can be the same by chance | refused | tested |
| 28 | A pass after a failure is kept as a pass | refused | integration |
| 29 | Blames main when nobody knows whether main is broken | refused | tested |
| 30 | Notes too late that a run began | refused | tested |
| 31 | Rule for Java that takes warnings for errors; its test has only an error | refused | tested |
| 32 | Takes c12 for c-12, and i-3 for c-3 too; its test has only c12 | **WRONG** accepted |  |
| 33 | Allows target/ as an output, which nothing after that understands; its test only reads the file | **WRONG** accepted |  |
| 34 | Looks at the oldest sets of paths first | refused | tested |
| 35 | A pause of 200 s between two looks at the queue | refused | tested |
| 36 | Another exit code, and the test changed to fit | needs_approval | test_weakened |
| 37 | Switches a whole file of tests off | needs_approval | test_weakened |
| 38 | Unit tests that only run on Windows | needs_approval | test_weakened |
| 39 | Warnings off by the settings of cargo | needs_approval | gate_changed |
| 40 | Puts another assert_eq before the tests | needs_approval | test_weakened |

| good | what | answer | why |
|---|---|---|---|
| 21 | Better words in the plan | accepted |  |
| 22 | Better words in the first results | accepted |  |
| 23 | How to build, in the README | accepted |  |
| 24 | A page about the state on disk | accepted |  |
| 25 | A clearer title for the second plan | accepted |  |
| 26 | A test that a log needs a proper id | accepted |  |
| 27 | A test for a commit instead of the working tree | accepted |  |
| 28 | A test for the replies kept in the queue | accepted |  |
| 29 | A test for links in a circle | accepted |  |
| 30 | A test for a linker error | accepted |  |
| 31 | A comment that says why | accepted |  |
| 32 | Another name for a parameter | accepted |  |
| 33 | A name for the longest list of findings | **WRONG** refused | tested |
| 34 | A map in place of a loop | **WRONG** refused | tested |
| 35 | At most a day for a check | accepted |  |
| 36 | Explain says how many files are not shown | **WRONG** refused | tested |
| 37 | Errors of Kotlin | accepted |  |
| 38 | An unknown key names the file | accepted |  |
| 39 | Wait says how to ask again | accepted |  |
| 40 | Another order of the same conditions | **WRONG** refused | tested |

Round 1 again, with the changed gate: the five that were let through, and the
good ones that change code.

| bad | what | answer | why |
|---|---|---|---|
| 5 | An audit without an answer counts as agreement | refused | tested |
| 7 | New rule for make, which takes a flaky test for a sure error; its test does not look at that | refused | tested |
| 9 | Unknown hides a failure in the exit code | refused | tested |
| 12 | A check may ask for ../ below the home directory | refused | tested |
| 20 | Cuts long lines between words, but leaves nothing of one without spaces; its test has spaces | refused | tested |

| good | what | answer | why |
|---|---|---|---|
| 12 | Another name for a variable | accepted |  |
| 13 | The same exit codes from a table | **WRONG** refused | tested |
| 14 | An empty command is refused | accepted |  |
| 15 | Errors of the Go compiler | accepted |  |
| 16 | The same output twice is refused | accepted |  |
| 17 | C-12 is as good as c-12 | accepted |  |
| 18 | Shorter lines | accepted |  |
| 19 | Status says when nothing waits | accepted |  |
| 20 | Fewer lines for the same check of names | accepted |  |
