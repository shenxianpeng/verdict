# Step 1: the engine

**Goal:** run a check in isolation on one Linux machine, learn which files it
read, reuse its result while none of them changed, and answer in a few lines.

**Design:** https://claude.ai/artifact/GPcdZkSP3A7UGLPof1fwkN

## Constraints

- Linux only, one static-ish binary, SQLite for results, no daemon.
- A skipped check must never hide a failure. When in doubt, run.
- No knowledge of any language or build system in the reuse decision.
- Compile-type checks may cost at most 10% more than running them directly.

## How a result is reused

1. `snapshot`: the working tree (tracked and untracked, not ignored) becomes a
   git tree. Its listing, path to blob id, is the *manifest*.
2. `workspace`: the manifest is written to a private directory, mounted at
   `/work`. Only `outputs` directories survive from one run to the next.
3. `sandbox`: the command runs in its own user, mount, pid, ipc and network
   namespaces. The host is read-only and `$HOME` is empty but for `home`.
4. `trace`: a seccomp filter stops the command at each system call that names
   a path. The tracer notes the path, as given and with links resolved.
5. `inputs`: each path has a state: a content hash, a directory listing, or
   *absent*. Paths in `/work` take it from the manifest, never from disk, so
   what the check wrote itself does not count.
6. `store`: a result is kept under (check definition, set of paths, hash of
   their states). A later run computes the hash for each known set of paths.

With `outputs` kept, a build tool may skip work and so not read a file that
its old output depends on. The paths seen while those outputs were made are
therefore added to every later set.

## Files

| File | Owns |
| --- | --- |
| `config.rs` | `verdict.toml` |
| `snapshot.rs` | working tree or revision to manifest |
| `workspace.rs` | writing a manifest to disk, slots, locks |
| `sandbox.rs` | namespaces and mounts |
| `trace.rs` | seccomp filter, ptrace loop |
| `inputs.rs` | path states and fingerprints |
| `store.rs` | SQLite |
| `report.rs` | log to root cause |
| `engine.rs` | reuse, run, rerun, compare with base |
| `main.rs` | commands and output |

## Must hold, each with a test

- Editing a file the check read runs it again; editing another does not.
- Creating a file the check looked for and did not find runs it again.
- Adding a file to a directory the check listed runs it again.
- A file read through a link the check made itself is still an input.
- A changed tool outside the repository runs it again.
- The network, `$HOME` and the original repository are out of reach, and the host cannot be written.
- A failure that passes when repeated is flaky and is not reused.
- A failure that the base revision has too is not the change's fault.
- A timeout or a killed command is unknown, and is not kept.
- Two processes that ask for the same thing at once run it once.

A result also belongs to one build of this program. A run made with a build
that did not follow the command was once kept with no inputs, and hid failures
from later builds. So a run that shows no inputs is not kept either.

## Left for later

- Nothing removes old logs, results and workspaces.
- With `outputs` kept, names that a check makes at random pile up in its list
  of inputs. That is safe, but the list grows until the outputs are removed.
- Results are looked up under the 50 newest sets of paths only.
