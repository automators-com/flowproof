---
title: "Resilience and healing"
description: "Fallback selectors and degraded matches when the app drifts, waiting on slow operations, and healing a stale trace."
---

Replay walks each step's recorded selector ladder in order: the native id
first, then structural (control type + accessible name), then a text
anchor. If the primary selector is dead but a fallback rung still finds the
element, the step runs and the flow stays green, but the step and the run
are marked `degraded` in `result.json` (with the matched tier in
`selector_tier`), the CLI prints a `DEGRADED:` line pointing at `heal`, and
`RunResult.degraded` is set in Python. Degraded-but-passing is the signal
to heal the trace *before* the remaining rungs die too:

```text
  [PASS] s0002 Press plus (matched via structural fallback)
PASS: Add two numbers (2154 ms) -> .flowproof\runs\...\report.html
DEGRADED: fallback selectors were needed, the app drifted; run `flowproof heal calc.flow.yaml`
```

## Waiting on slow operations (no sleeps, still deterministic)

Assertions **auto-wait**: the engine polls until the expectation holds or a
bounded timeout elapses (default 10s), during recording and at every
replay. The bound is recorded into the trace, so replay waits exactly as
long as authoring allowed: deterministic, no sleeps in specs. For slow
backend operations, use an explicit wait step (default bound 60s) or a
`within` qualifier on either form:

```yaml
steps:
  - Press the generate button
  - Wait until page shows Generation complete within 120s
  - assert: page shows 100 rows within 5s
```

## Repair a spec while recording

When an authoring model is configured, `record` can repair a failing spec step.
It asks the model for a minimal edit, changes only the `.flow.yaml` being
recorded, and reruns the flow. Every attempt is one run, until a run passes
or three attempts are spent. When the model's answer changes nothing - it
judges the failure can't be fixed in the flow, repeats a change it already
tried, or proposes one Flowproof refuses - the flow is run again unchanged from
the start in a fresh session, and the model is asked again on the next
attempt. Its verdict is one look at the app, not proof. Only a problem no run
can change stops repair sooner: a variable with no value, a model key the
provider refuses, or a flow file that can't be read or written. Each attempt
and edit is written to `<flow>.repair.json` beside the trace.

The report is about the latest recording only: the next recording of the flow
removes it, and writes a new one if repair runs again. It can quote what the
application's screen showed when a check failed, so treat it like a
screenshot. It is a working file, not something to commit.

Repair never changes what a check expects. For a failing `assert:` it can only
let the check wait longer, by setting or raising its `within Ns`. An edit that
would change the expectation is refused, and the model is asked again within
the same attempt limit.

Set a different limit, from 1 to 10, with `--repair-attempts`:

```bash
flowproof record shop.flow.yaml --repair-attempts 5
```

Disable automatic repair when you want the original failure immediately:

```bash
flowproof record shop.flow.yaml --no-repair
```

With `FLOWPROOF_PROGRESS=1`, each attempt prints `[RETRY] N of M` lines on
stderr: one when it asks the model for a fix, and one with the model's answer
and the run that follows.

## Healing a stale trace

When the app changes and replay fails, `heal` re-authors the flow from the
spec against the live app and proposes a reviewable diff; it never touches
the trace on its own:

```text
$ flowproof heal calc.flow.yaml
  [CHANGED] s0002 Press plus (selectors)
REVIEW: calc.heal.html (before/after with frames)
PROPOSED: review calc.proposed.jsonl then apply it with --apply-proposal
$ flowproof heal calc.flow.yaml --apply-proposal   # explicit opt-in
```

`--apply-proposal` copies the proposal you reviewed over the trace and removes
it, without touching the app. `--apply` instead re-records and applies the
result straight away; since re-authoring can come out differently the second
time, it is for when you don't need to review first.

Heal re-records the way `record` does, so it takes the same `--vars <file>`,
`--var KEY=VALUE` (repeatable) and `--headed` / `--headless` flags, and loads
the flow's sibling `.values.yaml` the same way.

Alongside the machine-readable proposal, heal writes `<name>.heal.html`: a
self-contained review page with a before/after pair per changed step: the
frames each execution's recording captured for that step (recorded run vs.
re-authored run) plus the step JSON, rendered entirely from the structured
report. Open it to see *what the app looked like* when each version of the
step ran, then decide on `--apply`.

### Healing only the fallback steps

When the run passed but was degraded, re-authoring is more than the drift
needs: the run already knows which rung found each drifted step. Point
`heal` at that run and it promotes the matched rung to the top of each
degraded step's ladder, keeps the dead one below it, and leaves every other
step byte-for-byte alone. Nothing is re-recorded, so no app or model is
needed:

```text
$ flowproof heal calc.flow.yaml --from-run .flowproof/runs/20260924T100048.993Z
  [CHANGED] s0002 Press plus (selectors)
PROPOSED: review calc.proposed.jsonl then apply it with --apply-proposal
```

The run must have replayed this trace (`trace_id` must match). `--apply`
and `--apply-proposal` work the same way. `--step <id>` (repeatable) repairs only the steps you
name, so a reviewer can accept some repairs and leave the rest; naming a step
the run did not reach through a fallback is an error.

Exit codes: `0` healthy (or applied), `1` changes proposed for review,
`2` error. `--json` emits the structured report (including `diff_html`); the
Python API returns a `HealResult` (with `diff_html: Path | None`) and the
MCP tool mirrors it. `--author <auto|rules|llm>` picks the authoring backend
for the re-record, same meaning and same default (`auto`) as `record`'s flag
of the same name.
