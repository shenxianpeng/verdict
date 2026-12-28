# Step 2: results

A hundred agents, 2026-12-28, one machine with 4 cores. The rules were fixed
before, in [the plan](plan-step-2.md).

| | gate | fmt | cpp-linter-rs |
|---|---|---|---|
| Share of the CPU time of a traditional CI | at most 33% | **15%** (13 to 17) | **9%** |
| Agents asked to repair main | 1 | 1 | 1 |
| Faulty changes merged | 0 | 0 | 0 |
| Good changes refused | 0 | 0 | 0 |

The gate is met on both.

| | fmt | cpp-linter-rs |
|---|---|---|
| Pushes that got an answer | 120 | 120 |
| Verdict, CPU s | 1,051 | 584 |
| Traditional CI, CPU s | 7,160 ± 900 | 6,400 ± 210 |
| CI that starts from main's build output, CPU s | 4,140 ± 1,430 | 4,860 ± 700 |
| Verdict as a share of that | 25% (19 to 39) | 12% |
| Until all had their answer, on this machine | 11 min | 5 min |
| Wait for an answer, median and longest | 7 and 10 min | 3 and 4 min |

**When the changes do not come at once**, there is less to check together. The
same 100 agents of fmt, spread over 15 minutes: 1,902 s, 27% of traditional (24
to 30), with a median wait of 93 s. All answers were right again, and one agent
was asked. With fewer agents still, the advantage goes on shrinking: Verdict is
for many changes at a time.

## The load

- **fmt:** 95 changes to code and 5 others, all real. Before any error was
  planted, 6 of them already failed alone on the older revision. Verdict
  refused 4 and accepted 2 that pass together with the others.
- **cpp-linter-rs:** only 42 real changes merge with one older revision and
  with each other, 7 of them to Rust code of the checked packages. The other 58
  add a small function each. This is easier than real work: they never disagree.
- **Planted errors:** 20 in each, one changed line, kept only if a plain build
  failed. In fmt 14 of them do not compile and 6 fail a test, in
  cpp-linter-rs none compiles. A failing test costs more to trace to a change,
  so the number for cpp-linter-rs flatters here too.
- cpp-linter-rs ran without two clippy lints that the older code does not pass.

## How it was measured

- Verdict: CPU time of `serve` and all it started, compared with that of the
  whole machine (within 3%). Making the first build of main is not counted,
  nor is it for the CI that starts from main's build output.
- Traditional CI: measured on samples of the same pushes, 28 for fmt and 16 for
  cpp-linter-rs, those that pass and that fail apart, and scaled to all 122
  (with the broken push to main and its repair). ± is two standard errors.
- Traditional CI is one build for all checks, not one job for each, which would
  cost more.
- Each refusal of a change without a planted error was repeated with a plain
  build, and it failed there too. The final result of each load passes a plain
  build.

## What the first run changed

The first version needed 2,230 s for fmt, 31% of traditional. That passes, but
with no room. Three runs in between were stopped early to look at them. What
changed:

- Ten checks each compiled the same library. They now share a compile cache,
  which takes a full run of all checks from 171 to 95 s of CPU.
- To find who is to blame, the change that wrote the line closest to the error
  is tried first, not each change that touches the file.
- Checks that passed are repeated once at the end of a batch, not after each
  refusal, and cheap checks run first.
- A batch may have up to 32 changes, not 20.

These were made while looking at fmt, so the number for fmt may flatter. The
one for cpp-linter-rs comes from its first and only run.

A first start of the fmt load was thrown away: by mistake nearly all the faulty
changes came first.

## Not shown

- Agents that write poor repairs, or that answer slowly.
- A project whose tests take hours, or need several machines.
- Flaky tests: they were not looked for here.
