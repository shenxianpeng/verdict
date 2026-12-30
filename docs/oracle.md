# The oracle: `temsel.toml`

One file at the root of the repository says what every change is held to, how
much a change may touch without a person, and whose word counts.

It is **always read from the baseline**, never from the change that is being
judged. A change to this file changes nothing about its own verdict; it is a
proposal to change the oracle, gets `REVIEW`, and takes effect once an owner
approved it and it was merged.

`temsel init` writes a first version from what the repository holds. Read it
before you commit it.

```toml
[oracle]
# The exam. The verifier takes these files from the baseline, whatever a
# change did to them. A change to one of them needs an owner.
sealed = ["tests", "**/*_test.go"]
# Paths that no change may touch. Touching one is BLOCK.
forbidden = ["deploy", ".github"]

# What is run. Any number of these.
[[check]]
name = "test"
run = "python3 -m pytest -q -rA"   # by `sh -c`, at the root of the tree; on Windows, Git's sh
format = "auto"                    # cargo, pytest, go, tap, junit:PATH, or auto
timeout = 600                      # seconds
inputs = ["src/**", "tests/**"]    # what it reads; empty means the whole tree
one = "python3 -m pytest -q {}"    # how to run one test alone, to see a failure again
on = []                            # the systems it is run on; empty means every one
parts = ["tests/**/test_*.py"]     # for `temsel quick`: files of tests that can each run alone,
some = "python3 -m pytest -q -rA {}"  # and how to run only some of them; see quick.md

# An interface that must stay as it is: the output of a command, or a file.
[[contract]]
name = "api"
run = "python3 api.py"             # or: file = "openapi.json"
mode = "strict"                    # or additive: new lines are let in, none may go

# A measure with a limit.
[[budget]]
name = "startup"
run = "./target/release/app --version"
prepare = "cargo build --release"  # run first, not measured
measure = "time"                   # milliseconds it takes; or stdout: the last number it prints
runs = 5                           # the median counts
max = 200                          # never more than this
max_regress = 10                   # nor this many percent more than the baseline, measured now

# Anything else that tries to refute a change. See below.
[[falsifier]]
name = "fuzz"
run = "tools/fuzz-diff.sh"

# Asked again and again after the merge: `temsel observe`.
[[probe]]
name = "health"
run = "curl -fsS https://example.org/health"
# measure = "time"; max = 300

[env]
# Commands whose output is part of the environment that a result belongs to.
probe = ["python3 --version"]
# Variables a command gets, besides PATH, HOME, LANG, TERM, TMPDIR, USER.
pass = ["DATABASE_URL"]
# Variables that are secrets. A command gets them, and that is noted.
secrets = ["NPM_TOKEN"]
# Places of secrets that commands may use, as paths from the root.
secret_files = ["home/ci/.npmrc"]
# Addresses a change may newly reach, as they are noted.
egress = ["10.0.0.5:5432", "dns"]
# Whether commands have a network at all. Without one, an attempt fails and is noted.
network = false
# Look at every file a command opens. Costs time where many small programs start.
watch_files = true
# What is built here still works when its directory is moved (only matters off Linux).
movable = false

[policy]
# A change this small, with nothing refuted and nothing unknown, goes in with no person looking.
allow_files = 10
allow_lines = 400
# Every changed path must be under one of these. Empty: any.
allow_paths = []
# Let a change that adds files in sealed places (new tests) in without a person.
allow_new_tests = false
# Let a change in although its runs could not be watched: true, false, or the
# systems where that may be, such as ["macos", "windows"]. The verdict says
# which evidence was weaker either way.
allow_unwatched = false
# Let in alone only changes whose intent an owner sealed.
owner_intent = false

# The systems every change must be shown to work on: linux, macos, windows.
# One that nobody ran the oracle on is unknown. Empty: only where the verifier is.
[platforms]
required = ["linux", "macos", "windows"]

[trust]
# Owners seal the exam, approve what needs review, move the baseline by hand.
owners = ["ed25519:…"]
# Verifiers rule on claims. The author of a change never rules on it, whatever is listed here.
verifiers = ["ed25519:…"]

# Keys that only say what the oracle did on one system. They rule on nothing.
[trust.witnesses]
macos = ["ed25519:…"]
windows = ["ed25519:…"]

[merge]
# This branch follows the baseline when a change is let in.
branch = "main"
```

Unknown keys are an error, so a typing mistake does not silently weaken the oracle.

## How a check is read

The output of a check is parsed into tests with their results. Temsel reads
`cargo test`, pytest (`-rA` gives every test by name), `go test` as text and
as JSON, TAP, and JUnit XML (`format = "junit:report.xml"`). Where it knows no
names, a command that exits with something else than 0 is one failure, with
the first `path:line` of its output.

Each failure has the test, the file and line, the message, and the shortest
command that shows it again. Up to three failures of a run are run once more,
alone: one that passes then is **flaky**, is said to be so, and is never kept
as a pass.

A check's result belongs to the files it read and the environment it ran in.
With `inputs`, a change that touches none of them is answered from what is
known, by anyone who asks.

## What the verifier holds against a change, beyond its tests

- **Sealed places** are as the baseline has them when the oracle runs: files
  the change modified or deleted there are restored, and files it added there
  are set aside. A new file of tests can change what the old tests see (it is
  imported before them, it can replace a function), so it is no part of the
  exam on the change that brings it. Then the oracle runs a second time with
  the change's own version, and both runs must hold.
- **A change in a sealed place needs an owner**, also when it only adds tests:
  `oracle-changed`, `oracle-extended`. An owner reads the new tests and runs
  `temsel approve`; reading the exam instead of the code is what is left of
  review. Tests that an owner sealed into the intent (`--accept`) need nothing
  more. `[policy] allow_new_tests = true` lets added tests in without a
  person, at the risk that one of them quietly weakens the exam for every
  later change.
- **Tests that are gone or skipped** compared with the baseline, and test files
  with fewer assertions, are `unknown`: a person looks.
- **Files that can change how the oracle's commands run** are `unknown`
  (`harness-changed`): files that test tools read on their own
  (`conftest.py`, `pytest.ini`, `pyproject.toml`, `tox.ini`, `setup.cfg`,
  `sitecustomize.py`, `package.json`, `jest.config.*`, `vitest.config.*`,
  `.mocharc*`, `build.rs`, `.cargo/`, `rust-toolchain*`, `Makefile`,
  `justfile`, …); a file that a check's command names (`sh run_tests.sh`);
  and a new file or directory at the top that is named like a word of a
  command (`pytest.py` beside `python3 -m pytest` would be run in place of
  pytest). Seal the scripts your checks run, and none of this needs a guess.
- **Contracts** are compared line by line with the baseline's. A difference is
  refuted unless an owner sealed an intent with `--may-change NAME`.
- **Budgets** are measured on the change and, before anything is blamed, again
  on the baseline on the same machine.
- **Egress and secrets**: every address a run tries to connect to and every
  secret it opens is noted; what the baseline's runs did not reach is refuted
  unless `[env] egress` or `secret_files` names it. On Linux the places where
  secrets are kept (`~/.ssh`, `~/.aws`, `~/.config/gh`, Temsel's own keys, …)
  are not there for a command at all.

## More than one system

With `[platforms] required`, the checks are run on each of those systems: by
the verifier where it is, by a witness on the others
(`temsel pack`, `temsel witness`, `temsel verify --with`). Each system's
result on the change is held against the baseline's result from that same
system. How, and what is weaker on macOS and Windows:
[platforms.md](platforms.md).

## Falsifiers

A falsifier is any program that tries to break a change: a fuzzer, a
differential tester, a model that writes tests. It never says "pass", and what
it says settles nothing. It can only object, with a command:

```json
{"run": "python3 -m pytest -q extra/test_edge.py", "files": {"extra/test_edge.py": "…"}, "why": "empty carts"}
```

One such line per objection goes to the file named by `$TEMSEL_OBJECTIONS`.
The falsifier is given `$TEMSEL_BASELINE` and `$TEMSEL_CHANGE` (two
directories), `$TEMSEL_DIFF` (a file) and `$TEMSEL_GOAL`. Temsel then puts the
files in place and runs the command itself: it must succeed on the baseline
and fail on the change, twice. Only then is the change refuted, and the
command is the evidence. A falsifier that crashes or times out makes the
ruling `unknown`, not `holds`. At most five objections of each are tried.

This is where a model belongs in Temsel: it may look for what is wrong, and
what it finds has to be something that anyone can run again.

## After the merge

`temsel observe` runs the probes against the baseline (with `--oracle`, the
checks too) and writes what it finds as claims with evidence, like any other.
With `--rollback`, a refuted one moves the baseline back to what it was before
its last move, by a new commit; nothing is rewritten. `temsel rollback` does
the same by hand, for an owner.
