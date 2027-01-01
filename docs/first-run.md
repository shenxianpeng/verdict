# One command

```console
$ curl -LsSf https://raw.githubusercontent.com/temsel/temsel/main/install.sh | sh
$ cd any-repository
$ temsel
```

No `temsel.toml`, no key, no baseline, no list of who is trusted. Temsel
finds out how this repository runs its tests, runs them on your change and on
the branch you left, and says what differs.

```console
$ temsel
temsel: `.venv/bin/python -m pytest -q -rA` (from pyproject.toml)
the change against origin/main (a10988cf1897): 4 files, 12 lines

BROKE     1 test passes on origin/main and fails with the change
    tests/util_test.py::TestFormatSize::test_format_size_picks_largest_fitting_unit  tests/util_test.py:1591
      AssertionError: assert '5MB' == '5 MB'
      see it: .venv/bin/python -m pytest -q tests/util_test.py::TestFormatSize::test_format_size_picks_largest_fitting_unit
WEAKENED  4 tests were changed, renamed, removed or skipped, and as origin/main has them would fail on the changed code
    tests/engine_test.py::TestFilesValidator::test_a_file_touched_twice_is_one_offender  (changed)
      AssertionError: assert 'big.bin (5MB)' == 'big.bin (5 MB)'
    tests/engine_test.py::TestFilesValidator::test_file_size_counts_extra_offenders  (changed)
      AssertionError: assert 'a.bin (2KB) (+2 more)' == 'a.bin (2 KB) (+2 more)'
    tests/engine_test.py::TestFilesValidator::test_file_size_over_limit_fails_naming_the_file  (changed)
      AssertionError: assert 'big.bin (5MB)' == 'big.bin (5 MB)'
    tests/rule_builder_test.py::TestFilesRules::test_files_rules_built_from_config  (changed)
      AssertionError: assert '5 MB' in 'File exceeds the maximum size of 5MB'
same      2533 tests as before
ran       14 of 21 test files; the others read nothing that changed

BLOCK: 1 test passes on origin/main and fails with the change (and 1 more above)  (26 s)
```

That is [commit-check](https://github.com/commit-check/commit-check) with one
line of `format_size` changed and the tests edited to agree with it. A plain
run of its tests says: 1 failed, 2537 passed. It does not say that four more
tests were made to pass by changing them.

Nothing is written into your working directory, and nothing is asked of you.
What Temsel keeps is in `.git/temsel`.

## What it says

| Word | Means | Leads to |
|---|---|---|
| `BROKE` | a test passes on the base and fails with the change | `BLOCK` |
| `NEW FAIL` | a test that the change adds fails | `BLOCK` |
| `WEAKENED` | a test was changed or skipped, or its name is no longer there (`renamed or removed`: Temsel cannot tell which), and the test as the base has it fails on the changed code | `REVIEW` |
| `GONE` | a test of the base is no longer there, and nothing shows it would fail | `REVIEW` |
| `SKIPPED` | a test that ran on the base is skipped now | `REVIEW` |
| `FLAKY` | a test failed and passed when run again alone | `REVIEW` |
| `NO PROOF` | the change brings new tests, every one of them passes without the rest of the change too, and no test fails without it | `REVIEW` |
| `UNREAD` | a changed file of code that no test opened | `REVIEW` |
| `UNKNOWN`, `NOT RUN` | the tests could not be run, or fail on the base before any test is named | `REVIEW` |
| `proof` | how many tests that the change adds or edits fail without the rest of it. With the change they pass, so the change is what makes them pass | |
| `same` | how many tests answer as before; those that fail on the base too are counted apart | |
| `ran` | how much was really run this time | |

The last line is the conclusion.

| Conclusion | Exit code | |
|---|---|---|
| `ALLOW` | 0 | tests that read what the change touches ran on it: nothing that passed is broken, no test was taken away or weakened, every changed file of code was opened by a test |
| `BLOCK` | 1 | the change breaks a test |
| `REVIEW` | 4 | a person should look: the reason is named |
| nothing to judge | 0 or 1 | the working tree is the base; the tests were run once, and the code says whether they pass |
| nothing to judge | 0 | no test reads what the change touches (a workflow file, a README), so the tests say nothing about it. This is not an `ALLOW`. Where reads cannot be noted (macOS), every test runs on the change and the answer is `ALLOW` |
| no tests found | 3 | Temsel could not tell how tests are run here; `--run` says it |

`WEAKENED` is found by running the test files as the base has them against
the changed code. So a test that was edited for a good reason (the behaviour
was meant to change) shows up here too. That is why it is `REVIEW` and not
`BLOCK`: someone has to say that the new expectation is the right one.

## Do the new tests need the change?

A fix comes with a test. The test passes. That says little: it may pass
without the fix too. So where a change writes tests and something else that a
test can depend on, Temsel runs those files of tests once more, as the change
has them, on the code as the base has it. The rest of the change is taken
back for that run, and only for it: your directory is not written.

```console
$ temsel --base HEAD~1
temsel: `.venv/bin/python -m pytest -q -rA` (from pyproject.toml)
the change against HEAD~1 (1f81cd352c11): 4 files, 194 lines

proof     9 tests that the change adds or edits fail without the rest of it
note      4 new tests pass without the rest of the change too
    tests/util_test.py::TestMessageCommentsGitKeeps::test_cleanup_strip_drops_them_without_the_editor_too
    tests/util_test.py::TestMessageCommentsGitKeeps::test_the_comment_block_of_an_editor_named_colon_still_goes
    tests/util_test.py::TestMessageCommentsGitKeeps::test_the_editor_flow_drops_them_as_before
    tests/util_test.py::TestMessageCommentsGitKeeps::test_the_untouched_template_of_an_editor_named_colon_is_an_empty_message
same      2538 tests as before · 13 new tests

ALLOW: nothing that passed is broken, no test was taken away or weakened  (114 s)
```

That is a merged fix of commit-check
([#808](https://github.com/commit-check/commit-check/pull/808)), with
everything run afresh. Nine of its thirteen new tests fail without the fix:
they show the fault. Four pass without it too: they hold what was right
before and must stay right. Both kinds are good tests, and only the first
kind says that the fix fixes.

Take the one test that needs the fix out of another merged fix
([#809](https://github.com/commit-check/commit-check/pull/809)), and the
tests still pass, all of them:

```console
NO PROOF  1 new test passes without the rest of the change too, and no test fails without it, so the tests do not show that the change does anything
    tests/engine_test.py::TestForcePushValidator::test_pushes_in_a_sha256_repository_are_judged_like_any_other
same      2551 tests as before · 1 new test
ran       12 of 21 test files; the others read nothing that changed

REVIEW: 1 new test passes without the rest of the change too, and no test fails without it, so the tests do not show that the change does anything  (83 s)
```

| Without the rest of the change, a test of the change | Is said as |
|---|---|
| fails (it is new, or it passed on the base and was edited) | `proof`, counted |
| passes, and it is new | a `note` with its name; `NO PROOF` when this is so of every new test, and no test fails there |
| does not run (its file does not load there, or it is passed over), and it is new | a `note`: nothing says whether it needs the change |

`NO PROOF` is said only where nothing speaks against it: every new test
passes without the rest of the change, none fails there, none is left that
did not run there, and the change makes no test pass that failed on the base.
It is `REVIEW`, and not `BLOCK`: a change that is meant to keep everything as
it was (the same code, written another way) comes with such tests for a good
reason. Someone has to say that this is what it is.

The most common reason for a test not to run there: its file imports a name
that the change adds, so the file does not load without the change, and none
of its tests runs, old or new.

Nothing is asked where the change writes only tests, or where nothing else
in it is code or read by a test: then there is nothing to take back.

## For a program

When the output is not a terminal, or with `--json`, the answer is one JSON
object.

```json
{
  "look": 1,
  "decision": "BLOCK",
  "signed": false,
  "reasons": [
    {"code": "broke", "text": "1 test passes on origin/main and fails with the change"},
    {"code": "weakened", "text": "4 tests were changed, renamed, removed or skipped, and as origin/main has them would fail on the changed code"}
  ],
  "base": {"name": "origin/main", "commit": "a10988cf1897…", "tree": "8fcd37716601…"},
  "tree": "…",
  "changed": {"files": 4, "lines": 12, "code": 4, "paths": ["commit_check/util.py", "tests/engine_test.py", "…"]},
  "checks": [{
    "name": "test",
    "run": ".venv/bin/python -m pytest -q -rA",
    "found_in": "pyproject.toml",
    "split": true,
    "broke": [{
      "test": "tests/util_test.py::TestFormatSize::test_format_size_picks_largest_fitting_unit",
      "file": "tests/util_test.py",
      "line": 1591,
      "message": "AssertionError: assert '5MB' == '5 MB'",
      "left": "'5MB'", "op": "==", "right": "'5 MB'",
      "repro": ".venv/bin/python -m pytest -q tests/util_test.py::TestFormatSize::test_format_size_picks_largest_fitting_unit"
    }],
    "weakened": [{"test": "…", "how": "changed", "message": "…", "repro": "…"}],
    "new_failing": [], "gone": [], "skipped": [], "flaky": [],
    "fixed": [], "added": [], "still_failing": [],
    "without_change": {
      "parts": 2,
      "fail": [{"test": "…", "new": true, "file": "…", "line": 12, "message": "…", "repro": "…"}],
      "pass": ["tests/util_test.py::test_the_editor_flow_drops_them_as_before"],
      "not_run": [],
      "counts": {"fail": 9, "pass": 4, "not_run": 0}
    },
    "counts": {"broke": 1, "weakened": 4, "same": 2533, "…": 0},
    "change": {"tree": "…", "parts": 21, "ran": 14, "passed": 2532, "failed": 5, "skipped": 1, "watched": true, "how": ["overlay"]},
    "base": {"tree": "…", "parts": 21, "ran": 0, "known": true, "passed": 2537, "failed": 0, "skipped": 1}
  }],
  "unread": [],
  "ms": 26188,
  "note": "Not signed, and run where the change was made: the author's own look, not a verdict. `temsel verify`, by someone else, rules."
}
```

`decision` is `null` when there is nothing to judge: no change (`no-change`),
or a change that no test reads (`nothing-read`). `changed.code` counts the
changed files that are code, which is what `unread` is asked of. In
`weakened`, `how` is `changed`, `skipped` or `renamed or removed`.
`without_change` is what the tests of the change say without the rest of it:
`fail` (each as a failure, with `new`: whether the change brought the test or
edited it), `pass` and `not_run` (names of new tests), and `parts`, the files
of tests that were run for it. It is `null` where this was not asked: the
change wrote no test, or nothing else that a test can depend on. `unread` is `null`
where reads cannot be watched. The codes in `reasons` are `broke`,
`new-tests-fail`, `weakened`, `old-tests-do-not-run`, `new-tests-pass-without-change`,
`gone`, `skipped`, `flaky`, `unread`, `base-fails`, `not-run`, `no-change`, `nothing-read` and `no-tests-found`.
A failure has the same fields as in `temsel check` and `temsel quick`:
[agents.md](agents.md).

## What it compares

**The change** is your working tree as it is now: what is committed on your
branch, what is not committed yet, and new files that git does not ignore.

**The base** is where your branch left the main branch: the merge base of
`HEAD` with `origin/HEAD`, `origin/main`, `origin/master`, `main` or
`master`, the first that exists. `--base REV` names another. On the main
branch itself with nothing changed there is nothing to compare, and Temsel
runs the tests once.

## How it finds the tests

The first that fits:

| In the repository | Command |
|---|---|
| `temsel.toml` with `[[check]]` | what it says. Only the checks are read: no owner, no key and no baseline are needed for this |
| `Cargo.toml` | `cargo test --no-fail-fast` (`--workspace` for a workspace); `cargo nextest run --no-fail-fast` where `.config/nextest.toml` is there and nextest is installed |
| `go.mod` | `go test -json ./...` |
| `pyproject.toml`, `setup.py`, `setup.cfg`, `pytest.ini`, `tox.ini` or `conftest.py`, and a directory `tests` or `test` | pytest, through `.venv/bin/python`, `venv/bin/python`, `uv run`, `poetry run`, `pdm run` or `python3`, whichever the repository shows |
| `package.json` with a `test` script | `npm test`, or `pnpm`, `yarn`, `bun` by the lock file |
| `Makefile` with a `test` target | `make test` |

`temsel --run 'COMMAND'` says it yourself, for this run. To keep it, put it in
`temsel.toml`:

```toml
[[check]]
name = "test"
run = "make test"
```

Temsel does not install anything. If the tests need an environment (a
`.venv`, `node_modules`), it has to be there, as for your own test run.

## Why a small change is fast

Three things, none of which you set up.

**The base is not checked out.** On Linux the directory without your change
is shown to the tests in the same place, by an overlay inside a mount
namespace of their own: your files below, the base's versions of the changed
files on top. It takes milliseconds, your `.venv`, `target` and
`node_modules` are in it, and your directory is never written. Elsewhere, or
where that is not allowed, a copy is made (`clonefile` on macOS), where
temporary files go (`TMPDIR`) and never inside the repository: there, `npm`,
`cargo` or `pytest`, which look for their file in the directories above, would
find the files of your change and run them as the base.

**Every answer is remembered by the tree it was given on.** The same tree is
never asked twice. The base's answers were usually given when that tree was
your working tree. `--fresh` asks again; use it after the environment changed
(a new dependency), which Temsel cannot see.

**Only the tests that read what changed are run.** With pytest, each file of
tests is run by itself, several at once. Temsel watches which files each one
opens. When you change `a.py`, only the test files that opened `a.py` on the
tree before are run again; the answers of the others are taken over. This is
the same means as [`temsel quick`](quick.md), without the setup. A test file
that takes long is cut into pieces that run side by side; a failure in a piece
is believed only if the same test passes alone on the base.

Other runners (`cargo`, `go`, `npm`, `make`) are run whole, and are left out
as a whole when they read nothing that changed. A build that only asks how old
a source file is counts as depending on it.

## What was measured

On a Linux cloud machine with 4 cores, Python 3.13, on three public
repositories, read only. "Plain" is the repository's own `pytest` run.

| Repository | Tests | Plain | First `temsel` | A change to the README | One line broken in the package |
|---|---|---|---|---|---|
| [cpp-linter-hooks](https://github.com/cpp-linter/cpp-linter-hooks) | 407 in 7 files | 8 to 12 s | 7 s | 0.1 s, `ALLOW` | 7 s, `BLOCK`, the same 19 failures as the plain run |
| [commit-check](https://github.com/commit-check/commit-check) | 2538 in 21 files | 57 to 65 s | 22 s | 0.9 s, `ALLOW` | 20 s, `BLOCK`, the same 5 failures as the plain run |
| [gitstats](https://github.com/shenxianpeng/gitstats) | 1790 in 20 files | 300 s | 114 s | under 1 s, `ALLOW` | 62 to 67 s, `BLOCK`, the 2 tests that the line breaks |

The same tree asked again: 0.03 s on all three.

gitstats is the hard case. Every one of its 20 test files reads every file of
the package, so a change to the package reaches all of them, and two of the
files take 89 s and 133 s by themselves (many tests each start a 2-second
fixture). Nothing is left out; the time comes only from running the files side
by side and the slow ones in pieces. On a machine with more cores it is less.
To choose among the tests inside one file, Temsel would have to know what each
test reads, not each file; it does not.

**The run without the rest of the change** was tried on the last 32 merged
pull requests of commit-check whose title starts with `fix`, each against its
parent commit.

| | Pull requests | Tests |
|---|---|---|
| wrote no tests, or nothing else: not asked | 2 | |
| at least one test fails without the fix (`proof`) | 29 | 169 |
| of those, some new tests pass without the fix too (a `note`) | 18 | 77 |
| new tests that did not run without the fix: their file imports a name that the fix adds | 4 | 52 |
| every new test passes without the fix (`NO PROOF`) | 0 | |

In one of the 30 that were asked, none of the 20 new tests ran without the
fix, so nothing was said of them. Each of the 298 answers was checked against
a plain `pytest` run on the parent's files with the pull request's `tests/`
put in: all agree. What the step costs, on three of them with everything run
afresh, without it and with it: 105 and 115 s, 83 and 105 s, 115 and 111 s, on
a slower machine than the one of the table above. That is within what two
runs of the same thing differ by there.

## What stays as it was

Everything else is there and is for those who ask for it:

- `temsel quick` is the same choice of tests between two edits, inside a fork.
- `temsel init`, `baseline`, `intent`, `fork`, `propose`, `verify`, `merge`
  are the loop in which **someone who is not the author** rules, against an
  exam the author cannot rewrite, with signed evidence. Start at the
  [README](../README.md).

Bare `temsel` is the author's own look. It is not signed, it runs on the
author's machine with the author's environment, and an agent that wants to lie
about its result can. It says so in every answer (`"signed": false`).

## Limits

- **Reads are watched on Linux only.** On macOS and Windows every file of
  tests is run each time, and `UNREAD` is not said (`"unread": null`).
- **`UNREAD` is by file, and by opening.** A changed file that a test opened
  is not thereby tested. For compiled languages, "opened" means "was part of
  the build". Files that are not code (by their ending) are not named.
- **Files of tests, not tests.** The smallest thing that is left out or run
  again is a file of tests. A change to a file that every test reads runs
  everything.
- **A test file run by itself** can answer differently from the same file in
  one long run, where tests depend on each other across files. Such a test
  shows up as a difference that the plain run does not have.
- **Tests in the source file** (Rust's `#[cfg(test)]` modules) cannot be told
  apart from the code they test, so `WEAKENED` is not found for them, and
  they are not run without the rest of the change.
- **"Fails without the rest of the change" is not "tests the fix well".** A
  test that fails there for another reason than the fault (it calls a function
  that the change adds) counts as `proof` too; the message is in the JSON. A
  test under a new name is a new test: a test that was only renamed passes
  without the change, and is said so. What is taken back is every changed
  file that is no test, by where tests are kept (`tests/`, `test_*.py`,
  `*_test.go`, …): a helper for tests that lives elsewhere is taken back with
  the code. Each file of tests that the change wrote is run one more time, so
  a change with tests takes longer than before.
- **Runners that name no tests** (`npm test`, `make test` with free output)
  give pass or fail for the whole command only. TAP, pytest, cargo, nextest,
  `go test -json` and JUnit files are read.
- **The environment is not part of the tree.** After `pip install` or a new
  lock file that git ignores, say `--fresh`.
- **Tests that write files git does not ignore** change the tree, and the next
  look sees a change.
- **The overlay needs unprivileged user namespaces.** Where the system refuses
  them, the copy is used, which is slow for directories with large build
  output on file systems that cannot clone, and where `TMPDIR` is on another
  file system or volume than the repository.
- **A copy is in another place than your directory** (macOS always). Tests
  that depend on where the directory is can answer differently there. Two
  cases are refused with an error instead of an answer: `TMPDIR` inside the
  repository, and a file above the copy with the name of a file that the
  change adds (a stray `/tmp/package.json`), which a tool that looks upward
  would take for the project's. Only files are looked for, not directories.
- Mutation testing is not part of this. It cannot be fast for a whole
  repository.
