# The gate

Decides whether a change to this repository may be merged without a person
reading it. `gate/gate.py` does it, without any AI. **It is a dry run: it
answers, and merges nothing.** The answers to 40 made-up changes are in
[the results](results-gate.md).

## What must pass

The change is judged as it would be after a merge with main.

1. `temsel.toml`: format, clippy, unit tests. Then the tests in `tests/`,
   outside Temsel, because they make sandboxes of their own.
2. No test got weaker.
3. The tests notice when a changed place is wrong.
4. Nothing was changed that needs a person.

This program, `temsel.toml` and the engine come from main, not from the change.
Flaky, unknown, or broken on main: not merged.

## Several changes at once

`gate.py batch` judges up to 16 changes together, and each gets an answer of
its own:

1. The checks and tests run on the sum of all. If a test fails, halving finds the
   change that broke it. That one is run alone, and is told only what it breaks
   alone. This goes on until the others pass.
2. Points 2 and 3 above are tried on each change by itself.
3. The sum of those that are left is run again, from nothing if one is strict. It
   must pass, and is the commit that would be merged.

`later` is the answer for a change that conflicts with another in the batch, or
fails only together with one. It is not its fault, and it is judged in the next.

**A test got weaker** when a test of main does not run any more, an item in a
test file or a `mod tests` is not there as it was, the tests of main fail with
the change (tried only if one of them was touched), or a new line such as `#[ignore]` or `#[allow]` switches a check
off. New tests are free.

**The tests notice** is tried in three ways, one fault at a time, on each
changed place:

- cargo-mutants plants faults, `<` for `==` and the like;
- numbers, `true`, `false` and `""` in new lines get another value;
- the place is taken back to what it was. This does not count if the program
  that comes out is the same, byte for byte, as after renaming a variable.

The tests that came with the change run first, then those that noticed a fault in
that file before. The first that fails ends the run. If all tests still pass, the
change is refused, and told the line and the fault. The faults not tried yet are
not tried any more.
More than 50 faults: split the change. `--exempt` skips a fault that changes
nothing, but then a person must agree.

## Levels

| Level | Files | |
|---|---|---|
| ordinary | `docs/`, `README.md`, `src/main.rs`, `tests/` | the above |
| strict | the rest of `src/` | nothing is reused, and the new engine must be right about 11 changes with a known answer |
| person | the gate, `temsel.toml`, workflows, dependencies, this page, any file no rule names | the above, then a person approves that one commit |

Forks: their code is not run, and never merged by the gate.

## The same error again

An agent that gets the same error on the same branch three times in a row is
stopped until a person releases it. So is one that gets it five times in a day on
any branch of the same GitHub account. The name in `Agent:` plays no part, as
with a new one the count would start again. Agents that share an account share
the count of the day too. Only
failures that the change caused count. Fewer places with that error than last
time is progress, and starts again from one.

## What is kept

One line for each answer, on the branch `verdict-evidence`: the change, what
main was, the merged commit, the engine and the rules by their content, each
check with its result and whether it was reused, each planted fault and the test
that noticed it, why a person is needed, and who approved. The names of the
agent and the model and its intent are what it says itself; nobody checked them.
In a pull request they are lines such as `Agent: name`, `Model: name` and
`Intent: why`.

## After a merge

`gate.py after` runs everything again on main, with nothing reused. If the
merge broke it, twice in the same way, it is reverted by a new commit that has
to pass too. If that does not work, or after two reverts in a week, merging is
off until a person turns it on.

## Wrong merges

Of the merges that are 14 days old, the share that was reverted, or that a later
repair names as the cause. Those that a person approved are not in it. The
number of merges and the limit at 95% confidence are always given with it.

## Limits

- Tests that pass for a wrong idea of what was wanted: not seen.
- The change runs on the machine that judges it. Code that means harm could
  change its own answer. So only for those who may write to the repository.
- The workflow that judges is taken from the change. Another one, from main, says
  so when the change touches `.github/`, and then the answer does not stand.
  Such a change can also give itself the right to write. Protecting main has to
  come before merging does.
- GitHub starts nothing for a pull request that conflicts with main, so there it
  gets no answer at all, not even `conflict`.
- An answer waits up to 10 minutes for the one before it to be kept. After that it
  goes on, and may count an error once less.
- Whoever may write can also set the mark that the gate passed. A GitHub App of
  its own would prevent that, and would tell a person's approval from one that
  an agent gives with the account of that person.
- A change that comes with a test which does not touch the fault: not seen.
  This is what the dry run let through.
- Code made simpler without a test for it is refused, though nothing is wrong.
- A reused result is marked, but the engine does not say yet which run it is from.
- An agent with a new branch each time, and a second GitHub account, starts to
  count again. So does one that moves the error to another file.
- Fingerprints are not yet those of the JSON protocol.
- Not built yet: merging itself, telling of a push past the gate, and the
  weekly count of planted errors.
