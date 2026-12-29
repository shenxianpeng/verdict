# Temsel

Continuous verification for coding agents. Being rewritten from nothing; this
page grows with each part that works.

Today's CI answers one question: did a fixed script exit with 0 on this
commit? An agent can make that true by weakening the test. Temsel replaces the
green light with **a claim that someone else tried to refute, and could not**.

It has four objects, each named by the hash of its content, as in git:

| Object | What it is |
|---|---|
| **Intent** | What a change is for, what it must not break, when it is done. Sealed before the work starts. |
| **Snapshot** | A tree of code and its environment, by content. Forked in about a second. |
| **Claim** | "This snapshot has this property." Anyone may claim. |
| **Evidence** | The command, the result and how to see it again, that supports a claim or refutes it. |

A change goes in on a **verdict** over its claims: `ALLOW`, `REVIEW` or `BLOCK`.
The verdict is signed by a key that is not the author's. The author of a change
can never rule on it.

The design: [docs/design.md](docs/design.md).

The name comes from *temse*, an old English word for a sieve. What was here
before, a CI engine and a queue, is in the history up to commit `4a30a66`.

## Build

```console
$ cargo build --release      # Rust 1.85 or newer, and git
$ target/release/temsel init
```

Apache 2.0.
