# Trying `temsel quick` on someone else's repository

The scripts that were used for the numbers in [docs/quick.md](../../docs/quick.md).
They work on a local clone and never push anything.

- `replay.py REPO TEMSEL_HOME temsel.toml N out.jsonl [BRANCH]` goes through
  the last N steps of the main line. For each step the state before is the
  baseline and the state after is the change: `temsel quick` on the change,
  then the whole check on the same tree, in the same fork.
- `mutants.py REPO TEMSEL_HOME N out.jsonl SEED GLOB…` breaks one line of
  source at a time (a comparison turned round, a constant moved by one, a
  statement taken out) and asks whether `quick` sees every test that the
  whole check sees failing.
- `tally.py out.jsonl` (for `replay.py`) and `tally-mutants.py out.jsonl` (for
  `mutants.py`) say how long both took, how much was run, and what was missed.
- `reach.py .git/temsel/quick/….json [PREFIX…]` reads the notes of a baseline
  and says how many parts a change of each file would reach. It runs nothing.

`temsel.toml` is the oracle to try, with `parts` and `some` for its check. It is
committed only in commits that the clone keeps for itself.

Linux, as root or with user namespaces, so that Temsel can note what tests read.
