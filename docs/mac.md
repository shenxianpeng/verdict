# On a Mac

Checks run only on Linux, so on a Mac they need a Linux virtual machine. On
Apple silicon that is an arm64 one. These steps use [Lima](https://lima-vm.io).
The tests pass on arm64 machines of GitHub with the same Ubuntu; nobody has
tried the steps on a Mac yet.

On the Mac:

```console
$ brew install lima
$ limactl create --tty=false --name=temsel --vm-type=vz --cpus=4 --memory=8 --disk=60 \
    --mount-none --containerd=none template:ubuntu-24.04
$ limactl start temsel
$ limactl shell temsel
```

`--mount-none` keeps the files of the Mac out of the machine. Checks run code
that agents wrote, and the sandbox is not a boundary against hostile code.

Then, in the virtual machine:

```console
$ cd
$ sudo apt-get update && sudo apt-get install -y build-essential git curl
$ echo 'kernel.apparmor_restrict_unprivileged_userns=0' | sudo tee /etc/sysctl.d/60-temsel.conf
$ sudo sysctl --system
$ curl --proto '=https' -sSf https://sh.rustup.rs | sh -s -- -y && . ~/.cargo/env
$ git clone https://github.com/temsel/temsel && cd temsel
$ cargo test --locked
$ cargo install --locked --path .
$ temsel run
```

Ubuntu does not let programs make user namespaces, which the sandbox is made
of; the third line allows it.

The last command checks this repository with itself. Run it twice: the second
time it should reuse all results.

- Clone repositories inside the virtual machine, not in a directory shared with
  the Mac. Results are kept in `.git/temsel`, with locks and a database that a
  shared directory may not support.
- Programs for x86_64 may start there through Rosetta. This was not tried: do
  not rely on reused results for them.
- Agents on the Mac hand in changes to [the service](hub.md) in the virtual
  machine. Lima makes its port, 8787, appear on the Mac too.
- What a check needs, such as a compiler, must be for arm64 Linux. So the checks
  say how a change does on arm64, not on x86_64.
