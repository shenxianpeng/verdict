#!/bin/sh
# The verifier's second half, where ask.sh ran: takes what the witnesses on
# the other systems answered, and rules on the three changes.
DEMO=${DEMO:-/tmp/temsel-three-systems}
export TEMSEL_HOME=$DEMO/home
cd "$DEMO/repo" || exit 2
run() { echo; echo "\$ $*"; "$@" 2>&1; echo "(exit $?)"; }
say() { echo; echo "# $*"; }
A=$(cut -c1-12 "$DEMO/count.claim"); B=$(cut -c1-12 "$DEMO/inplace.claim"); C=$(cut -c1-12 "$DEMO/link.claim")
with=""
for answers in "$DEMO"/carry/*.answers; do with="$with --with $answers"; done

say "5. The answers are back. The first change holds on all three systems"
run temsel --text verify $A $with
say "6. The second passes on Linux and on Windows. On macOS, sed -i means something else"
run temsel --text verify $B
say "7. The third passes on Linux and on macOS. The shell that Git brings to Windows copies where others link"
run temsel --text verify $C
say "8. Only the first goes in"
run temsel --text merge $A
run temsel --text merge $B
run temsel --text claims --all
