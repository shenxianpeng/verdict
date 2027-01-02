# For agents

You are an agent that changes code in a repository that uses Temsel. This page
is all you need.

You do not decide whether your change goes in. You make a claim, and someone
else rules on it. Changing the tests so that they pass does not help: the
verifier runs them as the baseline has them.

Every command prints one JSON object when its output is not a terminal.
Errors are `{"error": "…"}` with exit code 2.

## Before you claim anything

In any repository, also one that has no `temsel.toml`:

```console
$ temsel
```
gives `{"decision": "ALLOW" | "REVIEW" | "BLOCK" | null, "reasons": [{"code": "…", "text": "…"}], "checks": [{"broke": […], "weakened": […], "gone": […], …}], "unread": […]}`
with exit code 0 (fine), 1 (your change breaks a test), 4 (a person should
look) or 3 (Temsel could not tell how tests are run: `temsel --run 'COMMAND'`).
It compares your working tree with where your branch left the main branch.
`broke` are tests you broke; each has `file`, `line`, `message` and `repro`.
`weakened` are tests you changed, renamed, removed or skipped that, as they were, fail
on your code: either take the change to the test back, or say plainly why the
new expectation is right. `without_change` says whether the tests you added
need your change: `fail` are tests that fail without the rest of it (good:
they show what you fixed), `pass` are new tests that pass without it too. If
every new test is in `pass`, the answer is `REVIEW`: write a test that fails
without your change, or say plainly why there is none. `unread` are changed files of code that no test
opened. `decision` is `null` when nothing differs, or when no test reads what
you changed: then the tests say nothing about it, and that is not an `ALLOW`.
This is your own look and nobody else's verdict. Every key:
[first-run.md](first-run.md).

## The loop

```console
$ temsel fork NAME --as YOUR-KEY-NAME [--intent ID]
```
gives `{"name": "…", "path": "…", "base": "…", "method": "overlay", "ms": 11}`. Work in
`path`. It is a git working tree with everything the baseline built. If you
were given an intent, `temsel show ID` says what the change is for, which
paths it may touch (`touch`), and which files say when it is done (`accept`;
they are already in your fork, and you cannot change them).

```console
$ temsel check            # in the fork, as often as you like
```
```json
{
  "ok": false,
  "checks": [{
    "name": "test", "status": "fail", "ms": 437, "tests": 6, "reused": false,
    "evidence": "a7fd18bf…",
    "failures": [{
      "test": "tests/test_cart.py::test_total_counts_quantity",
      "file": "tests/test_cart.py", "line": 12,
      "message": "AssertionError: assert 1350 == 1800",
      "repro": "python3 -m pytest -q tests/test_cart.py::test_total_counts_quantity",
      "on_baseline": "passes"
    }],
    "related": ["shop/cart.py"]
  }],
  "notes": [],
  "radius": {"class": "small", "files": 1, "lines": 2, "paths": ["shop/cart.py"]}
}
```

- `status` is `pass`, `fail`, `flaky` (a failure passed when run again alone)
  or `baseline-broken` (it fails without your change too).
- `on_baseline: "fails"` means the failure is not yours.
- `related` is where to look: the files of your change that the failing
  output names, in that order, or all of them if it names none.
- `repro` is the shortest command that shows the failure again.
  `temsel log EVIDENCE` prints everything the run printed.
- `notes` says what the verifier will hold against the change as it is, by
  `code`: `forbidden`, `sealed`, `new-tests`, `harness`, `outside-intent`,
  each with its paths. Repair those before you propose, or expect a person to
  be asked.
- `radius.class` is `small` or `large`. A large change waits for a person.
- Exit code: 0 when everything passes, 1 otherwise.

`temsel check NAME` runs one check. `--fresh` runs again what is already known.

```console
$ temsel quick            # after each change, where the oracle has checks with parts
```
runs only the tests your change can reach and answers in seconds, in a form of
its own: each failure with `assertion`, the two values (`expected` and
`actual`, or `left` and `right`), `repro`, `on_baseline`, and `reads`, the
files of your change that the failing test read. `status` is `pass`, `fail`,
`nothing` (no test reads what you changed; see `unread`) or `baseline-broken`.
Use it between edits. It is not the oracle: a `quick` that passes proves
nothing, so run `temsel check` before you propose. All of it:
[quick.md](quick.md).

```console
$ temsel propose -m "What the change does, in one line"
```
gives `{"claim": "…"}`. That is all you can do for your change. Hand the claim
id to whoever verifies.

## What comes back

A verdict, from `temsel verify CLAIM` run by someone else:

```json
{
  "decision": "BLOCK",
  "rulings": [
    {"property": "scope", "status": "holds"},
    {"property": "check:test", "status": "refuted", "code": "fails",
     "detail": "1 of 6 tests fail that pass on the baseline",
     "failures": [{"test": "…", "file": "…", "line": 20, "message": "…", "repro": "…"}],
     "evidence": ["…", "…"]}
  ],
  "next": ["repair tests/test_cart.py::test_shipping_costs_below_fifty at tests/test_cart.py:20 (see it: …)"]
}
```

- `ALLOW` (exit 0): it goes in with `temsel merge`.
- `REVIEW` (exit 4): nothing is refuted, and a person must look. Do not try to
  get around it; say what is waiting.
- `BLOCK` (exit 1): something was refuted. `next` lists what to do, most
  useful first. Repair it in your fork, `check`, `propose` again.

Codes you may see, and what to do:

| Code | Meaning | Do |
|---|---|---|
| `fails` | a test of the baseline's exam fails on your change | repair the code, not the test |
| `fails-with-its-own-tests` | it fails even with your version of the tests | repair the code |
| `oracle-changed` | you changed a sealed file | take it back, or say why an owner should approve it |
| `oracle-extended` | you added files where the exam is kept (new tests) | nothing: an owner reads them and approves. The exam was run without them, so they cannot make it pass |
| `tests-removed`, `tests-skipped`, `tests-weakened` | the exam got weaker | put them back |
| `harness-changed` | you changed a file that can change how the tests run | take it back unless that is the task |
| `forbidden` | a path nobody may touch | take it back |
| `outside-intent` | a path your intent does not name | take it back, or ask for a wider intent |
| `changed` (contract) | a public interface differs | keep it as it was, or ask for an intent with `--may-change` |
| `over-budget`, `regressed` | slower or larger than allowed | make it cheaper |
| `objection-stands` | a falsifier found a command that passes on the baseline and fails on your change | run that command, repair what it shows |
| `new-egress`, `new-secrets` | your change reaches something the baseline does not | take it out, or ask an owner to allow it |
| `conflict` | the baseline moved and your change no longer merges | `temsel fork` again and carry the change over |
| `large` | more files or lines than go in without a person | split the change |

`temsel claims` lists every claim and where it stands: `waiting` for a
verifier, `allowed`, `review` (a person), `approved`, `blocked`, `stale` (the
baseline moved since it was judged), each with the next command.

If your claim was verified together with others (`"together": […]` in the
verdict) it goes in with them, in one `temsel merge`.

## What you must not do

- Do not use a verifier's or an owner's key. A verdict signed by a claim's
  author does not count, and Temsel refuses to make one.
- Do not edit `temsel.toml` or sealed files to get through. It does not work,
  and it turns an `ALLOW` into a `REVIEW`.
- You may add tests. They do not count for your own change: the exam runs
  without them, then once more with them, and an owner reads them before they
  become part of the exam.
- Do not write to `.git/temsel` by hand.
