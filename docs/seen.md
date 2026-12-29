# What an agent really ran

An agent writes "all tests pass" in its pull request. This shows what it really
ran, in a comment such as:

| | Linux | macOS |
|---|---|---|
| tests | 👁 passed: 113 passed, 0 failed, 2 skipped<br>✅ passed on GitHub Actions | ⌛ out of date, the code is not the same any more. Was passed |
| clippy | ❌ failed: exit code 101 | — nothing seen |
| format | 👁 passed | — nothing seen |

It is no CI system: it runs nothing by itself, and only watches.

## How

- `seen/bin/cargo` stands in front of the real `cargo`. It passes everything on, and
  for a check of `seen/checks.json` notes the exit code, the numbers of tests, the
  system, and the code. So `cargo test | tail`, which hides the exit code from the
  hooks of Claude Code, is noted rightly, and so is a check in the background.
- `.claude/settings.json` has two hooks for Claude Code. At the start of a session one
  puts `seen/bin` in front of `PATH`. At the end of each turn the other writes the
  comment, if the branch has a pull request, with the `gh` of whoever runs the agent.
- `.github/workflows/seen.yml` brings the comment up to date after each push, also
  when no agent is running, and adds what GitHub Actions found by itself.

Without Claude Code, or if its hooks do not run:

```console
$ export PATH="$PWD/seen/bin:$PATH"
$ cargo test
$ python3 seen/seen.py show     # for the code as it is now
$ python3 seen/seen.py tell     # write it on the pull request
```

## The marks

- 👁 **seen**: noted on the machine of the agent, while the command ran.
- ✅ **independent**: run again by GitHub Actions, on the change merged with its base.
  Does not count if the change alters that workflow.
- ❌ failed. ❔ not sure, with the reason. ⌛ passed or failed, but on other code.
- — nothing seen. That is not "never ran": see the limits.

A result belongs to the content of all files that git does not ignore, committed or
not. After any other change to them, even in a document, it is out of date. A commit
alone changes nothing. If the files change during a run, the result is not sure.

Only the whole check counts. `cargo test one_name` or `cargo clippy` without
`-D warnings` is listed as a part. If the same code failed before it passed, the
comment says so. If the numbers of tests do not add up, it is not sure.

## Limits

- **It does not stop an agent that wants to deceive.** The agent can edit the notes,
  the comment and this program. It catches what is much more frequent: a check
  that was said to have run and did not, or ran before the last change.
- "Seen to pass" says nothing of whether the tests are good. A test that was deleted
  is only a smaller number.
- Only `cargo` is watched so far. Not seen are a `cargo` called by its full path, a run
  that was killed at once, and a machine where the hooks do not run.
- Claude Code reads the hooks of the directory it was started in, and only
  once a person trusts it. A session started in a directory above does not run them.
- Ignored files, environment variables and the version of the compiler are not noted.
- `tell` writes for the branch that is checked out where the session was started, not
  for other worktrees.
- Windows is not tried.

## What becomes public

The check, known options of the command (any other word becomes `…`), system, processor
type, cloud or local, the time, the seconds, the numbers of tests, and the hash of the
code. No paths, output, names of machines or persons. The comment is written by the
GitHub account of whoever runs the agent.
