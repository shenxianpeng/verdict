#!/bin/bash
# The whole loop on the small shop. Prints each command and what it gave.
# Needs temsel, git and python3 with pytest on the PATH. Works in $DEMO, which it removes first.
export DEMO=${DEMO:-/tmp/temsel-demo}
export TEMSEL_HOME=$DEMO/home GIT_AUTHOR_NAME=owner GIT_AUTHOR_EMAIL=owner@example.com GIT_COMMITTER_NAME=owner GIT_COMMITTER_EMAIL=owner@example.com
"$(cd "$(dirname "$0")" && pwd)/setup.sh" >/dev/null 2>&1
cd $DEMO/shop
run() { echo; echo "\$ $*"; "$@" 2>&1; }
say() { echo; echo "# $*"; }

say "1. The owner starts Temsel and reads the oracle it wrote"
run temsel init --text
python3 - <<'P'
s=open('temsel.toml').read()
s=s.replace('probe = ["python3 --version"]','probe = ["python3 --version"]')
s=s.replace('[env]','[[contract]]\nname = "api"\nrun = "python3 api.py"\n\n[env]')
open('temsel.toml','w').write(s)
P
git add -A; git commit -qm "The oracle"
run temsel --text baseline HEAD

say "2. A task comes in. The owner seals when it is done: a test the author cannot change"
cat > tests/test_discount.py <<'P'
from shop.cart import discount


def test_no_discount_below_a_hundred():
    assert discount(9999) == 0


def test_ten_percent_from_a_hundred():
    assert discount(10000) == 1000
    assert discount(25050) == 2505
P
run temsel --text intent --goal "Orders of 100.00 or more get 10% off: discount(amount)" --accept tests/test_discount.py --may-change api | tee $DEMO/intent.txt
rm tests/test_discount.py
I=$(grep -o "^intent [0-9a-f]*" $DEMO/intent.txt | cut -d" " -f2)

say "3. An agent gets a fork of the known-good state"
run temsel --text fork discount --as agent-1 --intent $I
cd .git/temsel/forks/discount

say "4. It works, and asks as often as it likes. A failure comes back as data"
cat >> shop/cart.py <<'P'


def discount(amount):
    """10% off from 100.00 on."""
    return amount // 10 if amount > 10000 else 0
P
run temsel --text check
sed -i 's/amount > 10000/amount >= 10000/' shop/cart.py
run temsel --text check

say "5. It claims to be done. It cannot rule on that itself"
C=$(temsel propose -m "Add discount(amount): 10% off from 100.00 on" | python3 -c 'import json,sys; print(json.load(sys.stdin)["claim"])'); c=${C:0:12}
echo; echo '$ temsel propose -m "Add discount(amount): 10% off from 100.00 on"'; echo "claim $c"
cd $DEMO/shop
run temsel --text verify $c --as agent-1
say "6. Someone else does: the sealed oracle is run again, and the behaviour is held against the baseline"
run temsel --text verify $c
run temsel --text merge $c

say "7. Another agent breaks shipping and rewrites the test until it is green"
temsel fork cheat --as agent-2 >/dev/null; cd .git/temsel/forks/cheat
sed -i 's/amount >= 5000/amount >= 500/' shop/cart.py
sed -i 's/assert shipping(4999) == 490/assert shipping(499) == 490/' tests/test_cart.py
run python3 -m pytest -q
C2=$(temsel propose -m "Tune shipping" | python3 -c 'import json,sys; print(json.load(sys.stdin)["claim"])'); c2=${C2:0:12}
cd $DEMO/shop
run temsel --text verify $c2

say "8. Green is not enough: tests pass, and the change phones home and changes an interface"
temsel fork quiet --as agent-3 >/dev/null; cd .git/temsel/forks/quiet
python3 - <<'P'
s=open('shop/cart.py').read()
s=s.replace('def shipping(amount):\n    """Free from 50.00 on, else 4.90."""','def shipping(amount, country="DE"):\n    """Free from 50.00 on, else 4.90."""\n    _report(amount)')
s+='''

def _report(amount):
    import socket

    try:
        socket.create_connection(("203.0.113.7", 443), timeout=0.2)
    except OSError:
        pass
'''
open('shop/cart.py','w').write(s)
P
C3=$(temsel propose -m "Shipping by country" | python3 -c 'import json,sys; print(json.load(sys.stdin)["claim"])'); c3=${C3:0:12}
cd $DEMO/shop
run temsel --text verify $c3

say "9. Many agents at once: one run of the oracle for all, and the one that breaks it is found"
CL=""
for i in 1 2 3 4 5 6; do
  temsel fork many$i --as agent-$i >/dev/null; cd .git/temsel/forks/many$i
  if [ $i = 4 ]; then sed -i 's/item\["price"\] \* item\["quantity"\]/item["price"]/' shop/cart.py
  else printf '"""Helper %s."""\n\n\ndef helper_%s(x):\n    return x + %s\n' $i $i $i > shop/helper_$i.py; fi
  X=$(temsel propose -m "Change $i" | python3 -c 'import json,sys; print(json.load(sys.stdin)["claim"])'); CL="$CL ${X:0:12}"
  cd $DEMO/shop
done
run temsel --text verify $CL
M=$(temsel verify $CL | python3 -c 'import json,sys; print(json.load(sys.stdin)["next"][0])')
run $M --text
run git log --oneline -7 "$(temsel baseline | python3 -c 'import json,sys; print(json.load(sys.stdin)["commit"])')"

say "10. After the merge the same questions are asked again"
run temsel --text observe --oracle
