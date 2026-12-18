---
title: "flowproof as an MCP server"
description: "Let a coding agent replay your flows itself: Claude Code, Codex CLI, Cursor and VS Code start `flowproof mcp` as one of their tool servers."
---

`flowproof mcp` is flowproof as **your coding agent's tool server**: Claude
Code, Codex CLI, Cursor, VS Code or any MCP client starts it over stdio and
records, replays and repairs flows itself, and can check its own setup. It is not a flow's `mcp:` block, where flowproof
**stands in for the tool server of an agent you are testing** (see
[agent testing](agent-testing/index.md)).

Register it from your project's root folder:

```bash
flowproof mcp install
```

That writes `.mcp.json`, which Claude Code and GitHub Copilot in VS Code read,
and `.cursor/mcp.json` or `.gemini/settings.json` if the project has a
`.cursor` or `.gemini` folder. `--claude`, `--cursor` and `--gemini` write only
those. The entry names a command, not a path on your machine, so the files can
be committed for the whole team. Other servers and settings in the file are kept,
with their keys rewritten in alphabetical order. A file with comments is left
alone, and a `flowproof` entry that differs is replaced only with `--force`.
Running it again changes nothing. Restart the client afterwards. Claude Code
asks you to approve a project's servers, and Gemini CLI starts them only in a
folder you have trusted (`gemini trust`).

It also writes the `flowproof-flows` skill to
`.claude/skills/flowproof-flows/SKILL.md` and
`.agents/skills/flowproof-flows/SKILL.md`. The skill tells the agent which tool
to call, how to write a flow that enters data (named as `${VAR}`, with the
values in a file passed as `vars`), how to read a failing run, and to ask you
before it applies a repair, lets a flow run a command of its own, or lets the
model make up data a step needs. Like the config entry, an edited copy
is replaced only with `--force`.

For another client, `flowproof mcp install --print` prints the entry to copy.

## Codex

Codex (its CLI, IDE extension and desktop app) reads TOML from one file for
your whole account:

```bash
flowproof mcp install --codex
```

That adds this table to `~/.codex/config.toml` (or `$CODEX_HOME/config.toml`
when that is set), and writes nothing into the project:

```toml
[mcp_servers.flowproof]
command = "flowproof"
args = ["mcp"]
```

Your comments, other servers and settings stay as they were. Keys you add to
the table yourself, such as `env` or a timeout, are kept too. A `flowproof`
table that starts a different command is replaced only with `--force`.
Restart Codex afterwards. The server runs in the folder Codex was started in.
`--command` and `--remove` work as for the Claude desktop app below, and
`--codex --print` prints the table instead of writing it, for a trusted
project's own `.codex/config.toml`.

## Claude desktop app

The Claude desktop app (macOS and Windows) runs local MCP servers too, from
one config file for your whole account rather than per project:

```bash
npm install -g flowproof
flowproof mcp install --claude-desktop
```

That adds `flowproof` to `claude_desktop_config.json` in the app's folder
(`~/Library/Application Support/Claude/` on macOS, `%APPDATA%\Claude\` on
Windows), keeping your other settings. Quit and reopen the app to load it. The
app starts local servers with your login shell's PATH, so the global install is
found, and it starts them in `/`, not in a project. Name the project's folder
when you ask, and the agent passes it as each call's `cwd`; a call that uses a
relative path without one comes back with a hint saying so. A `~` in `cwd` or a
flow's path is your home folder. Skills are not installed for the app.

If the engine is not on your PATH, name it with `--command` and an absolute
path; Flowproof Desktop does this with the engine it bundles:

```bash
flowproof mcp install --claude-desktop --command /path/to/flowproof
```

`--remove` takes the entry out again, for the app or for a project's files. It
only removes the entry install would write (with the same `--command`, if you
gave one); pass `--force` to remove a different one. The skill files stay.

## Claude Code plugin

In Claude Code you can install flowproof as a plugin instead, once for every
project. Run these one at a time. Pasted together, the second line ends up in
the marketplace prompt and Claude Code rejects it as an invalid `owner/repo`.
First add the marketplace:

```text
/plugin marketplace add automators-com/flowproof
```

When it reports the marketplace was added, install the plugin and choose
**Install for you (user scope)**:

```text
/plugin install flowproof@flowproof
```

The plugin starts the bare `flowproof mcp`, so install flowproof globally
first (`npm install -g flowproof`), and carries the `flowproof-flows` and
`flowproof-config` skills. Its tools are named
`mcp__plugin_flowproof_flowproof__…`. Use the plugin or `flowproof mcp install`
in a project, not both: Claude Code then starts only the project's server, but
loads both sets of skills.

The client has to find `flowproof` when it starts the server. If the project
installs flowproof itself (`npm install --save-dev flowproof`), the entry runs
it through `npx --no flowproof mcp`, because clients do not search
`node_modules/.bin`; `--no` makes it fail rather than download a copy when
`npm install` has not run yet. Otherwise the entry runs the bare `flowproof`,
which needs a global install (`npm install -g flowproof`).

Under the Python package, `flowproof` runs the engine inside Python and the
server cannot spawn it, so set `FLOWPROOF_MCP_EXE` to the `flowproof` binary
from the npm package.

## Tools

**`flowproof_run`** replays a flow, or every flow under a directory, as
`flowproof run --json` does, with no model calls. It takes `spec` (required),
`trace`, `vars`, `var` (an object of business-data `KEY: VALUE` overrides,
never secrets), `from`, `until`, `retries`, `headed` (headless otherwise,
whatever `FLOWPROOF_HEADED` says) and `cwd`, the folder to run in for this
call only. Every result echoes the `cwd` it used. A failing flow is a result
with `passed: false` and its report, and so is a suite in which a flow could
not run, such as one whose variable is not set: each flow's entry says what
happened to it. Only an engine error, such as a spec that does not parse, is
marked as an error.

**`flowproof_record`** performs a flow once against the live app and writes its
trace, as `flowproof record --json` does, so it does whatever the flow does: use
test accounts. It takes `spec`, `out`, `vars`, `var`, `author`, `reuse`,
`resume`, `note`, `no_repair`, `invent_data`, `headed`, `cwd` and `allow_exec`. Plain steps are authored by the model
set with `flowproof config ai`, falling back to grammar without one. A step
that cannot be authored comes back with `needs_clarification`, the payload
described in [the outside-in loop](self-help.md). That is a result, not an
error: the agent rewords the step and records again.

The model is told which values `vars` and `var` supply, by name and never by
value, and types a reference to one where it fits. A step that needs data
nothing supplies is not filled with made-up values: it comes back as a
`needs_clarification` naming the fields, with a `consent` line telling the
agent to ask you. `invent_data` lets the model make that data up, and the
agent is told to pass it only after you chose that over supplying the data.
The result then lists what was made up, as a warning on the step under
`routing`. Its scene inventory is
screen content, and it goes to whichever model your MCP client uses.

**`flowproof_heal`** re-drives a flow whose app has drifted and writes a
`.proposed.jsonl` beside the trace, as `flowproof heal --json` does; the trace
itself is left alone. It takes `spec`, `trace`, `vars`, `var`, `author`,
`headed`, `from_run` and `step`, plus `apply` and `apply_proposal`, which
overwrite the trace. Those two are refused unless the call also passes
`reviewed: true`, which the agent should send only after you have reviewed the
proposal and said to apply it.

**`flowproof_doctor`** takes `check`: `ai` (is an authoring model configured)
or `sap` (can SAP GUI Scripting be reached). A failed check is a result with the
fix in its message. `fiori` and `agent` are refused with the reason: `doctor
--fiori` logs in to a live system for real, and `doctor --agent` runs a command
the caller supplies, so a person runs those.

**`flowproof_audit`** returns the control-coverage report for a suite
directory, `dir`, from the run record `flowproof_run` wrote, with `run` or
`since` as on the CLI.

`flowproof_run` and `flowproof_record` take `allow_exec`, off by default. Without it, a flow whose
`suite.yaml` hooks, `agent.command` or Windows launch command would run a
program is refused, and the result names that command, the file it came from
and a `consent` note. The agent should show you the command and pass `allow_exec:
true` only if you agree. An ambient `FLOWPROOF_ALLOW_EXEC` does not count: the
server removes it from every child, so consent is always per call.

## Progress and cancelling

A recording can take minutes. A client that sends a progress token with a call
gets the engine's progress lines as `notifications/progress`, as they are
printed: the same lines `flowproof record` shows in a terminal.

Cancelling a call stops it. The engine is asked to close its browser and exit,
then the server stops everything it started, such as a browser or a suite
shell. On Windows only the engine itself is stopped. A cancelled call gets no
result. When the client closes the server, calls still running are cancelled
the same way.

## What there is no tool for

There are no file tools, because your agent has better ones and traces are
[plain JSONL](trace-format.md), and no configuration tools: credentials and the
authoring model are set by a person with `flowproof config`, so they never
reach a model through a tool call.
