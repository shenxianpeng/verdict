# The inner loop: `temsel quick`

An agent changes code many times before it proposes anything. Each time it
needs to know, in seconds, whether it broke something, and where. Running the
whole oracle each time makes verification the slowest step of the loop.

`temsel quick` runs only the tests that the change can reach, and answers in a
fixed JSON form: which assertion failed, in which file and line, the values on
both sides, and a command that shows it again.

It is help for the author. **It is never a verdict.** Three steps, each slower
and each worth more:

| Step | Who runs it | What it runs | What it is worth |
|---|---|---|---|
| `temsel quick` | the author, after each change | the tests the change can reach | a hint: what is broken, now |
| `temsel check` | the author, before proposing | the whole oracle | the author's own evidence |
| `temsel verify` | someone else | the sealed oracle, and all the rest | the verdict |

## How it knows what a change can reach

It does not guess from names, and it does not read imports out of the text.

A check says which files of tests can each be run alone, its *parts*, and how
to run only some of them:

```toml
[[check]]
name = "test"
run = "python3 -m pytest -q -rA"
parts = ["tests/**/test_*.py"]        # each of these files can be run without the others
some = "python3 -m pytest -q -rA {}"  # how to run only some; {} becomes their paths
```

Once for a baseline, Temsel runs every part alone, on a fork of the baseline,
and notes every path the run asks the system about: files it opens, programs
it starts, directories it lists, paths it only asks about, and paths that are
not there. That is what the part's result depends on. Nothing else in the tree
can change it.

Then, for a change:

- A **changed file** reaches the parts that opened it.
- A file that **came or went** reaches the parts that asked for it, also when
  it was not there, and the parts that listed a directory whose content is now
  different.
- A **new or changed file of tests** is run.
- A changed file that no part reads reaches nothing. It is listed as `unread`:
  code that no test looks at.

A part that the change cannot reach gives the result it gave on the baseline,
so it is not run again. If the change reaches every part, the whole check is
run and the answer says so.

A tool that keeps what it made of a file for as long as the file looks the same
(Python its compiled modules, a build its outputs) never opens the file again.
So before each part is noted, every file of the tree is made to look changed:
the tool has to open it, and shows that it depends on it. Python compares the
time of a file by the whole second, so each part gets a second of its own, later
than any before. (The first trial below found this: with one time for all
parts, 14 failing tests of one broken line were not run.)

When the baseline moves, the notes of the old one are kept for every part that
the difference between the two cannot reach. Only the others are run again.
The notes are in `.git/temsel/quick`, shared by all forks of a clone.
`temsel quick --record` makes them without running anything of a change, for
whoever moves the baseline.

## What it answers

```console
$ temsel quick
```
```json
{
  "quick": 1,
  "ok": false,
  "complete": false,
  "ms": 366,
  "changed": 3,
  "checks": [{
    "name": "test",
    "status": "fail",
    "selection": "reads",
    "parts": {"ran": 1, "of": 2},
    "tests": {"ran": 1, "known": 2},
    "ms": 337,
    "run": "python3 -m pytest -q -rA tests/test_cart.py",
    "ran": [{"part": "tests/test_cart.py", "reads": ["shop/cart.py"]}],
    "failures": [{
      "test": "tests/test_cart.py::test_total_counts_quantity",
      "file": "tests/test_cart.py", "line": 4,
      "assertion": "assert total(cart) == 1800",
      "left": "1350", "op": "==", "right": "1800",
      "message": "AssertionError: assert 1350 == 1800",
      "repro": "python3 -m pytest -q tests/test_cart.py::test_total_counts_quantity",
      "on_baseline": "passes",
      "reads": ["shop/cart.py"]
    }],
    "unread": ["README.md", "docs/a.md"],
    "log": "a2a18ecd…"
  }],
  "not_asked": [],
  "note": "Not a verdict. …"
}
```

- `quick` is the number of this form. It changes when a field changes meaning.
- `ok`: nothing that was run fails because of the change. `complete`: everything
  the oracle has was run. `ok` without `complete` says little; that is what
  `temsel check` is for.
- `status` of a check: `pass`, `fail`, `nothing` (the change reaches no part),
  or `baseline-broken` (what fails also fails when its part runs alone on the
  baseline).
- `selection`: `reads` when parts were chosen by what they read; `whole` when
  everything was run, with `why`.
- `ran`: each part that was run, with the changed paths through which the
  change reaches it, or `"new": true`. At most 50 are listed, as for `unread`;
  `parts.ran` is how many there were, and `run` names them all.
- A failure has the test, the file and line, the line of the test as written
  (`assertion`), the two values, the shortest command that shows it again
  (`repro`), what the same test did on the baseline (`on_baseline`: `passes`,
  `fails`, `absent`, `unknown`), and the changed files its part reads (`reads`):
  where to look.
- The two values are `expected` and `actual` where the runner says which is
  which (Go's testify, Jest, JUnit, "got …, want …"). pytest and Rust only know
  the two sides of a comparison: then they are `left`, `right` and `op`, and
  Temsel does not guess which side the author meant as the expected one.
- `unread`: changed files that no part reads.
- `not_asked`: checks that have no parts. `temsel check` runs them.
- Exit code: 0 when `ok`, 1 when not, 2 for an error.

`temsel quick NAME` asks one check.

## What it does not see

`quick` leaves a test out when the test's part read nothing that changed. That
is right as long as the result of a part depends only on the paths it asks
about. It is wrong, and a failure is missed, when:

- **a test depends on another file of tests having run before it** in the same
  process (shared state, order). Alone, it reads less than it uses.
- **a test only asks how large or how old a file is, and never opens it.** A
  changed file reaches only the parts that opened it; otherwise a runner that
  looks at every file beside the one it runs would make every part depend on
  every other.
- **the result depends on something that is not a file in the tree**: the
  time, chance, the network, a service, a library outside the repository.
- **`some` does less than `run`** before the tests start: a build step, a code
  generator. Put into `some` everything `run` does.
- **the whole run has tests that are in no part** (doctests of source files,
  tests in files that `parts` does not match). `quick` never runs them.
- a tool keeps its cache somewhere outside the tree and trusts it by the time
  of a file alone.

So a `quick` that passes proves nothing, and nothing in Temsel treats it as
evidence. What it reports as failed did fail: that part is certain.

Other limits:

- Only Linux can note what a command reads. Elsewhere `quick` runs the whole
  check and says so (`"selection": "whole"`).
- A part is a file. Runners whose smallest unit is something else (a Go
  package, a Rust crate) are not split yet.
- For a compiled language every test reads everything the compiler read, so
  every part is reached by almost every change. That is true, and it means
  `quick` saves nothing there until parts are smaller than a build.
- In Python, a package whose `__init__` imports all its modules makes every
  test read all of them. `quick` then runs everything for any change in the
  package: correct, and no faster.
- Failures are not run a second time to see whether they are flaky.
  `temsel check` does that.
- Noting what the parts read takes as long as running every part alone, each
  time the baseline moves in a file the parts read. That is several times the
  whole check (see below), because every part starts its runner anew.
- A file that comes or goes in a directory where Python looks for modules (the
  root of the repository, for `python -m pytest`) reaches every part: it could
  be a module of that name.

## What was measured

Two repositories of other people, read and never written: a clone on a Linux
machine in the cloud, Python 3.13, two cores for each trial. The scripts are in
[tools/quick-trial](../tools/quick-trial); the numbers are theirs, not rounded
in favour of anything.

### rich

[Textualize/rich](https://github.com/Textualize/rich) at `7d14833`: 63 files of
tests, 976 tests, the whole check takes 5.2 s.

**One line of source broken, 80 times** (a comparison turned round, a constant
moved by one, a statement taken out; `mutants.py`):

| | `quick` | whole check |
|---|---|---|
| seconds, median | 0.93 | 5.29 |
| seconds, mean | 2.56 | 5.67 |
| all 80 together | 205 s | 454 s |
| files of tests run, median | 4% | all |

The whole check saw a new failure for 28 of the 80 lines, 972 failing tests in
all. `quick` reported 971 of them, and none that the whole check did not have.
The one it did not run, `tests/test_console.py::test_brokenpipeerror`, passed
when the whole check ran it again on the same broken code: it races two
programs over a pipe, and its file does not read the file that was broken. So
no failure that a change caused was missed. For 5 lines `quick` ran nothing
(no test reads the file); the whole check found nothing there either.

Where a line did break something, `quick` took 4.86 s (median) against 5.37 s:
the lines that break tests are in the files that most tests read.

**The last 40 steps of the main line, each held against the one before**
(`replay.py`):

| | steps | `quick`, median | whole check, median |
|---|---|---|---|
| ran nothing (notes, change log) | 12 | 0.03 s | 5.2 s |
| ran some files of tests | 25 | 5.21 s | 5.18 s |
| ran everything | 3 | 5.4 s | 5.3 s |
| all 40 together | | 118 s | 210 s |

38 tests gave another result after a step than before it. `quick` ran 37 of
them. The one it did not run is `test_brokenpipeerror` again, on a step that
changed only `CHANGELOG.md`: it had failed before and passed after.

The steps that changed code changed `rich/text.py`, `rich/console.py`,
`rich/cells.py`: files that 44 to 53 of the 63 files of tests read. There
`quick` runs nearly everything and saves nothing. And each time the baseline
moved in such a file, noting the parts again took 14.9 s (median): three times
the whole check.

### fastapi

[fastapi/fastapi](https://github.com/fastapi/fastapi) at `a9b888c`: 558 files of
tests, 5,294 tests, the whole check takes 109 s in one process. Two tests fail
there on the baseline already, for want of things this machine does not have;
`quick` said so (`"on_baseline": "fails"`) and did not count them.

Noting all parts took 551 s on two cores: five times the whole check, since
each of 558 parts starts Python and imports the package for itself.

What the notes say (`reach.py`; read from the notes, not timed):

| Changed file | files | reaches | their parts take |
|---|---|---|---|
| `fastapi/**`, the package | 44 of 55 | 506 or 537 of the 558 files of tests | as long as the whole check |
| `fastapi/**`, the rest | 11 | 1 to 46 | 2 to 130 s |
| `docs_src/**`, the examples | 437 of 490 | 1 | 1.9 s (median) |
| `docs_src/**`, the rest | 53 | 2 to 16 | 7 s (median), 3 to 30 s |

Three real steps of the main line were replayed, then the trial was stopped:
each step that changes the package takes nine minutes of noting, and these
steps are of two kinds only.

| Step | `quick` ran | `quick` | whole check |
|---|---|---|---|
| the version in `fastapi/__init__.py` | 537 of 558 files of tests | 106.0 s | 112.1 s |
| a fix in `fastapi/dependencies/utils.py`, with its tests | 543 of 559 | 109.9 s | 111.2 s |
| release notes | nothing | 0.08 s | about 110 s |

39 tests gave another result after a step than before it; `quick` ran all 39.
Of the last 21 steps of that main line, 7 change only release notes, 1 only the
workflows, and 13 change `fastapi/__init__.py` or a file every test imports.

### What this says

- **Nothing a change caused was missed**, in 80 broken lines and 40 real steps,
  after the one hole the first trial found was closed. Both trials were on
  Python and pytest; that is all they show.
- **It is seconds for a change in a file that few tests read**: a test, an
  example, a module at the edge, a document. On rich that is the middle case
  of a broken line picked at random (0.9 s for 5.3 s); on fastapi a change of
  an example (2 s for 109 s).
- **It saves nothing for a change in the middle of a package.** Every test
  imports those files, so every test read them, and a file is the smallest
  thing the system can see being read. The real steps of both repositories
  are mostly of this kind.
- **The notes are dear**: three to five whole checks each time the baseline
  moves in the middle of the package.

Getting below a file (which test ran which function or line) cannot be seen
from outside the program. It takes the coverage tool of each language, and is
not built.
