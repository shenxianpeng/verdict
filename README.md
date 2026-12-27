# Verdict

A CI system for coding agents, not for people. Working name, early work.

Verdict runs the checks of a repository in isolation, notes every file each
check read, and answers in a few lines: the change passed, the change broke
something, the base revision was broken already, the check is flaky, or it
cannot tell. A check whose inputs did not change is not run again.

This is step 1: the engine, on one x86_64 Linux machine.

## Use

`verdict.toml`, at the root of the repository:

```toml
base = "main"                  # what a failure is compared with

[check.test]
run = "cargo test --offline"   # by `sh -c`, at the root
outputs = ["target"]           # kept from one run to the next
home = [".cargo", ".rustup"]   # all that the check can see of $HOME
env = { RUST_BACKTRACE = "0" }
timeout = 600                  # seconds
trust_stat = true              # see below
network = false                # true: allowed, and then nothing is reused
```

```console
$ verdict run                  # the working tree, with uncommitted files
test: FAIL, caused by this change (4.1 s)
  src/lib.rs:4:5: error[E0308]: mismatched types
  repeat: verdict run test   log: verdict log 3f0c2a91bd
```

Every file that a check so much as asks about counts as read, since its size
says something of its content. A build tool asks about all files to see which
changed. For a check that uses sizes and times for nothing else, `trust_stat`
makes only files that are opened count, and more results are reused.

Exit code: 0 passed or flaky, 1 the change's fault, 2 wrong use, 3 unknown,
4 the base revision is broken in the same way.

`verdict explain CHECK` says which files are the reason for a new run.
`verdict audit` runs checks that would be reused, and compares.

## Limits

- What is not a file is not seen: the clock, random numbers, the number of
  processors. `verdict audit` is there to find checks that depend on them.
- `/work` has no `.git`. Submodules and Git LFS are not supported.
- Linux 5.19 or newer, with user namespaces. A check cannot use them itself.
- Following a check costs time: on a build from nothing, 4% to 14% in the
  measurements so far, most where a compiler asks for many paths.
- Checks are isolated from each other and from mistakes. This is not a
  boundary against hostile code.
- Results stay on one machine, in `.git/verdict`, and are not cleaned up yet.

[Plan and rules for step 1](docs/plan-step-1.md)
