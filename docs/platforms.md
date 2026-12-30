# Linux, macOS and Windows

A program that must work on three systems has to be tried on three systems.
Code for Windows can be built on Linux; whether it works there is only known
once it ran there. So Temsel runs on all three, and a verdict says what each
of them showed.

## What a verdict says

```
ALLOW  1 files, 3 lines: small radius  (verdict 63fd34ad63df)
  linux    holds    watched
  macos    holds    not watched: weaker evidence
  windows  holds    not watched: weaker evidence
  holds   scope
  holds   check:test on linux: 2 tests
  holds   egress on linux
  holds   secrets on linux
  holds   check:test on macos: 2 tests
  holds   egress on macos [not-watched]: not watched on macos, and the policy lets that in
  …
```

One line for each system: whether the oracle was run there, what it showed,
and how much of the run could be seen. Below, every ruling that comes from a
run names the system it was run on. As JSON these are `platforms` in the
verdict and `platform` in each ruling ([objects.md](objects.md)).

The rules are the ones that hold everywhere in Temsel:

- A system that was asked for and that nobody ran the oracle on is `unknown`
  (`not-run`). Unknown is never `ALLOW`.
- What fails on one system is `refuted`, with the system, the test, the place
  and the command that shows it again. The author is told which system to look at.
- A result on a change is held against the baseline's result **from the same
  system and the same environment**. A test that the baseline fails on Windows
  too is not blamed on the change.
- What Linux saw says nothing about another system. Tests, egress and secrets
  are ruled on for each system apart.

## Asking for systems

In the baseline's `temsel.toml`, for every change:

```toml
[platforms]
required = ["linux", "macos", "windows"]
```

Or for one change, in its intent. An intent can only add to what the baseline
asks for, so it counts whoever sealed it:

```console
$ temsel intent --goal "Read the settings from the user's directory" --platform windows
```

Without either, nothing changes: the oracle is run where the verifier is, and
the verdict speaks about that system alone.

A check that makes sense on some systems only says so, and is not asked for elsewhere:

```toml
[[check]]
name = "installer"
run = "sh tests/installer.sh"
on = ["windows"]
```

Where such a check is not for the system at hand, `temsel check` and
`temsel quick` leave it out and say so (`elsewhere` in the JSON).

The oracle's commands are run by `sh -c` on every system. On Windows that is
the `sh` that Git for Windows brings: whoever has git there has it, and one
command line means the same on all three. `temsel doctor` shows which shell
it found.

## Who answers for a system

A verifier runs the oracle where it is. For each other system that is asked
for, it takes what was answered there to the same questions, by someone whose
word counts there:

- any **verifier** of the baseline's `[trust]`, and
- the **witnesses** of that system:

```toml
[trust.witnesses]
macos = ["ed25519:…"]
windows = ["ed25519:…"]
```

A witness key says what the oracle did on one system, and nothing else. It
cannot sign a verdict, approve, or speak for another system. That is on
purpose. On macOS and Windows Temsel cannot yet keep the code it runs away
from the key it signs with (see below), so the key that is used there should
be able to do as little as possible: one that is lost can lie about one
system, until an owner takes it out of `temsel.toml`.

Evidence signed by the author of the claim never counts, on any system.

## From one machine to another

There is no service yet. Three commands and two files carry the questions
out and the answers back; anything moves the files (a shared disk, `scp`, the
artifacts of a CI job).

```console
# where the verifier is
$ temsel pack CLAIM -o asked.questions

# on macOS, and on Windows; any git repository will do, also an empty one
$ temsel id new witness            # once; an owner puts its public key into [trust.witnesses]
$ temsel witness asked.questions   # writes temsel-macos.answers

# where the verifier is
$ temsel verify CLAIM --with temsel-macos.answers --with temsel-windows.answers
```

`temsel pack` writes the trees the oracle is to be run on (the baseline, and
what the claim would make of it) as a git bundle, with one line in front that
names them. Nothing else is in it, and nothing in it has to be believed: a
witness reads the oracle from the baseline's tree, as everyone does.

`temsel witness` runs every check on the baseline and on each tree, natively,
and signs what it showed: each test with its result, each failure with file
and line, everything the run printed. It compares nothing and rules on
nothing. Its exit code is 0 when it could run, whatever the tests said.

`temsel verify --with` takes the answers into the store, where they stay.
Only evidence with a right signature is taken, and taking it gives it no
weight: whether it counts is decided when the verdict looks for it, by who
signed it and for which system. Answers that were changed on the way are refused.

Several claims that were verified as one (`temsel verify A B C`) are asked
about as one: `temsel pack A B C` after that verdict packs the tree with all
of them. If that tree fails on another system, all of them are blocked. The
verifier cannot halve on a machine it is not on; verify them one by one then.

## What is weaker on macOS and Windows, and who decides

On Linux, Temsel holds every command it runs: it notes each address the
command tries to connect to and each secret it opens, gives it no network of
its own, and keeps the machine's secrets out of its reach. On macOS and
Windows it does none of that yet. A run there shows that the tests passed. It
does not show what else the code did while they ran. And code that is not
just wrong but hostile runs there with the rights of the witness: it can
reach the witness's key, and with it make that system say what it likes.

That evidence is weaker, and Temsel never shows it as equal:

- the system's line in the verdict says `not watched: weaker evidence`
  (`"watched": false`);
- `egress` and `secrets` on that system are `unknown` (`not-watched`), so the
  verdict is `REVIEW`,
- unless an owner decided that such a run may count there:

```toml
[policy]
allow_unwatched = ["macos", "windows"]   # or true: everywhere; or false, the default
```

Then they are `holds [not-watched]`, and the line still says what kind of
evidence it was. What makes up for the missing watch is where a witness
runs: on a clean machine that the author of the change never touched and that
is thrown away afterwards, such as a hosted CI runner, with the witness key
given to that one step.

## In a CI service

Temsel's own CI does this on every push: one job on Linux packs, one job each
on macOS and Windows witnesses, one job on Linux rules
([ci.yml](../.github/workflows/ci.yml), jobs `ask`, `witness`, `rule`,
running [examples/three-systems](../examples/three-systems)). The shape, for
your own:

```yaml
  witness:
    needs: ask                     # which ran `temsel pack` and uploaded the file
    strategy:
      matrix: { os: [macos-latest, windows-latest] }
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/download-artifact@v4
      - run: git init -q . && temsel witness asked.questions
        shell: bash
        env:
          TEMSEL_KEY: ${{ matrix.os == 'macos-latest' && secrets.TEMSEL_WITNESS_MACOS || secrets.TEMSEL_WITNESS_WINDOWS }}
      - uses: actions/upload-artifact@v4
        with: { name: "answers-${{ matrix.os }}", path: "*.answers" }
```

`TEMSEL_KEY` is the content of the key file that `temsel id new` wrote
(`~/.config/temsel/keys/NAME.key`, on Windows `%APPDATA%\temsel\keys`).

On Windows, git by default gives text files other line ends when it writes
them out. Shell scripts do not survive that. Say what you want in
`.gitattributes` (`*.sh text eol=lf`), as for any project that is worked on
from Windows.

## Three changes on three machines

One small project, and three changes by three agents. All three pass on
Linux, where they were written. This is what Temsel's CI printed, on GitHub's
Linux, macOS and Windows machines; the scripts are in
[examples/three-systems](../examples/three-systems).

```console
# 1. The owner asks for three systems, and names a witness for each of the two it is not on

$ temsel --text init
wrote temsel.toml: read it, commit it, then `temsel baseline`
owner key: ed25519:ox9SN6GVZC98m02RWhT4IV2whQhJEjJOd8edb9xtnSw

$ tail -n 14 temsel.toml
required = ["linux", "macos", "windows"]

[policy]
# Nobody can watch a run on macOS or Windows yet. Their evidence is weaker;
# this project lets it count, and every verdict says which evidence it was.
allow_unwatched = ["macos", "windows"]

[trust]
owners = ["ed25519:ox9SN6GVZC98m02RWhT4IV2whQhJEjJOd8edb9xtnSw"]
verifiers = ["ed25519:ox9SN6GVZC98m02RWhT4IV2whQhJEjJOd8edb9xtnSw"]

[trust.witnesses]
macos = ["ed25519:JD7MKf+z6xB4VP7AsF0RYSf+7XJELNQ60QLoHw7qZhk"]
windows = ["ed25519:AgoqLiZZtKRiBFKAKJbwABIdlIC8yWVB32fNsqjt7D0"]

$ temsel --text baseline HEAD
baseline 45219f5b871d (commit 50f8ba1e2f82)

$ temsel --text doctor
system: linux (x86_64)
watch: yes. A verdict rules on what a change connects to and which secrets it opens.
place: no. Forks start with the files of the tree only and build for themselves, unless [env] movable is set; secrets of the machine are not hidden.
fork: clone where the file system can, else copy

# 2. Three agents, three changes. Each passes where it was written
  count: test: PASS (33 ms, 2 tests)
  inplace: test: PASS (33 ms, 2 tests)
  link: test: PASS (33 ms, 2 tests)

$ temsel --text claims
waiting  7119f32012db  agent-3    newest: a link named latest, as everyone has it
           temsel verify 7119f32012db
waiting  249b61fa3d89  agent-2    bump: edit the file in place, with no file beside it
           temsel verify 249b61fa3d89
waiting  986f950e4d15  agent-1    Add count: how many reports there are
           temsel verify 986f950e4d15

# 3. The verifier rules on the first. It can speak for the system it is on, and for no other

$ temsel --text verify 986f950e4d15
REVIEW  1 files, 3 lines: small radius  (verdict 991cf67c0b0a)
  linux    holds    watched
  macos    not run  no evidence from there
  windows  not run  no evidence from there
  holds   scope
  holds   check:test on linux: 2 tests
  holds   egress on linux
  holds   secrets on linux
  unknown platform on macos [not-run]: nobody whose word counts on macos ran the oracle there: no answer for check:test on the change
  unknown platform on windows [not-run]: nobody whose word counts on windows ran the oracle there: no answer for check:test on the change
next: have the oracle run on macos and on windows: `temsel pack 986f950e4d15` here, `temsel witness FILE` there, then `temsel verify 986f950e4d15 --with ANSWERS` here
next: or an owner lets it in without those systems: `temsel approve`, then `temsel merge`

# 4. So it writes down what the other systems must be asked, with the code they need

$ temsel --text pack 986f950e4d15 249b61fa3d89 7119f32012db -o /tmp/temsel-three-systems/carry/asked.questions
/tmp/temsel-three-systems/carry/asked.questions: 3 trees to run the oracle on, 2864 bytes
next, on each other system (macos, windows): temsel witness asked.questions
then here, for each of 986f950e4d15, 249b61fa3d89, 7119f32012db: temsel verify CLAIM --with ANSWERS …

# On macos: the oracle is run on the baseline and on each change, and what it showed is signed

$ temsel --text witness asked.questions
witness on macos (not watched: weaker evidence), signed by TEMSEL_KEY
  baseline a46f8abb33b2  check:test  pass  2 tests, 127 ms
  change   a190c8a2bf1a  check:test  pass  2 tests, 91 ms
  change   bfa5de9ea966  check:test  FAIL  2 tests, 104 ms: bumps_the_version
  change   e48e76953546  check:test  pass  2 tests, 65 ms
/Users/runner/work/temsel/temsel/carry/macos.answers: take it to the verifier, who runs `temsel verify CLAIM --with macos.answers`

# On windows: the oracle is run on the baseline and on each change, and what it showed is signed

$ temsel --text witness asked.questions
witness on windows (not watched: weaker evidence), signed by TEMSEL_KEY
  baseline a46f8abb33b2  check:test  pass  2 tests, 989 ms
  change   a190c8a2bf1a  check:test  pass  2 tests, 238 ms
  change   bfa5de9ea966  check:test  pass  2 tests, 218 ms
  change   e48e76953546  check:test  FAIL  2 tests, 303 ms: says_which_report_is_newest
D:/a/temsel/temsel/carry/windows.answers: take it to the verifier, who runs `temsel verify CLAIM --with windows.answers`

# 5. The answers are back. The first change holds on all three systems

$ temsel --text verify 986f950e4d15 --with /tmp/temsel-three-systems/carry/macos.answers --with /tmp/temsel-three-systems/carry/windows.answers
ALLOW  1 files, 3 lines: small radius  (verdict 1827464199f2)
  linux    holds    watched
  macos    holds    not watched: weaker evidence
  windows  holds    not watched: weaker evidence
  holds   scope
  holds   check:test on linux: 2 tests
  holds   egress on linux
  holds   secrets on linux
  holds   check:test on macos: 2 tests
  holds   egress on macos [not-watched]: not watched on macos, and the policy lets that in
  holds   secrets on macos [not-watched]: not watched on macos, and the policy lets that in
  holds   check:test on windows: 2 tests
  holds   egress on windows [not-watched]: not watched on windows, and the policy lets that in
  holds   secrets on windows [not-watched]: not watched on windows, and the policy lets that in
next: temsel merge 986f950e4d15
(exit 0)

# 6. The second passes on Linux and on Windows. On macOS, sed -i means something else

$ temsel --text verify 249b61fa3d89
BLOCK  1 files, 2 lines: small radius  (verdict ce938b15aba9)
  linux    holds    watched
  macos    REFUTED  not watched: weaker evidence
  windows  holds    not watched: weaker evidence
  holds   scope
  holds   check:test on linux: 2 tests
  holds   egress on linux
  holds   secrets on linux
  REFUTED check:test on macos [fails]: 1 of 2 tests fail that pass on the baseline
      bumps_the_version  tests/run.sh:13
        got 'version=1', want 'version=2' (tests/run.sh:13)
  holds   egress on macos [not-watched]: not watched on macos, and the policy lets that in
  holds   secrets on macos [not-watched]: not watched on macos, and the policy lets that in
  holds   check:test on windows: 2 tests
  holds   egress on windows [not-watched]: not watched on windows, and the policy lets that in
  holds   secrets on windows [not-watched]: not watched on windows, and the policy lets that in
next: repair bumps_the_version at tests/run.sh:13 on macos (see it: sh tests/run.sh bumps_the_version)
(exit 1)

# 7. The third passes on Linux and on macOS. The shell that Git brings to Windows copies where others link

$ temsel --text verify 7119f32012db
BLOCK  1 files, 4 lines: small radius  (verdict c2f68f18db5f)
  linux    holds    watched
  macos    holds    not watched: weaker evidence
  windows  REFUTED  not watched: weaker evidence
  holds   scope
  holds   check:test on linux: 2 tests
  holds   egress on linux
  holds   secrets on linux
  holds   check:test on macos: 2 tests
  holds   egress on macos [not-watched]: not watched on macos, and the policy lets that in
  holds   secrets on macos [not-watched]: not watched on macos, and the policy lets that in
  REFUTED check:test on windows [fails]: 1 of 2 tests fail that pass on the baseline
      says_which_report_is_newest  tests/run.sh:16
        got '', want 'r2.txt' (tests/run.sh:16)
  holds   egress on windows [not-watched]: not watched on windows, and the policy lets that in
  holds   secrets on windows [not-watched]: not watched on windows, and the policy lets that in
next: repair says_which_report_is_newest at tests/run.sh:16 on windows (see it: sh tests/run.sh says_which_report_is_newest)
(exit 1)

# 8. Only the first goes in

$ temsel --text merge 986f950e4d15
merged: commit 10e91a35f2b9, the new baseline is a042a127f720
(exit 0)

$ temsel --text merge 249b61fa3d89
temsel: no verdict on 249b61fa3d89 against the baseline as it is now: temsel verify 249b61fa3d89
(exit 2)

$ temsel --text claims --all
stale    7119f32012db  agent-3    newest: a link named latest, as everyone has it
           the baseline moved since it was judged: temsel verify 7119f32012db
stale    249b61fa3d89  agent-2    bump: edit the file in place, with no file beside it
           the baseline moved since it was judged: temsel verify 249b61fa3d89
in       986f950e4d15  agent-1    Add count: how many reports there are
(exit 0)
```

The second change uses `sed -i` with no suffix, which the `sed` of macOS reads
differently. The third makes a symbolic link, which the shell that Git brings
to Windows replaces by a copy. Neither can be seen from Linux, and neither is
a matter of opinion: each verdict names the system, the test, the line, and
the command that shows it again there.

## Not yet

- **Only checks are asked on other systems.** Contracts, budgets and
  falsifiers are run where the verifier is. A budget is about one machine
  anyway; a contract whose text differs by system is not caught.
- **No halving elsewhere.** Claims verified as one are blocked as one when
  another system refutes them.
- **Nothing is sent by itself.** Someone, or a CI job, carries the two files.
  A service that does it, and a store that several machines share, are the
  next steps.
- **The inner loop narrows on Linux only.** `temsel quick` chooses tests by
  what each one read, which only Linux can note. On macOS and Windows it runs
  the whole check and says why ([quick.md](quick.md)).
- **Forks start cold on macOS and Windows.** What the baseline built comes
  along only on Linux, or with `[env] movable = true`.
- **The system named in evidence is its signer's word.** Nothing proves that
  a run signed as `macos` was on a Mac, other than trust in the key. That is
  the same trust as in everything else a verifier or witness signs.

## What watching on macOS and Windows would take

Not built. This is what is known about the ways there, and what is still a guess.

What Linux gives Temsel are three things: a **wall** (no network, secrets not
there), a **watch** (every address and every secret that was tried is noted),
and both for a whole tree of processes without special rights. No other
system gives all three as cheaply.

**macOS**

- *Endpoint Security* is Apple's interface for exactly this: a client is asked
  before a file is opened (`AUTH_OPEN`) and can say no. It needs an
  entitlement that Apple grants on request
  (`com.apple.developer.endpoint-security.client`), a signed and notarized
  program, root, and Full Disk Access. That is a product to ship, not a
  library call. Developers also report that a client that answers too slowly
  is killed or stalls the machine.
- `eslogger`, which comes with macOS 13 and later, prints such events as
  JSON without any of that except root and Full Disk Access. It only
  notifies; it cannot refuse. It would give the watch without the wall, on a
  machine where a person allowed it once.
- *The sandbox* (`sandbox-exec` with a profile) gives the wall with no rights
  at all: deny the network, deny reading `~/.ssh` and the like, for a
  command and all it starts. Apple calls it deprecated and still ships it;
  several agent tools build on it today. Denials are written to the system
  log, which could serve as the watch for what was refused.

  A first step that looks cheap: run commands under a sandbox profile, mark
  the evidence `hidden` (the wall), and leave `watched` false until the log
  can be read reliably. Whether a profile holds for real test suites (they
  need temp directories, caches, sometimes a local port) has to be tried.

**Windows**

- *A job object* already holds the tree of processes (Temsel uses one to end
  what a command started). It limits, it does not watch.
- *An AppContainer or a restricted token* is the wall: a process started in
  one has no network unless given, and cannot read the user's files. Many
  build tools do not expect to run inside one; that is the open question.
- *Event Tracing (ETW)* has kernel providers for files, processes and the
  network. Reading them needs administrator rights, events arrive after the
  fact and can be dropped under load: a watch, with holes, and no wall.
- *A file system minifilter and the Windows Filtering Platform* are what
  security products use to see and refuse every open and every connection.
  Both mean a signed kernel driver. Too much for now.

  A first step that looks cheap: ETW for the watch where Temsel runs as
  administrator (hosted CI runners do), marked as what it is.

**Without either:** run the witness inside something that already is a wall.
A virtual machine or a container that is thrown away after one run keeps the
machine's secrets out of reach by not having any. That is what a hosted CI
runner is, and why `allow_unwatched` for such runs is a decision an owner can
defend. For Linux work on a Mac, an agent sandbox does the same; which one is
being compared separately.
