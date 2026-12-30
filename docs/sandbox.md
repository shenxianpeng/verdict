# In a sandbox

Temsel watches and forks with what a Linux kernel gives. A Mac or a Windows
machine has no such kernel, but nearly every one of them can start a Linux
container or a small virtual machine. This page says what Temsel needs from
such a place, and what came out where it was tried.

## What Temsel asks of the place

- **To watch** (what a command connects to, which secrets it opens): seccomp's
  user notification, and leave to read the memory of the processes it started.
- **To place** (every fork at one path, the machine's secrets hidden) and for
  **overlay forks**: leave to mount, as root or in a user namespace.

`temsel doctor` says which of these a place gives.

## What was tried

The story of `examples/shop`: 6 `ALLOW` and 3 `BLOCK` when all is well.

| Place | watch | place | fork | Story |
| --- | --- | --- | --- | --- |
| Firecracker microVM, root (x86_64) | yes | yes | overlay | as it should be |
| Docker, no options | no | no | copy | `REVIEW` at best |
| Docker, `--cap-add SYS_PTRACE` | yes | no | copy | as it should be |
| Docker, `--cap-add SYS_PTRACE --cap-add SYS_ADMIN`, work on a volume | yes | yes | overlay | as it should be |
| The same on GitHub's Ubuntu machines, x86_64 and arm64 | yes | no | copy | as it should be |
| The same there with `--security-opt apparmor=unconfined` | yes | yes | overlay | as it should be |
| Docker, another user than root, `--security-opt seccomp=unconfined` | yes | yes | copy | as it should be |
| gVisor (`runsc`), with both capabilities | no | yes | overlay | `REVIEW` at best |

- Docker's own seccomp rules allow reading another process's memory only with
  `SYS_PTRACE`. That one capability is enough for `ALLOW`.
- Where the host has AppArmor, Docker's profile refuses every mount, also with
  `SYS_ADMIN`.
- An overlay fork needs its upper layer outside the container's own overlay:
  a volume or a tmpfs.
- gVisor answers `EINVAL` to a seccomp filter that asks for a listener. Sandboxes
  built on gVisor cannot watch.
- Not tried: any hosted sandbox by name, Docker on a real Mac or on Windows,
  an x86_64 container emulated on arm64.

## Try it

```console
$ examples/sandbox/docker.sh
```

builds Temsel from this tree in a container and runs the story there. It
needs Docker, or anything that takes `docker run` (`DOCKER=podman`). CI runs
it on x86_64 and arm64.

## What a sandbox does not do

- Inside it is Linux. Tests that only run on macOS or Windows do not run there.
- A container with `SYS_ADMIN` is a weaker wall around what runs in it. On a
  machine of your own, with the container runtime's virtual machine around it,
  that is the usual trade. Where strangers share a machine, use a microVM.
- A sandbox is a place to run. Who rules is still decided by keys: the
  verifier's key has to be where the author cannot reach it
  ([limits](limits.md)).
