# Design

## Why

CI assumes that a person hands in work when it is done, that waiting some
minutes is fine, that green means it can go in, that tests can be trusted
because people wrote them, that logs are read by eyes, and that one pipeline
belongs to one commit. Agents break every one of these. They change code
dozens of times in minutes, write their own tests, weaken assertions, delete
cases, mock what is in the way, and hand back something green.

Git is not a faster SVN: it made branches pointers and identity a hash of
content. Temsel is not a faster CI. It makes a branch of a whole environment
nearly free, and replaces the green light with a claim that others can refute.

## Objects

Every object is canonical JSON and is named by the BLAKE3 hash of its bytes.
Objects never change. Code trees are git trees.

- **Intent**: the goal, the snapshot the work starts from, a seal over the
  oracle as it was then, files that say when the work is done, the paths it may
  touch, the contracts it is meant to change.
- **Snapshot**: a git tree and the hash of the environment (system, processor,
  and the output of commands such as `rustc --version`). It has no author.
- **Claim**: a snapshot, a property, who claims it.
- **Evidence**: a command, the tree and environment it ran on, exit code,
  time, each test with its result, each failure with file, line and the shortest
  command to see it again, what it reached on the network, the whole output by
  hash. Its *key* is the hash of the question (the part of the tree the command
  reads, the environment, the command), so that the same question is answered
  once, whoever asks.
- **Verdict**: the ruling over the claims of one change, `ALLOW`, `REVIEW` or
  `BLOCK`, with a ruling on each property and the evidence for it.

Intents, claims, evidence and verdicts are signed with Ed25519 keys.

## Rules that do not bend

1. **The author never rules on its own claim.** A verdict counts only if its
   signer is a verifier that the *baseline* trusts and is not the claim's author.
2. **The oracle is read from the baseline.** `temsel.toml` and every sealed
   file are taken from the known-good baseline, not from the change. A change to
   them is a proposal to change the oracle, and needs an owner.
3. **Only the verifier's own evidence counts for a verdict.** An author's
   evidence helps the author and other authors; it settles nothing.
4. **Not sure is an answer.** What cannot be observed or decided is `unknown`,
   and unknown is never `ALLOW`.
5. **No model says "pass".** Anything may try to refute a change, a model too,
   but only with a command that Temsel then runs itself.

## The loop

1. A task comes in; the intent is sealed.
2. An environment is forked from the baseline.
3. The author works in the fork; failures come back as structured results, in seconds.
4. When the author proposes the change, another identity runs the sealed
   oracle again and looks for weakened tests.
5. The behaviour is compared with the baseline: test results, contracts,
   budgets, secrets and network use.
6. A small radius and a verifier that could not refute it: it goes in, and is
   the new baseline. Otherwise it stops.

After the merge, the same claims are checked again on the baseline, and a
refuted one moves the baseline back.

## What Temsel is not

It writes no code and repairs nothing. It does not generate pipelines, explain
red logs in a chat, or compete on machine speed. It does not promise that there
are no bugs: only that what it let in survived every attempt it made to refute it.
