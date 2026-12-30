#!/bin/sh
# One small project that must work on Linux, macOS and Windows, and three
# changes to it. All three pass where they were written. This script is the
# verifier's first half: it sets the project up in $DEMO, lets three agents
# propose, rules on what it can see here, and writes down what the other two
# systems must be asked. Then comes witness.sh on each of them, then rule.sh here.
#
# Needs temsel and git on the PATH. Works in $DEMO, which it removes first.
set -e
DEMO=${DEMO:-/tmp/temsel-three-systems}
export TEMSEL_HOME=$DEMO/home GIT_AUTHOR_NAME=owner GIT_AUTHOR_EMAIL=owner@example.com GIT_COMMITTER_NAME=owner GIT_COMMITTER_EMAIL=owner@example.com
rm -rf "$DEMO" && mkdir -p "$DEMO/repo/tests" "$DEMO/carry/keys"
cd "$DEMO/repo"
run() { echo; echo "\$ $*"; "$@" 2>&1 || true; }
say() { echo; echo "# $*"; }
git init -q -b main
git config core.autocrlf false

cat > lib.sh <<'P'
# Sets the version that a file of settings names.
bump() { sed "s/^version=.*/version=$2/" "$1" > "$1.new" && mv "$1.new" "$1"; }

# Remembers which report in a directory is the newest, and says it again.
mark() { echo "$2" > "$1/.newest"; }
newest() { cat "$1/.newest"; }
P
cat > tests/run.sh <<'P'
. ./lib.sh
n=0
fail=0
t() {
  [ -n "$only" ] && [ "$only" != "$1" ] && return
  n=$((n + 1))
  if [ "$2" = "$3" ]; then echo "ok $n - $1"; else echo "not ok $n - $1"; echo "# got '$2', want '$3' (tests/run.sh:$4)"; fail=1; fi
}
only=$1
work=$(mktemp -d)
printf 'name=shop\nversion=1\n' > "$work/settings"
bump "$work/settings" 2 >/dev/null 2>&1
t bumps_the_version "$(grep '^version=' "$work/settings")" version=2 13
echo first > "$work/r1.txt"; echo second > "$work/r2.txt"
mark "$work" r2.txt >/dev/null 2>&1
t says_which_report_is_newest "$(newest "$work" 2>/dev/null)" r2.txt 16
rm -rf "$work"
echo "1..$n"
exit $fail
P
git add -A && git commit -qm "A small project"

say "1. The owner asks for three systems, and names a witness for each of the two it is not on"
run temsel --text init
# For this example the witnesses' keys are made here and carried to them. A real
# witness makes its own (temsel id new NAME) and sends only the public half.
for os in macos windows; do
  temsel --text id new w-$os | sed 's/.*: //' > "$DEMO/$os.pub"
  cp "$TEMSEL_HOME/keys/w-$os.key" "$DEMO/carry/keys/$os.key"
done
cat > temsel.toml <<P
[oracle]
sealed = ["tests"]

[[check]]
name = "test"
run = "sh tests/run.sh"
one = "sh tests/run.sh {}"

[platforms]
required = ["linux", "macos", "windows"]

[policy]
# Nobody can watch a run on macOS or Windows yet. Their evidence is weaker;
# this project lets it count, and every verdict says which evidence it was.
allow_unwatched = ["macos", "windows"]

[trust]
owners = ["$(temsel --text id list | sed -n 's/^owner: //p')"]
verifiers = ["$(temsel --text id list | sed -n 's/^owner: //p')"]

[trust.witnesses]
macos = ["$(cat "$DEMO/macos.pub")"]
windows = ["$(cat "$DEMO/windows.pub")"]
P
echo; echo '$ tail -n 14 temsel.toml'; tail -n 14 temsel.toml
git add -A && git commit -qm "The oracle"
run temsel --text baseline HEAD
run temsel --text doctor

say "2. Three agents, three changes. Each passes where it was written"
propose() { # name, note: the claim
  cd "$DEMO/repo/.git/temsel/forks/$1"
  temsel --text check | sed "s/^/  $1: /"
  temsel --text propose -m "$2" | head -n 1 > "$DEMO/$1.claim"
  cd "$DEMO/repo"
}
temsel fork count --as agent-1 >/dev/null
cat >> .git/temsel/forks/count/lib.sh <<'P'

# How many reports a directory holds.
count() { ls "$1" | wc -l | tr -d ' '; }
P
propose count "Add count: how many reports there are"

temsel fork inplace --as agent-2 >/dev/null
cat > .git/temsel/forks/inplace/edit.sed <<'P'
s|^bump() .*|bump() { sed -i "s/^version=.*/version=$2/" "$1"; }|
P
sed -f .git/temsel/forks/inplace/edit.sed lib.sh > .git/temsel/forks/inplace/lib.sh
rm .git/temsel/forks/inplace/edit.sed
propose inplace "bump: edit the file in place, with no file beside it"

temsel fork link --as agent-3 >/dev/null
cat > .git/temsel/forks/link/edit.sed <<'P'
s|^mark() .*|mark() { ln -sf "$2" "$1/latest"; }|
s|^newest() .*|newest() { readlink "$1/latest"; }|
P
sed -f .git/temsel/forks/link/edit.sed lib.sh > .git/temsel/forks/link/lib.sh
rm .git/temsel/forks/link/edit.sed
propose link "newest: a link named latest, as everyone has it"
run temsel --text claims

say "3. The verifier rules on the first. It can speak for the system it is on, and for no other"
A=$(cut -c1-12 "$DEMO/count.claim"); B=$(cut -c1-12 "$DEMO/inplace.claim"); C=$(cut -c1-12 "$DEMO/link.claim")
run temsel --text verify $A

say "4. So it writes down what the other systems must be asked, with the code they need"
run temsel --text pack $A $B $C -o "$DEMO/carry/asked.questions"
