# Temsel

[中文](README.zh-CN.md)

**Verification for a time when agents write the code.**

Today's CI answers one question: *did a fixed script exit with 0 on this
commit?* That was enough while a person wrote the change and another person
read it. An agent can make the script exit with 0 by weakening the test, and
twenty agents can each be green and wrong together.

Temsel does not make that pipeline faster. It changes what is being asked. A
change goes in when **a claim about it was tried by someone who is not its
author, against an exam the author could not rewrite, and could not be
refuted**.

```console
$ temsel verify f90504edc4d8
BLOCK  2 files, 4 lines: small radius  (verdict b80530259c19)
  holds   scope
  unknown oracle [oracle-changed]: the change modifies or deletes sealed files: tests/test_cart.py. They were judged as the baseline has them; an owner must approve the new ones
  REFUTED check:test [fails]: 1 of 6 tests fail that pass on the baseline
      tests/test_cart.py::test_shipping_costs_below_fifty  tests/test_cart.py:20
        assert 0 == 490
  holds   check:test [with-its-own-tests]: 6 tests, with the sealed files as the change has them
  holds   egress
  holds   secrets
next: repair tests/test_cart.py::test_shipping_costs_below_fifty at tests/test_cart.py:20 (see it: python3 -m pytest -q tests/test_cart.py::test_shipping_costs_below_fifty)
next: take back the changes to tests/test_cart.py, or ask an owner to approve them
```

That agent broke shipping and edited the test until its own run was green.
The verdict was given on the test as the baseline has it.

## One command

Before any of that is set up, in any repository:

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
    …
same      2533 tests as before
ran       14 of 21 test files; the others read nothing that changed

BLOCK: 1 test passes on origin/main and fails with the change (and 1 more above)  (26 s)
```

No `temsel.toml`, no key, no baseline. Temsel finds how the repository runs
its tests, runs them on your change and on the branch you left, and says
which results changed, which tests are gone or were weakened, whether the tests
that come with the change fail without the rest of it, and which changed
files no test opened: `ALLOW`, `REVIEW` or `BLOCK`, as text for you and as
JSON for an agent. Your working directory is not written to. After the first
run a small change takes seconds, because only the test files that read what
changed are run again.

This is the author's own look, not a verdict: it is not signed and runs where
the change was made. Everything below (sealed intent, a verifier who is not
the author, signed evidence, policy) is there when you want it, and none of it
is needed for this. All of it: [docs/first-run.md](docs/first-run.md).

## Four objects

Everything in Temsel is one of four things, each named by the hash of its
content, as in git.

| Object | What it is |
|---|---|
| **Intent** | What a change is for, what it may touch, and the tests that say when it is done. Sealed before the work starts, by someone who is not the author. |
| **Snapshot** | A tree of code and the environment it runs in, by content. A pointer, not a copy: forking one takes milliseconds. |
| **Claim** | "This snapshot has this property." Anyone may claim. |
| **Evidence** | The command, what it gave, what it reached, and how to see it again. Signed, and reused by everyone who asks the same question. |

A merge is a **verdict** over the claims of a change: `ALLOW`, `REVIEW` or
`BLOCK`. It is signed by a key that the baseline trusts and that is **not the
author's**. An author can never pass its own change, and nothing an author
says is taken as evidence for a verdict.

## The loop

Real commands and their real output, on a small Python project
([the whole run](docs/walkthrough.md)).

**1. A task comes in, and when it is done is sealed.** The owner writes the
test that the result must pass. The author will get it, and cannot change it.

```console
$ temsel intent --goal "Orders of 100.00 or more get 10% off: discount(amount)" --accept tests/test_discount.py --may-change api
intent 68471b50a8a0 sealed by owner: Orders of 100.00 or more get 10% off: discount(amount)
  done when these pass: tests/test_discount.py
  may change the interface: api
next: temsel fork --intent 68471b50a8a0
```

**2. The agent gets a fork of the known-good state**, with everything the
baseline already built.

```console
$ temsel fork discount --as agent-1 --intent 68471b50a8a0
discount: .git/temsel/forks/discount (overlay, 11 ms)
```

**3. It works, and asks as often as it likes.** A failure comes back as data:
the test, the place, the message, the command that shows it again, whether the
baseline fails there too, whether it is flaky.

```console
$ temsel check
test: FAIL (438 ms, 6 tests)
  tests/test_discount.py::test_ten_percent_from_a_hundred  tests/test_discount.py:9
    assert 0 == 1000
    again: python3 -m pytest -q tests/test_discount.py::test_ten_percent_from_a_hundred
```

Between two edits, `temsel quick` runs only the tests that the change can
reach, chosen by which files each file of tests really read, and answers in
the same form in seconds. That is a hint for the author and never evidence:
[docs/quick.md](docs/quick.md).

**4. It claims to be done, and someone else rules on that.** The verifier runs
the sealed oracle again itself.

```console
$ temsel propose -m "Add discount(amount): 10% off from 100.00 on"
claim d44f433bb0b4
$ temsel verify d44f433bb0b4 --as agent-1
temsel: the author of a claim cannot rule on it: verify with another key
```

**5. Beyond red and green, behaviour is held against the baseline:** test
results, interfaces, performance budgets, and what the change reaches on the
network and among the secrets of the machine.

```console
$ temsel verify d44f433bb0b4
ALLOW  2 files, 15 lines: small radius  (verdict 5d5680b3f97c)
  holds   scope
  holds   check:test: 6 tests
  holds   contract:api [changed-as-intended]: +discount(amount)
  holds   egress
  holds   secrets
  holds   done: the intent's own tests are in place: tests/test_discount.py
next: temsel merge d44f433bb0b4
```

**6. Small radius and nothing refuted: it goes in with no person looking.**
Anything else stops: `REVIEW` waits for an owner, `BLOCK` goes back to the
author with what to repair.

```console
$ temsel merge d44f433bb0b4
merged: commit f130a3274385, the new baseline is 8ff841ffd103; main follows
```

After the merge the same questions are asked again (`temsel observe`), and
what no longer holds moves the baseline back. A canary and a rollback are the
same claims, asked later.

### Green is not enough

Tests pass here. The change also calls an address the baseline never called,
and changes a public signature:

```console
$ temsel verify 79257ebf0a14
BLOCK  1 files, 12 lines: small radius  (verdict 9c852e3e1529)
  holds   scope
  holds   check:test: 6 tests
  REFUTED contract:api [changed]: -shipping(amount) | +shipping(amount, country='DE')
  REFUTED egress [new-egress]: tries to reach what the baseline does not: 203.0.113.7:443
  holds   secrets
```

### Twenty agents at once

Claims that are verified together are put on top of each other, and the
oracle runs once on what the baseline would become with all of them. If it
does not hold, the group is halved until the one that breaks it is found. The
others still go in.

```console
$ temsel verify a56978fcc457 b908609b3e71 da84159506d3 cdf9ac2a9cdf f2830c55ae58 d444085afd87
5 of 6 may go in together, 1 blocked, 0 not ruled on  (4 runs of the oracle)
  ALLOW  a56978fcc457
  ALLOW  b908609b3e71
  ALLOW  da84159506d3
  BLOCK  cdf9ac2a9cdf  check:test [fails]: 1 of 6 tests fail that pass on the baseline
           tests/test_cart.py::test_total_counts_quantity  tests/test_cart.py:12
  ALLOW  f2830c55ae58
  ALLOW  d444085afd87
next: temsel merge a56978fcc457 b908609b3e71 da84159506d3 f2830c55ae58 d444085afd87
```

Two changes that merge cleanly as text and break each other are seen the same
way: the first goes in, and the second is blocked with the test that fails on
top of the first.

## Start

Temsel is one program, and it needs git. On macOS and Linux:

```console
$ curl -LsSf https://raw.githubusercontent.com/temsel/temsel/main/install.sh | sh
$ cd your-repository
$ temsel               # nothing to set up: what does my change do to the tests?
```

The script takes the program for your system (Apple silicon or Intel; x86_64
or ARM Linux) from the [latest release](https://github.com/temsel/temsel/releases/latest),
checks it against the release's SHA-256, and puts it in `~/.local/bin`
(`TEMSEL_INSTALL` names another place, `TEMSEL_VERSION` another release). Run
it again to update. With Rust 1.85 or newer, `cargo install --git
https://github.com/temsel/temsel` builds the same program from source.

That is all for the first look. For verdicts by someone who is not the author:

```console
$ temsel init          # writes temsel.toml with a first guess at your oracle, and makes your key
$ $EDITOR temsel.toml  # the test command, the sealed paths, who is trusted
$ git add temsel.toml && git commit -m "The oracle"
$ temsel baseline HEAD # runs the oracle; a commit that fails it is not a baseline
$ temsel doctor        # what this machine lets Temsel do
```

Then give each agent a key name (`--as agent-1`) and the four commands it
needs: `fork`, `check`, `propose`, and reading what `verify` says.
[docs/agents.md](docs/agents.md) is written for the agent to read. Every
command answers with one JSON object when its output is not a terminal.

`temsel.toml` is read from the baseline, never from the change that is being
judged. A change to it, or to a sealed file, is a proposal to change the
oracle, and needs an owner. All of it: [docs/oracle.md](docs/oracle.md).

## What a verdict rules on

| Ruling | Refuted or unknown when |
|---|---|
| `scope` | a forbidden path is touched; a path the intent does not name |
| `oracle` | sealed files changed or tests added (the exam runs without them, and an owner reads them); files changed that decide how tests run; tests removed, skipped, or with fewer assertions |
| `check:NAME` | a test fails that passes on the baseline, on the sealed tests or on the change's own |
| `contract:NAME` | an interface differs from the baseline's, unless an owner sealed that it would |
| `budget:NAME` | a measure is over its limit, or grew more than allowed against the baseline measured now |
| `egress`, `secrets` | the change reaches an address or opens a secret that the baseline does not |
| `falsifier:NAME` | another program found a command that passes on the baseline and fails on the change, twice |
| `done` | the intent's own tests are not in place, or were not sealed by an owner |
| `radius`, `intent` | the change is larger than the policy lets in without a person |
| `merge` | the baseline moved and the change no longer merges |

Unknown is never `ALLOW`. A failure that the baseline has too is not blamed on
the change. A test that passes when run again is called flaky and is never
remembered as a pass.

## What Temsel is not

- Not a generator of pipeline files, and not a chat that explains logs.
- Not faster runners. Others sell those, and Temsel runs on any of them.
- Not AI code review. A model may take part as a falsifier: it can object,
  only with a command that Temsel then runs itself, and it can never say yes.
- Not a sandbox in which the author still declares success.

## What works where, and what does not yet

- **Linux** does everything. **macOS** forks by `clonefile` and runs the whole
  loop, but cannot watch what a command reaches, so egress and secrets are
  `unknown` and a verdict there is `REVIEW` at best unless the policy says
  otherwise. `temsel doctor` tells you.
- Keys are files. That the author cannot read the verifier's key is for the
  deployment to arrange (another user, another machine); on one account
  Temsel keeps honest agents apart, not hostile ones.
- Looking at every file a command opens costs time where tests start many
  small programs: 50% on Temsel's own suite, 13% on a pytest suite. It can be
  turned off; secrets stay out of reach.
- Bare `temsel` chooses tests by what they read on Linux only; on macOS it
  runs every test file each time and cannot name unread files.
- There is no service yet. Everything is local to one repository clone; a
  team shares verdicts by sharing that machine.

More: [docs/limits.md](docs/limits.md). The design and its reasons:
[docs/design.md](docs/design.md). The objects as JSON:
[docs/objects.md](docs/objects.md).

## Name

*Temse* is an old English word for a sieve. The flamingo is a filter feeder.

Temsel was rewritten from nothing on 2026-12-29 around the four objects. What
was here before, a CI engine and a queue, is in the history up to commit
`4a30a66`.

Apache 2.0.
