#!/bin/sh
# Installs temsel: one program, taken from a release on GitHub. No Rust needed.
#
#   curl -LsSf https://raw.githubusercontent.com/temsel/temsel/main/install.sh | sh
#
# TEMSEL_INSTALL   where the program goes (default: ~/.local/bin)
# TEMSEL_VERSION   which release, as 0.2.0 (default: the latest)
# TEMSEL_TARGET    which build, as aarch64-apple-darwin (default: this machine's)
# TEMSEL_DOWNLOAD  where the files are, in place of the release on GitHub
set -eu

say() { printf '%s\n' "$*"; }
fail() {
    printf 'temsel install: %s\n' "$*" >&2
    exit 1
}

# All of it in one function, called on the last line: half a download runs nothing.
main() {
    target=${TEMSEL_TARGET:-}
    if [ -z "$target" ]; then
        case "$(uname -m)" in
            x86_64 | amd64) cpu=x86_64 ;;
            arm64 | aarch64) cpu=aarch64 ;;
            *) cpu= ;;
        esac
        case "$(uname -s)" in
            Linux) system=unknown-linux-musl ;;
            Darwin) system=apple-darwin ;;
            *) system= ;;
        esac
        if [ -z "$cpu" ] || [ -z "$system" ]; then
            fail "there is no ready program for $(uname -s) on $(uname -m). With Rust: cargo install --git https://github.com/temsel/temsel"
        fi
        target="$cpu-$system"
    fi

    version=${TEMSEL_VERSION:-}
    version=${version#v}
    if [ -n "${TEMSEL_DOWNLOAD:-}" ]; then
        from=${TEMSEL_DOWNLOAD%/}
    elif [ -n "$version" ]; then
        from="https://github.com/temsel/temsel/releases/download/v$version"
    else
        from="https://github.com/temsel/temsel/releases/latest/download"
    fi
    name="temsel-$target.tar.gz"

    if command -v curl >/dev/null 2>&1; then
        fetch() { curl --proto '=https,http' --tlsv1.2 -fsSL "$1" -o "$2"; }
    elif command -v wget >/dev/null 2>&1; then
        fetch() { wget -q "$1" -O "$2"; }
    else
        fail "curl or wget is needed"
    fi
    if command -v sha256sum >/dev/null 2>&1; then
        sum() { sha256sum "$1" | cut -d ' ' -f 1; }
    elif command -v shasum >/dev/null 2>&1; then
        sum() { shasum -a 256 "$1" | cut -d ' ' -f 1; }
    else
        fail "sha256sum or shasum is needed"
    fi

    scratch=$(mktemp -d)
    trap 'rm -rf "$scratch"' EXIT
    fetch "$from/$name" "$scratch/$name" || fail "could not download $from/$name"
    fetch "$from/$name.sha256" "$scratch/$name.sha256" || fail "could not download $from/$name.sha256"
    want=$(cut -d ' ' -f 1 <"$scratch/$name.sha256")
    have=$(sum "$scratch/$name")
    [ -n "$want" ] && [ "$want" = "$have" ] || fail "$name is not what the release says it is (sha256 $have, expected $want)"

    tar -xzf "$scratch/$name" -C "$scratch"
    [ -f "$scratch/temsel" ] || fail "$name holds no program"

    dir=${TEMSEL_INSTALL:-$HOME/.local/bin}
    mkdir -p "$dir"
    # Put beside the old one and moved over it, so a running temsel is not cut off.
    cp "$scratch/temsel" "$dir/.temsel.new"
    chmod 755 "$dir/.temsel.new"
    mv -f "$dir/.temsel.new" "$dir/temsel"

    say "$("$dir/temsel" --version) is at $dir/temsel"
    case ":$PATH:" in
        *":$dir:"*) say "Now, in any git repository: temsel" ;;
        *)
            say "$dir is not on your PATH. Add it, for this shell:"
            say "  export PATH=\"$dir:\$PATH\""
            say "Then, in any git repository: temsel"
            ;;
    esac
}

main "$@"
