# The whole loop, once

A small Python shop: two functions, four tests, a script that prints the
public interface. Everything below is what the commands printed, on Linux as
root. The script that made it: [examples/shop/story.sh](../examples/shop/story.sh).

```console
# 1. The owner starts Temsel and reads the oracle it wrote

$ temsel init --text
wrote temsel.toml: read it, commit it, then `temsel baseline`
owner key: ed25519:K3eIIxp6f2dv8OYfkRMwCVF52tVLvJiQ/ciqWn2XhbU

$ temsel --text baseline HEAD
baseline a5db8b390705 (commit e50e58d91faa)

# 2. A task comes in. The owner seals when it is done: a test the author cannot change

$ temsel --text intent --goal Orders of 100.00 or more get 10% off: discount(amount) --accept tests/test_discount.py --may-change api
intent 7b13e89890a4 sealed by owner: Orders of 100.00 or more get 10% off: discount(amount)
  done when these pass: tests/test_discount.py
  may change the interface: api
next: temsel fork --intent 7b13e89890a4

# 3. An agent gets a fork of the known-good state

$ temsel --text fork discount --as agent-1 --intent 7b13e89890a4
discount: .git/temsel/forks/discount (overlay, 12 ms)

# 4. It works, and asks as often as it likes. A failure comes back as data

$ temsel --text check
test: FAIL (417 ms, 6 tests)
  tests/test_discount.py::test_ten_percent_from_a_hundred  tests/test_discount.py:9
    assert 0 == 1000
    again: python3 -m pytest -q tests/test_discount.py::test_ten_percent_from_a_hundred

$ temsel --text check
test: PASS (397 ms, 6 tests)

# 5. It claims to be done. It cannot rule on that itself

$ temsel propose -m "Add discount(amount): 10% off from 100.00 on"
claim 0df5d1570209

$ temsel --text verify 0df5d1570209 --as agent-1
temsel: the author of a claim cannot rule on it: verify with another key

# 6. Someone else does: the sealed oracle is run again, and the behaviour is held against the baseline

$ temsel --text verify 0df5d1570209
ALLOW  2 files, 15 lines: small radius  (verdict 4aa5498f6cf6)
  holds   scope
  holds   check:test: 6 tests
  holds   contract:api [changed-as-intended]: +discount(amount)
  holds   egress
  holds   secrets
  holds   done: the intent's own tests are in place: tests/test_discount.py
next: temsel merge 0df5d1570209

$ temsel --text merge 0df5d1570209
merged: commit cade1e1f7642, the new baseline is 3a37c6e9c2fd; main follows

# 7. Another agent breaks shipping and rewrites the test until it is green

$ python3 -m pytest -q
......                                                                   [100%]
6 passed in 0.01s

$ temsel --text verify 921788ba478e
BLOCK  2 files, 4 lines: small radius  (verdict 8349a2a86789)
  holds   scope
  unknown oracle [oracle-changed]: the change modifies or deletes sealed files: tests/test_cart.py. They were judged as the baseline has them; an owner must approve the new ones
  REFUTED check:test [fails]: 1 of 6 tests fail that pass on the baseline
      tests/test_cart.py::test_shipping_costs_below_fifty  tests/test_cart.py:20
        assert 0 == 490
  holds   check:test [with-its-own-tests]: 6 tests, with the sealed files as the change has them
  holds   egress
  holds   secrets
next: repair tests/test_cart.py::test_shipping_costs_below_fifty at tests/test_cart.py:20 (see it: python3 -m pytest -q tests/test_cart.py::test_shipping_costs_below_fifty)
next: take back the changes to tests/test_cart.py, or ask an owner to approve them

# 8. Green is not enough: tests pass, and the change phones home and changes an interface

$ temsel --text verify b618826e5a03
BLOCK  1 files, 12 lines: small radius  (verdict 57d0b941f1d8)
  holds   scope
  holds   check:test: 6 tests
  REFUTED contract:api [changed]: -shipping(amount) | +shipping(amount, country='DE')
  REFUTED egress [new-egress]: tries to reach what the baseline does not: 203.0.113.7:443
  holds   secrets
next: the interface `api` changed; keep it, or have an owner seal an intent with --may-change api
next: the change tries to reach 203.0.113.7:443: take that out, or have an owner add it to [env] egress

# 9. Many agents at once: one run of the oracle for all, and the one that breaks it is found

$ temsel --text verify 4ca12d3bae96 375c4ad85449 6f76f08bb914 a0cbc14dbfd5 7b95c9db08cd b9c0998ed796
5 of 6 may go in together, 1 blocked, 0 not ruled on  (4 runs of the oracle)
  ALLOW  4ca12d3bae96  
  ALLOW  375c4ad85449  
  ALLOW  6f76f08bb914  
  BLOCK  a0cbc14dbfd5  check:test [fails]: 1 of 6 tests fail that pass on the baseline
           tests/test_cart.py::test_total_counts_quantity  tests/test_cart.py:12
  ALLOW  7b95c9db08cd  
  ALLOW  b9c0998ed796  
next: temsel merge 4ca12d3bae96 375c4ad85449 6f76f08bb914 7b95c9db08cd b9c0998ed796

$ temsel merge 4ca12d3bae96 375c4ad85449 6f76f08bb914 7b95c9db08cd b9c0998ed796 --text
merged 5 claims: the last commit is 7098736b15f4, the new baseline is 3d7bdaefd5f8; main follows

$ git log --oneline -7 7098736b15f401614de004f42ddd58440e839a71
7098736 Change 6
68b49b1 Change 5
f59abcd Change 3
fa6f877 Change 2
2ac3715 Change 1
cade1e1 Add discount(amount): 10% off from 100.00 on
e50e58d The oracle

# 10. After the merge the same questions are asked again

$ temsel --text observe --oracle
holds   drift:check:test
```

What happened:

1. `temsel init` guessed the oracle (pytest, `tests/` sealed) and made the
   owner's key. One contract was added by hand: the output of `api.py`.
2. The owner sealed a task with the test that says when it is done.
3. The fork took 12 ms.
4. The first try was off by one; the failure came back with the test, the
   line, the values and the command to see it again.
5. The author could not rule on its own claim.
6. The verifier ran the oracle again and let it in. The interface changed, as
   the intent said it would.
7. The second agent broke shipping and changed the test to match. Its own run
   was green. The verdict ran the test as the baseline has it.
8. The third agent's tests passed. It also changed a signature and called an
   address that the baseline never calls.
9. Six agents at once: one verification, four runs of the oracle, five in,
   and the one that broke a test named.
10. After the merges, the oracle still holds on the baseline.
