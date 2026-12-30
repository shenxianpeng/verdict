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
- **Evidence**: a command, the tree, the system and the environment it ran on, exit code,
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
6. **A system speaks for itself.** What was run on Linux says nothing about
   Windows. Where a change must work on several systems, the oracle is run on
   each, and one that nobody ran it on is `unknown`.

## The loop

1. A task comes in; the intent is sealed (`temsel intent`).
2. An environment is forked from the baseline (`temsel fork`).
3. The author works in the fork; failures come back as structured results, in
   seconds (`temsel check`).
4. When the author proposes the change (`temsel propose`), another identity
   runs the sealed oracle again and looks for weakened tests (`temsel verify`).
5. The behaviour is compared with the baseline: test results, contracts,
   budgets, secrets and network use.
6. A small radius and a verifier that could not refute it: it goes in, and is
   the new baseline (`temsel merge`). Otherwise it stops.

After the merge, the same claims are checked again on the baseline
(`temsel observe`), and a refuted one moves the baseline back.

## Four layers

**Intent.** The oracle is `temsel.toml` and the sealed files, as the baseline
has them, plus the tests an owner sealed into the intent. The author reads all
of it and can change none of it. A change to the oracle is itself a change:
it is judged against the old oracle, gets `REVIEW`, and an owner decides.

**Workspace.** A snapshot is a git tree and an environment hash. Beside each
tree that was once checked, Temsel keeps a warm directory: the files and
whatever the oracle built there. A fork is that directory, shared: an overlay
mount on Linux with root, a reflink or `clonefile` copy elsewhere. So a fork
costs milliseconds, and an agent starts with the baseline already built.
Commands of every fork run at one path, in a mount namespace of their own, so
that build outputs with paths inside them stay valid.

**Evidence.** A run is parsed into tests, failures with place and message,
the shortest command that shows each failure again, and what the run reached.
Its key is the hash of the question, so twenty agents that ask the same thing
get one run. A verdict compares the change's evidence with the baseline's:
only what differs is the change's doing.

**Policy.** How much a change can break decides how much autonomy it gets.
Small, with nothing refuted and nothing unknown: in, with no person. Touching
the oracle, large, or reaching something new: a person. Refuted: back to the
author. After the merge the baseline is one more claim, asked again by probes;
canary and rollback are that claim failing later.

## Many at once

Two changes can each be fine and be wrong together, with no conflict in the
text. A verdict is therefore always about the tree that would land: the change
merged with the baseline as it is at that moment, and it stops counting when
the baseline moves.

To keep that from making every agent wait for every other, claims can be
verified as one: put on top of each other, the oracle run once on the result,
and halved where it does not hold until the claim that breaks it is found.
Each of the others gets a verdict that names its companions, and they land
together.

## More than one system

A program for Linux, macOS and Windows is tried on each. A verifier runs the
oracle where it is; for the others it takes what was answered there to the
same question. That needs nothing new: evidence was already named by its
question and counted by its signer. A question has the machine in it (the
`key`) and, since this, also a name without it, under which the answers of
all systems are found.

Who may answer for a system: verifiers, and *witnesses*, keys that the
baseline lists for one system and that can do nothing but say what the oracle
did there. A verdict lists each system apart, and every ruling made from a
run says which system the run was on. Evidence from a run that could not be
watched is marked, and the policy says where such evidence may let a change
in. All of it: [platforms.md](platforms.md).

## Trust

`temsel.toml` in the baseline lists the keys of owners, verifiers and witnesses. Nothing
else gives a key any power, and a change cannot add its own author there
without an owner approving that change. A verdict, an approval, a rollback:
each is an object signed by a key, checked against that list when it is used.

## What Temsel is not

It writes no code and repairs nothing. It does not generate pipelines, explain
red logs in a chat, or compete on machine speed. It does not promise that there
are no bugs: only that what it let in survived every attempt it made to refute it.
