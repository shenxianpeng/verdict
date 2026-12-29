#!/bin/bash
# A small shop, to show Temsel on. Everything printed is real.
set -e
DEMO=${DEMO:-/tmp/temsel-demo}

for m in $(mount | grep $DEMO/shop | awk '{print $3}'); do umount -l $m || true; done
rm -rf $DEMO/shop $DEMO/home; mkdir -p $DEMO/shop/{shop,tests}; cd $DEMO/shop
export TEMSEL_HOME=$DEMO/home
cat > shop/__init__.py <<'P'
P
cat > shop/cart.py <<'P'
"""A cart: prices in cents."""


def total(items):
    """The sum of price times quantity over all items."""
    return sum(item["price"] * item["quantity"] for item in items)


def shipping(amount):
    """Free from 50.00 on, else 4.90."""
    return 0 if amount >= 5000 else 490
P
cat > tests/test_cart.py <<'P'
from shop.cart import shipping, total

BOOK = {"price": 1200, "quantity": 1}
PENS = {"price": 150, "quantity": 4}


def test_total_of_nothing():
    assert total([]) == 0


def test_total_counts_quantity():
    assert total([BOOK, PENS]) == 1800


def test_shipping_is_free_from_fifty():
    assert shipping(5000) == 0


def test_shipping_costs_below_fifty():
    assert shipping(4999) == 490
P
cat > api.py <<'P'
"""Prints the public interface of the shop: every function with its parameters."""
import inspect

import shop.cart

for name, thing in sorted(vars(shop.cart).items()):
    if inspect.isfunction(thing) and not name.startswith("_"):
        print(f"{name}{inspect.signature(thing)}")
P
printf '__pycache__/\n.pytest_cache/\n' > .gitignore
git init -q -b main; git add -A; git -c user.name=owner -c user.email=owner@example.com commit -qm "A small shop"
