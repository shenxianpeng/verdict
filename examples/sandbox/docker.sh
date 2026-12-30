#!/bin/bash
# The story of examples/shop inside a Linux container: for a Mac or Windows with
# Docker (or OrbStack, Colima, Podman: set DOCKER), and for Linux in a container.
# Builds Temsel from this tree inside the container, asks `temsel doctor`, then
# runs the story. Prints what the container can do and every verdict.
#
#   examples/sandbox/docker.sh                 with what Temsel needs
#   CAPS="" examples/sandbox/docker.sh         a plain container: REVIEW at best
#   EXTRA="--runtime=runsc" …                  any other option of `docker run`
set -e
tree=$(cd "$(dirname "$0")/../.." && pwd)
# SYS_PTRACE: to read what a watched command asks the kernel for (watch).
# SYS_ADMIN: to mount, for overlay forks and one path for every fork (place).
# apparmor=unconfined: where the host has AppArmor (Ubuntu), Docker's profile
# refuses every mount even with SYS_ADMIN. Without it: watch, but no place.
CAPS=${CAPS---cap-add SYS_PTRACE --cap-add SYS_ADMIN --security-opt apparmor=unconfined}
exec ${DOCKER:-docker} run --rm $CAPS $EXTRA \
  -v "$tree":/temsel:ro \
  -v temsel-sandbox-cargo:/usr/local/cargo/registry \
  -v temsel-sandbox-target:/target \
  -v temsel-sandbox-work:/work \
  -e CARGO_TARGET_DIR=/target \
  "${IMAGE:-rust:1-slim}" bash -ec '
    apt-get update -qq >/dev/null
    apt-get install -y -qq --no-install-recommends git python3 python3-pytest >/dev/null 2>&1
    cargo build --release --locked --quiet --manifest-path /temsel/Cargo.toml
    export PATH=/target/release:$PATH DEMO=/work/demo
    echo "\$ temsel doctor --text"; temsel doctor --text
    bash /temsel/examples/shop/story.sh'
