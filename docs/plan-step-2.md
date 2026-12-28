# Step 2: a hundred agents at once

**Goal:** many agents submit changes at the same time. Verdict merges the good
ones, tells each agent about its own mistake, and uses far less compute than a
CI that runs everything for each push.

## The gate, fixed before any measurement

- Compute, in CPU seconds, is at most **one third** of a traditional CI.
- While main is broken, exactly **one** agent is told to repair it.
- No faulty change is merged, and no good change is refused.

If the first does not hold, the design has no real advantage: stop and rethink.

**Traditional CI** runs all checks from a clean checkout for each push. What a
common cache action keeps, compiled dependencies, is kept. As a harder
comparison, not part of the gate, also measure a CI that starts each run with
the build output of main.

**Load:** 100 agents, each with one change that a person or agent really made:
later commits of the repository, put on one older revision, where they merge
with it and with each other. 20 of them get a planted error in the lines they
touch, and submit the right version after the refusal. That is near the 17 of
101 pushes to pull requests that failed in the last 1,000 runs of
cpp-linter-rs. Halfway, someone pushes a broken commit to main past Verdict.
Verdict and the caching CI both start warm. Repositories: fmt, where few checks
share a change, and cpp-linter-rs, where nearly all do.

## How it works

- `submit` stores a commit and returns at once with the place in the queue and
  an estimate. An agent may have 3 open changes; a new one for the same topic
  replaces the old one.
- `serve` works through the queue, alone for the repository.
- `wait` ends with the answer. No agent reads a log.

Accepted changes are merged onto `refs/verdict/next`, which starts at `main`
and takes in what is pushed there. Nothing else in the repository is changed.

A **batch** is merged onto that tip, one merge for each change, and checked as
a whole. All pass: all are accepted. A check fails:

1. Run it on the tip too. If it fails there, main is broken: see below.
2. Suspect the changes that touch a file named in the errors. Run the failing
   check on the tip with each suspect alone.
3. No suspect fails alone: search by halves for the first change after which
   the check fails.
4. Refuse those changes, and check the rest again.

Only the failing check runs during the search, and results are reused as in
step 1, so a change that does not touch what the check reads costs nothing.
The size of a batch follows the share of refused changes: about two are
expected in each.

An **incident** is opened when the tip fails. Every change waits, nothing is
run, and one agent is asked to repair it. If no repair comes in 30 minutes,
the next agent is asked. The repair, or a push to main that helps, closes it.

## Not in this step

GitHub, several machines, spending limits, and stopping a run whose change was
replaced.
