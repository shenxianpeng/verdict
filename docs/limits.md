# Limits

What Temsel does not do, or does not do yet, said plainly.

## The wall between author and verifier

The rule that an author cannot rule on its own claim is enforced by
signatures: a verdict counts only from a key that the baseline's
`temsel.toml` lists as a verifier and that did not sign the claim.

That is only as strong as the wall around the verifier's private key. Keys are
files in `~/.config/temsel/keys` (or `$TEMSEL_HOME/keys`, or `$TEMSEL_KEY`).
On Linux, commands that Temsel runs (the tests of a change) cannot read them.
An agent that runs as the same user as the verifier can. So:

- For agents you trust to be careless but not hostile, one account is fine.
- For anything else, run the verifier as another user or on another machine,
  and give authors only their own key.

The same holds for the store. Whoever can write to `.git/temsel` can put
things beside what the baseline built, where the verifier's runs will find
them. In a hostile setting authors must not be able to write there.

There is no service that does this for you yet.

## What "nothing refuted" means

`ALLOW` says: the sealed oracle passed when someone else ran it, the behaviour
that the oracle names did not differ from the baseline's, the change is small,
and nothing that tried to refute it could. It does not say the change is
right. An oracle with weak tests lets weak changes in; Temsel makes sure the
author cannot weaken it further, and shows when it tries.

The exam runs the author's code, in the author's tree. Temsel takes the
sealed places from the baseline, sets new files there aside, and asks a person
whenever a file changes that test tools read on their own or that a check's
command names. It cannot know every way a tree can bend the tools that run in
it. Code that behaves differently when it notices it is being tested is not
seen by any exam; a falsifier that tests in another way, and a person who
reads the exam, are the answers to that.

Tests that live inside source files (Rust's `#[cfg(test)]` modules, doctests)
are outside the sealed paths unless you seal those files, which would stop
all work on them. For those Temsel only notices tests that disappear or are
skipped, and lines with assertions that go.

## Watching

- Only Linux (x86_64, aarch64) can note what a command connects to and which
  files it opens. On macOS and Windows these rulings are `unknown`, so a
  verdict is `REVIEW` at best unless `[policy] allow_unwatched` names the
  system. Either way the verdict says that the evidence from there is weaker.
  `temsel doctor` says what a machine can do. What watching there would take:
  [platforms.md](platforms.md).
- Watching sees attempts to connect and to open, not what was sent. A change
  that sends other data to an address the baseline already uses is not seen.
- A name that is looked up is noted as `dns`, not by name.
- With `[env] network = false`, the default, a command has a network of its
  own with nothing in it: that is a wall. With `network = true` only the
  watching is left, and a program written to get past a watcher (it can change
  an address between the moment it is read and the moment it is used) can.
  Connections through sockets of the machine itself (a Docker socket, a
  proxy's socket file) are not noted as egress.
- One watcher fits into a tree of processes. A check that itself runs Temsel
  with watching, or another tool that uses seccomp's user notification, cannot
  be watched from outside at the same time.
- Looking at every opened file costs time where tests start many small
  programs: 15.1 s against 10.1 s on Temsel's own suite (which starts git
  several thousand times), 3.0 s against 2.6 s on a pytest suite of 664 tests.
  `[env] watch_files = false` brings that to about 3%; the machine's secrets
  stay out of reach, attempts to read them are no longer noted, and the ruling
  says `out-of-reach`.
- Secrets in files inside the repository (`.env`, `*.pem`, `*.key`, …) are
  noticed when a run opens one that was there before the run. A file a run
  makes for itself is not a secret.

## Systems

- Temsel runs on Linux, macOS and Windows, and a verdict can ask for all
  three. Only checks are asked on the systems the verifier is not on;
  contracts, budgets and falsifiers run where the verifier is.
- On macOS and Windows nothing keeps the code that is run from the key that
  signs the evidence. Use a witness key there: it speaks for one system and
  rules on nothing. Run witnesses on machines that are thrown away.
- The system named in evidence is its signer's word. Nothing proves it.
- The questions and the answers are files that someone carries
  (`temsel pack`, `temsel witness`, `temsel verify --with`). Nothing sends them.
- Claims verified as one are blocked as one when another system refutes the
  tree with all of them: halving needs the machine.
- On Windows the commands are run by the `sh` of Git for Windows. A project
  whose checks need `cmd` or PowerShell calls them from there. What a command
  started and left running is ended through a job object; a program that was
  started in the instant before it was put into the job can be missed.

## Forks

- With root on Linux a fork is an overlay mount: tens of milliseconds for any
  size (a 484 MB environment: 25 ms). Without root it is a reflink copy where
  the file system has them (btrfs, xfs), else a plain copy (the same 484 MB:
  0.3 s). On macOS it is `clonefile`. On Windows it is a plain copy.
- Every fork's commands run at one path (`.git/temsel/at`), so that what the
  baseline built (which often has its own path inside) still works. That
  needs Linux. Elsewhere a fork starts with the files of the tree only and
  builds for itself, unless `[env] movable = true`.
- Overlay forks are mounts. Remove them with `temsel drop NAME`, not `rm -rf`.
  After a restart they are mounted again when Temsel next looks at them.
- The first check in a new fork reads every file once to tell git that
  nothing changed.

## Environment

The environment of a snapshot is the system, the processor and the output of
the commands in `[env] probe`. It is not a container image. Two machines with
the same probe output and different libraries are, to Temsel, the same
environment. Pin what matters in `probe`.

## Many agents

`temsel verify A B C …` runs the oracle on all of them together and halves on
failure. Changes that need a person (sealed files, large radius, an intent
that lets an interface change) are not taken along and are verified alone.
After a merge, every earlier verdict is against an old baseline and has to be
asked again; where a check names its `inputs`, what the merge did not touch is
answered from what is known.

There is no queue that does this by itself. Something has to call
`temsel verify` and `temsel merge`: a person, a script, or the agent
framework that started the agents.

## The inner loop

`temsel quick` leaves out every test whose file read nothing that changed. A
test that depends on something it never asked the system about (another test
having run first, the size of a file it does not open, the time) can be left
out wrongly. So it is a hint and never evidence; only Linux can do it; and it
saves nothing where every test reads everything. In full:
[quick.md](quick.md).

## Not there yet

- A service: remote submit, a shared store, verdicts on pull requests.
- Garbage collection of old objects and logs.
- Watching on macOS and Windows.
- Git trees are named by SHA-1, as in git. Temsel's own objects use BLAKE3.
