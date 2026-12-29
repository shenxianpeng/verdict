# The service

`temsel hub` takes changes from agents that work in clones of their own, on the
same computer or through a tunnel, and says whether each one is good. It merges
nothing and pushes nothing: `main` on GitHub stays as it is.

## Set it up

In a clone that only the service uses, on a machine that can run checks:

```console
$ git clone https://github.com/OWNER/REPO && cd REPO
$ temsel token add claude --most 30     # prints the token once
temsel_6b1f...
$ temsel hub --jobs 2
OWNER/REPO on http://127.0.0.1:8787, merging nothing
```

It runs until it is stopped, and it may be killed at any time: what was handed
in is on the disk before the agent hears of it. Let something start it again,
such as systemd, in `/etc/systemd/system/temsel.service`:

```ini
[Service]
User=temsel
WorkingDirectory=/home/temsel/REPO
ExecStart=/home/temsel/.cargo/bin/temsel hub
Restart=always

[Install]
WantedBy=multi-user.target
```

`temsel token list` and `temsel token remove NAME` work while it runs.

## Use it

```console
$ export TEMSEL_URL=http://127.0.0.1:8787 TEMSEL_TOKEN=temsel_6b1f...
$ temsel submit --agent claude-7
c-42: queued, 17 ahead
$ temsel wait c-42
c-42: passed; the service merges nothing yet
```

With these two set, `submit`, `wait`, `status` and `log` ask the service, also over
MCP. `run` still checks here. The agent sends the commits that `origin/main` does
not have, at most 32 MB. If the service cannot be reached, the program tries for
a minute and then says `unknown` and `retry`.

## What is different from `temsel serve`

- A change is judged as if it were merged into `main` of now, which the service
  fetches every 30 seconds. Changes that are not in `main` are checked together
  to save time, but none is refused for what another one does.
- `temsel.toml` of `main` counts, not that of the change. A change that touches it
  gets `needs_approval` when its checks pass, never `passed`.
- A check that gives no result, as after a timeout, is run once more. If there is
  none again, the answer is `unknown`, not a refusal. Time in which the computer
  slept does not count.
- When `main` is broken, one agent that asked in the last 5 minutes is told to
  repair it. The others wait until the repair is in `main`, which someone has to
  merge.

## Who may do what

- It listens only on an address of its own computer, since it speaks plain HTTP.
  From elsewhere: `ssh -L 8787:127.0.0.1:8787 HOST`.
- A token is for a person or a group of agents. It can ask only about its own
  changes, and holds at most `--most` places in the queue, and 3 more for repairs of
  `main`. Only a hash of it is kept.
  A log can be read with any token by whoever knows its id.
- Checks run code that agents wrote, and the sandbox is not a boundary against
  hostile code. Give tokens only to agents that you would let run code there, and
  keep no key on that machine that they must not have.

## Requests

Each needs `Authorization: Bearer TOKEN`. Answers are those of
[the protocol](protocol/README.md); a request that is wrong gets `{"error": "..."}`.

| Request | |
|---|---|
| `POST /v1/repos/OWNER/REPO/changes` | One line of JSON, `{"key", "agent", "topic", "commit"}` and perhaps `repairs`, `model` and `intent`. After it a git bundle that has the commit. The same `key` again is the same change. `409 {"have": COMMIT}`: the bundle builds on something that is not here; make one that builds on this |
| `GET /v1/changes/c-42?wait=50` | The answer, or `queued` after so many seconds, at most 50 |
| `GET /v1/logs/ID` | The log of a check |
| `GET /v1/status` | A few lines for people |

## Limits

- One repository for each service.
- Changes that pass together are answered together. That one of them would fail
  without another one is not seen.
- Logs, results and changes are not cleaned up yet, and a run is not stopped
  when its change is replaced.
- Libraries are not fetched: a change that adds one fails until it is there.
