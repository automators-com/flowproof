---
title: "Architecture map"
description: "How the engine's crates fit together: what each one owns, how record, run and heal move through them, and which file to open for a given change."
---

A map of the code, for finding your way. The reasoning behind the design is
in [`design.md`](design.md); the trace format is in
[`docs/trace-format.md`](../docs/trace-format.md).

## The idea in one picture

A flow is written once as steps in plain language. Recording performs it
against the real app and keeps a trace. Every run after that replays the
trace, with no model involved.

```mermaid
flowchart LR
    spec["<b>spec</b><br/>name.flow.yaml"]
    trace["<b>trace</b><br/>name.trace.jsonl"]
    report["<b>run record</b><br/>pass or fail per step"]
    heal(("heal"))
    proposed["<b>proposal</b><br/>name.proposed.jsonl"]

    spec -- "record<br/>(may ask a model)" --> trace
    trace -- "run<br/>(never asks a model)" --> report
    report -. "a step failed" .-> heal
    heal -. "record again, diff" .-> proposed
```

- The **spec** holds the steps in plain language.
- The **trace** holds what was done and how to find each control again.
- A **proposal** replaces the trace only when a person applies it.

Three rules hold everywhere in the code:

- **Run never calls a model.** `flowproof-replay` does not depend on
  `flowproof-agent`, except in its tests.
- **A committed trace is never rewritten.** Heal writes a proposal next to it.
- **Everything builds on Linux and macOS.** Windows-only drivers compile to a
  stub that returns an error.

## The crates

An arrow means "depends on". Nothing depends upwards. A dependency a crate
also reaches through another crate is left out: every crate uses
`flowproof-trace`, for one.

```mermaid
flowchart TD
    cli["<b>flowproof-cli</b><br/>the commands"]
    python["<b>flowproof-python</b><br/>Python bindings"]
    agent["<b>flowproof-agent</b><br/>record and heal"]
    replay["<b>flowproof-replay</b><br/>run"]
    adapters["<b>flowproof-adapters</b><br/>browser, SAP, vision,<br/>agent boundary"]
    driver["<b>flowproof-driver</b><br/>the AppDriver trait,<br/>Windows UI Automation"]
    trace["<b>flowproof-trace</b><br/>the file formats"]

    python --> cli
    cli --> agent
    cli --> replay
    cli --> adapters
    agent --> driver
    replay --> driver
    adapters --> driver
    driver --> trace
```

| Crate | Owns | Start reading at |
|---|---|---|
| `flowproof-trace` | The trace and cassette formats, `${VAR}` secrets, captures, the Tosca JSON export | `format.rs`, `cassette.rs` |
| `flowproof-driver` | `AppDriver`, the one interface record and run drive an app through; the Windows UI Automation driver; screenshots and redaction; the mock driver tests use | `app.rs` (the trait), `mock.rs` |
| `flowproof-agent` | Reading a spec, turning each step into actions, performing them and writing the trace; heal and repair; drafting a spec from a document, video or source code | `spec.rs` and `spec/`, `rules.rs` and `rules/`, `author.rs` and `author/`, `recorder.rs` |
| `flowproof-replay` | Replaying a trace step by step and writing the run record | `lib.rs`, `report.rs` |
| `flowproof-adapters` | A driver per kind of app, and everything for testing an AI agent: the model proxy, MCP stand-ins, network containment | `web.rs` and `web/`, `agent_proxy.rs` |
| `flowproof-cli` | The `flowproof` commands, picking the driver, suites, config, the MCP server | `lib.rs` (sends each command to its file), `args.rs` (`Command`), `drivers.rs` (`driver_for`), one file per command (`record.rs`, `run.rs`, `suite_run.rs`, `heal.rs`, `audit.rs`, `author.rs`, `export.rs`) |
| `flowproof-python` | The `flowproof._native` module the Python SDK wraps | `lib.rs` |

## Record

```mermaid
flowchart LR
    A["spec.rs<br/>parse the YAML"] --> B["rules.rs<br/>step → actions,<br/>by fixed rules"]
    B -- "no rule fits" --> C["author.rs, author/<br/>ask a model,<br/>showing it the app"]
    B --> D["recorder.rs<br/>do each action<br/>on the live app"]
    C --> D
    D --> E["trace"]
```

- `rules.rs` knows each app's vocabulary and needs no model.
- `author.rs` and the files under `author/` handle any other step. The model
  is one of the clients in `llm.rs`, or the user's own coding agent through
  `acp/`. `author/steps.rs` runs the loop, `author/ground.rs` checks every
  reply against the app, and `author/data_policy.rs` holds the rule on
  made-up data.
- `recorder.rs` talks to the app only through `AppDriver`.

## Run

```mermaid
flowchart LR
    A["load_trace"] --> B["run_trace<br/>for each step: find the<br/>control, act, check"]
    B --> C["report.rs<br/>result per step"]
    C --> D["runrecord.rs<br/>the saved run record"]
```

A step that cannot find its control fails with a structured report. Nothing
is guessed and nothing is repaired during a run.

## Heal

`heal.rs` records the spec again against the live app, compares the result
with the trace, and writes `name.proposed.jsonl` plus an HTML diff when they
differ. `repair.rs` is the loop that asks a model to fix a step a recording
got stuck on.

## Drivers

`driver_for` in `flowproof-cli/src/drivers.rs` picks one from the spec's `app:`.

| `app:` | Driver | File | Runs on |
|---|---|---|---|
| `web` | `WebAppDriver`: headless Chromium over the DevTools protocol | `flowproof-adapters/src/web.rs` and `web/` | everywhere |
| `sap` | `SapAppDriver`: SAP GUI Scripting over COM | `flowproof-adapters/src/sap_com.rs` | Windows |
| `vision` | `VisionAppDriver`: pixels and OCR, for Citrix and RDP | `flowproof-adapters/src/vision.rs` and `vision/` | Windows |
| `windows`, or any other id | `UiaAppDriver`: UI Automation | `flowproof-driver/src/app/windows_impl.rs` | Windows |
| `api` | `NoOpDriver`: no UI, out-of-band checks only | `flowproof-driver/src/app/noop.rs` | everywhere |
| several at once | `SurfaceRegistry` routes each step to its surface | `flowproof-driver/src/surface.rs` | as its surfaces |

## Agent flows

`app: agent` tests an AI agent, not a screen, and takes a different path. It
does not use `AppDriver`, and its recording is a cassette of model exchanges,
not a list of steps.

```mermaid
flowchart LR
    sut["the agent<br/>under test"] -- "model calls" --> proxy["agent_proxy.rs<br/>records, then<br/>plays back"]
    sut -- "tool calls" --> mcp["mcp_stdio.rs<br/>mcp_http.rs<br/>stand-in tools"]
    runner["agent_runner.rs<br/>starts the agent"] --> sut
    box["egress_*.rs<br/>blocks undeclared<br/>network use"] -.- sut
    flow["flowproof-cli<br/>agent_flow.rs<br/>agent_flow/"] --> runner
    proxy --> cas["cassette<br/>(flowproof-trace)"]
```

`agent_flow.rs` and the files under `agent_flow/` are the only ones that see
both the spec and the proxy, so they are where an agent flow's record and run
are tied together.

## Where to look

| To change | Open |
|---|---|
| What a step in a spec may say | `flowproof-agent/src/spec.rs` and `spec/`, then `rules.rs` and `rules/` |
| What the model is told, or which of its replies are refused | `flowproof-agent/src/author/prompt.rs`, `author/ground.rs`, `author/data_policy.rs` |
| How an action is performed while recording | `flowproof-agent/src/recorder.rs` |
| How a step is found or checked during a run | `flowproof-replay/src/lib.rs` |
| How one kind of app is driven | its file under Drivers above |
| How the vision driver finds, reads or clicks something on screen | `flowproof-adapters/src/vision/look.rs` and `matching.rs` (finding), `read.rs` (reading), `act.rs` (where an action lands), `app_driver.rs` (each step's action) |
| A field in the trace | `flowproof-trace/src/format.rs`, with `docs/trace-format.md` and `crates/flowproof-trace/schema/` in the same commit |
| A command or a flag | `flowproof-cli/src/args.rs` (the definition), `lib.rs` (which function it calls), then the command's own file |
| What a run writes to disk | `flowproof-replay/src/report.rs`, `runrecord.rs` |
| How a model is called | `flowproof-agent/src/llm.rs`, `acp/` |
| The tools `flowproof mcp` serves | `flowproof-cli/src/mcp_tools.rs` |
