#!/bin/sh
# On another system: runs the oracle there on what ask.sh wrote down, and
# signs what it showed. All it gets is the directory $CARRY: the questions and,
# for this example, its key. It needs temsel and git, and no copy of the project.
set -e
CARRY=${CARRY:-/tmp/temsel-three-systems/carry}
# In the shell that Git brings to Windows, `pwd -W` is the path as Windows programs read it.
real() { (cd "$1" && { pwd -W 2>/dev/null || pwd; }); }
CARRY=$(real "$CARRY")
HERE=$(real "${HERE:-$(mktemp -d)}")
os=$(temsel doctor --json | sed 's/.*"os":"\([a-z]*\)".*/\1/')
mkdir -p "$HERE/machine" && cd "$HERE/machine"
git init -q
# Give the shell scripts of the project the line ends they were written with.
git config core.autocrlf false
echo "# On $os: the oracle is run on the baseline and on each change, and what it showed is signed"
echo
echo "\$ temsel --text witness asked.questions"
TEMSEL_HOME="$HERE/home" TEMSEL_KEY=$(cat "$CARRY/keys/$os.key") temsel --text witness "$CARRY/asked.questions" -o "$CARRY/$os.answers" 2>&1
