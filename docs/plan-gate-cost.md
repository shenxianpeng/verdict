# A gate that costs less

Measured on 2026-12-29, one change at a time: a small change to code takes the
gate 275 s of CPU in the mean (214 to 367, 8 changes), and a traditional CI, which
runs format, clippy and all tests from nothing, 97 s. The aim of the project is a
third of a traditional CI, with everything counted. So nothing is built on top of
the gate until this is met.

## Where it goes

- cargo-mutants builds everything anew for each fault it plants.
- For each fault all tests run to the end, though one that fails is enough.
- Every change gets a run from nothing, a release build and all tests of its own.

## What changes

- **Several changes are judged at once.** What is run on their sum is run once, and
  a search finds who broke it. The sum of those that pass is then run from
  nothing, as before, and that commit is what would be merged.
- **Faults are planted in a tree that is built already.** Tests that are likely to
  notice run first: those that came with the change, then those that noticed a
  fault in the same file before. The first test that fails ends the run.
- **What says nothing new is not run.** The tests of main are run on a change only
  if it touched one of them. A place that was taken back is first compared as a
  program, and then tested.

No rule gets weaker: the same faults are planted for each change, by itself, and
one that no test notices still refuses it.

## The marks, fixed before the measurement

On the changes of the dry run that still apply to main, in batches of up to 16:

1. at most a third of the CPU time of a traditional CI, for changes to code, with
   the gate's own work, git, refused changes and searches counted;
2. no bad change is let through that the gate stopped before;
3. no good change is refused that the gate accepted before.

A change alone will cost more than a traditional CI, as nobody shares its run
from nothing. That is measured too, and has no mark.

## The result, 2026-12-29

58 changes to code of the dry run (26 good, 32 bad) on one base, in batches of 16
until each had an answer: 4,250 s of CPU, **73 s per change**.

| | CPU per change | of a traditional CI |
|---|---|---|
| traditional CI | 97 s | 1 |
| gate before, one at a time | 275 s | 2.8 |
| gate now, batches of 16 | 73 s | 0.75 |
| mark | 32 s | 0.33 |

1. **Missed.** It costs 3.7 times less than before, and more than twice the mark.
2. Met. No bad change got through that was stopped before. The two that were let
   through (bad-32, bad-33) were let through before too.
3. Met, with a note. Two good changes got another answer than in the dry run, one
   each way (good-20 is refused, good-40 accepted). The gate before this change
   gives the same two answers on this base, so main has changed, not the gate.

Where it goes: a batch has a fixed part, about 280 s with everything built from
nothing, and the rest is planting faults and looking for a test that notices them.
Half of the changes here are bad, and many touch the same lines, so 25 answers of
`later` made batches smaller than 16. A queue with fewer such changes costs less;
how much was not measured.

One change alone: 177 s and 192 s of CPU for two small changes to code (301 s and
214 s before), about twice a traditional CI. A third took 497 s, but it was the first
one in a new clone and also paid for building everything once.
