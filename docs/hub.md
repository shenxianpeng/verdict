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

With these two set, `submit`, `wait`, `watch`, `status` and `log` ask the service, also over
MCP. `run` still checks here. The agent sends the commits that `origin/main` does
not have, at most 32 MB. If the service cannot be reached, the program tries for
a minute and then says `unknown` and `retry`.

### Be told, and do other work meanwhile

```console
$ temsel --protocol 1 submit --agent claude-7 --watch
{"protocol":"temsel/1","result":"queued","change":"c-42",...}
{"protocol":"temsel/1","result":"refused","next":{"action":"fix",...},"change":"c-42",...}
```

The second line comes within about half a second of the answer, and the command
ends. An agent that starts it in the background is told by its own program, as
Claude Code does when a command in the background ends. `temsel watch c-42 c-43`
does the same for changes that were handed in before.

- One line for each answer, and the end after the last one. It also ends when the
  agent is asked to repair `main`, since nothing else is answered until then.
- While the service is away, as when the computer sleeps, it tries again. No
  answer gets lost: they are kept by the service, and `watch` with the same ids
  gives them again.
- After 25 minutes (`watch --timeout`) it says `queued` and ends, because agents
  stop such commands at some time. Start it again then.
- The exit code is that of the answer. Of several, it is that of the last one
  that is not good.
- Over MCP, `wait` takes up to 1500 `seconds`. That helps only with a client that
  lets a long call go on in the background, as Claude Code does after 2 minutes.
  Without a value it stays at 50.

There are no webhooks: agents seldom have an address that can be called, and one
that an agent names could lead the service to places inside its own network.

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
- A token is for a person or a group of agents, or for one agent, see
  [below](#who-an-agent-is). It can ask only about its own
  changes, and holds at most `--most` places in the queue, and 3 more for repairs of
  `main`. Only a hash of it is kept.
  A log can be read with any token by whoever knows its id.
- Checks run code that agents wrote, and the sandbox is not a boundary against
  hostile code. Give tokens only to agents that you would let run code there, and
  keep no key on that machine that they must not have.

## Who an agent is

`--agent` is only what an agent says. With a token of its own it is proved:

```console
$ temsel token add claude-7 --one-agent
```

The service then takes the token with this name only (`403` for another one), and its
answers say `"submitter": {"token": "claude-7", "agent": "claude-7", "verified": true}`.
With a token that several share, any of them can say any name: `verified` is false.
A change keeps what was true when it came.

| | A shared token | `--one-agent` |
|---|---|---|
| Uses the name of another agent, which replaces its change on the same topic | Possible among those who share it | Refused |
| Takes another name to get more than 3 places | Possible, up to `--most` in all | Refused |
| Asks for the changes of another agent | Possible among those who share it | Refused |

What it does not do:

- Whoever has the token is the agent. Agents that run as the same user of a
  computer can read each other's files and environment, and so their tokens. Give
  each a user, a container or a machine of its own if that matters.
- It does not say that a change is good, who wrote its commits, or which model
  did. An agent can hand in what it got from elsewhere. No check is left out or
  made easier for an agent that is verified.
- It does not limit a person who may make tokens, nor a user that can write to
  `.git/temsel` of the service: that user can write anything there. Run the
  service as a user of its own, as above.
- It is about this service only. With `temsel serve`, and in a pull request, the
  name is still only what the agent says.

A token that got out: `temsel token remove claude-7`, which counts at once, and then
`token add` again. The new one can ask for the changes of the old one.

Requests are not signed. The token goes only to an address of the same computer,
or through a tunnel that is encrypted, so a signature would protect from nobody
that a token does not: whoever can read the one can read the key of the other. That
changes when the service can be reached without a tunnel, or when others have to
verify who handed in a change without asking the service. Then HTTP Message
Signatures (RFC 9421) and signed commits are there for it.

## Requests

Each needs `Authorization: Bearer TOKEN`: `401` without a token that the service knows. Answers are those of
[the protocol](protocol/README.md); a request that is wrong gets `{"error": "..."}`.

| Request | |
|---|---|
| `POST /v1/repos/OWNER/REPO/changes` | One line of JSON, `{"key", "agent", "topic", "commit"}` and perhaps `repairs`, `model` and `intent`. After it a git bundle that has the commit. The same `key` again is the same change. `409 {"have": COMMIT}`: the bundle builds on something that is not here; make one that builds on this. `403`: the token is for another agent |
| `GET /v1/changes/c-42?wait=50` | The answer, or `queued` after so many seconds, at most 50 |
| `GET /v1/answers?of=c-42,c-43&wait=50` | `{"answers": [...]}`: those that there are, or the first that comes, for at most 100 changes. Empty after so many seconds |
| `GET /v1/logs/ID` | The log of a check |
| `GET /v1/status` | A few lines for people |

## Limits

- One repository for each service.
- Changes that pass together are answered together. That one of them would fail
  without another one is not seen.
- Logs, results and changes are not cleaned up yet, and a run is not stopped
  when its change is replaced.
- Libraries are not fetched: a change that adds one fails until it is there.
