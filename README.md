# Temsel

A CI system for coding agents, not for people. Early work.

The name comes from *temse*, an old English word for a sieve. The project was
called Verdict before.

Temsel runs the checks of a repository in isolation, notes every file each
check read, and answers in a few lines: the change passed, the change broke
something, the base revision was broken already, the check is flaky, or it
cannot tell. A check whose inputs did not change is not run again.

So far: the engine and the queue, on one Linux machine, x86_64 or arm64. On other
systems, such as macOS, it builds, but `run`, `serve` and `audit` only say that
they cannot check anything there. A Mac can run it in [a virtual machine](docs/mac.md).

## Use

`temsel.toml`, at the root of the repository:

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
$ temsel run                  # the working tree, with uncommitted files
test: FAIL, caused by this change (4.1 s)
  src/lib.rs:4:5: error[E0308]: mismatched types
  repeat: temsel run test   log: temsel log 3f0c2a91bd
```

Every file that a check so much as asks about counts as read, since its size
says something of its content. A build tool asks about all files to see which
changed. For a check that uses sizes and times for nothing else, `trust_stat`
makes only files that are opened count, and more results are reused.

Exit code: 0 passed or flaky, 1 the change's fault, 2 wrong use, 3 unknown,
4 the base revision is broken in the same way.

`temsel explain CHECK` says which files are the reason for a new run.
`temsel audit` runs checks that would be reused, and compares.

Agents can ask for one JSON object instead, with what to do next, on the command
line (`--protocol 1`) or over MCP (`temsel mcp`): [the protocol](docs/protocol/README.md).

[A skill](skills/temsel/SKILL.md) tells an agent what Temsel can do, how to connect
and how to act on an answer. It is in the open [Agent Skills](https://agentskills.io)
format. To have agents find it by themselves, copy `skills/temsel` into the
repository that Temsel checks:

- `.claude/skills/temsel` for Claude Code;
- `.agents/skills/temsel` for Codex, GitHub Copilot and others that read that directory.

## What an agent really ran

An agent says in its pull request that all tests pass. [seen/](docs/seen.md) notes
which checks it really ran, on which system, with which result and for exactly which
code, and shows that on the pull request. It needs neither the engine nor `temsel.toml`.

## Many agents at once

```console
$ temsel submit --agent claude-7      # the working tree, or --rev COMMIT
c-42: queued, 17 ahead, about 90 s
$ temsel wait c-42
c-42: REFUSED, it breaks test
  src/lib.rs:4:5: error[E0308]: mismatched types
```

`temsel submit --watch`, started in the background, prints the answer as soon as it
is there, so that the agent can go on with other work and
[is told](docs/hub.md#be-told-and-do-other-work-meanwhile).

`temsel serve` works through the queue. It merges a batch of changes, checks
them as one, and accepts all of them, or finds out which ones to refuse.
Accepted changes are on `refs/temsel/next`; `main` is only read.

An agent may have 3 changes in the queue, and a newer one for the same branch
or `--topic` replaces the older one. When main itself is broken, everything
waits, and `wait` tells exactly one agent to repair it.

Several checks often compile the same library. With `cache = true` a check gets
`$TEMSEL_CACHE`, a directory that all such checks share, for ccache or a
similar tool. What is read there does not count as an input, so the tool must
be sure itself that an entry fits; set `CCACHE_NODIRECT=1`, since ccache can
otherwise miss a new header that hides an old one.

Exit code: 0 queued or accepted, 1 refused, 2 wrong use, 4 you are asked to
repair main, 5 not now, try again later.

Agents that work in other clones can hand in changes too, to [a service](docs/hub.md)
that `temsel hub` runs. So far it says whether a change is good, and merges nothing.

## Limits

- What is not a file is not seen: the clock, random numbers, the number of
  processors. `temsel audit` is there to find checks that depend on them.
- `/work` has no `.git`. Submodules and Git LFS are not supported.
- Linux 5.19 or newer, with user namespaces. A check cannot use them itself.
- Following a check costs time: on a build from nothing, 4% to 14% in the
  measurements so far, most where a compiler asks for many paths.
- Checks are isolated from each other and from mistakes. This is not a
  boundary against hostile code.
- A change can also change `temsel.toml`, and so drop a check.
- A refusal names the first check that failed, not all of them.
- A run is not stopped when its change is replaced meanwhile.
- When main no longer merges with the accepted changes, `serve` stops.
- Results stay on one machine, in `.git/temsel`, and are not cleaned up yet.

Plans and measurements: [step 1](docs/plan-step-1.md), [its results](docs/results-step-1.md),
[step 2](docs/plan-step-2.md), [its results](docs/results-step-2.md),
[step 3](docs/plan-step-3.md).
Changes to this repository are judged by [the gate](docs/gate.md), as a dry run.
