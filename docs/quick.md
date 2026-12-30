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
the tool has to open it, and shows that it depends on it.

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
  change reaches it, or `"new": true`.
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
- Noting what the parts read takes about as long as running every part alone,
  once for a baseline.
