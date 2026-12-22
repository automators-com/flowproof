//! `flowproof` CLI logic, exposed as a library so both the Rust binary and
//! the Python entry point (via PyO3) share one implementation.

mod agent_flow;
mod agent_surface;
mod capture;
pub mod config;
mod doctor;
mod mcp_codex;
mod mcp_install;
mod mcp_server;
mod mcp_tools;
mod suite;
mod suite_checkpoint;
mod suite_inputs;
mod suite_journal;
mod update_check;

// The falsifiability harness feeds committed fixture records through the
// SAME reader and verdict record and replay execute, so they are public.
pub use agent_flow::{side_effect_verdict, side_effects_of};

use std::path::{Path, PathBuf};
use std::time::Instant;

use clap::{Parser, Subcommand, ValueEnum};
use flowproof_agent::{code_author, FlowSpec};
use flowproof_driver::{AppDriver, UiaAppDriver};
use flowproof_replay::StepStatus;

/// Process exit codes: 0 = pass, 1 = test failure, 2 = error.
pub const EXIT_PASS: u8 = 0;
pub const EXIT_FAIL: u8 = 1;
pub const EXIT_ERROR: u8 = 2;

/// Scope the adapter's interactive browser lifetime to one CLI invocation.
/// The adapter reads this at launch and again when its driver is dropped.
fn with_keep_browser_open<T>(enabled: bool, action: impl FnOnce() -> T) -> T {
    if !enabled {
        return action();
    }
    const KEY: &str = "FLOWPROOF_KEEP_BROWSER_OPEN";
    let previous = std::env::var_os(KEY);
    std::env::set_var(KEY, "1");
    let result = action();
    match previous {
        Some(value) => std::env::set_var(KEY, value),
        None => std::env::remove_var(KEY),
    }
    result
}

/// Scope `run --leave-open` / `--attach` to one CLI invocation: the web
/// adapter reads the variable when it builds its driver.
fn with_kept_browser<T>(
    leave_open: Option<&Path>,
    attach: Option<&Path>,
    action: impl FnOnce() -> T,
) -> T {
    use flowproof_adapters::kept_browser::{ATTACH_ENV, LEAVE_OPEN_ENV};
    let (key, path) = match (attach, leave_open) {
        (Some(path), _) => (ATTACH_ENV, path),
        (None, Some(path)) => (LEAVE_OPEN_ENV, path),
        (None, None) => return action(),
    };
    let previous = std::env::var_os(key);
    std::env::set_var(key, path);
    let result = action();
    match previous {
        Some(value) => std::env::set_var(key, value),
        None => std::env::remove_var(key),
    }
    result
}

/// Whether this invocation runs in a kept browser (`--leave-open`/`--attach`).
fn kept_browser_requested() -> bool {
    use flowproof_adapters::kept_browser::{ATTACH_ENV, LEAVE_OPEN_ENV};
    std::env::var_os(LEAVE_OPEN_ENV).is_some() || std::env::var_os(ATTACH_ENV).is_some()
}

/// Resolve whether this invocation should show the browser: an explicit
/// `--headed`/`--headless` flag wins outright, then an ambient
/// `FLOWPROOF_HEADED` someone already set in their shell, then the command's
/// own default (`record` watches by default; `run` stays headless — see
/// `with_headed_mode`).
fn resolve_headed(headed: bool, headless: bool, default_headed: bool) -> bool {
    if headed {
        true
    } else if headless {
        false
    } else {
        std::env::var_os("FLOWPROOF_HEADED").is_some() || default_headed
    }
}

/// Scope `FLOWPROOF_HEADED` — the same variable `flowproof-adapters` already
/// reads — to one CLI invocation, so the resolved headed/headless decision
/// reaches the adapter without it needing to know which command is running.
/// Unlike `with_keep_browser_open`, this must be able to force the variable
/// *off* as well as on: an explicit `--headless` has to win even when
/// `FLOWPROOF_HEADED` is already set in the caller's environment.
fn with_headed_mode<T>(headed: bool, action: impl FnOnce() -> T) -> T {
    const KEY: &str = "FLOWPROOF_HEADED";
    let previous = std::env::var_os(KEY);
    if headed {
        std::env::set_var(KEY, "1");
    } else {
        std::env::remove_var(KEY);
    }
    let result = action();
    match previous {
        Some(value) => std::env::set_var(KEY, value),
        None => std::env::remove_var(KEY),
    }
    result
}

#[derive(Parser)]
#[command(name = "flowproof", version, about)]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// Authoring backend selection for record/heal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
enum ExportFormat {
    /// The Automators Tosca migrator's test-case JSON (`file_format: JSON`).
    #[default]
    ToscaJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
enum AuthorArg {
    /// Model-ground plain steps; visibly fall back to rules if no model exists.
    #[default]
    Auto,
    /// Deterministic rules only.
    Rules,
    /// Model for every plain UI step; explicit/structured forms stay deterministic.
    Llm,
}

impl From<AuthorArg> for flowproof_agent::Author {
    fn from(value: AuthorArg) -> Self {
        match value {
            AuthorArg::Auto => flowproof_agent::Author::Auto,
            AuthorArg::Rules => flowproof_agent::Author::Rules,
            AuthorArg::Llm => flowproof_agent::Author::Llm,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
enum RecordingDetailArg {
    /// Capture one screenshot per step.
    #[default]
    Full,
    /// Capture the initial state, every fifth step, and the final state.
    Low,
    /// Do not capture screenshots or create a video.
    Off,
}

impl From<RecordingDetailArg> for flowproof_driver::RecordingDetail {
    fn from(value: RecordingDetailArg) -> Self {
        match value {
            RecordingDetailArg::Full => flowproof_driver::RecordingDetail::Full,
            RecordingDetailArg::Low => flowproof_driver::RecordingDetail::Low,
            RecordingDetailArg::Off => flowproof_driver::RecordingDetail::Off,
        }
    }
}

fn recording_options(
    detail: RecordingDetailArg,
    video: bool,
    highlight_cursor: bool,
) -> flowproof_driver::RecordingOptions {
    flowproof_driver::RecordingOptions {
        detail: detail.into(),
        video,
        highlight_cursor,
    }
}

/// `flowproof session <action>` — see [`Command::Session`].
#[derive(Subcommand)]
enum SessionAction {
    /// Close the browser a `run --leave-open <FILE>` left open, and remove
    /// its profile and the session file. Nothing to close is not an error.
    Close {
        /// The session file `--leave-open` wrote.
        file: PathBuf,
    },
}

/// `flowproof config <action>` — see [`Command::Config`].
#[derive(Subcommand)]
enum ConfigAction {
    /// SAP GUI: user, password, client, language, and the SAP Logon
    /// connection name. Prompts interactively unless any flag is given.
    Sap {
        #[arg(long)]
        user: Option<String>,
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        client: Option<String>,
        #[arg(long)]
        language: Option<String>,
        #[arg(long)]
        connection: Option<String>,
        #[arg(long = "clear-user")]
        clear_user: bool,
        #[arg(long = "clear-password")]
        clear_password: bool,
        #[arg(long = "clear-client")]
        clear_client: bool,
        #[arg(long = "clear-language")]
        clear_language: bool,
        #[arg(long = "clear-connection")]
        clear_connection: bool,
        /// Remove the entire `sap:` block in one call. Rejected if combined
        /// with any other flag on this command.
        #[arg(long = "clear-all")]
        clear_all: bool,
    },
    /// Fiori: user, password, client, language, and the launchpad base
    /// URL — an identity independent of `sap`, not shared with it
    /// (plans/001-credential-config.md, "Two profiles, not one identity").
    Fiori {
        #[arg(long)]
        user: Option<String>,
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        client: Option<String>,
        #[arg(long)]
        language: Option<String>,
        #[arg(long = "base-url")]
        base_url: Option<String>,
        #[arg(long = "clear-user")]
        clear_user: bool,
        #[arg(long = "clear-password")]
        clear_password: bool,
        #[arg(long = "clear-client")]
        clear_client: bool,
        #[arg(long = "clear-language")]
        clear_language: bool,
        #[arg(long = "clear-base-url")]
        clear_base_url: bool,
        /// Remove the entire `fiori:` block in one call. Rejected if
        /// combined with any other flag on this command.
        #[arg(long = "clear-all")]
        clear_all: bool,
    },
    /// AI authoring: provider and API key for model-assisted recording/doc
    /// authoring. Prompts interactively unless any flag is given; model is an
    /// advanced flag-only override.
    Ai {
        #[arg(long, value_enum)]
        provider: Option<config::AiProvider>,
        #[arg(long = "api-key")]
        api_key: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Anthropic only: the workspace an organization-level key bills to
        /// (sent as `anthropic-workspace-id`). A workspace-scoped key needs none.
        #[arg(long = "workspace-id")]
        workspace_id: Option<String>,
        #[arg(long = "clear-api-key")]
        clear_api_key: bool,
        #[arg(long = "clear-model")]
        clear_model: bool,
        #[arg(long = "clear-workspace-id")]
        clear_workspace_id: bool,
    },
    /// Print the config file's path and contents, password masked.
    Show,
    /// Print the resolved config file path alone (for scripting or opening
    /// in an editor).
    Path,
    /// Install the `flowproof-config` Agent Skill into the current
    /// directory, so a coding agent (Claude Code, or anything reading the
    /// shared `.agents/skills/` convention — Codex CLI, GitHub Copilot,
    /// Cursor, Gemini CLI) can walk the user through `sap`/`fiori`
    /// (plans/003-agent-config-skill.md). Defaults to writing both
    /// `.claude/skills/` and `.agents/skills/`.
    Skill {
        /// Write only `.claude/skills/flowproof-config/SKILL.md`.
        #[arg(long)]
        claude: bool,
        /// Write only `.agents/skills/flowproof-config/SKILL.md`.
        #[arg(long)]
        agents: bool,
        /// Also write to `<dir>/flowproof-config/SKILL.md` — for a harness
        /// that reads neither `.claude/skills/` nor `.agents/skills/`.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Overwrite a target file that already exists with different
        /// content.
        #[arg(long)]
        force: bool,
    },
}

/// `flowproof mcp <action>`; with none, `flowproof mcp` serves.
#[derive(Subcommand)]
enum McpAction {
    /// Register `flowproof mcp` with the coding agents this project uses:
    /// `.mcp.json` (Claude Code, GitHub Copilot) always, plus
    /// `.cursor/mcp.json` and `.gemini/settings.json` where those folders
    /// exist. `--claude`, `--cursor` and `--gemini` narrow it to those.
    Install {
        /// Write only `.mcp.json` (Claude Code, GitHub Copilot).
        #[arg(long)]
        claude: bool,
        /// Write only `.cursor/mcp.json`.
        #[arg(long)]
        cursor: bool,
        /// Write only `.gemini/settings.json`.
        #[arg(long)]
        gemini: bool,
        /// Register the server with the Claude desktop app, in its
        /// per-user `claude_desktop_config.json`. On its own, writes
        /// nothing into the project.
        #[arg(long)]
        claude_desktop: bool,
        /// Register the server with Codex (CLI, IDE extension and desktop
        /// app), in its per-user `config.toml` under `$CODEX_HOME` or
        /// `~/.codex`. On its own, writes nothing into the project.
        #[arg(long)]
        codex: bool,
        /// Print the entry for a client this command does not know, and
        /// write nothing.
        #[arg(long)]
        print: bool,
        /// Replace a `flowproof` entry that is already there with
        /// different content, or with `--remove`, remove one that does not
        /// match.
        #[arg(long)]
        force: bool,
        /// Start this engine instead of `flowproof` from PATH: an absolute
        /// path, for an engine that is not on PATH (Flowproof Desktop passes
        /// the one it bundles).
        #[arg(long, value_name = "PATH")]
        command: Option<String>,
        /// Take the `flowproof` entry out instead of adding it. An entry
        /// other than the one install would write stays unless `--force`.
        /// Skill files are left in place.
        #[arg(long, conflicts_with = "print")]
        remove: bool,
    },
}

#[derive(Subcommand)]
enum Command {
    /// Manage flowproof's own global, per-machine config file: SAP GUI and
    /// Fiori credentials, seeded into the environment as a fallback so
    /// `${VAR}` resolution picks them up (plans/001-credential-config.md).
    /// Writes only — nothing here is checked against a live system, since
    /// SAP already gives a specific error the first time a bad value is
    /// actually used at record/run time.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Manage browsers `run --leave-open` kept open between runs.
    Session {
        #[command(subcommand)]
        action: SessionAction,
    },
    /// Record a flow from a YAML spec: perform it once against the live app
    /// and write a deterministic trace next to the spec.
    Record {
        /// Path to the YAML flow spec (e.g. calc.flow.yaml).
        spec: PathBuf,
        /// Output trace file (default: <spec>.trace.jsonl next to the spec).
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Business-data values file to load before resolving ${VAR}s.
        #[arg(long)]
        vars: Option<PathBuf>,
        /// Business-data override, repeatable as KEY=VALUE.
        #[arg(long = "var", value_name = "KEY=VALUE")]
        var: Vec<String>,
        /// Emit the result as JSON on stdout (for programmatic callers).
        #[arg(long)]
        json: bool,
        /// Authoring backend: rules, llm, or auto (model intent with a visible no-model fallback).
        #[arg(long, value_enum, default_value_t)]
        author: AuthorArg,
        /// Incremental re-record: reuse every old step whose target still
        /// resolves; re-author only what drifted (needs an existing trace).
        #[arg(long)]
        reuse: bool,
        /// Pick up where the last recording of this flow stopped: replay the
        /// steps a failed recording got through (its checkpoint), or else the
        /// existing trace's, and author only from where they stop matching.
        /// Each replayed step is checked against the live app first. Unlike
        /// `--reuse`, repair still runs, and with nothing to resume from it
        /// records from the start.
        #[arg(long, conflicts_with = "reuse")]
        resume: bool,
        /// With `--resume`, after a recording stopped at a step: what the
        /// model missed there, in your own words ("the success message is the
        /// green banner at the top"). It is given to the model, with what was
        /// already tried, when that step is worked on again. It steers how
        /// the step is found or checked; it never changes what a check
        /// expects. Sent to the model backend, so leave out secrets.
        #[arg(long, requires = "resume", value_parser = note_arg)]
        note: Option<String>,
        /// Replay the trace once, immediately, and refuse the recording if it
        /// cannot reproduce itself. PERFORMS THE FLOW A SECOND TIME against
        /// the live app, repeating whatever it does - orders, e-mails,
        /// payments - so it is opt-in rather than the default.
        #[arg(long)]
        verify: bool,
        /// Show Chromium and keep it open after the flow finishes. Close the
        /// flow window to let Flowproof exit.
        #[arg(long, conflicts_with = "json")]
        keep_open: bool,
        /// Show Chromium during recording. Already the default; this makes
        /// it explicit and overrides FLOWPROOF_HEADED if unset elsewhere.
        #[arg(long, conflicts_with = "headless")]
        headed: bool,
        /// Record headless (hide Chromium), overriding the default and any
        /// ambient FLOWPROOF_HEADED for this run.
        #[arg(long, conflicts_with_all = ["headed", "keep_open"])]
        headless: bool,
        /// Visual capture density: full, low, or off.
        #[arg(long, value_enum, default_value_t)]
        recording_detail: RecordingDetailArg,
        /// Assemble screenshot checkpoints into recording.gif (off by default).
        #[arg(long)]
        video: bool,
        /// Draw a visible cursor and prominent click halo into recordings.
        #[arg(long)]
        highlight_cursor: bool,
        /// Disable the autonomous repair loop: on a failure, stop and report
        /// it immediately instead of asking the configured model to patch
        /// the `.flow.yaml` and retry (bounded, default 3 attempts). Repair
        /// only engages when an authoring model is configured; it never
        /// edits anything other than the failing `steps:` entry.
        #[arg(long)]
        no_repair: bool,
        /// How many times the repair loop runs the flow again after a
        /// failure, 1–10 (default 3), asking the model for a fix before
        /// each. When its answer changes nothing the flow runs again
        /// unchanged; repair stops sooner only when a run passes or fails on
        /// something no run can change, such as a missing variable.
        #[arg(long, value_parser = clap::value_parser!(u8).range(1..=10), conflicts_with = "no_repair")]
        repair_attempts: Option<u8>,
        /// `app: agent` only: drive a live, interactive terminal
        /// conversation with the real agent instead of a one-shot recording.
        /// The spec's `steps:` must contain exactly one `conversation:
        /// interactive` placeholder; this replaces just that line with the
        /// deliveries you typed (plan 12 / issue #375). `command:` driver
        /// only for now.
        #[arg(long)]
        agent_conversation: bool,
        /// Allow the governing suite.yaml's `env_from` and
        /// `before_each`/`after_each` hooks to run (shell via `sh -c`). Off by
        /// default so recording a flow inside an untrusted folder cannot
        /// execute its suite. `FLOWPROOF_ALLOW_EXEC=1` is an equal opt-in.
        #[arg(long = "allow-exec")]
        allow_exec: bool,
        /// Let the authoring model make up a value for a field when the step
        /// gives none and no supplied value (`--vars`, `--var`) fits. Off by
        /// default: such a step stops the recording and says which data is
        /// missing, so a made-up value is never recorded without the person
        /// having agreed to it. With it, the result lists what was made up.
        #[arg(long = "invent-data")]
        invent_data: bool,
    },
    /// Deterministically replay a recorded flow (zero LLM calls). Point it
    /// at a DIRECTORY to run every *.flow.yaml under it as a suite with one
    /// merged junit.xml.
    Run {
        /// Path to the YAML flow spec the trace was recorded from, or a
        /// directory of specs.
        spec: PathBuf,
        /// Trace file (default: the trace `record` wrote for this spec).
        #[arg(short, long)]
        trace: Option<PathBuf>,
        /// Business-data values file to load before resolving ${VAR}s.
        #[arg(long)]
        vars: Option<PathBuf>,
        /// Business-data override, repeatable as KEY=VALUE.
        #[arg(long = "var", value_name = "KEY=VALUE")]
        var: Vec<String>,
        /// Emit the full report as JSON on stdout (for programmatic callers).
        #[arg(long)]
        json: bool,
        /// Re-run a FAILED flow up to this many extra times before calling
        /// it failed — absorbs infra flakiness (default 0, no retries).
        #[arg(long, default_value_t = 0)]
        retries: u8,
        /// Replay only from this step of the spec's `steps:`, counted from 1
        /// as the file reads (an `in:` block's steps one by one, a `when:` or
        /// `repeat:` block once). Earlier steps are reported skipped, `not
        /// selected`; the app is launched as usual, so the run starts from
        /// wherever the app opens. One flow only.
        #[arg(long, value_name = "N")]
        from: Option<u32>,
        /// Replay only up to and including this step (see `--from`).
        #[arg(long, value_name = "N")]
        until: Option<u32>,
        /// Web flows: leave the browser open when the run ends, recorded in
        /// this private session file, so a later `--attach` can carry on in
        /// it. Close it with `flowproof session close <FILE>`. One flow only.
        /// The browser is shown unless `--headless` is given, and stays
        /// that way for every run that attaches to it.
        #[arg(long, value_name = "FILE", conflicts_with_all = ["keep_open", "attach"])]
        leave_open: Option<PathBuf>,
        /// Web flows: run in the browser an earlier `--leave-open` left open,
        /// from the page it is on, instead of launching one and opening the
        /// flow's `url:`. The browser stays open afterwards, shown or
        /// hidden as `--leave-open` started it: `--headed` and `--headless`
        /// change nothing here.
        #[arg(long, value_name = "FILE", conflicts_with = "keep_open")]
        attach: Option<PathBuf>,
        #[command(flatten)]
        recovery: suite_checkpoint::RecoveryArgs,
        /// Suite runs only: record any spec whose trace is missing, then
        /// replay it (default: traceless specs are reported as skipped).
        #[arg(long)]
        record_missing: bool,
        /// Authoring backend used only when --record-missing records a suite flow.
        #[arg(long, value_enum, default_value_t)]
        author: AuthorArg,
        /// Suite runs only: a missing trace is a hard error (pre-0.2.2
        /// behavior) instead of a skipped flow. For CI that must not let
        /// coverage silently shrink. Single-spec runs always error.
        #[arg(long, conflicts_with = "record_missing")]
        strict: bool,
        /// Show Chromium and keep it open after one flow finishes. Close the
        /// flow window to let Flowproof exit. Not available for suites.
        #[arg(long, conflicts_with = "json")]
        keep_open: bool,
        /// Show Chromium during this run, overriding the (headless) default
        /// and any ambient FLOWPROOF_HEADED.
        #[arg(long, conflicts_with = "headless")]
        headed: bool,
        /// Force headless (hide Chromium). Already the default; this makes
        /// it explicit and overrides an ambient FLOWPROOF_HEADED.
        #[arg(long, conflicts_with_all = ["headed", "keep_open"])]
        headless: bool,
        /// Visual capture density: full, low, or off.
        #[arg(long, value_enum, default_value_t)]
        recording_detail: RecordingDetailArg,
        /// Assemble screenshot checkpoints into recording.gif (off by default).
        #[arg(long)]
        video: bool,
        /// Draw a visible cursor and prominent click halo into recordings.
        #[arg(long)]
        highlight_cursor: bool,
        /// Allow the governing suite.yaml's `env_from` and
        /// `before_each`/`after_each` hooks to run (shell via `sh -c`). Off by
        /// default so a flow replayed inside an untrusted folder cannot
        /// execute its suite — replay is otherwise billed as side-effect-free.
        /// `FLOWPROOF_ALLOW_EXEC=1` is an equal opt-in for CI.
        #[arg(long = "allow-exec")]
        allow_exec: bool,
    },
    /// Serve flowproof to a coding agent (Claude Code, Codex CLI, Cursor, VS
    /// Code) as an MCP tool server over stdio, so the agent can replay flows
    /// itself. The client spawns this command; it is not run by hand. Not to
    /// be confused with a flow's `mcp:` block, where flowproof stands in for
    /// the tool server of the agent under test.
    Mcp {
        #[command(subcommand)]
        action: Option<McpAction>,
    },
    /// Internal: the stdio MCP stand-in the agent spawns as its server
    /// command. Not run by hand - flowproof injects
    /// `FLOWPROOF_MCP_SERVER_<NAME>` into the agent's environment pointing
    /// here, and reads its context from `FLOWPROOF_MCP_DIR` /
    /// `FLOWPROOF_MCP_MODE`. Bridges JSON-RPC over stdin/stdout: record
    /// forwards to the real server and captures, replay serves the recorded
    /// lane with no external process.
    #[command(hide = true)]
    McpStdio {
        /// The server name, matching its `<name>.plan.json` in the run dir.
        #[arg(long)]
        server: String,
    },
    /// Capture what a tool sends on the wire: a byte-fidelity HTTP endpoint
    /// for debugging serialization. Point a tool-under-test's HTTP connection
    /// here instead of its real target; every request is printed and saved
    /// (method, path, all headers, raw body as text AND hexdump, plus any SAP
    /// `/BA1/`-style namespace field names), and answered 200 so the send
    /// side completes. Binds all interfaces, unauthenticated - run it
    /// deliberately, Ctrl-C to stop.
    Capture {
        /// TCP port to listen on (binds 0.0.0.0).
        #[arg(long)]
        port: u16,
        /// Directory for the per-request `req-NNN.txt` files (created if
        /// missing).
        #[arg(long, default_value = "./captured")]
        out: PathBuf,
        /// Emit a structured JSON-Lines report on stdout, one object per
        /// request, instead of the human view.
        #[arg(long)]
        json: bool,
    },
    /// Fold a suite's control-bearing flows into a control-coverage report:
    /// one entry per `control:` block with its pass/fail/capability-error
    /// verdict, and for `assert_no_secret_leak` flows the secrets_checked /
    /// corpus / excluded fields. READS the persisted run record `flowproof
    /// run` wrote (never re-replays); emitted as YAML (default) or JSON. With
    /// `--since <run-id>` it diffs the latest record against that one instead.
    Audit {
        /// Directory of specs to audit as a suite.
        dir: PathBuf,
        /// Emit JSON instead of YAML.
        #[arg(long)]
        json: bool,
        /// Audit a specific run record by id, instead of the latest.
        #[arg(long)]
        run: Option<String>,
        /// Diff the latest run record against this earlier run-id: emit added,
        /// removed, and verdict-changed controls.
        #[arg(long, conflicts_with = "run")]
        since: Option<String>,
    },
    /// Check that an agent's model traffic reaches flowproof, that SAP
    /// GUI / Fiori is reachable, or that AI authoring config can call a
    /// model, before you write a spec or spend a key or credential on it.
    /// Exactly one of `--agent`, `--sap`, `--fiori`, `--ai`.
    ///
    /// `--agent` starts the proxy, runs the command once, and reports what
    /// ARRIVED — it deliberately does not tell you the wiring is correct,
    /// because an agent with two clients can reach the proxy with one and
    /// the real provider with the other. `--sap`/`--fiori` read whatever
    /// `flowproof config` seeded into the environment and report what they
    /// can reach: `--sap` only ever observes (never submits a credential —
    /// SAP already rejects a bad one on its own); `--fiori` also attempts a
    /// real login when `FIORI_USER`/`FIORI_PASSWORD` are both configured, so
    /// it must never run in CI or on any repeated trigger — see
    /// plans/002-sap-fiori-doctor.md.
    Doctor {
        /// The command that starts the agent, exactly as `agent.command:`
        /// would spell it.
        #[arg(long, conflicts_with_all = ["sap", "fiori", "ai"])]
        agent: Option<String>,
        /// Check SAP GUI: is SAP Logon reachable, and what does the
        /// configured connection (`SAP_CONNECTION`) currently show?
        /// Observation only — never submits a credential.
        #[arg(long, conflicts_with_all = ["fiori", "ai"])]
        sap: bool,
        /// Check Fiori: is the launchpad URL reachable, and — only when
        /// FIORI_USER/FIORI_PASSWORD are configured — does a real login
        /// work? NOT CI-safe: a wrong password is a real failed logon on a
        /// live system, so this is a manual, occasional check only.
        #[arg(long, conflicts_with = "ai")]
        fiori: bool,
        /// Check AI authoring config: provider, key presence, endpoint, and a
        /// tiny model call. Prints no API key material.
        #[arg(long)]
        ai: bool,
        /// Seconds to let the agent run before giving up (`--agent`), or the
        /// Fiori login attempt before giving up (`--fiori`). Unused by
        /// `--sap`, which never waits on anything external.
        #[arg(long, default_value_t = 60)]
        timeout: u64,
        /// The task handed to the agent through FLOWPROOF_PROMPT
        /// (`--agent` only).
        #[arg(long, default_value = "Say hello.")]
        prompt: String,
        /// Emit the whole report as one JSON object instead of human text
        /// (the exit code still carries pass/fail/error).
        #[arg(long)]
        json: bool,
    },
    /// EXPERIMENTAL: draft a `.flow.yaml` from a requirement/test-case
    /// document (PDF export from a test-management tool). DRAFT only —
    /// still needs a live `record` pass to resolve any flagged steps.
    AuthorFromDoc {
        /// Path to the test-case document (PDF).
        doc: PathBuf,
        /// Target app id (e.g. sap, web, calc).
        #[arg(long, required_unless_present = "check")]
        app: Option<String>,
        /// Flow name, written into the draft's `name:` field. Not used with
        /// several test cases: each flow is named after its test case.
        #[arg(long)]
        name: Option<String>,
        /// The draft file, or with several test cases the folder each one's
        /// flow is written into.
        #[arg(short, long, required_unless_present = "check")]
        out: Option<PathBuf>,
        /// Which test case to draft when the document holds several (an
        /// ALM test-set report): its number as `--check` lists them, its
        /// name, or its ID. Repeat it, or give `all`, to draft several, each
        /// into its own flow.
        #[arg(long)]
        test_case: Vec<String>,
        /// Only read the document and report the test cases and steps it
        /// holds; nothing is sent to a model and nothing is written.
        #[arg(long)]
        check: bool,
        /// Print the result as one JSON object: the files written and every
        /// drafted step with its kind (action, assert, flagged, out_of_scope).
        #[arg(long)]
        json: bool,
    },
    /// EXPERIMENTAL: draft a `.flow.yaml` from a screen recording. The video
    /// is decoded by the ffmpeg that ships with flowproof (FLOWPROOF_FFMPEG
    /// names another), its changed frames go to the model in one call, and
    /// the draft never asserts: a recording shows what happened, not what
    /// should. Still needs a live `record`.
    AuthorFromVideo {
        /// The screen recording (mp4, mov, webm, …).
        #[arg(required_unless_present = "frames_dir")]
        video: Option<PathBuf>,
        /// Target app id (e.g. web, sap).
        #[arg(long, required_unless_present_any = ["check", "frames_out"])]
        app: Option<String>,
        /// Flow name, written into the draft's `name:` field.
        #[arg(long, required_unless_present_any = ["check", "frames_out"])]
        name: Option<String>,
        /// Where the flow starts, when the recording's address bar does not
        /// show it; written as the first step.
        #[arg(long)]
        url: Option<String>,
        /// The draft file.
        #[arg(short, long, required_unless_present_any = ["check", "frames_out"])]
        out: Option<PathBuf>,
        /// Only choose the frames a draft would be made from and write them
        /// into this (new or empty) folder as JPEGs, with `manifest.json`
        /// giving each one's time; nothing is sent to a model and no draft
        /// is written. For looking at what the model would see, and for the
        /// evals in `evals/video-to-flow`.
        #[arg(long, value_name = "DIR", conflicts_with = "check")]
        frames_out: Option<PathBuf>,
        /// Draft from frames `--frames-out` wrote earlier instead of from a
        /// video: no ffmpeg is needed, and the same frames can be drafted
        /// again after a prompt change (the evals in `evals/video-to-flow`).
        #[arg(
            long,
            value_name = "DIR",
            conflicts_with_all = ["video", "check", "frames_out"]
        )]
        frames_dir: Option<PathBuf>,
        /// Only read the video and report its length and picture size; which
        /// frames are sent is decided when drafting. Nothing is sent to a
        /// model and nothing is written.
        #[arg(long)]
        check: bool,
        /// Print the result as one JSON object: the draft file and every
        /// drafted step with its kind (action, flagged, out_of_scope).
        #[arg(long)]
        json: bool,
    },
    /// Convert a recorded trace to another tool's test format. Steps the
    /// target cannot express are listed on stderr, never dropped silently.
    Export {
        /// Trace file, or a flow spec whose trace `record` wrote.
        path: PathBuf,
        /// Target format.
        #[arg(long, value_enum, default_value_t)]
        format: ExportFormat,
        /// Write here instead of stdout.
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// EXPERIMENTAL: draft a `.flow.yaml` that reaches a stated outcome,
    /// from the app's own source code. DRAFT only: each step cites the
    /// line it came from, and a live `record` pass still proves it.
    AuthorFromCode {
        /// The app's source checkout (or the folder the app lives in).
        repo: PathBuf,
        /// What the flow should prove, e.g. "the order is confirmed with a number".
        #[arg(long)]
        goal: String,
        /// Target app id (e.g. web, fiori).
        #[arg(long, default_value = "web")]
        app: String,
        /// Flow name, written into the draft's `name:` field.
        #[arg(long)]
        name: String,
        /// Starting address, written into the draft's `url:` field.
        #[arg(long)]
        url: Option<String>,
        #[arg(short, long)]
        out: PathBuf,
        /// Print the result as one JSON object: the file written and every
        /// drafted step with its kind and the source line it rests on.
        #[arg(long)]
        json: bool,
    },
    /// Re-author the flow against the live app and propose a reviewable
    /// trace diff. Never modifies the trace unless --apply is passed.
    Heal {
        /// Path to the YAML flow spec.
        spec: PathBuf,
        /// Trace file (default: the trace `record` wrote for this spec).
        #[arg(short, long)]
        trace: Option<PathBuf>,
        /// Replace the trace with the proposal (explicit opt-in).
        #[arg(long)]
        apply: bool,
        /// Replace the trace with the proposal an earlier heal already wrote,
        /// without re-recording: applies exactly what was reviewed.
        #[arg(long, conflicts_with_all = ["apply", "from_run"])]
        apply_proposal: bool,
        /// Business-data values file to load before resolving ${VAR}s.
        #[arg(long, conflicts_with = "from_run")]
        vars: Option<PathBuf>,
        /// Business-data override, repeatable as KEY=VALUE.
        #[arg(long = "var", value_name = "KEY=VALUE", conflicts_with = "from_run")]
        var: Vec<String>,
        /// Show Chromium while re-recording.
        #[arg(long, conflicts_with_all = ["headless", "from_run"])]
        headed: bool,
        /// Re-record headless, overriding any ambient FLOWPROOF_HEADED.
        #[arg(long, conflicts_with = "from_run")]
        headless: bool,
        /// Emit the heal report as JSON on stdout (for programmatic callers).
        #[arg(long)]
        json: bool,
        /// Authoring backend: rules, llm, or auto (model intent with a visible no-model fallback).
        #[arg(long, value_enum, default_value_t)]
        author: AuthorArg,
        /// Repair only the steps this replay found through a fallback
        /// selector (its run directory or result.json), without re-recording.
        #[arg(long, value_name = "RUN")]
        from_run: Option<PathBuf>,
        /// With --from-run, repair only this step (repeatable), so a
        /// reviewer can accept some of the fallback repairs and not others.
        #[arg(long = "step", value_name = "ID", requires = "from_run")]
        steps: Vec<String>,
    },
}

/// Default trace path for a spec: `calc.flow.yaml` → `calc.trace.jsonl`.
pub fn default_trace_path(spec: &Path) -> PathBuf {
    let stem = spec
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let base = stem.strip_suffix(".flow.yaml").unwrap_or_else(|| {
        stem.strip_suffix(".yaml")
            .or_else(|| stem.strip_suffix(".yml"))
            .unwrap_or(&stem)
    });
    spec.with_file_name(format!("{base}.trace.jsonl"))
}

pub fn default_values_path(spec: &Path) -> PathBuf {
    let stem = spec
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let base = stem.strip_suffix(".flow.yaml").unwrap_or_else(|| {
        stem.strip_suffix(".yaml")
            .or_else(|| stem.strip_suffix(".yml"))
            .unwrap_or(&stem)
    });
    spec.with_file_name(format!("{base}.values.yaml"))
}

#[derive(Debug, Clone, Default)]
struct ValuesArgs {
    vars_file: Option<PathBuf>,
    vars: Vec<String>,
}

/// Pick the driver implementation for an app id — the browser driver for
/// `web`, SAP GUI Scripting for `sap`, the platform UIA driver otherwise.
pub fn driver_for(app: &str) -> Result<Box<dyn AppDriver>, String> {
    if app == "web" {
        let driver = flowproof_adapters::WebAppDriver::new().map_err(|e| e.to_string())?;
        return Ok(Box::new(driver));
    }
    if app == "sap" {
        #[cfg(windows)]
        {
            let driver = flowproof_adapters::SapAppDriver::new().map_err(|e| e.to_string())?;
            return Ok(Box::new(driver));
        }
        #[cfg(not(windows))]
        return Err("app 'sap' needs SAP GUI Scripting (COM), which exists only on Windows".into());
    }
    if app == "vision" {
        #[cfg(windows)]
        {
            let driver = flowproof_adapters::VisionAppDriver::new().map_err(|e| e.to_string())?;
            return Ok(Box::new(driver));
        }
        #[cfg(not(windows))]
        return Err(
            "app 'vision' captures and injects input natively, which exists only on Windows \
             today"
                .into(),
        );
    }
    if app == "windows" {
        #[cfg(windows)]
        {
            let driver = UiaAppDriver::new().map_err(|e| e.to_string())?;
            return Ok(Box::new(driver));
        }
        #[cfg(not(windows))]
        return Err(
            "app: {command, window_title} drives a Windows program through UI Automation, \
             which exists only on Windows"
                .into(),
        );
    }
    if app == "api" {
        // No UI: out-of-band assertions run without a driver. Works on
        // every platform.
        return Ok(Box::new(flowproof_driver::NoOpDriver::new()));
    }
    let driver = UiaAppDriver::new().map_err(|e| e.to_string())?;
    Ok(Box::new(driver))
}

/// JSON rendering of a record failure for `--json` callers: always one
/// object, so a caller never has to scrape stderr for the reason. `error` is
/// the one-line message; `failure` names the step, the kind of failure, what
/// the app was showing and what to try. A clarification also keeps its
/// structured payload, which the driving agent acts on.
fn record_failure_json(err: &flowproof_agent::LocatedRecordError) -> serde_json::Value {
    let message = err.error.to_string();
    let kind = failure_kind(err.error.kind(), err.at.screen.as_ref());
    let mut failure = serde_json::json!({
        "kind": kind,
        "message": message,
        "hint": failure_hint(kind, err.at.screen.as_ref()),
    });
    if let Some(step) = &err.at.step {
        failure["step"] = serde_json::json!(step);
    }
    if let Some(screen) = &err.at.screen {
        failure["screen"] = serde_json::json!(screen);
    }
    let mut payload = serde_json::json!({ "error": message, "failure": failure });
    if let flowproof_agent::RecordError::NeedsClarification(c) = &err.error {
        payload["needs_clarification"] = serde_json::json!(c);
    }
    payload
}

/// The same shape for a failure before recording could start (the flow
/// does not load, the driver cannot be built): no step, no screen. A missing
/// browser is its own kind, because the fix is on the machine, not the flow.
fn setup_failure_json(message: &str) -> serde_json::Value {
    let kind = if message.contains(flowproof_adapters::NO_BROWSER) {
        "no_browser"
    } else {
        "flow_setup"
    };
    serde_json::json!({
        "error": message,
        "failure": {
            "kind": kind,
            "message": message,
            "hint": failure_hint(kind, None),
        },
    })
}

/// When the app's own message line shows an error, that message is the
/// reason: whatever the step then failed to find or read followed from it.
fn failure_kind(
    kind: &'static str,
    screen: Option<&flowproof_driver::FailureScreen>,
) -> &'static str {
    let app_refused = screen
        .and_then(|s| s.status.as_ref())
        .is_some_and(|status| matches!(status.severity.as_str(), "error" | "abort"));
    match kind {
        "app_error" | "element_not_found" | "assertion_failed" | "page_not_ready"
            if app_refused =>
        {
            "rejected_by_app"
        }
        other => other,
    }
}

/// What a person can do about a failure of `kind`, in their words.
fn failure_hint(kind: &str, screen: Option<&flowproof_driver::FailureScreen>) -> String {
    let popup = screen.and_then(|s| s.popup.as_ref());
    let answer_popup = |title: &str| {
        format!(
            "A window{} is open over the screen. Add a step that answers it before this one, \
             or record again once it no longer appears.",
            if title.is_empty() {
                String::new()
            } else {
                format!(" \"{title}\"")
            }
        )
    };
    match kind {
        "rejected_by_app" => {
            let said = screen
                .and_then(|s| s.status.as_ref())
                .map(|status| format!("The app said \"{}\". ", status.text))
                .unwrap_or_default();
            format!(
                "{said}Check the values this step enters (the flow's test data or the \
                 environment's values) and that the user is allowed to do this."
            )
        }
        "element_not_found" => match (popup, screen.and_then(|s| s.title.as_deref())) {
            (Some(popup), _) => answer_popup(&popup.title),
            (None, Some(title)) => format!(
                "The field or button is not on \"{title}\"{}. The flow probably reached a \
                 different screen than when it was written: check the step before this one.",
                screen
                    .and_then(|s| s.transaction.as_deref())
                    .map(|t| format!(" ({t})"))
                    .unwrap_or_default()
            ),
            (None, None) => "The field or button is not on the screen. Check that the step \
                             before this one reached the screen this step expects."
                .into(),
        },
        "app_error" => match popup {
            Some(popup) => answer_popup(&popup.title),
            None => "The app or its driver reported the error above. Check the app is open, \
                     logged in and on the screen this step expects."
                .into(),
        },
        "assertion_failed" => "The screen does not show what this step expects. If the app \
                               changed on purpose, update the expected value; otherwise check \
                               the step before this one."
            .into(),
        "unexpected_dialog" => "A dialog opened that the flow does not expect. Add a step that \
                                answers it before this one."
            .into(),
        "needs_clarification" => "Reword the step so it names one thing on the screen: the \
                                  field's label or the button's caption."
            .into(),
        "page_not_ready" => "The screen still shows a problem from the previous step, quoted \
                             above. Check that step did everything it should; if the screen was \
                             still loading, add a step that waits for what it should show."
            .into(),
        "authoring" => "flowproof could not turn this step into an action. Name the field or \
                        button exactly as the screen shows it, or configure an authoring model \
                        with `flowproof config ai`."
            .into(),
        "model_auth" => "The model provider refused the API key: it may have expired, been \
                         revoked, or not be allowed to use this model. Set a working key with \
                         `flowproof config ai`, then record again."
            .into(),
        "missing_value" => "A value the flow uses is not set, or is empty where a check needs \
                            text. Set it in the environment or the flow's values, then record \
                            again."
            .into(),
        "secret_leak" => "A secret value showed up where the flow asserts it must not. That is \
                          a finding about the app, not a problem with the flow."
            .into(),
        "flow_setup" => "The flow cannot record as written. Fix what the message names, then \
                         record again."
            .into(),
        "no_browser" => "Web flows need Google Chrome, Microsoft Edge, Chromium or Brave on \
                         this machine. Install one, or set CHROME to the path of one, then \
                         record again."
            .into(),
        _ => "flowproof could not finish the recording. Check the disk has space and the \
              folder is writable, then record again."
            .into(),
    }
}

struct RecordOptions {
    out: Option<PathBuf>,
    values: ValuesArgs,
    json: bool,
    author: AuthorArg,
    reuse: bool,
    resume: bool,
    note: Option<String>,
    verify: bool,
    recording: flowproof_driver::RecordingOptions,
    no_repair: bool,
    repair_attempts: Option<u8>,
    agent_conversation: bool,
    invent_data: bool,
}

/// Puts back the data policy that was in force before a recording set its
/// own, when the recording ends.
struct DataPolicyGuard(Option<flowproof_agent::author::DataPolicy>);

impl DataPolicyGuard {
    /// The policy of one `record`: the names of the values supplied for the
    /// flow, and whether the person agreed to made-up data.
    fn set(variables: Vec<String>, invent: bool) -> Self {
        Self(Some(flowproof_agent::author::set_data_policy(
            flowproof_agent::author::DataPolicy { variables, invent },
        )))
    }
}

impl Drop for DataPolicyGuard {
    fn drop(&mut self) {
        if let Some(previous) = self.0.take() {
            flowproof_agent::author::set_data_policy(previous);
        }
    }
}

/// Whether a recording stopped because a step needs data nothing supplies
/// and the person has not agreed to made-up data. Repair must not touch
/// that: a model asked to fix the step would write values of its own into
/// the flow file, which is the made-up data the person was not asked about.
fn stopped_for_missing_data(err: &flowproof_agent::LocatedRecordError) -> bool {
    let marker = flowproof_agent::author::INVENT_CONSENT_MARKER;
    match &err.error {
        flowproof_agent::RecordError::NeedsClarification(c) => c.reason.contains(marker),
        other => other.to_string().contains(marker),
    }
}

/// Load a flow spec and apply the same suite/values/identity context
/// `record` always applies. Factored out so the repair loop (which reloads
/// the spec after patching the `.flow.yaml` on disk) stays in lockstep with
/// the initial load instead of drifting.
///
/// Returns the [`EnvOverlay`] guard alongside the spec: it restores the
/// environment on drop, so the caller MUST keep it alive for as long as the
/// spec's `${VAR}`s need to resolve (i.e. through the `record` call itself),
/// not just through this function.
fn load_prepared_spec(
    spec_path: &Path,
    values: &ValuesArgs,
) -> Result<(FlowSpec, EnvOverlay), String> {
    let mut spec = FlowSpec::load(spec_path).map_err(|e| e.to_string())?;
    let manifest = apply_suite_context(spec_path)?;
    let overlay = apply_values_context(spec_path, values)?;
    if spec.browser.is_none() {
        spec.browser = manifest.as_ref().and_then(|m| m.browser.clone());
    }
    dereference_identity(&mut spec, manifest.as_ref())?;
    Ok((spec, overlay))
}

/// Opt-in desktop progress stays on stderr so stdout remains one JSON result.
fn recording_progress(message: &str) {
    if std::env::var("FLOWPROOF_PROGRESS").as_deref() == Ok("1") {
        eprintln!("[PROGRESS] {message}");
    }
}

fn cmd_record(spec_path: &Path, options: RecordOptions) -> Result<u8, String> {
    let RecordOptions {
        out,
        values,
        json,
        author,
        reuse,
        resume,
        note,
        verify,
        recording,
        no_repair,
        repair_attempts,
        agent_conversation,
        invent_data,
    } = options;
    // One budget, shared by both repair loops below.
    let mut budget = RepairBudget::new(repair_attempts);
    let (spec, env_overlay) = match load_prepared_spec(spec_path, &values) {
        Ok(prepared) => prepared,
        Err(message) => return setup_failure_result(message, json),
    };
    // The model hears which values were supplied, by name, and makes none up
    // unless the person said it may.
    let _data_policy = DataPolicyGuard::set(env_overlay.names(), invent_data);
    let _env_overlay = env_overlay;
    if let Err(message) = guard_launch_exec(&spec) {
        return setup_failure_result(message, json);
    }
    if let Some(reason) = spec.skip_reason() {
        if json {
            println!("{}", serde_json::json!({ "skipped": reason }));
        } else {
            println!("[SKIP] {} ({reason})", spec.name);
        }
        return Ok(EXIT_PASS);
    }
    let out = out.unwrap_or_else(|| default_trace_path(spec_path));

    if author == AuthorArg::Auto
        && spec.has_plain_steps()
        && matches!(
            flowproof_agent::ConfiguredModel::from_env_result(),
            Ok(None)
        )
    {
        eprintln!(
            "WARNING: no authoring model is configured; plain steps will try deterministic grammar fallback"
        );
    }

    if agent_conversation {
        if spec.app.id() != "agent" {
            return Err("--agent-conversation is only for app: agent flows".to_string());
        }
        let stdin = std::io::stdin();
        let mut input = stdin.lock();
        let mut output = std::io::stdout();
        let deliveries =
            agent_flow::record_interactive(&spec, spec_path, &out, &mut input, &mut output)?;
        if json {
            println!(
                "{}",
                serde_json::json!({ "recorded": out, "app": "agent", "deliveries": deliveries })
            );
        }
        return Ok(EXIT_PASS);
    }

    // An agent flow does not use the record/replay driver at all: its
    // trace is a cassette recorded at the model boundary.
    if spec.app.id() == "agent" {
        // The containment tier prints on EVERY agent run, on every platform,
        // pass or fail - computed before the run so it shows even when
        // recording errors out.
        let predicted = agent_flow::containment(&spec);
        if !json {
            println!("{}", predicted.report_line());
        }
        let (tier, outcome) = agent_flow::record(&spec, &out);
        // Reprinted only when the RUN decided a different tier than the probe
        // predicted. On Linux they agree by construction, so this is silent;
        // on Windows the run is the authority and the line above was a guess.
        if !json && tier != predicted {
            println!("{}", tier.report_line());
        }
        outcome?;
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "recorded": out,
                    "app": "agent",
                    "containment": tier.report_line(),
                    "contained": tier.is_enforced(),
                })
            );
        } else {
            println!("Recorded '{}' -> {}", spec.name, out.display());
        }
        return Ok(EXIT_PASS);
    }

    // What the last recording left about the step it stopped at. A note
    // without one has no step to go to, so it is refused rather than dropped.
    let earlier = if resume { stuck_step(&out) } else { None };
    if note.is_some() && earlier.is_none() {
        return setup_failure_result(
            "--note is for a recording that stopped at a step: nothing is remembered about \
             one for this flow. Record with --resume first, then pass the note"
                .to_string(),
            json,
        );
    }
    let guidance = earlier
        .as_ref()
        .map(|stuck| stuck.guidance(note.as_deref()));
    let remember = |err: &flowproof_agent::LocatedRecordError,
                    report: Option<&flowproof_agent::RepairReport>| {
        stuck_after(earlier.as_ref(), note.as_deref(), err, report)
    };

    // The report beside the flow is about its latest recording. An older
    // one would outlive a recording that needed no repair, and it can quote
    // the application's screen.
    discard_repair_report(&out);
    recording_progress("Preparing recording");
    let mut driver = match record_driver(&spec) {
        Ok(driver) => driver,
        Err(message) => return setup_failure_result(message, json),
    };
    // --reuse: consult the existing trace per step, re-authoring only
    // drift; the old steps come from the trace being replaced.
    let (old_steps, resumed_from) = if reuse {
        let (_, steps) = flowproof_replay::load_trace(&out)
            .map_err(|e| format!("--reuse needs an existing trace at {}: {e}", out.display()))?;
        (Some(steps), None)
    } else if resume {
        match resume_steps(&out) {
            Some((steps, from)) => {
                recording_progress(&format!(
                    "Resuming from the {from}: replaying up to {} recorded step{} first",
                    steps.len(),
                    if steps.len() == 1 { "" } else { "s" }
                ));
                (Some(steps), Some(from))
            }
            None => (None, None),
        }
    } else {
        (None, None)
    };
    recording_progress("Recording steps");
    let result = flowproof_agent::record_located_guided(
        &spec,
        &mut driver,
        &out,
        author.into(),
        old_steps.as_deref(),
        recording,
        guidance.as_ref(),
    );
    let summary = match result {
        Ok(summary) => summary,
        Err(err) => {
            // `--reuse` re-records against an existing trace's steps; the
            // repair loop rewrites the spec file itself, which would desync
            // that reuse cursor, so repair does not engage on top of it.
            // `--resume` does: each repair rerun replays the steps this
            // attempt got through, not the cursor it started from.
            if !no_repair && !reuse && !stopped_for_missing_data(&err) {
                recording_progress("Checking recording failure");
                match run_repair_loop(
                    spec_path,
                    &values,
                    &out,
                    author,
                    recording,
                    err,
                    &mut budget,
                    guidance.as_ref(),
                ) {
                    RepairLoopOutcome::Passed { summary, report } => {
                        write_repair_report(&out, &report)?;
                        if !json {
                            print_repair_report(&report);
                        }
                        summary
                    }
                    RepairLoopOutcome::NotRepaired(err) => {
                        keep_checkpoint(&out, &spec, &err, remember(&err, None));
                        return record_failure_result(&err, json);
                    }
                    RepairLoopOutcome::GaveUp(err, report) => {
                        write_repair_report(&out, &report)?;
                        keep_checkpoint(&out, &spec, &err, remember(&err, Some(&report)));
                        return emit_repair_failure(&err, &report, json);
                    }
                }
            } else {
                keep_checkpoint(&out, &spec, &err, remember(&err, None));
                return record_failure_result(&err, json);
            }
        }
    };
    // A finished recording supersedes whatever an earlier one stopped at.
    discard_checkpoint(&out);
    if json {
        let mut payload = serde_json::json!({
            "trace_path": summary.trace_path,
            "steps": summary.steps,
            "reused_steps": summary.reused_steps,
            "routing": summary.routing,
        });
        if let Some(from) = resumed_from {
            payload["resumed_from"] = from.into();
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
        );
    } else {
        for decision in &summary.routing {
            println!(
                "  [AUTHOR {}] {}: {}",
                decision.route, decision.step, decision.intent
            );
            if let Some(warning) = &decision.warning {
                eprintln!("WARNING: step {}: {warning}", decision.step);
            }
        }
        let reused = if summary.reused_steps > 0 {
            format!(" ({} reused)", summary.reused_steps)
        } else {
            String::new()
        };
        println!(
            "Recorded '{}': {} steps{reused} -> {}",
            spec.name,
            summary.steps,
            summary.trace_path.display()
        );
    }
    if verify {
        return verify_recording(spec_path, &summary.trace_path, values, json, recording);
    }
    Ok(EXIT_PASS)
}

/// Emit a `record` failure the way this CLI always has, when the repair
/// loop did not run at all (no model configured, or `--reuse`/`--no-repair`).
fn record_failure_result(
    err: &flowproof_agent::LocatedRecordError,
    json: bool,
) -> Result<u8, String> {
    // The failure is data, not just a message: with --json it goes to stdout
    // so a caller can show the step, the app's own message and a next step.
    // stderr keeps the line it always had.
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&record_failure_json(err)).map_err(|e| e.to_string())?
        );
        eprintln!("error: {}", err.error);
        return Ok(EXIT_ERROR);
    }
    Err(err.error.to_string())
}

/// [`record_failure_result`] for a failure before recording could start.
fn setup_failure_result(message: String, json: bool) -> Result<u8, String> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&setup_failure_json(&message))
                .map_err(|e| e.to_string())?
        );
        eprintln!("error: {message}");
        return Ok(EXIT_ERROR);
    }
    Err(message)
}

/// Report a final repair failure: the `--json` output carries the loop's
/// report as its `repair` field; without `--json` it is printed.
fn emit_repair_failure(
    err: &flowproof_agent::LocatedRecordError,
    report: &flowproof_agent::RepairReport,
    json: bool,
) -> Result<u8, String> {
    if json {
        let mut payload = record_failure_json(err);
        payload["repair"] = serde_json::to_value(report).map_err(|e| e.to_string())?;
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
        );
        eprintln!("error: {}", err.error);
        return Ok(EXIT_ERROR);
    }
    print_repair_report(report);
    Err(err.error.to_string())
}

enum RepairLoopOutcome {
    Passed {
        summary: flowproof_agent::RecordSummary,
        report: flowproof_agent::RepairReport,
    },
    /// Repair never engaged: no authoring model is configured. The original
    /// failure is reported exactly as it would be without plan 007.
    NotRepaired(flowproof_agent::LocatedRecordError),
    GaveUp(
        flowproof_agent::LocatedRecordError,
        flowproof_agent::RepairReport,
    ),
}

/// How many times one recording may ask the model for a fix, and how many
/// it has used. `--repair-attempts` sets the limit; unset, it is
/// [`flowproof_agent::RepairOptions`]'s default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RepairBudget {
    max_attempts: usize,
    used: usize,
}

impl RepairBudget {
    fn new(repair_attempts: Option<u8>) -> Self {
        Self {
            max_attempts: repair_attempts.map_or_else(
                || flowproof_agent::RepairOptions::default().max_attempts,
                usize::from,
            ),
            used: 0,
        }
    }
}

/// One line of an attempt in the desktop's live log, beside the `[PROGRESS]`
/// stage lines and on the same opt-in. Every line of an attempt carries its
/// number - `[RETRY] 2 of 5 · …` - so asking the model, its answer and the
/// run that follows read as one retry. One line each, whatever the model
/// wrote.
fn retry_line(attempt: usize, max: usize, message: &str) {
    if std::env::var("FLOWPROOF_PROGRESS").as_deref() == Ok("1") {
        let message = message.split_whitespace().collect::<Vec<_>>().join(" ");
        eprintln!("[RETRY] {attempt} of {max} · {message}");
    }
}

/// `text` without its closing full stop, so a model's sentence can be
/// followed by one of ours without doubling it.
fn without_full_stop(text: &str) -> &str {
    text.trim_end().trim_end_matches('.')
}

/// What the loop runs after a failure, from the model's answer.
#[derive(Debug, PartialEq)]
enum NextRun {
    /// The model's change applies: run the changed flow, replaying the steps
    /// that already passed.
    Changed { yaml: String, rationale: String },
    /// Nothing changed: run the flow again as it is, from the start. `note`
    /// says why, in the words the log and the report show.
    Again { note: String },
}

/// Decide the next run from the model's answer to a failure at
/// `failing_intent`. It never ends repair: the model saying a failure cannot
/// be fixed is a judgment on one look at the app, not proof, so the flow is
/// run again and the model asked again until the attempts run out. `tried`
/// holds every version of the flow file this loop has run; a change back to
/// one of them is not run as a change.
fn next_run(
    raw: &str,
    failing_intent: &str,
    answer: Result<flowproof_agent::ProposedPatch, String>,
    tried: &[serde_yaml::Value],
) -> NextRun {
    let again = |note: String| NextRun::Again { note };
    let patch = match answer {
        Ok(patch) => patch,
        Err(e) => return again(format!("AI could not be asked for a fix: {e}")),
    };
    if let Some(reason) = &patch.engine_gap {
        return again(format!("AI says this can't be fixed in the flow: {reason}"));
    }
    let Some(path) = flowproof_agent::find_step_path(raw, failing_intent) else {
        return again(format!(
            "AI's change has no step to go to: no step in the flow matches '{failing_intent}'"
        ));
    };
    let applied = match (&patch.step_yaml, patch.widen_timeout_seconds) {
        (_, Some(seconds)) => flowproof_agent::widen_timeout(raw, &path, seconds),
        (Some(step_yaml), None) => flowproof_agent::apply_patch(raw, &path, step_yaml),
        (None, None) => return again("AI proposed no change".to_string()),
    };
    let yaml = match applied {
        Ok(yaml) => yaml,
        Err(e) => return again(format!("AI's change was refused: {e}")),
    };
    if serde_yaml::from_str::<serde_yaml::Value>(&yaml).is_ok_and(|v| tried.contains(&v)) {
        return again("AI proposed a change it had already tried".to_string());
    }
    NextRun::Changed {
        yaml,
        rationale: patch.rationale,
    }
}

/// Plan 007's autonomous repair loop: on a `record` failure, ask the
/// configured authoring model for a minimal `.flow.yaml` edit, apply it
/// directly (no approval prompt — see the plan's "what's different from
/// proposing-and-approving"), and run again. Every attempt is one run, until
/// one passes or `budget.max_attempts` is spent: when the model's answer
/// changes nothing (it calls the failure unfixable, repeats a change, or
/// proposes one the engine refuses) the flow is run again unchanged from the
/// start, and the model hears that on the next attempt. Only a problem no run
/// can change ends it sooner: a setup error, or a flow file that cannot be
/// read, written or loaded.
///
/// `guidance` is what an earlier recording left about the step it stopped
/// at: the model hears those attempts as ones that did not help, is given
/// the person's note when the failure is at that step, and every run of the
/// loop authors that step with both.
#[allow(clippy::too_many_arguments)] // one call site; a struct would only rename the list
fn run_repair_loop(
    spec_path: &Path,
    values: &ValuesArgs,
    out: &Path,
    author: AuthorArg,
    recording: flowproof_driver::RecordingOptions,
    first_err: flowproof_agent::LocatedRecordError,
    budget: &mut RepairBudget,
    guidance: Option<&flowproof_agent::StepGuidance>,
) -> RepairLoopOutcome {
    if first_err.error.is_setup_error() {
        return RepairLoopOutcome::NotRepaired(first_err);
    }
    let Some(mut client) = flowproof_agent::ConfiguredModel::from_env() else {
        return RepairLoopOutcome::NotRepaired(first_err);
    };
    let mut attempts = Vec::new();
    let mut err = first_err;
    // A failure at the step the last recording stopped at starts from what
    // was already tried there, so the model does not propose it again.
    let first_intent = flowproof_agent::diagnose(&err.error).failing_intent;
    let mut previous_rationales: Vec<String> = guidance
        .filter(|g| first_intent.as_deref() == Some(g.intent.as_str()))
        .map(|g| g.earlier.clone())
        .unwrap_or_default();
    // Every version of the flow file this loop has run, parsed so a change
    // that only reformats the file still counts as the same version.
    let mut tried: Vec<serde_yaml::Value> = Vec::new();
    let max = budget.max_attempts;
    let stop = |err, attempts, outcome| {
        RepairLoopOutcome::GaveUp(err, flowproof_agent::RepairReport { attempts, outcome })
    };

    for attempt in (budget.used + 1)..=max {
        // A run that stopped for data nothing supplies is the person's to
        // answer, whichever run of the loop it was.
        if stopped_for_missing_data(&err) {
            let last_error = err.error.to_string();
            return stop(
                err,
                attempts,
                flowproof_agent::RepairOutcome::BudgetExhausted { last_error },
            );
        }
        budget.used = attempt;
        let ctx = flowproof_agent::diagnose(&err.error);
        let raw = match std::fs::read_to_string(spec_path) {
            Ok(raw) => raw,
            Err(e) => {
                let last_error = format!("cannot read {}: {e}", spec_path.display());
                return stop(
                    err,
                    attempts,
                    flowproof_agent::RepairOutcome::BudgetExhausted { last_error },
                );
            }
        };
        if let Ok(version) = serde_yaml::from_str::<serde_yaml::Value>(&raw) {
            if !tried.contains(&version) {
                tried.push(version);
            }
        }

        let next = match &ctx.failing_intent {
            None => NextRun::Again {
                note: "This failure isn't tied to one step, so there is nothing for AI to change"
                    .to_string(),
            },
            Some(failing_intent) => {
                // What the model is told already ran. Without it, a failed
                // assert or a missing element read as a flow that never got
                // going, and the model declined to patch the step on that basis.
                let completed_steps = match &err.error {
                    flowproof_agent::RecordError::NeedsClarification(c) => {
                        c.completed_steps.clone()
                    }
                    _ => passed_intents(&err.completed),
                };
                retry_line(attempt, max, "Asking AI for a fix");
                let mut guided = flowproof_agent::Guided::new(
                    &mut client,
                    guidance.and_then(|g| g.for_repair(failing_intent)),
                );
                let answer = flowproof_agent::propose_patch(
                    &mut guided,
                    &raw,
                    &ctx,
                    &completed_steps,
                    attempt,
                    &previous_rationales,
                )
                .map_err(|e| e.to_string());
                next_run(&raw, failing_intent, answer, &tried)
            }
        };

        // The steps before the failure already worked: a changed flow replays
        // them from the failed attempt instead of asking the model to author
        // them again. Each is still checked against the live app, and one
        // whose target has gone is authored fresh, exactly as `record
        // --reuse` does. An unchanged flow starts over, in a new session, so
        // a failure that only happens sometimes gets a clean second look.
        let passed = match &next {
            NextRun::Changed { yaml, rationale } => {
                if let Err(e) = std::fs::write(spec_path, yaml) {
                    let last_error = format!("cannot write {}: {e}", spec_path.display());
                    return stop(
                        err,
                        attempts,
                        flowproof_agent::RepairOutcome::BudgetExhausted { last_error },
                    );
                }
                previous_rationales.push(rationale.clone());
                attempts.push(flowproof_agent::RepairAttempt {
                    attempt,
                    category: ctx.category.to_string(),
                    failing_intent: ctx.failing_intent.clone(),
                    error_detail: ctx.detail.clone(),
                    rationale: Some(rationale.clone()),
                    applied: true,
                });
                let passed = (!err.completed.is_empty()).then(|| err.completed.clone());
                let replaying = match &passed {
                    Some(steps) => format!(
                        ", replaying {} recorded step{} first",
                        steps.len(),
                        if steps.len() == 1 { "" } else { "s" }
                    ),
                    None => String::new(),
                };
                retry_line(
                    attempt,
                    max,
                    &format!(
                        "AI changed \"{}\": {}. Running the changed flow{replaying}",
                        ctx.failing_intent.as_deref().unwrap_or_default(),
                        without_full_stop(rationale)
                    ),
                );
                passed
            }
            NextRun::Again { note } => {
                previous_rationales.push(format!(
                    "{note} (nothing was changed; the flow was run again as it was)"
                ));
                attempts.push(flowproof_agent::RepairAttempt {
                    attempt,
                    category: ctx.category.to_string(),
                    failing_intent: ctx.failing_intent.clone(),
                    error_detail: ctx.detail.clone(),
                    rationale: Some(note.clone()),
                    applied: false,
                });
                retry_line(
                    attempt,
                    max,
                    &format!(
                        "{}. Running the flow again from the start; it may fail the same way",
                        without_full_stop(note)
                    ),
                );
                None
            }
        };

        let (rerun_spec, _rerun_env_overlay) = match load_prepared_spec(spec_path, values) {
            Ok(result) => result,
            Err(last_error) => {
                return stop(
                    err,
                    attempts,
                    flowproof_agent::RepairOutcome::BudgetExhausted { last_error },
                )
            }
        };
        let mut driver = match record_driver(&rerun_spec) {
            Ok(driver) => driver,
            Err(last_error) => {
                return stop(
                    err,
                    attempts,
                    flowproof_agent::RepairOutcome::BudgetExhausted { last_error },
                )
            }
        };
        match flowproof_agent::record_located_guided(
            &rerun_spec,
            &mut driver,
            out,
            author.into(),
            passed.as_deref(),
            recording,
            guidance,
        ) {
            Ok(summary) => {
                return RepairLoopOutcome::Passed {
                    summary,
                    report: flowproof_agent::RepairReport {
                        attempts,
                        outcome: flowproof_agent::RepairOutcome::Passed,
                    },
                }
            }
            // A run can stop on something no further run changes - a
            // variable with no value, a key the provider refuses.
            Err(new_err) if new_err.error.is_setup_error() => {
                let reason = new_err.error.to_string();
                return stop(
                    new_err,
                    attempts,
                    flowproof_agent::RepairOutcome::NotApplicable { reason },
                );
            }
            Err(new_err) => err = new_err,
        }
    }

    let last_error = err.error.to_string();
    stop(
        err,
        attempts,
        flowproof_agent::RepairOutcome::BudgetExhausted { last_error },
    )
}

/// The flow steps behind a failure's passed trace steps, in order. One flow
/// step can mint several trace steps, all carrying its intent, so a run of
/// equal intents is one step - which also folds two identical steps in a
/// row into one, a loss the prompt can bear.
fn passed_intents(steps: &[flowproof_trace::Step]) -> Vec<String> {
    let mut intents: Vec<String> = Vec::new();
    for step in steps {
        if intents.last() != Some(&step.intent) {
            intents.push(step.intent.clone());
        }
    }
    intents
}

/// Sibling report path for a trace, e.g. `flow.trace.jsonl` ->
/// `flow.repair.json`. `Path::with_extension` only strips the last
/// component of a `.trace.jsonl`-style compound suffix, which would give
/// `flow.trace.repair.json` — strip both known suffixes first.
fn repair_report_path(out: &Path) -> PathBuf {
    let name = out
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("flow.trace.jsonl");
    let stem = name
        .strip_suffix(".trace.jsonl")
        .or_else(|| name.strip_suffix(".jsonl"))
        .unwrap_or(name);
    out.with_file_name(format!("{stem}.repair.json"))
}

/// Sibling checkpoint path for a trace, e.g. `flow.trace.jsonl` ->
/// `flow.checkpoint.json`: where a failed recording leaves the steps it got
/// through for `record --resume`.
fn checkpoint_path(out: &Path) -> PathBuf {
    let name = out
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("flow.trace.jsonl");
    let stem = name
        .strip_suffix(".trace.jsonl")
        .or_else(|| name.strip_suffix(".jsonl"))
        .unwrap_or(name);
    out.with_file_name(format!("{stem}.checkpoint.json"))
}

/// What a failed recording got through. Deliberately not a trace: it has no
/// header and nothing loads it as one, so a half recording cannot be replayed
/// as if it were the flow.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Checkpoint {
    /// The flow step the recording failed on, 1-based, as the live progress
    /// line numbered it.
    failed_at: Option<usize>,
    steps: Vec<flowproof_trace::Step>,
    /// What is remembered about the step the recording stopped at. Absent
    /// in a checkpoint written before this existed, and when the failure was
    /// not at a step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stuck: Option<Stuck>,
}

/// The step a recording stopped at and what has been tried and said about
/// it since, across every recording that stopped there: the next `record
/// --resume` hands it to the model, so that step is not worked on as if
/// nobody had seen it before.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Stuck {
    /// The step's wording in the flow file.
    intent: String,
    /// Oldest first.
    history: Vec<Turn>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Turn {
    kind: TurnKind,
    text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum TurnKind {
    /// How a recording stopped at the step. One per recording that stopped
    /// there; the latest is the failure that recording reported.
    Stopped,
    /// What repair answered, and what running the flow again came to.
    Tried,
    /// A `--note` from the person recording.
    Said,
}

/// The most turns a checkpoint keeps for one step; the latest are kept.
const MAX_TURNS: usize = 24;
/// The most characters of one turn: an error can quote a whole screen.
const MAX_TURN_CHARS: usize = 600;
/// The most characters `--note` takes.
const MAX_NOTE_CHARS: usize = 2000;

/// `--note`: trimmed, not empty, and short enough to be a note.
fn note_arg(raw: &str) -> Result<String, String> {
    let note = raw.trim();
    if note.is_empty() {
        return Err("the note is empty".to_string());
    }
    if note.chars().count() > MAX_NOTE_CHARS {
        return Err(format!(
            "the note is longer than {MAX_NOTE_CHARS} characters"
        ));
    }
    Ok(note.to_string())
}

impl Turn {
    /// One line, bounded, so neither the checkpoint nor a prompt built from
    /// it grows with what an error happened to quote.
    fn new(kind: TurnKind, text: &str) -> Self {
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let text = if line.chars().count() > MAX_TURN_CHARS {
            let cut: String = line.chars().take(MAX_TURN_CHARS).collect();
            format!("{cut}…")
        } else {
            line
        };
        Self { kind, text }
    }
}

impl Stuck {
    /// What the model is given when this step is authored again, with the
    /// note the person passed to this run, if any.
    fn guidance(&self, note: Option<&str>) -> flowproof_agent::StepGuidance {
        flowproof_agent::StepGuidance {
            intent: self.intent.clone(),
            earlier: self
                .history
                .iter()
                .map(|turn| match turn.kind {
                    TurnKind::Stopped | TurnKind::Tried => turn.text.clone(),
                    TurnKind::Said => format!("The person recording said: \"{}\"", turn.text),
                })
                .collect(),
            note: note.map(str::to_string),
        }
    }
}

/// What to remember about the step a recording just stopped at. History
/// carries over only while it is the same step: `earlier` and the `note`
/// given to this run are about that step and no other. `report` is the
/// repair loop's, when it ran. `None` when the failure is not at a step.
fn stuck_after(
    earlier: Option<&Stuck>,
    note: Option<&str>,
    err: &flowproof_agent::LocatedRecordError,
    report: Option<&flowproof_agent::RepairReport>,
) -> Option<Stuck> {
    let intent = err.at.step.as_ref()?.intent.clone();
    let mut history = match earlier {
        Some(stuck) if stuck.intent == intent => {
            let mut history = stuck.history.clone();
            if let Some(note) = note {
                history.push(Turn::new(TurnKind::Said, note));
            }
            history
        }
        _ => Vec::new(),
    };
    // Repair attempts on this step, each with what the model answered. The
    // first one holds the failure repair started from.
    let attempts: Vec<&flowproof_agent::RepairAttempt> = report
        .map(|report| {
            report
                .attempts
                .iter()
                .filter(|a| a.failing_intent.as_deref() == Some(intent.as_str()))
                .collect()
        })
        .unwrap_or_default();
    let stopped = attempts
        .first()
        .map_or_else(|| err.error.to_string(), |a| a.error_detail.clone());
    history.push(Turn::new(
        TurnKind::Stopped,
        &format!("Stopped at this step: {stopped}"),
    ));
    for attempt in attempts {
        let Some(rationale) = &attempt.rationale else {
            continue;
        };
        let answer = without_full_stop(rationale);
        history.push(Turn::new(
            TurnKind::Tried,
            &if attempt.applied {
                format!("Changed the step and ran the flow again, and it stopped again: {answer}.")
            } else {
                format!("{answer}. Ran the flow again without changing it, and it stopped again.")
            },
        ));
    }
    let from = history.len().saturating_sub(MAX_TURNS);
    Some(Stuck {
        intent,
        history: history.split_off(from),
    })
}

/// What the last recording remembered about the step it stopped at.
fn stuck_step(out: &Path) -> Option<Stuck> {
    let raw = std::fs::read_to_string(checkpoint_path(out)).ok()?;
    serde_json::from_str::<Checkpoint>(&raw).ok()?.stuck
}

/// Leave a failed recording's passed steps for `record --resume`, with what
/// is remembered about the step it stopped at (`stuck`), or clear a stale
/// checkpoint when there is neither. A flow that asserts
/// `assert_no_secret_leak` gets none: its trace is only written once the
/// whole run's leak scan has passed, and a checkpoint written before it
/// would store what that scan exists to refuse. Best-effort - a checkpoint
/// that cannot be written costs a resume, not the failure report.
fn keep_checkpoint(
    out: &Path,
    spec: &FlowSpec,
    err: &flowproof_agent::LocatedRecordError,
    stuck: Option<Stuck>,
) {
    if (err.completed.is_empty() && stuck.is_none()) || !spec.secret_leak_assertions().is_empty() {
        discard_checkpoint(out);
        return;
    }
    let checkpoint = Checkpoint {
        failed_at: err.at.step.as_ref().map(|step| step.number),
        steps: err.completed.clone(),
        stuck,
    };
    let path = checkpoint_path(out);
    let written = serde_json::to_string_pretty(&checkpoint)
        .map_err(|e| e.to_string())
        .and_then(|json| std::fs::write(&path, json).map_err(|e| e.to_string()));
    if let Err(e) = written {
        eprintln!(
            "WARNING: cannot keep a checkpoint at {}: {e}",
            path.display()
        );
    }
}

fn discard_checkpoint(out: &Path) {
    let _ = std::fs::remove_file(checkpoint_path(out));
}

/// The steps `record --resume` replays: a failed recording's checkpoint when
/// there is one (it is always newer than the trace - a finished recording
/// removes it), else the existing trace's. `None` = nothing to resume from.
fn resume_steps(out: &Path) -> Option<(Vec<flowproof_trace::Step>, &'static str)> {
    if let Ok(raw) = std::fs::read_to_string(checkpoint_path(out)) {
        match serde_json::from_str::<Checkpoint>(&raw) {
            Ok(checkpoint) if !checkpoint.steps.is_empty() => {
                return Some((checkpoint.steps, "checkpoint"))
            }
            Ok(_) => {}
            Err(e) => eprintln!("WARNING: ignoring an unreadable checkpoint: {e}"),
        }
    }
    flowproof_replay::load_trace(out)
        .ok()
        .map(|(_, steps)| (steps, "trace"))
        .filter(|(steps, _)| !steps.is_empty())
}

/// Remove the repair report an earlier recording of this flow left. Each
/// recording starts without one and writes its own only if repair runs, so
/// the report never describes a recording older than the latest. Best-effort:
/// a report that cannot be removed is stale, not a reason to stop recording.
fn discard_repair_report(out: &Path) {
    let _ = std::fs::remove_file(repair_report_path(out));
}

fn write_repair_report(out: &Path, report: &flowproof_agent::RepairReport) -> Result<(), String> {
    write_json_report(out, report)
}

fn write_json_report(out: &Path, report: &impl serde::Serialize) -> Result<(), String> {
    let path = repair_report_path(out);
    let json = serde_json::to_string_pretty(report).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn print_repair_report(report: &flowproof_agent::RepairReport) {
    for attempt in &report.attempts {
        let status = if attempt.applied {
            "patched"
        } else {
            "stopped"
        };
        println!(
            "  [REPAIR {}] {} ({status}): {}",
            attempt.attempt,
            attempt
                .failing_intent
                .as_deref()
                .unwrap_or("<no specific step>"),
            attempt
                .rationale
                .as_deref()
                .unwrap_or(&attempt.error_detail)
        );
    }
    match &report.outcome {
        flowproof_agent::RepairOutcome::Passed => {
            println!(
                "Repair loop: patched and passed after {} attempt(s).",
                report.attempts.len()
            );
        }
        flowproof_agent::RepairOutcome::EngineGap { reason } => {
            eprintln!("Repair loop stopped — looks like an engine gap, not a flow bug: {reason}");
        }
        flowproof_agent::RepairOutcome::BudgetExhausted { last_error } => {
            eprintln!(
                "Repair loop exhausted its attempt budget without a passing run: {last_error}"
            );
        }
        flowproof_agent::RepairOutcome::NotApplicable { reason } => {
            eprintln!("Repair loop did not run: {reason}");
        }
    }
}

/// Replay a just-written trace once, and refuse the recording if it cannot
/// reproduce itself.
///
/// A recording is a claim that the flow can be performed again from the
/// trace alone. Nothing checked that claim: authoring succeeded when the
/// live app happened to cooperate, and a target that was merely reachable
/// at that moment — a button under a rotating carousel, a field beneath a
/// datepicker that had not opened yet — was written down as though it always
/// would be. The first person to learn otherwise was whoever ran the suite.
///
/// The trace is KEPT when the replay fails. It is the evidence for `heal`,
/// and deleting the artifact that explains the failure helps nobody; the
/// exit code and the message carry the verdict instead.
fn verify_recording(
    spec_path: &Path,
    trace_path: &Path,
    values: ValuesArgs,
    json: bool,
    recording: flowproof_driver::RecordingOptions,
) -> Result<u8, String> {
    if !json {
        println!("Verifying the recording by replaying it once...");
    }
    let replayed = cmd_run(
        spec_path,
        RunOptions {
            trace: Some(trace_path.to_path_buf()),
            json,
            retries: 0,
            from: None,
            until: None,
            missing: MissingTrace::Error,
            author: AuthorArg::Rules,
            values,
            recording,
            recovery: suite_checkpoint::RecoveryArgs::default(),
        },
    )?;
    if replayed == EXIT_PASS {
        if !json {
            println!("Verified: the recording reproduces itself.");
        }
        return Ok(EXIT_PASS);
    }
    if !json {
        eprintln!(
            "RECORDING NOT REPRODUCIBLE: the flow was performed, but replaying its own trace \
             failed. The trace at {} is kept as evidence - inspect the run report above, then \
             `flowproof heal` it or re-record. A trace that cannot replay is not a recording.",
            trace_path.display()
        );
    }
    Ok(EXIT_ERROR)
}

/// Every `*.flow.yaml` under `dir`, recursively, in stable (sorted) order.
/// `.flowproof` artifact directories are skipped.
fn discover_specs(dir: &Path, found: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("reading {}: {e}", dir.display()))?;
    let mut entries: Vec<_> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == ".flowproof") {
                continue;
            }
            discover_specs(&path, found)?;
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".flow.yaml"))
        {
            found.push(path);
        }
    }
    Ok(())
}

/// Replay a trace, re-running a FAILED attempt up to `retries` extra times
/// with a fresh driver each time. Deterministic replay should be stable,
/// but the infrastructure under it (a dropped CDP frame, a momentarily
/// slow backend) is not — a flow that passes on a second look should not
/// A single-surface recording is made as `header.app.login_user`; replaying
/// it as someone else replays a walkthrough recorded under another user's
/// authorisations. A header with no user (no login at record, or a recording
/// from before 0.14) is not checked.
fn check_replay_login(spec: &FlowSpec, header: &flowproof_trace::Header) -> Result<(), String> {
    match &header.app.login_user {
        Some(recorded) if spec.login.as_ref().map(|l| &l.user) != Some(recorded) => {
            Err("The login changed. Record this flow again.".into())
        }
        _ => Ok(()),
    }
}

fn stage_replay_surface_logins(
    driver: &mut dyn AppDriver,
    spec: &FlowSpec,
    header: &flowproof_trace::Header,
) -> Result<(), String> {
    for (name, recorded) in &header.apps {
        let login = spec.apps.get(name).and_then(|s| s.login.as_ref());
        if recorded.login_user.as_ref() != login.map(|l| &l.user) {
            return Err(format!(
                "The login for surface '{name}' changed. Record this flow again."
            ));
        }
    }
    for (name, surface) in &spec.apps {
        if let Some(login) = &surface.login {
            let recorded = header.apps.get(name).ok_or_else(|| {
                format!("Surface '{name}' is not in the recording. Record this flow again.")
            })?;
            if recorded.name != "sap" {
                return Err(format!(
                    "Surface '{name}' was not recorded as SAP. Record this flow again."
                ));
            }
            driver
                .stage_surface_credentials(name, login.resolved().map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// fail the suite.
///
/// The driver a REPLAY gets: the trace's single app's driver, or — for a
/// `multi` header — a `SurfaceRegistry` rebuilt from the header's own
/// surface map; agent segments additionally use the current spec configuration. Config was
/// stored as WRITTEN; `${VAR}` urls and connections resolve here, fresh,
/// at every replay.
fn replay_driver(
    header: &flowproof_trace::Header,
    spec: &FlowSpec,
) -> Result<Box<dyn AppDriver>, String> {
    if header.app.name != "multi" {
        return driver_for(&header.app.name);
    }
    let targets = replay_surface_targets(header)?;
    let surfaces: std::collections::BTreeMap<_, _> = header
        .apps
        .iter()
        .map(|(n, info)| (n.clone(), (info.name.clone(), info.browser.clone())))
        .collect();
    let segment_spec = spec.clone();
    let factory: flowproof_driver::surface::SurfaceFactory = Box::new(move |name| {
        let (kind, browser) = surfaces.get(name).ok_or_else(|| {
            flowproof_driver::DriverError::Uia(format!("surface '{name}' is not in the header"))
        })?;
        let mut driver: Box<dyn AppDriver> = if kind == "agent" {
            Box::new(agent_surface::AgentSurface::new(
                segment_spec.clone(),
                name.to_string(),
            ))
        } else {
            driver_for(kind).map_err(flowproof_driver::DriverError::Uia)?
        };
        stage_surface_browser(driver.as_mut(), browser.as_ref())?;
        Ok(driver)
    });
    Ok(Box::new(flowproof_driver::surface::SurfaceRegistry::new(
        targets,
        factory,
        std::time::Duration::from_secs(15),
    )))
}

/// Each recorded surface's launch target, from the header alone —
/// `${VAR}` refs resolve NOW, so credentials and hosts come from this
/// run's environment exactly as a single-surface replay resolves its url.
fn replay_surface_targets(
    header: &flowproof_trace::Header,
) -> Result<Vec<(String, flowproof_driver::AppTarget)>, String> {
    header
        .apps
        .iter()
        .map(|(name, info)| {
            let resolve = |v: &Option<String>| -> Result<String, String> {
                match v {
                    Some(raw) => {
                        flowproof_trace::secret::resolve_refs(raw).map_err(|e| e.to_string())
                    }
                    None => Ok(String::new()),
                }
            };
            let target = match info.name.as_str() {
                "web" => {
                    if info.url.is_none() {
                        return Err(format!("web surface '{name}' has no url in the header"));
                    }
                    flowproof_driver::AppTarget {
                        command: resolve(&info.url)?,
                        window_name: String::new(),
                    }
                }
                "sap" => flowproof_driver::AppTarget {
                    command: resolve(&info.url)?,
                    window_name: "SAP".into(),
                },
                // Left RAW, unlike every other arm here: the header stores
                // `command`/`window_title` exactly as written (comment on
                // `AppInfo::command`), and a `${captured.x}` inside can only
                // resolve once the block that captures it has replayed —
                // `SurfaceRegistry::activate` resolves it, and any `${VAR}`
                // alongside it, fresh at the surface's actual activation.
                "agent" | "api" => flowproof_driver::AppTarget {
                    command: String::new(),
                    window_name: String::new(),
                },
                "windows" => flowproof_driver::AppTarget {
                    command: info.command.clone().unwrap_or_default(),
                    window_name: info.window_title.clone().unwrap_or_default(),
                },
                // Pixels mode re-attaches to the window the header recorded.
                "vision" => {
                    if info.window_title.is_none() {
                        return Err(format!(
                            "vision surface '{name}' has no window title in the header"
                        ));
                    }
                    flowproof_driver::AppTarget {
                        command: String::new(),
                        window_name: resolve(&info.window_title)?,
                    }
                }
                id => flowproof_driver::resolve_app(id)
                    .ok_or_else(|| format!("surface '{name}': unknown app '{id}'"))?,
            };
            Ok((name.clone(), target))
        })
        .collect()
}

/// Stage a surface's `browser:` config on its freshly built driver —
/// called by BOTH factories (record from the spec, replay from the
/// header), between the driver's construction and the launch its first
/// activation performs, which is the only window where staging can land.
fn stage_surface_browser(
    driver: &mut dyn AppDriver,
    browser: Option<&flowproof_trace::format::BrowserSetup>,
) -> Result<(), flowproof_driver::DriverError> {
    let Some(browser) = browser.filter(|b| !b.is_empty()) else {
        return Ok(());
    };
    // `downloads_dir` is the one field here resolved from `${VAR}` — see
    // `secret::resolve_downloads_dir`.
    let downloads_dir = flowproof_trace::secret::resolve_downloads_dir(&browser.downloads_dir)
        .map_err(|e| flowproof_driver::DriverError::Uia(e.to_string()))?;
    let mut config = flowproof_driver::WebBrowserConfig::from_setup_parts(
        browser
            .viewport
            .as_ref()
            .map(|v| (v.width, v.height, v.device_scale_factor, v.mobile, v.touch)),
        browser.user_agent.as_deref(),
        &browser.args,
        browser.clock.as_ref().map(|c| flowproof_driver::WebClock {
            at: c.at.clone(),
            timezone: c.timezone.clone(),
        }),
        browser
            .random
            .as_ref()
            .map(|r| flowproof_driver::WebRandom { seed: r.seed }),
        downloads_dir,
    );
    config.reject_consent = browser.consent == Some(flowproof_trace::format::Consent::Reject);
    driver.stage_browser(config)
}

/// The driver a RECORDING run gets: the single app's driver, or — for a
/// multi-surface flow — a `SurfaceRegistry` over `driver_for`, one driver
/// per surface, launched lazily at each surface's first `in:` block.
fn record_driver(spec: &FlowSpec) -> Result<Box<dyn AppDriver>, String> {
    if spec.apps.is_empty() {
        return driver_for(spec.app.id());
    }
    let targets = flowproof_agent::surface_targets(spec).map_err(|e| e.to_string())?;
    let surfaces: std::collections::BTreeMap<_, _> = spec
        .apps
        .iter()
        .map(|(n, s)| (n.clone(), (s.app.id().to_string(), s.browser.clone())))
        .collect();
    let segment_spec = spec.clone();
    let factory: flowproof_driver::surface::SurfaceFactory = Box::new(move |name| {
        let (kind, browser) = surfaces.get(name).ok_or_else(|| {
            flowproof_driver::DriverError::Uia(format!("surface '{name}' is not declared"))
        })?;
        let mut driver: Box<dyn AppDriver> = if kind == "agent" {
            Box::new(agent_surface::AgentSurface::new(
                segment_spec.clone(),
                name.to_string(),
            ))
        } else {
            driver_for(kind).map_err(flowproof_driver::DriverError::Uia)?
        };
        stage_surface_browser(driver.as_mut(), browser.as_ref())?;
        Ok(driver)
    });
    Ok(Box::new(flowproof_driver::surface::SurfaceRegistry::new(
        targets,
        factory,
        std::time::Duration::from_secs(15),
    )))
}

/// fail the suite. Returns the first passing report, else the last
/// failure, with the attempt count.
/// One stderr line per finished step, in the shape of the human verdict
/// lines but live. Only `--json` runs ask for it: their stdout is the
/// report and must stay pure, and without this a long replay is silent
/// until it ends.
fn print_step_progress(step: &flowproof_replay::StepResult) {
    eprintln!("{}", step_progress_line(step));
}

/// A step that only passed on a fallback rung says so live, with the same
/// suffix as the human verdict line.
fn step_progress_line(step: &flowproof_replay::StepResult) -> String {
    let mark = match step.status {
        flowproof_replay::StepStatus::Passed => "PASS",
        flowproof_replay::StepStatus::Failed => "FAIL",
        flowproof_replay::StepStatus::Skipped => "SKIP",
        flowproof_replay::StepStatus::Errored => "ERROR",
    };
    let mut line = format!("  [{mark}] {} {}", step.id, step.intent);
    if step.status != flowproof_replay::StepStatus::Skipped {
        line.push_str(&format!(" ({} ms)", step.duration_ms));
    }
    if step.degraded {
        let tier = step.selector_tier.as_deref().unwrap_or("fallback");
        line.push_str(&format!(" (matched via {tier} fallback)"));
    }
    line
}

/// What a replay says while it runs. `Human` announces retries on stdout;
/// `Json` keeps stdout for the report and streams step progress to stderr;
/// `Quiet` is a suite flow under `--json`, whose verdict lines the suite
/// prints itself.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplayOutput {
    Human,
    Json,
    Quiet,
}

#[allow(clippy::too_many_arguments)] // internal plumbing fn; grouping would obscure it
fn replay_with_retries(
    trace_path: &Path,
    header: &flowproof_trace::Header,
    retries: u8,
    output: ReplayOutput,
    secret_scan: &flowproof_replay::SecretScan,
    recording: flowproof_driver::RecordingOptions,
    exports: &std::collections::BTreeMap<String, String>,
    spec: &FlowSpec,
    selection: Option<&flowproof_replay::TraceSelection>,
) -> Result<
    (
        flowproof_replay::RunReport,
        PathBuf,
        u32,
        flowproof_replay::ResolvedExports,
    ),
    String,
> {
    check_replay_login(spec, header)?;
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let mut driver = replay_driver(header, spec)?;
        // Credentials are SPEC-driven, like the secret-leak scan: the
        // password is not a header field, so it cannot come from the trace,
        // and every `run` has the spec in hand. `${VAR}`s resolve here, on
        // this replay, not at record.
        if let Some(login) = &spec.login {
            driver
                .stage_credentials(login.resolved().map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        }
        stage_replay_surface_logins(driver.as_mut(), spec, header)?;
        let (report, run_dir, resolved) = flowproof_replay::run_trace_selected(
            trace_path,
            &mut driver,
            secret_scan,
            recording,
            exports,
            selection,
            |step| {
                if output == ReplayOutput::Json {
                    print_step_progress(step);
                }
            },
        )
        .map_err(|e| e.to_string())?;
        if report.passed || attempt > u32::from(retries) {
            return Ok((report, run_dir, attempt, resolved));
        }
        if output == ReplayOutput::Human {
            println!(
                "  retry {attempt}/{retries}: '{}' failed, re-running",
                report.name
            );
        }
    }
}

/// Export the manifest's `env` to the process (inherited by every flow and
/// hook). Values may carry `${VAR}` references, resolved from the ambient
/// environment — so a suite can re-map or compose existing variables.
///
/// Resolution is LAZY per entry: an unresolvable value is skipped with a
/// warning instead of aborting, so a suite-wide var one flow needs never
/// blocks a flow that doesn't reference it (an `app: api` spec needing
/// only ${DM_API} must run with ${DM_BASE_URL} unset). Flows that DO
/// reference the skipped key still fail at moment-of-use, naming the
/// variable — record and replay both resolve per-use.
fn apply_suite_env(manifest: &flowproof_agent::SuiteManifest) {
    for (key, value) in &manifest.env {
        match flowproof_trace::secret::resolve_refs(value) {
            Ok(resolved) => std::env::set_var(key, resolved),
            Err(e) => eprintln!(
                "warning: suite env `{key}` not set — {e}; \
                 flows that reference ${{{key}}} will fail when they use it"
            ),
        }
    }
}

#[derive(Default)]
struct EnvOverlay {
    previous: Vec<(String, Option<std::ffi::OsString>)>,
}

impl EnvOverlay {
    fn set(&mut self, name: &str, value: &str) {
        if !self.previous.iter().any(|(key, _)| key == name) {
            self.previous
                .push((name.to_string(), std::env::var_os(name)));
        }
        std::env::set_var(name, value);
    }

    /// The names this overlay set, in the order they were first set.
    fn names(&self) -> Vec<String> {
        self.previous.iter().map(|(name, _)| name.clone()).collect()
    }
}

impl Drop for EnvOverlay {
    fn drop(&mut self) {
        for (name, previous) in self.previous.iter().rev() {
            match previous {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}

fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn value_file_scalar(path: &Path, key: &str, value: &serde_yaml::Value) -> Result<String, String> {
    match value {
        serde_yaml::Value::String(s) => Ok(s.clone()),
        serde_yaml::Value::Bool(b) => Ok(b.to_string()),
        serde_yaml::Value::Number(n) => Ok(n.to_string()),
        serde_yaml::Value::Null
        | serde_yaml::Value::Sequence(_)
        | serde_yaml::Value::Mapping(_)
        | serde_yaml::Value::Tagged(_) => Err(format!(
            "values file {} key `{key}` must be a string, number, or bool",
            path.display()
        )),
    }
}

fn apply_values_file(path: &Path, overlay: &mut EnvOverlay) -> Result<(), String> {
    let raw =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let value: serde_yaml::Value =
        serde_yaml::from_str(&raw).map_err(|e| format!("parsing {}: {e}", path.display()))?;
    let Some(mapping) = value.as_mapping() else {
        return Err(format!(
            "values file {} must be a YAML mapping",
            path.display()
        ));
    };
    for (key, value) in mapping {
        let Some(name) = key.as_str() else {
            return Err(format!(
                "values file {} has a non-string key",
                path.display()
            ));
        };
        if !valid_env_name(name) {
            return Err(format!(
                "values file {} key `{name}` is invalid \
                 (must match [A-Za-z_][A-Za-z0-9_]*)",
                path.display()
            ));
        }
        let scalar = value_file_scalar(path, name, value)?;
        overlay.set(name, &scalar);
    }
    Ok(())
}

fn parse_var_arg(raw: &str) -> Result<(&str, &str), String> {
    let Some((name, value)) = raw.split_once('=') else {
        return Err(format!("--var `{raw}` must be KEY=VALUE"));
    };
    if !valid_env_name(name) {
        return Err(format!(
            "--var `{raw}` has invalid key `{name}` \
             (must match [A-Za-z_][A-Za-z0-9_]*)"
        ));
    }
    Ok((name, value))
}

fn apply_values_context(spec_path: &Path, args: &ValuesArgs) -> Result<EnvOverlay, String> {
    let mut overlay = EnvOverlay::default();
    let sibling = default_values_path(spec_path);
    if args.vars_file.is_none() && sibling.exists() {
        apply_values_file(&sibling, &mut overlay)?;
    }
    if let Some(path) = &args.vars_file {
        apply_values_file(path, &mut overlay)?;
    }
    for raw in &args.vars {
        let (name, value) = parse_var_arg(raw)?;
        overlay.set(name, value);
    }
    Ok(overlay)
}

/// Parse a data command's stdout into env pairs. Dotenv-ish and strict:
/// blank lines and `#` comments are skipped; everything else must be
/// `NAME=VALUE` with a `${VAR}`-legal name; the value is taken verbatim
/// (no quote stripping). Anything else is an error naming the line —
/// running flows against half-seeded data is the failure mode to prevent.
fn parse_env_lines(stdout: &str) -> Result<Vec<(String, String)>, String> {
    let mut pairs = Vec::new();
    for (i, line) in stdout.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            return Err(format!("env_from output line {} is not NAME=VALUE", i + 1));
        };
        let name = name.trim();
        if !valid_env_name(name) {
            return Err(format!(
                "env_from output line {} has invalid name '{name}' \
                 (must match [A-Za-z_][A-Za-z0-9_]*)",
                i + 1
            ));
        }
        pairs.push((name.to_string(), value.to_string()));
    }
    Ok(pairs)
}

/// Process-wide consent for running suite-authored shell. A `suite.yaml`'s
/// `env_from`, `before_each` and `after_each` are executed through `sh -c`,
/// so a flow run inside an untrusted directory tree would otherwise run that
/// suite's shell just by being replayed near it (the nearest ancestor
/// `suite.yaml` is discovered automatically). Default deny.
static SUITE_EXEC_ALLOWED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Opt this process in to running suite-authored shell. The CLI calls this
/// for `--allow-exec`; trusted embedders (the Python binding, tests) that own
/// the suite they are running call it too. `FLOWPROOF_ALLOW_EXEC=1` is an
/// equal opt-in for non-interactive callers (CI) that cannot answer a prompt.
pub fn allow_suite_exec() {
    SUITE_EXEC_ALLOWED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether an env-var value opts in: `1` or `true` (any case). Kept pure so
/// the parse is testable on its own. Non-UTF-8 values never opt in.
fn exec_env_opt_in(value: Option<std::ffi::OsString>) -> bool {
    match value.as_deref().and_then(|v| v.to_str()) {
        Some(v) => v == "1" || v.eq_ignore_ascii_case("true"),
        None => false,
    }
}

/// The consent decision, pure so it is testable without global state: either
/// the process opted in, or the environment did.
fn decide_suite_exec(process_opted_in: bool, env_opted_in: bool) -> bool {
    process_opted_in || env_opted_in
}

fn suite_exec_allowed() -> bool {
    decide_suite_exec(
        SUITE_EXEC_ALLOWED.load(std::sync::atomic::Ordering::Relaxed),
        exec_env_opt_in(std::env::var_os("FLOWPROOF_ALLOW_EXEC")),
    )
}

/// The refusal shown when suite-authored shell is blocked. Pure so a test can
/// assert it names the command, its source, and both ways to allow it.
fn suite_exec_refusal(phase: &str, command: &str, source: &str) -> String {
    format!(
        "refusing to run the suite's {phase} command without consent.\n\
         It comes from {source} and would execute this shell:\n    {command}\n\
         flowproof does not run suite-authored shell by default: a flow run \
         inside an untrusted folder would otherwise execute its suite.yaml. \
         If you trust this suite, re-run with --allow-exec (or set \
         FLOWPROOF_ALLOW_EXEC=1)."
    )
}

/// Gate a suite shell surface (`env_from`, `before_each`, `after_each`).
/// `Ok(())` only when the process or environment has consented; otherwise a
/// refusal naming the exact command and the file it came from.
fn guard_suite_exec(phase: &str, command: &str, source: &str) -> Result<(), String> {
    if suite_exec_allowed() {
        Ok(())
    } else {
        Err(suite_exec_refusal(phase, command, source))
    }
}

/// The refusal shown when a spec-authored program is blocked. Pure so a test
/// can assert it names the command and both ways to allow it.
fn spec_exec_refusal(what: &str, command: &str) -> String {
    format!(
        "refusing to run {what} without consent.\n\
         It would execute this program, authored in the flow spec:\n    {command}\n\
         flowproof does not run a spec's agent.command or MCP server command by \
         default: recording a flow from an untrusted source would otherwise run \
         its author's program. If you trust this flow, re-run with --allow-exec \
         (or set FLOWPROOF_ALLOW_EXEC=1)."
    )
}

/// Gate a program authored in the flow spec that `record` spawns as a real
/// process — an `agent.command` or an `mcp.*.command`. A spec is executable
/// code, so recording a flow from an untrusted source would otherwise run its
/// author's program. Same consent as the suite shell (`--allow-exec` /
/// `FLOWPROOF_ALLOW_EXEC`); only `record` reaches this, never replay.
pub(crate) fn guard_spec_exec(what: &str, command: &str) -> Result<(), String> {
    if suite_exec_allowed() {
        Ok(())
    } else {
        Err(spec_exec_refusal(what, command))
    }
}

/// Refuse the arbitrary program a flow's `app: { command, window_title }`
/// (Windows launch driver) would start on record, unless consented — the same
/// gate and `--allow-exec` consent as `agent.command` (audit A2). Covers the
/// top-level `app:` and every surface's `app:`. Record-only; a windows flow's
/// command also launches on replay from the trace header, gated separately
/// (tracked follow-up).
fn guard_launch_exec(spec: &FlowSpec) -> Result<(), String> {
    if let Some((command, _)) = spec.app.launch_parts() {
        guard_spec_exec("the app command", command)?;
    }
    for surface in spec.apps.values() {
        if let Some((command, _)) = surface.app.launch_parts() {
            guard_spec_exec("the app command", command)?;
        }
    }
    Ok(())
}

/// Run the manifest's `env_from` command (if any) and export its stdout as
/// env vars — the bridge from an external data CLI (DataMaker minting test
/// data from SAP) into `${VAR}` references. Runs via `sh -c` from the
/// suite directory, with stdout captured (`.output()` — the one thing
/// `before_each` hooks structurally cannot do). Fails closed on a non-zero
/// exit or malformed output. Runs BEFORE `env:` so declared env can
/// compose/override captured values. Gated by [`guard_suite_exec`].
fn apply_env_from(manifest: &flowproof_agent::SuiteManifest, dir: &Path) -> Result<(), String> {
    let Some(command) = &manifest.env_from else {
        return Ok(());
    };
    guard_suite_exec(
        "env_from",
        command,
        &dir.join("suite.yaml").display().to_string(),
    )?;
    // The data command SEES the suite's `env:`. Minting test data almost
    // always needs the suite's base URL and credentials, and before this
    // the command ran with none of them: a mint script reading $API_BASE
    // got an empty string and failed closed downstream, which cost real
    // diagnosis time in the field.
    //
    // Two orderings are easy to conflate, and only the second changes:
    //   1. which value wins for `${VAR}` at flow time - UNCHANGED, still
    //      process env < env_from output < `env:`;
    //   2. what the env_from CHILD PROCESS sees - now `env:` too.
    // Entries are resolved against the ambient process environment only,
    // and one that does not resolve yet is skipped rather than fatal: it
    // may reference this very command's output, and it gets its turn when
    // `env:` is applied afterwards.
    let mut child = std::process::Command::new("sh");
    child.arg("-c").arg(command).current_dir(dir);
    for (key, value) in &manifest.env {
        if let Ok(resolved) = flowproof_trace::secret::resolve_refs(value) {
            child.env(key, resolved);
        }
    }
    let output = child
        .output()
        .map_err(|e| format!("env_from command failed to start: {e}"))?;
    // The command's stderr is TEED, not swallowed and not merely inherited:
    // echoed so a mint script that explains itself is audible even when it
    // succeeds (half the field diagnosis cost was a script with no voice),
    // AND kept in the error below so a programmatic caller still gets the
    // reason. Inheriting alone would have made the failure message say only
    // "see above", which is useless to `--json`.
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        eprint!("{stderr}");
    }
    if !output.status.success() {
        return Err(format!(
            "env_from command exited with {}: {}",
            output.status.code().unwrap_or(-1),
            stderr.trim()
        ));
    }
    for (name, value) in parse_env_lines(&String::from_utf8_lossy(&output.stdout))? {
        std::env::set_var(name, value);
    }
    Ok(())
}

/// Apply the suite context governing a single spec: discover the nearest
/// `suite.yaml` walking up from the spec (nearest wins), run its
/// `env_from`, export its `env`. `record` and single-spec `run` call this
/// so a flow behaves the same alone as inside its suite — the data a
/// DataMaker CLI mints at suite level reaches `${VAR}` at record time AND
/// replay time. No manifest = no-op. Returns the manifest so callers can
/// apply its non-env defaults (e.g. `browser:`) to the spec.
///
/// Before any of that: seed `${VAR}`s from `flowproof config`'s file,
/// fill-gaps-only, so a bare single-flow run with no suite at all still has
/// something to fall back on (plans/001-credential-config.md, "How it
/// reaches the flow"). This runs unconditionally, ahead of the "no
/// suite.yaml" early return below, precisely because that's the case with
/// nothing else to seed from.
pub fn apply_suite_context(
    spec_path: &Path,
) -> Result<Option<flowproof_agent::SuiteManifest>, String> {
    config::seed_env();
    let Some((manifest, dir)) =
        flowproof_agent::SuiteManifest::discover(spec_path).map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    // Name the manifest so a surprising ancestor suite.yaml is visible.
    eprintln!(
        "using suite context from {}",
        dir.join("suite.yaml").display()
    );
    manifest.check_min_version(env!("CARGO_PKG_VERSION"))?;
    apply_env_from(&manifest, &dir)?;
    apply_suite_env(&manifest);
    Ok(Some(manifest))
}

/// Dereference a flow's `session: <name>` ref against its suite's
/// `identities:`, replacing it with the named identity's inline setup - a
/// load-time copy, so the trace stays self-contained. `manifest.is_some()`
/// is the "has a governing suite" signal: a bare name with no suite is a
/// load-time error naming the missing suite. A no-op for an inline `session:`
/// or a flow with no session.
fn dereference_identity(
    spec: &mut FlowSpec,
    manifest: Option<&flowproof_agent::SuiteManifest>,
) -> Result<(), String> {
    let empty = std::collections::BTreeMap::new();
    let identities = manifest.map(|m| &m.identities).unwrap_or(&empty);
    spec.dereference_session(identities, manifest.is_some())
}

/// Reorder discovered specs to honor the manifest's explicit `order`
/// (paths relative to the suite dir); unlisted specs keep their sorted
/// position, after the listed ones.
fn order_specs(specs: &mut [PathBuf], dir: &Path, order: &[String]) {
    if order.is_empty() {
        return;
    }
    let rank = |path: &PathBuf| -> usize {
        let rel = path.strip_prefix(dir).unwrap_or(path);
        order
            .iter()
            .position(|o| Path::new(o) == rel)
            .unwrap_or(order.len())
    };
    specs.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
}

/// Run a suite hook via `sh -c`, with the current spec path in
/// `FLOWPROOF_SPEC`. A non-zero exit aborts the suite: seed/cleanup that
/// silently failed is exactly the fragility the eval warned about.
fn run_hook(command: &str, spec_path: &Path, phase: &str) -> Result<(), String> {
    guard_suite_exec(
        phase,
        command,
        &format!("the suite.yaml governing {}", spec_path.display()),
    )?;
    // The hook's stdout goes to our stderr: our stdout is `--json`'s
    // report, and one `echo` from a hook in front of it made the output
    // unparseable for every caller (the desktop app, `flowproof mcp`, CI).
    // Still visible, like `env_from`'s stderr.
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .env("FLOWPROOF_SPEC", spec_path)
        .stdout(std::process::Stdio::from(std::io::stderr()))
        .status()
        .map_err(|e| format!("{phase} hook failed to start: {e}"))?;
    if !status.success() {
        return Err(format!(
            "{phase} hook exited with {} for {}",
            status.code().unwrap_or(-1),
            spec_path.display()
        ));
    }
    Ok(())
}

/// What a suite run does with a spec whose trace was never recorded.
/// Adoption reality: a suite's specs land in review before their traces do
/// (37/38 in the first external consumer) — one traceless spec must not
/// hard-fail everyone by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MissingTrace {
    /// Report the flow as junit `skipped` with a reason (default).
    #[default]
    Skip,
    /// Record the missing trace first, then replay (`--record-missing`).
    Record,
    /// Hard error, pre-0.2.2 behavior (`--strict`).
    Error,
}

/// Record a spec in place (suite env already applied by the caller).
/// The core of `cmd_record` without its CLI rendering.
fn record_one(
    spec_path: &Path,
    out: &Path,
    manifest: &flowproof_agent::SuiteManifest,
    author: AuthorArg,
    recording: flowproof_driver::RecordingOptions,
) -> Result<flowproof_agent::RecordSummary, String> {
    let mut spec = FlowSpec::load(spec_path).map_err(|e| e.to_string())?;
    if spec.browser.is_none() {
        spec.browser = manifest.browser.clone();
    }
    // A directory run is a suite context, so a `session: <name>` resolves
    // against the manifest's identities (empty if none declared).
    spec.dereference_session(&manifest.identities, true)?;
    let fallback = author == AuthorArg::Auto
        && spec.has_plain_steps()
        && matches!(
            flowproof_agent::ConfiguredModel::from_env_result(),
            Ok(None)
        );
    let mut driver = record_driver(&spec)?;
    flowproof_agent::record_with_author_and_options(
        &spec,
        &mut driver,
        out,
        author.into(),
        recording,
    )
    .map_err(|e| {
        if fallback {
            format!(
                "no authoring model is configured; plain steps may use deterministic grammar fallback: {e}"
            )
        } else {
            e.to_string()
        }
    })
}

/// Run every recorded flow under `dir` as one suite: per-flow bundles as
/// usual, plus a merged `junit.xml` for CI, and a non-zero exit if ANY flow
/// fails. A failing flow does not stop the suite.
/// Record one flow as ERRORED and keep the suite going. A driver fault, an
/// unreadable trace or a failing seed hook is one flow's problem: before
/// this existed, the first such fault aborted the whole run and no merged
/// junit was written at all, so CI saw nothing (field report, round 3).
fn errored_flow(
    spec_path: &Path,
    name: &str,
    message: String,
    json: bool,
    flows: &mut Vec<serde_json::Value>,
    reports: &mut Vec<flowproof_replay::RunReport>,
) {
    let report = flowproof_replay::RunReport::errored(name, &message);
    if !json {
        println!("[ERROR] {name} ({message})");
    }
    flows.push(serde_json::json!({
        "spec": spec_path,
        "report": report,
        "report_path": null,
    }));
    reports.push(report);
}

/// Replay one agent flow inside a suite run, with the suite's hooks.
///
/// `Err` is a HARNESS fault (a failing seed or cleanup hook); the agent's own
/// verdict comes back as the inner `Result`, so a failing flow is a failing
/// flow rather than a broken suite. Cleanup runs whichever way replay went,
/// matching the ordering the step-replay path uses below.
fn run_agent_flow_in_suite(
    spec_path: &Path,
    spec: &FlowSpec,
    trace_path: &Path,
    manifest: &flowproof_agent::SuiteManifest,
    json: bool,
) -> Result<Result<(), String>, String> {
    if let Some(cmd) = &manifest.before_each {
        run_hook(cmd, spec_path, "before_each")?;
    }
    // The containment tier prints on every agent run, pass or fail - the
    // single-spec path does the same, and a suite must not hide it.
    let predicted = agent_flow::containment(spec);
    if !json {
        println!("{}", predicted.report_line());
    }
    let (tier, outcome) = agent_flow::replay(spec, trace_path);
    if !json && tier != predicted {
        println!("{}", tier.report_line());
    }
    if let Some(cmd) = &manifest.after_each {
        run_hook(cmd, spec_path, "after_each")?;
    }
    Ok(outcome)
}

pub fn run_suite(dir: &Path, json: bool, retries: u8, missing: MissingTrace) -> Result<u8, String> {
    run_suite_with_author(
        dir,
        RunOptions {
            trace: None,
            json,
            retries,
            from: None,
            until: None,
            missing,
            author: AuthorArg::Auto,
            values: ValuesArgs::default(),
            recording: flowproof_driver::RecordingOptions::default(),
            recovery: suite_checkpoint::RecoveryArgs::default(),
        },
    )
}

fn run_suite_with_author(dir: &Path, options: RunOptions) -> Result<u8, String> {
    let RunOptions {
        trace,
        json,
        retries,
        missing,
        author,
        values,
        recording,
        recovery,
        ..
    } = options;
    // Same fill-gaps-only seed `apply_suite_context` does for a single flow
    // (plans/001-credential-config.md, "How it reaches the flow") — this is
    // the other entry point that reaches a driver, and it built its own
    // manifest handling below without ever going through that chokepoint, so
    // the config file was invisible to every suite-mode `run`.
    config::seed_env();
    let mut specs = Vec::new();
    discover_specs(dir, &mut specs)?;
    if specs.is_empty() {
        return Err(format!("no *.flow.yaml specs under {}", dir.display()));
    }

    // An optional suite.yaml declares shared env and per-flow seed/cleanup
    // hooks — the sequencing a hand-written harness otherwise provides.
    let manifest = flowproof_agent::SuiteManifest::load_from_dir(dir)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    manifest.check_min_version(env!("CARGO_PKG_VERSION"))?;
    order_specs(&mut specs, dir, &manifest.order);
    suite::select_specs(&mut specs, dir, &manifest)?;
    suite_checkpoint::validate_mode(&recovery, &manifest, retries, missing, trace.as_deref())?;
    apply_env_from(&manifest, dir)?;
    apply_suite_env(&manifest);

    // Control-id uniqueness is a suite-level property, enforced at load: two
    // flows sharing a control id would corrupt the audit coverage map. Only
    // parseable specs are considered here; a spec that will not parse is
    // reported as one broken flow in the loop below.
    let loaded: Vec<(String, FlowSpec)> = specs
        .iter()
        .filter_map(|p| FlowSpec::load(p).ok().map(|s| (p.display().to_string(), s)))
        .collect();
    flowproof_agent::check_control_ids(loaded.iter().map(|(p, s)| (p.as_str(), s)))?;

    let mut reports: Vec<flowproof_replay::RunReport> = Vec::new();
    let mut flows = Vec::new();
    let mut checkpoint =
        suite_checkpoint::Checkpoint::open(dir, &specs, &manifest, &values, &recovery)?;
    let mut blocked = 0usize;
    let mut paused = false;
    for spec_path in &specs {
        if let Some(checkpoint) = checkpoint.as_ref() {
            if let Some(report) = checkpoint.completed(spec_path) {
                if !json {
                    println!(
                        "[RESUMED] {} (previously confirmed; not executed)",
                        report.name
                    );
                }
                flows.push(serde_json::json!({"spec": spec_path, "report": report, "report_path": null, "resumed": true}));
                reports.push(report.clone());
                checkpoint.restore_exports(spec_path);
                continue;
            }
        }
        if paused {
            blocked += 1;
            let report = flowproof_replay::RunReport::skipped(
                &spec_path.display().to_string(),
                "paused at the requested checkpoint boundary",
            );
            flows.push(
                serde_json::json!({"spec": spec_path, "report": report, "report_path": null}),
            );
            reports.push(report);
            continue;
        }
        if let Some(reason) = suite::blocked_reason(spec_path, dir, &manifest, &specs, &reports) {
            blocked += 1;
            let report =
                flowproof_replay::RunReport::skipped(&spec_path.display().to_string(), &reason);
            if !json {
                println!("[SKIP] {} ({reason})", report.name);
            }
            flows.push(
                serde_json::json!({"spec": spec_path, "report": report, "report_path": null}),
            );
            reports.push(report);
            continue;
        }
        let mut authoring = None;
        // The env-flag gate wins over everything (including --strict's
        // missing-trace error): a deliberately gated flow with no trace
        // is a skip, not a failure. Loading here also surfaces spec parse
        // errors for every suite member.
        let gated_spec = match FlowSpec::load(spec_path).map_err(|e| e.to_string()) {
            Ok(spec) => spec,
            // A spec that will not parse is one broken flow, not a broken
            // suite: record it and keep going.
            Err(e) => {
                errored_flow(
                    spec_path,
                    &spec_path.display().to_string(),
                    e,
                    json,
                    &mut flows,
                    &mut reports,
                );
                continue;
            }
        };
        let values_overlay = match apply_values_context(spec_path, &values) {
            Ok(overlay) => overlay,
            Err(e) => {
                errored_flow(
                    spec_path,
                    &gated_spec.name,
                    e,
                    json,
                    &mut flows,
                    &mut reports,
                );
                continue;
            }
        };
        if let Some(reason) = gated_spec.skip_reason() {
            let report = flowproof_replay::RunReport::skipped(&gated_spec.name, &reason);
            if !json {
                println!("[SKIP] {} ({reason})", report.name);
            }
            flows.push(serde_json::json!({
                "spec": spec_path,
                "report": report,
                "report_path": null,
            }));
            reports.push(report);
            continue;
        }
        let trace_path = default_trace_path(spec_path);
        if !trace_path.exists() {
            match missing {
                MissingTrace::Error => {
                    errored_flow(
                        spec_path,
                        &gated_spec.name,
                        format!(
                            "trace {} not found — run `flowproof record {}` first",
                            trace_path.display(),
                            spec_path.display()
                        ),
                        json,
                        &mut flows,
                        &mut reports,
                    );
                    continue;
                }
                MissingTrace::Record => {
                    if !json {
                        println!("[RECORD] {} (no trace yet)", spec_path.display());
                    }
                    match record_one(spec_path, &trace_path, &manifest, author, recording) {
                        Ok(summary) => {
                            if !json {
                                for decision in &summary.routing {
                                    println!(
                                        "  [AUTHOR {}] {}: {}",
                                        decision.route, decision.step, decision.intent
                                    );
                                    if let Some(warning) = &decision.warning {
                                        eprintln!("WARNING: step {}: {warning}", decision.step);
                                    }
                                }
                            }
                            authoring = Some(summary);
                        }
                        Err(e) => {
                            errored_flow(
                                spec_path,
                                &gated_spec.name,
                                e,
                                json,
                                &mut flows,
                                &mut reports,
                            );
                            continue;
                        }
                    }
                    // Fall through to the normal replay below.
                }
                MissingTrace::Skip => {
                    // The flow never ran: no hooks, no run bundle — just a
                    // visible skipped entry so coverage doesn't silently
                    // shrink.
                    let reason = format!(
                        "no trace recorded — flowproof record {}",
                        spec_path.display()
                    );
                    let report = flowproof_replay::RunReport::skipped(&gated_spec.name, &reason);
                    if !json {
                        println!("[SKIP] {} ({reason})", report.name);
                    }
                    flows.push(serde_json::json!({
                        "spec": spec_path,
                        "report": report,
                        "report_path": null,
                        "authoring": authoring,
                    }));
                    reports.push(report);
                    continue;
                }
            }
        }
        if let Some(checkpoint) = checkpoint.as_mut() {
            checkpoint.begin(spec_path)?;
        }
        // Agent flows replay their CASSETTE, not the step trace, exactly as
        // the single-spec path at `run_one` does.
        //
        // Without this branch the suite fell through to `load_trace` below,
        // which parses a UI trace one JSON object per line. An agent cassette
        // is a single `{app, mocks, cassette}` document, so every agent flow
        // in a directory run errored with "invalid trace line" - traces that
        // `flowproof record` had just written, and that `flowproof run <spec>`
        // replayed fine one at a time. Directory mode is what a suite and CI
        // invoke, so agent flows were effectively unrunnable there.
        if gated_spec.app.id() == "agent" {
            let started = Instant::now();
            match run_agent_flow_in_suite(spec_path, &gated_spec, &trace_path, &manifest, json) {
                Ok(outcome) => {
                    let report = flowproof_replay::RunReport::agent(
                        &gated_spec.name,
                        outcome.as_ref().err().map(String::as_str),
                        started.elapsed().as_millis() as u64,
                    );
                    if !json {
                        match &outcome {
                            Ok(()) => {
                                println!("[PASS] {} ({} ms)", report.name, report.duration_ms)
                            }
                            Err(why) => println!("[FAIL] {} — {why}", report.name),
                        }
                    }
                    // Agent flows produce no run bundle, so there is no
                    // per-flow result path - the suite record below still
                    // carries the verdict.
                    flows.push(serde_json::json!({
                        "spec": spec_path,
                        "report": report,
                        "report_path": null,
                    }));
                    reports.push(report);
                }
                // A hook fault is a harness fault, not a verdict about the
                // agent: same treatment every other flow's hook failure gets.
                Err(e) => {
                    errored_flow(
                        spec_path,
                        &gated_spec.name,
                        e,
                        json,
                        &mut flows,
                        &mut reports,
                    );
                }
            }
            continue;
        }
        // Seed before the flow; a failing hook fails the flow, not the run.
        if let Some(cmd) = &manifest.before_each {
            if let Err(e) = run_hook(cmd, spec_path, "before_each") {
                errored_flow(
                    spec_path,
                    &gated_spec.name,
                    e,
                    json,
                    &mut flows,
                    &mut reports,
                );
                continue;
            }
        }
        // The secret-leak scan is spec-driven (the trace stores no secret-leak
        // steps): replay re-observes the corpus and scans the same names.
        let secret_scan = flowproof_replay::SecretScan {
            assertions: gated_spec.secret_leak_assertions(),
        };
        let replayed = flowproof_replay::load_trace(&trace_path)
            .map_err(|e| e.to_string())
            // A fresh driver per flow: full isolation, like Playwright
            // contexts. A driver fault here ends THIS flow only.
            .and_then(|(header, _)| {
                replay_with_retries(
                    &trace_path,
                    &header,
                    retries,
                    if json {
                        ReplayOutput::Quiet
                    } else {
                        ReplayOutput::Human
                    },
                    &secret_scan,
                    recording,
                    &gated_spec.exports,
                    &gated_spec,
                    None,
                )
            });
        // Cleanup always runs, pass, fail or error.
        let cleanup = match &manifest.after_each {
            Some(cmd) => run_hook(cmd, spec_path, "after_each"),
            None => Ok(()),
        };
        // Replay first, cleanup second, and only then decide the outcome:
        // whichever failed, the cleanup has already run.
        let (report, run_dir, attempts, exported) =
            match replayed.and_then(|tuple| cleanup.map(|()| tuple)) {
                Ok(tuple) => tuple,
                Err(e) => {
                    errored_flow(
                        spec_path,
                        &gated_spec.name,
                        e,
                        json,
                        &mut flows,
                        &mut reports,
                    );
                    continue;
                }
            };
        let result_path = match report.write_into(&run_dir).map_err(|e| e.to_string()) {
            Ok(path) => path,
            Err(e) => {
                errored_flow(
                    spec_path,
                    &gated_spec.name,
                    e,
                    json,
                    &mut flows,
                    &mut reports,
                );
                continue;
            }
        };
        // A passing flow's exports become environment variables for the
        // flows that follow — how a value minted on one surface (an order
        // number off SAP's status bar) reaches a spec driving another (the
        // portal that must show it). Process-local, gone when the run ends.
        // The visible line names WHAT was exported, never what it held: a
        // captured value stays out of CI logs the same way it stays out of
        // the trace.
        if report.passed {
            if let Some(checkpoint) = checkpoint.as_mut() {
                checkpoint.complete(spec_path, &report, &exported)?;
                paused = recovery
                    .stop_after
                    .as_ref()
                    .is_some_and(|path| dir.join(path) == *spec_path);
            }
        }
        let export_names: Vec<&str> = exported.iter().map(|(n, _)| n.as_str()).collect();
        drop(values_overlay);
        if report.passed {
            for (name, value) in &exported {
                std::env::set_var(name, value);
            }
        }
        if !json {
            println!(
                "[{}] {} ({} ms){}{}",
                if report.passed { "PASS" } else { "FAIL" },
                report.name,
                report.duration_ms,
                if report.degraded { " DEGRADED" } else { "" },
                if attempts > 1 {
                    format!(" (after {attempts} attempts)")
                } else {
                    String::new()
                },
            );
            if report.passed && !export_names.is_empty() {
                println!("  [EXPORT] {}", export_names.join(", "));
            }
            if !report.passed {
                for step in report.steps.iter().filter(|s| s.detail.is_some()) {
                    println!(
                        "    [FAIL] {} {} — {}",
                        step.id,
                        step.intent,
                        step.detail.as_deref().unwrap_or("")
                    );
                }
            }
        }
        flows.push(serde_json::json!({
            "spec": spec_path,
            "report": report,
            "report_path": result_path,
            "authoring": authoring,
            // Names only, by the same rule as the [EXPORT] line.
            "exports": export_names,
        }));
        reports.push(report);
    }

    let junit_path = dir.join(".flowproof").join("suite-junit.xml");
    std::fs::create_dir_all(junit_path.parent().expect("suite dir has a parent"))
        .map_err(|e| e.to_string())?;
    std::fs::write(
        &junit_path,
        flowproof_replay::RunReport::suite_junit_xml(reports.iter()),
    )
    .map_err(|e| e.to_string())?;

    // The structured run record: every flow, folded with its control verdict,
    // read from the reports just produced (no re-replay). `flows` and `reports`
    // are pushed in lockstep, so they align 1:1; each flow's spec is looked up
    // for its `control:` block (a spec that would not parse has no control).
    let spec_by_path: std::collections::HashMap<&str, &FlowSpec> =
        loaded.iter().map(|(p, s)| (p.as_str(), s)).collect();
    let flow_records: Vec<flowproof_replay::FlowRecord> = flows
        .iter()
        .zip(&reports)
        // Resumed stages are historical evidence. Re-dating their passing
        // control verdicts would manufacture a fresh successful audit read.
        .filter(|(entry, _)| entry.get("resumed") != Some(&serde_json::Value::Bool(true)))
        .map(|(entry, report)| {
            let spec_path = entry
                .get("spec")
                .and_then(|v| v.as_str())
                .map(PathBuf::from)
                .unwrap_or_default();
            let spec = spec_by_path
                .get(spec_path.to_string_lossy().as_ref())
                .copied();
            flow_record_from_report(&spec_path, dir, spec, report)
        })
        .collect();
    if !flow_records.is_empty() {
        write_run_record(dir, flow_records);
    }

    let skipped = reports.iter().filter(|r| r.trace_id == "skipped").count();
    let errored = reports.iter().filter(|r| r.trace_id == "errored").count();
    let passed = reports.iter().filter(|r| r.passed).count() - skipped;
    let ran = reports.len() - skipped;
    let all_passed = blocked == 0 && reports.iter().all(|r| r.passed);
    if json {
        let payload = serde_json::json!({
            "flows": flows,
            "passed": all_passed,
            "skipped": skipped,
            "blocked": blocked,
            "errored": errored,
            "junit_path": junit_path,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "{}: {passed}/{ran} flows passed{}{} -> {}",
            if all_passed { "PASS" } else { "FAIL" },
            if skipped > 0 {
                format!(", {skipped} skipped")
            } else {
                String::new()
            },
            if errored > 0 {
                format!(", {errored} errored")
            } else {
                String::new()
            },
            junit_path.display()
        );
        if reports.iter().any(|r| r.degraded) {
            println!("DEGRADED: fallback selectors were needed in some flows — heal them");
        }
    }
    Ok(if errored > 0 {
        EXIT_ERROR
    } else if all_passed {
        EXIT_PASS
    } else {
        EXIT_FAIL
    })
}

/// How many run records to keep under a suite's `.flowproof/runs/`. Older
/// records are pruned after each new one, so the history stays bounded while
/// leaving a `--since` window to diff against.
const RUN_RECORD_RETENTION: usize = 10;

/// Mint a run-id and its RFC3339 start stamp. The run-id leads with a
/// filesystem-safe RFC3339 timestamp (colons rewritten to dashes) so a plain
/// string sort is chronological, and ends with a short suffix that
/// disambiguates same-second runs. The real clock is fine here: the record is
/// an OUTPUT artifact, not a trace input, so it never touches replay
/// determinism.
fn mint_run_id() -> (String, String) {
    let now = chrono::Utc::now();
    let started_at = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let stamp = now.format("%Y-%m-%dT%H-%M-%SZ");
    // A cheap, dependency-free suffix: the pid mixed with the sub-second
    // nanos. It only needs to break ties between runs in the same second.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let suffix = (std::process::id() ^ nanos) & 0xffff;
    (format!("{stamp}-{suffix:04x}"), started_at)
}

/// A path relative to the suite directory, for the record's stable, portable
/// references (the flow path, the evidence trace pointer).
fn rel(dir: &Path, path: &Path) -> String {
    path.strip_prefix(dir).unwrap_or(path).display().to_string()
}

/// The suite directory containing a single spec, for a single-spec run's
/// record. `.` when the spec has no parent component.
fn spec_dir(spec_path: &Path) -> PathBuf {
    spec_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Build a flow's `control:` row for the run record from a control verdict
/// already read (from the flow's replay report or an agent flow's outcome).
/// Returns `None` for a flow with no `control:` block. Everything else - the
/// lanes, the secret names, the corpus/exclusion descriptors, the evidence
/// pointers - comes from the spec, never a resolved value.
fn build_control_record(
    spec_path: &Path,
    dir: &Path,
    spec: &FlowSpec,
    verdict: flowproof_replay::ControlVerdict,
    reason: Option<String>,
    // The tier the run ACHIEVED, where a run decided one. `None` for a flow
    // that never ran an agent - a step-engine flow has no agent run to ask.
    achieved: Option<&flowproof_adapters::Containment>,
) -> Option<flowproof_replay::ControlRecord> {
    let control = spec.control.as_ref()?;
    let secrets_checked = spec.secret_leak_selectors();
    // The corpus + exclusions describe ONLY a flow that actually ran a
    // secret-leak scan, exactly as the live audit renderer always has.
    let (corpus, excluded) = if secrets_checked.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        secret_scan_corpus_report(spec.app.id())
    };
    let mut lanes = Vec::new();
    if agent_flow::engages_egress(spec) {
        lanes.push("egress".to_string());
    }
    if spec
        .steps
        .iter()
        .any(|s| matches!(s, flowproof_agent::SpecStep::AssertNoSideEffect { .. }))
    {
        lanes.push("side_effects".to_string());
    }
    if !secrets_checked.is_empty() {
        lanes.push("secret_leak".to_string());
    }
    let trace_path = default_trace_path(spec_path);
    // The containment tier THIS host actually ran under. A flow that engages
    // no egress claims no tier, so the field stays absent rather than
    // recording a "not contained" that was never in question.
    //
    // The RUN's answer where it decided one, and only the probe's prediction
    // where it did not. This field is read twice: once as the record's own
    // containment line, and once below to decide whether the blocked lane is
    // evidence at all. So a predicted "not contained" over a run that WAS
    // contained does not merely mislabel the record - it discards the
    // destinations that run actually refused.
    let containment = agent_flow::engages_egress(spec)
        .then(|| {
            achieved
                .cloned()
                .unwrap_or_else(|| agent_flow::containment(spec))
        })
        .filter(|_| spec.app.id() == "agent");
    // The egress blocked lane is an agent-flow concept; it is a value-free
    // audit descriptor, safe to read off any agent trace.
    //
    // It is read from the RECORDED trace, so it is only evidence about THIS
    // run when this run was itself contained. A Linux recording replayed on
    // a host without containment would otherwise present destinations some
    // other machine blocked, on some other day, as proof for an uncontained
    // run - the record's most misleading possible sentence.
    let blocked = match (spec.app.id(), &containment) {
        ("agent", Some(tier)) if tier.is_enforced() => agent_flow::egress_blocked(&trace_path),
        _ => Vec::new(),
    };
    Some(flowproof_replay::ControlRecord {
        id: control.id.clone(),
        title: control.title.clone(),
        verdict,
        reason,
        lanes,
        containment: containment.as_ref().map(agent_flow::containment_tag),
        evidence: flowproof_replay::Evidence {
            trace: rel(dir, &trace_path),
            blocked,
        },
        secrets_checked,
        corpus,
        excluded,
    })
}

/// Fold one flow's replay report into its record row, reading the control
/// verdict from the report (never re-replaying). `spec` is `None` for a flow
/// whose spec would not parse.
fn flow_record_from_report(
    spec_path: &Path,
    dir: &Path,
    spec: Option<&FlowSpec>,
    report: &flowproof_replay::RunReport,
) -> flowproof_replay::FlowRecord {
    let control = match spec {
        Some(spec) if spec.control.is_some() => {
            let (verdict, reason) = flowproof_replay::ControlVerdict::from_run_report(report);
            build_control_record(spec_path, dir, spec, verdict, reason, None)
        }
        _ => None,
    };
    flowproof_replay::FlowRecord {
        flow: rel(dir, spec_path),
        status: flowproof_replay::FlowStatus::from_run_report(report),
        degraded: report.degraded,
        control,
    }
}

/// Write a run record under `dir/.flowproof/runs/<run-id>/report.json`, then
/// prune the history to the most recent [`RUN_RECORD_RETENTION`]. Best-effort:
/// the record is an output, so a write failure warns but never changes the
/// run's exit code. Pruning is logged, never silent.
fn write_run_record(dir: &Path, flows: Vec<flowproof_replay::FlowRecord>) {
    let (run_id, started_at) = mint_run_id();
    let record = flowproof_replay::RunRecord {
        run_id,
        started_at,
        flowproof_version: env!("CARGO_PKG_VERSION").to_string(),
        env: flowproof_replay::RunEnv::current(),
        flows,
    };
    match record.write(dir, RUN_RECORD_RETENTION) {
        Ok((path, pruned)) => {
            eprintln!("wrote run record -> {}", path.display());
            if !pruned.is_empty() {
                eprintln!(
                    "pruned {} old run record(s), keeping the most recent \
                     {RUN_RECORD_RETENTION}: {}",
                    pruned.len(),
                    pruned.join(", ")
                );
            }
        }
        Err(e) => eprintln!(
            "warning: could not write run record under {}: {e}",
            dir.display()
        ),
    }
}

struct RunOptions {
    trace: Option<PathBuf>,
    json: bool,
    retries: u8,
    /// `--from`/`--until`: replay part of one flow.
    from: Option<u32>,
    until: Option<u32>,
    missing: MissingTrace,
    author: AuthorArg,
    values: ValuesArgs,
    recording: flowproof_driver::RecordingOptions,
    recovery: suite_checkpoint::RecoveryArgs,
}

fn cmd_run(spec_path: &Path, options: RunOptions) -> Result<u8, String> {
    if spec_path.is_dir() {
        return run_suite_with_author(spec_path, options);
    }
    let RunOptions {
        trace,
        json,
        retries,
        from,
        until,
        values,
        recording,
        recovery,
        ..
    } = options;
    let partial = from.is_some() || until.is_some();
    if recovery.checkpoint.is_some() || recovery.resume || recovery.stop_after.is_some() {
        return Err("checkpoint options require a suite directory".into());
    }
    // A single flow gets its suite's env/data too — replay resolves ${VAR}
    // at moment-of-use, so the same values must be present as at record.
    // And its HOOKS: running one spec to debug it has to put the app in
    // the same state the suite would, or the spec fails for a reason that
    // has nothing to do with the spec. A field run found this the
    // expensive way - the second consecutive single-spec run failed on
    // state the first had left behind, while the suite passed.
    let manifest = apply_suite_context(spec_path)?;
    let _values = apply_values_context(spec_path, &values)?;
    // Load the spec for its gate (this also surfaces spec parse errors on
    // single runs, deliberately — a typo'd spec should not replay).
    let mut spec = FlowSpec::load(spec_path).map_err(|e| e.to_string())?;
    // Surface a bad `session: <name>` the same way record would: a bare name
    // with no governing suite is a load-time error naming the missing suite.
    dereference_identity(&mut spec, manifest.as_ref())?;
    if let Some(reason) = spec.skip_reason() {
        let report = flowproof_replay::RunReport::skipped(&spec.name, &reason);
        // A skip is still a run: record it, so audit sees the flow's control
        // as a capability-error (it never ran) rather than nothing at all.
        let dir = spec_dir(spec_path);
        let flow = flow_record_from_report(spec_path, &dir, Some(&spec), &report);
        write_run_record(&dir, vec![flow]);
        if json {
            let payload = serde_json::json!({
                "report": report,
                "report_path": null,
                "skipped": reason,
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
            );
        } else {
            println!("[SKIP] {} ({reason})", report.name);
        }
        return Ok(EXIT_PASS);
    }
    let trace_path = trace.unwrap_or_else(|| default_trace_path(spec_path));
    if partial && spec.app.id() == "agent" {
        return Err("an agent flow replays its cassette whole; --from/--until do not apply".into());
    }
    if partial
        && std::fs::read_to_string(spec_path)
            .is_ok_and(|yaml| flowproof_agent::spec::uses_foreach(&yaml))
    {
        return Err("a flow that uses `foreach:` cannot be run in part yet; run it whole".into());
    }

    // Agent flows replay their cassette through the model-boundary proxy,
    // not the step-replay engine. Suite hooks still apply - the same
    // before/after contract every single-spec run gets.
    if spec.app.id() == "agent" {
        if !trace_path.exists() {
            return Err(format!(
                "trace {} not found — run `flowproof record {}` first",
                trace_path.display(),
                spec_path.display()
            ));
        }
        if let Some(cmd) = manifest.as_ref().and_then(|m| m.before_each.as_ref()) {
            run_hook(cmd, spec_path, "before_each")?;
        }
        // The containment tier prints on EVERY agent run, pass or fail.
        let predicted = agent_flow::containment(&spec);
        if !json {
            println!("{}", predicted.report_line());
        }
        let (tier, outcome) = agent_flow::replay(&spec, &trace_path);
        if !json && tier != predicted {
            println!("{}", tier.report_line());
        }
        if let Some(cmd) = manifest.as_ref().and_then(|m| m.after_each.as_ref()) {
            run_hook(cmd, spec_path, "after_each")?;
        }
        // Fold this agent flow into a run record before reporting. Agent flows
        // never reach the step engine, so the verdict is read from the replay
        // OUTCOME rather than a step report.
        let dir = spec_dir(spec_path);
        let (verdict, reason) = flowproof_replay::ControlVerdict::from_outcome(&outcome);
        let control = if spec.control.is_some() {
            build_control_record(spec_path, &dir, &spec, verdict, reason, Some(&tier))
        } else {
            None
        };
        let flow = flowproof_replay::FlowRecord {
            flow: rel(&dir, spec_path),
            status: if outcome.is_ok() {
                flowproof_replay::FlowStatus::Pass
            } else {
                flowproof_replay::FlowStatus::Fail
            },
            degraded: false,
            control,
        };
        write_run_record(&dir, vec![flow]);
        return match outcome {
            Ok(()) => {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "passed": true,
                            "app": "agent",
                            "containment": tier.report_line(),
                            "contained": tier.is_enforced(),
                        })
                    );
                } else {
                    println!("PASS: {}", spec.name);
                }
                Ok(EXIT_PASS)
            }
            Err(why) => {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "passed": false,
                            "app": "agent",
                            "error": why,
                            "containment": tier.report_line(),
                            "contained": tier.is_enforced(),
                        })
                    );
                } else {
                    println!("FAIL: {} — {why}", spec.name);
                }
                Ok(EXIT_FAIL)
            }
        };
    }

    if !trace_path.exists() {
        return Err(format!(
            "trace {} not found — run `flowproof record {}` first",
            trace_path.display(),
            spec_path.display()
        ));
    }
    // Peek the header to pick the right driver for the recorded app.
    let (header, trace_steps) =
        flowproof_replay::load_trace(&trace_path).map_err(|e| e.to_string())?;
    // A kept browser is a web flow's: other apps already stay open after a
    // run, and a multi-surface flow's browser is one of several.
    if kept_browser_requested() {
        if !header.apps.is_empty() {
            return Err(
                "--leave-open/--attach keep a single web flow's browser, not a multi-surface \
                 flow's"
                    .into(),
            );
        }
        if header.app.name != "web" && !json {
            eprintln!(
                "note: --leave-open/--attach only change web flows; {} is left as it is \
                 after every run",
                header.app.name
            );
        }
    }
    // A partial run is refused BEFORE anything touches the app: a range the
    // flow does not have, or a selected step that reads a capture only an
    // unselected one makes.
    let selection = if partial {
        let (range, steps) = flowproof_agent::selection::select(&spec, &trace_steps, from, until)?;
        Some(flowproof_replay::TraceSelection {
            range: flowproof_replay::Selection {
                from: range.from,
                until: range.until,
            },
            steps,
        })
    } else {
        None
    };
    // Seed before the flow, exactly as `run_suite` does.
    if let Some(cmd) = manifest.as_ref().and_then(|m| m.before_each.as_ref()) {
        run_hook(cmd, spec_path, "before_each")?;
    }
    // The secret-leak scan is driven by the SPEC (the trace stores no
    // secret-leak steps; the feature is additive): replay re-observes the
    // corpus and scans the same names as record.
    let secret_scan = flowproof_replay::SecretScan {
        assertions: spec.secret_leak_assertions(),
    };
    // Exports resolve here too — a single run has no downstream flow to
    // hand them to, but the VERDICT must not depend on suite vs single
    // invocation: an export that cannot resolve fails the flow either way.
    let replayed = replay_with_retries(
        &trace_path,
        &header,
        retries,
        if json {
            ReplayOutput::Json
        } else {
            ReplayOutput::Human
        },
        &secret_scan,
        recording,
        &spec.exports,
        &spec,
        selection.as_ref(),
    );
    // Cleanup always runs, pass, fail or error - the suite's rule, and the
    // reason it exists is that a flow which errors is exactly when a left
    // -behind fixture hurts most.
    let cleanup = match manifest.as_ref().and_then(|m| m.after_each.as_ref()) {
        Some(cmd) => run_hook(cmd, spec_path, "after_each"),
        None => Ok(()),
    };
    let (report, run_dir, _attempts, _exported) = replayed?;
    cleanup?;

    let result_path = report.write_into(&run_dir).map_err(|e| e.to_string())?;

    // Fold this single flow into a run record beside the spec, so `flowproof
    // audit <dir>` can read its control verdict without re-replaying. Not a
    // partial run: part of a flow passing is no verdict on its control.
    if report.selection.is_none() {
        let dir = spec_dir(spec_path);
        let flow = flow_record_from_report(spec_path, &dir, Some(&spec), &report);
        write_run_record(&dir, vec![flow]);
    }

    if json {
        // The human-readable lines below are a rendering of this same
        // structure — the JSON is the primary output.
        let payload = serde_json::json!({
            "report": report,
            "report_path": result_path,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
        );
    } else {
        for step in &report.steps {
            let (mark, mut suffix) = match step.status {
                StepStatus::Passed => ("PASS", String::new()),
                StepStatus::Failed => (
                    "FAIL",
                    step.detail
                        .as_deref()
                        .map(step_detail_suffix)
                        .unwrap_or_default(),
                ),
                // A step skipped by a `when:` or a settled `repeat:` says so;
                // the ones skipped behind a failure already have their reason
                // on the line above them.
                StepStatus::Skipped => (
                    "SKIP",
                    step.detail
                        .as_deref()
                        .filter(|why| why.starts_with('`'))
                        .map(step_detail_suffix)
                        .unwrap_or_default(),
                ),
                StepStatus::Errored => (
                    "ERROR",
                    step.detail
                        .as_deref()
                        .map(step_detail_suffix)
                        .unwrap_or_default(),
                ),
            };
            if step.degraded {
                let tier = step.selector_tier.as_deref().unwrap_or("fallback");
                suffix.push_str(&format!(" (matched via {tier} fallback)"));
            }
            println!("  [{mark}] {} {}{suffix}", step.id, step.intent);
        }
        // Point a HUMAN at the human artifact. `result.json` is the machine
        // surface and stays the `--json` payload's `report_path`; the person
        // reading a terminal wants the rendering with the step table, the
        // frames and the recording — and will not find it by guessing, since
        // the bundle sits under a dot-directory Finder hides by default.
        println!(
            "{}: {} ({} ms) -> {}",
            if report.passed { "PASS" } else { "FAIL" },
            report.name,
            report.duration_ms,
            run_dir.join("report.html").display()
        );
        if let Some(range) = &report.selection {
            println!(
                "PARTIAL: {} only — the rest of the flow was not run",
                range.describe()
            );
        }
        if report.degraded {
            println!(
                "DEGRADED: fallback selectors were needed — the app drifted; \
                 run `flowproof heal {}`",
                spec_path.display()
            );
        }
    }
    Ok(if report.passed { EXIT_PASS } else { EXIT_FAIL })
}

fn step_detail_suffix(detail: &str) -> String {
    let mut suffix = format!(" — {detail}");
    if let Some(command) = config_command_for_missing_secret(detail) {
        suffix.push_str(&format!("\n         Run `{command}` to set it."));
    }
    suffix
}

fn config_command_for_missing_secret(detail: &str) -> Option<&'static str> {
    let var = detail
        .strip_prefix("secret ${")?
        .strip_suffix("} is not set in the environment")?;
    if var.starts_with("SAP_") {
        Some("flowproof config sap")
    } else if var.starts_with("FIORI_") {
        Some("flowproof config fiori")
    } else {
        None
    }
}

/// One control's row in the audit report. A rendering of the persisted run
/// record's control row, so the output shape is stable across the record and
/// the CLI.
#[derive(Debug, serde::Serialize)]
struct AuditControl {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    flow: String,
    verdict: flowproof_replay::ControlVerdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    /// Which control lanes the flow asserted (`egress`, `secret_leak`,
    /// `side_effects`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    lanes: Vec<String>,
    /// The containment tier the run actually ran under. An `egress` lane
    /// says what was ASSERTED; this says what was ENFORCED, and without it
    /// the two are indistinguishable in the artifact auditors read.
    #[serde(skip_serializing_if = "Option::is_none")]
    containment: Option<String>,
    /// Where the control's proof lives: the trace pointer and any blocked
    /// egress destinations.
    evidence: flowproof_replay::Evidence,
    /// The `${VAR}` names an `assert_no_secret_leak` flow checked - NAMES,
    /// never values. Empty for a flow with no secret-leak assertion.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    secrets_checked: Vec<String>,
    /// What the secret scan actually covered, so nobody mistakes it for a
    /// proof about channels the engine never saw.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    corpus: Vec<String>,
    /// The corpus exclusions, echoed so the report is honest about its gaps.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    excluded: Vec<String>,
}

/// The rendered audit report: a suite's control-bearing flows folded into a
/// stable, diffable coverage map.
#[derive(Debug, serde::Serialize)]
struct AuditReport {
    suite: String,
    run: String,
    controls: Vec<AuditControl>,
}

/// The `corpus` and `excluded` audit lines for a secret-leak scan on `app`.
/// Each flow kind names exactly what it scanned and what it could not, so the
/// report never overstates its reach. The web exclusions are part of the
/// corpus definition, echoed exactly as the OCR exclusion is.
fn secret_scan_corpus_report(app: &str) -> (Vec<String>, Vec<String>) {
    match app {
        "web" => (
            vec![
                "surface text at each step boundary".to_string(),
                "assert_api response bodies".to_string(),
            ],
            vec![
                "transient text between step boundaries (capture is per-step, not continuous)"
                    .to_string(),
                "page source not read as text (hidden fields, HTML comments, data- attributes)"
                    .to_string(),
            ],
        ),
        "api" => (
            vec!["assert_api response bodies".to_string()],
            vec!["channels the engine never observed (server logs, third-party sinks)".to_string()],
        ),
        // agent (and any future corpus-bearing kind): the model boundary.
        _ => (
            vec![
                "model-boundary trajectory (cassette request and response bodies)".to_string(),
                "MCP lanes".to_string(),
                "the side-effects lane, when the run was observed".to_string(),
            ],
            vec!["channels the engine never observed (server logs, third-party sinks)".to_string()],
        ),
    }
}

/// The suite's display name: the directory's file name (canonicalized so a
/// trailing `.` or `..` resolves), falling back to the path as given.
fn suite_name(dir: &Path) -> String {
    dir.canonicalize()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .unwrap_or_else(|| dir.display().to_string())
}

/// The error shown when audit finds no run record: point the user at `run`
/// rather than silently re-replaying.
fn no_record_error(dir: &Path) -> String {
    format!(
        "no run record under {}/.flowproof/runs - run `flowproof run {}` first, \
         then audit reads the record it wrote",
        dir.display(),
        dir.display()
    )
}

/// Render a persisted run record as the audit control map: the same output
/// shape audit has always emitted, now sourced from the record instead of a
/// re-replay. Only control-bearing flows appear.
fn audit_report_from_record(dir: &Path, record: &flowproof_replay::RunRecord) -> AuditReport {
    let controls = record
        .controls()
        .map(|(flow, control)| AuditControl {
            id: control.id.clone(),
            title: control.title.clone(),
            flow: flow.flow.clone(),
            verdict: control.verdict,
            reason: control.reason.clone(),
            lanes: control.lanes.clone(),
            containment: control.containment.clone(),
            evidence: control.evidence.clone(),
            secrets_checked: control.secrets_checked.clone(),
            corpus: control.corpus.clone(),
            excluded: control.excluded.clone(),
        })
        .collect();
    AuditReport {
        suite: suite_name(dir),
        run: record.run_id.clone(),
        controls,
    }
}

/// `flowproof audit <dir> --since <run-id>`: diff the latest run record
/// against an earlier one, by `control.id`. Emits controls added, removed
/// (present in the older record, gone in the newer - coverage that shrank),
/// and verdict-changed (old -> new). Exits non-zero on a regression.
fn cmd_audit_diff(dir: &Path, json: bool, base_id: &str) -> Result<u8, String> {
    let head = flowproof_replay::RunRecord::latest(dir)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| no_record_error(dir))?;
    let base = flowproof_replay::RunRecord::load(dir, base_id).map_err(|e| {
        format!(
            "no run record '{base_id}' under {}/.flowproof/runs: {e}",
            dir.display()
        )
    })?;
    let diff = flowproof_replay::RunDiff::between(&base, &head);
    let rendered = if json {
        serde_json::to_string_pretty(&diff).map_err(|e| e.to_string())?
    } else {
        serde_yaml::to_string(&diff).map_err(|e| e.to_string())?
    };
    println!("{rendered}");
    // A shrunk coverage map or a control that regressed to `fail` is a CI
    // failure; other changes (new controls, a fixed control) are informational.
    Ok(if diff.is_regression() {
        EXIT_FAIL
    } else {
        EXIT_PASS
    })
}

/// `flowproof export <trace|spec>`: convert a trace to another tool's test
/// format. Warnings go to stderr so stdout stays a clean document to pipe.
fn cmd_export(path: &Path, format: ExportFormat, out: Option<&Path>) -> Result<u8, String> {
    let is_spec = path.extension().is_some_and(|e| e == "yaml" || e == "yml");
    let trace = if is_spec {
        default_trace_path(path)
    } else {
        path.to_path_buf()
    };
    let (header, steps) = flowproof_replay::load_trace(&trace).map_err(|e| e.to_string())?;
    let ExportFormat::ToscaJson = format;
    let export = flowproof_trace::tosca::export(&header, &steps)?;
    for warning in &export.warnings {
        eprintln!("warning: {warning}");
    }
    let rendered = serde_json::to_string_pretty(&export.testcase).map_err(|e| e.to_string())?;
    match out {
        Some(out) => std::fs::write(out, rendered + "\n")
            .map_err(|e| format!("cannot write {}: {e}", out.display()))?,
        None => println!("{rendered}"),
    }
    Ok(EXIT_PASS)
}

/// `flowproof audit <dir>`: render a suite's control-coverage map by READING
/// the persisted run record `flowproof run` wrote (never re-replaying). The
/// latest record by default, a specific one with `--run <id>`, or a cross-run
/// diff with `--since <run-id>`. Emitted as YAML (default) or JSON. When no
/// record exists, a clear error points the user at `run` rather than silently
/// re-replaying.
fn cmd_audit(
    dir: &Path,
    json: bool,
    run: Option<String>,
    since: Option<String>,
) -> Result<u8, String> {
    if !dir.is_dir() {
        return Err(format!(
            "audit runs over a suite directory; {} is not a directory",
            dir.display()
        ));
    }
    if let Some(base_id) = since {
        return cmd_audit_diff(dir, json, &base_id);
    }

    let record = match &run {
        Some(id) => flowproof_replay::RunRecord::load(dir, id).map_err(|e| {
            format!(
                "no run record '{id}' under {}/.flowproof/runs: {e}",
                dir.display()
            )
        })?,
        None => flowproof_replay::RunRecord::latest(dir)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| no_record_error(dir))?,
    };

    let report = audit_report_from_record(dir, &record);
    let any_failed = report
        .controls
        .iter()
        .any(|c| c.verdict == flowproof_replay::ControlVerdict::Fail);
    let rendered = if json {
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    } else {
        serde_yaml::to_string(&report).map_err(|e| e.to_string())?
    };
    println!("{rendered}");
    Ok(if any_failed { EXIT_FAIL } else { EXIT_PASS })
}

fn cmd_author_from_doc(
    doc: PathBuf,
    app: Option<String>,
    name: Option<String>,
    out: Option<PathBuf>,
    test_case: Vec<String>,
    check: bool,
    json: bool,
) -> Result<u8, String> {
    use flowproof_agent::doc_author;
    if check {
        let found = doc_author::inspect_doc(&doc).map_err(|e| e.to_string())?;
        let steps: usize = found.iter().map(|c| c.steps).sum();
        let with_expected: usize = found.iter().map(|c| c.with_expected).sum();
        if json {
            let cases: Vec<_> = found
                .iter()
                .map(|c| {
                    serde_json::json!({ "name": c.name, "run_id": c.run_id,
                        "steps": c.steps, "with_expected": c.with_expected })
                })
                .collect();
            let report = serde_json::json!({ "steps": steps, "with_expected": with_expected,
                "test_cases": cases });
            println!("{report}");
        } else if found.len() == 1 {
            println!("{steps} steps, {with_expected} with an expected result");
        } else {
            println!(
                "{} test cases, {steps} steps, {with_expected} with an expected result \
                 (choose with --test-case <number>, repeated, or all)",
                found.len()
            );
            for (i, c) in found.iter().enumerate() {
                let name = c.name.as_deref().unwrap_or("(unnamed)");
                let s = if c.steps == 1 { "" } else { "s" };
                println!("{:>3}. {name} ({} step{s})", i + 1, c.steps);
            }
        }
        return Ok(EXIT_PASS);
    }
    // Like record and heal, drafting must see credentials saved by config ai.
    config::seed_env();
    let (Some(app), Some(out)) = (app, out) else {
        return Err("--app and --out are required to draft".into());
    };
    let several = test_case.len() > 1
        || test_case
            .iter()
            .any(|c| c.trim().eq_ignore_ascii_case("all"));
    if several {
        if name.is_some() {
            return Err(
                "--name names one flow; with several test cases each is named after its test case"
                    .into(),
            );
        }
        let opts = doc_author::DocBatchOptions {
            doc,
            app,
            out_dir: out,
            test_cases: test_case,
        };
        return draft_many_from_doc(&opts, json);
    }
    let Some(name) = name else {
        return Err("--name is required to draft one test case".into());
    };
    let opts = doc_author::DocAuthorOptions {
        doc,
        app,
        name,
        out,
        test_case: test_case.into_iter().next(),
    };
    let result = doc_author::author_from_doc_with_progress(&opts, &mut |done, total| {
        eprintln!("drafting step {} of {total}", done + 1);
    })
    .map_err(|e| e.to_string())?;
    if json {
        println!("{}", doc_draft_json(&result));
        return Ok(EXIT_PASS);
    }
    println!(
        "draft spec written to {} — DRAFT; review every step (a flagged one needs \
         the live app to resolve it, an assert is a light translation of the \
         document's own wording), then `flowproof record`",
        result.flow.display()
    );
    if let Some(values) = result.values {
        println!(
            "business-data values written to {} — review them; secrets still belong in `flowproof config`",
            values.display()
        );
    }
    Ok(EXIT_PASS)
}

fn cmd_author_from_video(
    video: PathBuf,
    app: Option<String>,
    name: Option<String>,
    url: Option<String>,
    out: Option<PathBuf>,
    check: bool,
    json: bool,
) -> Result<u8, String> {
    use flowproof_adapters::video_frames;
    use flowproof_agent::video_author;
    if check {
        let info = video_frames::probe(&video).map_err(|e| e.to_string())?;
        if json {
            let report = serde_json::json!({ "duration_ms": info.duration_ms,
                "width": info.width, "height": info.height });
            println!("{report}");
        } else {
            println!(
                "{:.1} s, {}x{} — readable; frames are chosen when drafting",
                info.duration_ms as f64 / 1000.0,
                info.width,
                info.height
            );
        }
        return Ok(EXIT_PASS);
    }
    // Like record and heal, drafting must see credentials saved by config ai.
    config::seed_env();
    let (Some(app), Some(name), Some(out)) = (app, name, out) else {
        return Err("--app, --name and --out are required to draft".into());
    };
    let (info, frames) = video_frames::extract(
        &video,
        &video_frames::FrameOptions::default(),
        &mut |done, total| eprintln!("finding frames: sample {} of {total}", done + 1),
    )
    .map_err(|e| e.to_string())?;
    if let Some(k) = info.kept {
        eprintln!(
            "trimmed still edges of the screen, keeping {}x{} at {},{}",
            k.width, k.height, k.x, k.y
        );
    }
    let frames: Vec<video_author::Frame> = frames
        .into_iter()
        .map(|f| video_author::Frame {
            at_ms: f.at_ms,
            jpeg: f.jpeg,
        })
        .collect();
    let opts = video_author::VideoAuthorOptions {
        video,
        app,
        name,
        out,
        url,
        duration_ms: info.duration_ms,
    };
    let kept = info
        .kept
        .map(|k| serde_json::json!({ "x": k.x, "y": k.y, "width": k.width, "height": k.height }));
    draft_from_video_frames(&opts, &frames, kept, json)
}

/// `author-from-video --frames-dir`: the same draft, from the JPEGs and
/// `manifest.json` that `--frames-out` wrote.
fn cmd_author_from_frames_dir(
    dir: &Path,
    app: Option<String>,
    name: Option<String>,
    url: Option<String>,
    out: Option<PathBuf>,
    json: bool,
) -> Result<u8, String> {
    use flowproof_agent::video_author;
    config::seed_env();
    let (Some(app), Some(name), Some(out)) = (app, name, out) else {
        return Err("--app, --name and --out are required to draft".into());
    };
    let manifest_path = dir.join("manifest.json");
    let manifest: serde_json::Value = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("{}: {e}", manifest_path.display()))
        .and_then(|text| {
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", manifest_path.display()))
        })?;
    let listed = manifest["frames"]
        .as_array()
        .ok_or_else(|| format!("{} lists no frames", manifest_path.display()))?;
    let mut frames = Vec::new();
    for entry in listed {
        let (Some(file), Some(at_ms)) = (entry["file"].as_str(), entry["at_ms"].as_u64()) else {
            return Err(format!(
                "{}: a frame needs a file and an at_ms",
                manifest_path.display()
            ));
        };
        // Only a file name: a manifest never reaches outside its folder.
        if file.contains(['/', '\\']) || file.starts_with('.') {
            return Err(format!(
                "{}: {file} is not a file in that folder",
                manifest_path.display()
            ));
        }
        let jpeg = std::fs::read(dir.join(file))
            .map_err(|e| format!("{}: {e}", dir.join(file).display()))?;
        frames.push(video_author::Frame { at_ms, jpeg });
    }
    let opts = video_author::VideoAuthorOptions {
        video: dir.to_path_buf(),
        app,
        name,
        out,
        url,
        duration_ms: manifest["duration_ms"].as_u64().unwrap_or_default(),
    };
    let kept = Some(manifest["kept"].clone()).filter(|k| !k.is_null());
    draft_from_video_frames(&opts, &frames, kept, json)
}

/// The model call and the report, shared by a video and a frames folder.
fn draft_from_video_frames(
    opts: &flowproof_agent::video_author::VideoAuthorOptions,
    frames: &[flowproof_agent::video_author::Frame],
    kept: Option<serde_json::Value>,
    json: bool,
) -> Result<u8, String> {
    use flowproof_agent::video_author;
    eprintln!("reading {} frames", frames.len());
    let result = video_author::author_from_frames(opts, frames).map_err(|e| e.to_string())?;
    if json {
        let mut report = draft_steps_json(&result.lines);
        report["flow"] = serde_json::json!(result.flow);
        report["frames"] = frames.len().into();
        report["duration_ms"] = opts.duration_ms.into();
        if let Some(kept) = kept {
            report["kept"] = kept;
        }
        println!("{report}");
        return Ok(EXIT_PASS);
    }
    println!(
        "draft spec written to {} from {} frames — DRAFT; review every step (a flagged \
         one needs the live app to resolve it) and add at least one assert, then \
         `flowproof record`",
        result.flow.display(),
        frames.len()
    );
    Ok(EXIT_PASS)
}

/// `author-from-video --frames-out`: the frames a draft would be made from,
/// written as `001.jpg`, `002.jpg`, … beside a `manifest.json` that says when
/// each was taken, what part of the screen was kept, and how many changed
/// moments there were before `max_frames` capped them.
fn cmd_video_frames_out(video: &Path, dir: &Path, json: bool) -> Result<u8, String> {
    use flowproof_adapters::video_frames;
    if std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!(
            "{} is not empty; --frames-out writes into a new or empty folder so \
             frames from two videos never mix",
            dir.display()
        ));
    }
    let opts = video_frames::FrameOptions::default();
    let (info, frames) = video_frames::extract(video, &opts, &mut |done, total| {
        eprintln!("finding frames: sample {} of {total}", done + 1)
    })
    .map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut listed = Vec::new();
    for (i, frame) in frames.iter().enumerate() {
        let file = format!("{:03}.jpg", i + 1);
        std::fs::write(dir.join(&file), &frame.jpeg)
            .map_err(|e| format!("{}: {e}", dir.join(&file).display()))?;
        listed.push(serde_json::json!({ "file": file, "at_ms": frame.at_ms }));
    }
    let frame_width = info.width.min(opts.max_width).max(1);
    let frame_height = ((info.height as f64) * (frame_width as f64) / (info.width.max(1) as f64))
        .round()
        .max(1.0) as u32;
    let manifest = serde_json::json!({
        "duration_ms": info.duration_ms,
        "width": info.width,
        "height": info.height,
        "frame_width": frame_width,
        "frame_height": frame_height,
        "kept": info.kept.map(|k| serde_json::json!(
            { "x": k.x, "y": k.y, "width": k.width, "height": k.height })),
        "samples": info.samples,
        "changes": info.changes,
        "max_frames": opts.max_frames,
        "frames": listed,
    });
    let text = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("manifest.json"), text + "\n")
        .map_err(|e| format!("{}: {e}", dir.join("manifest.json").display()))?;
    if json {
        println!("{manifest}");
    } else {
        let dropped = info.changes.saturating_sub(frames.len());
        println!(
            "{} frames written to {}{}",
            frames.len(),
            dir.display(),
            if dropped > 0 {
                format!(
                    " ({dropped} more changed moments were past the {}-frame budget)",
                    opts.max_frames
                )
            } else {
                String::new()
            }
        );
    }
    Ok(EXIT_PASS)
}

/// `{"steps": [...]}`: every drafted line with its kind, the shape
/// `author-from-doc --json` and `author-from-video --json` share.
fn draft_steps_json(lines: &[flowproof_agent::draft_assembly::DraftLine]) -> serde_json::Value {
    use flowproof_agent::draft_assembly::DraftLine;
    let steps: Vec<_> = lines
        .iter()
        .map(|line| {
            let kind = match line {
                DraftLine::Action(_) => "action",
                DraftLine::Assert(_) => "assert",
                DraftLine::Flagged(_) => "flagged",
                DraftLine::OutOfScope(_) => "out_of_scope",
            };
            let mut step = serde_json::json!({ "kind": kind, "text": line.step_text() });
            if let DraftLine::Flagged(observed) | DraftLine::OutOfScope(observed) = line {
                step["observed"] = observed.clone().into();
            }
            step
        })
        .collect();
    serde_json::json!({ "steps": steps })
}

/// One drafted test case as `author-from-doc --json` reports it: the files
/// written and every drafted step with its kind.
fn doc_draft_json(result: &flowproof_agent::doc_author::DocAuthorResult) -> serde_json::Value {
    let mut report = draft_steps_json(&result.lines);
    report["flow"] = serde_json::json!(result.flow);
    report["values"] = serde_json::json!(result.values);
    report["test_case"] = serde_json::json!(result.test_case);
    report
}

/// Several test cases, each into its own flow. Exits 1 when some failed
/// and the rest were drafted, 2 when none were.
fn draft_many_from_doc(
    opts: &flowproof_agent::doc_author::DocBatchOptions,
    json: bool,
) -> Result<u8, String> {
    use flowproof_agent::doc_author;
    let entries =
        doc_author::author_many_from_doc_with_progress(opts, &mut |case, cases, done, total| {
            eprintln!(
                "drafting test case {} of {cases}, step {} of {total}",
                case + 1,
                done + 1
            );
        })
        .map_err(|e| e.to_string())?;
    let (drafted, failed): (Vec<_>, Vec<_>) = entries.iter().partition(|e| e.outcome.is_ok());
    if json {
        let drafts: Vec<_> = drafted
            .iter()
            .filter_map(|e| e.outcome.as_ref().ok())
            .map(doc_draft_json)
            .collect();
        let failed: Vec<_> = failed
            .iter()
            .filter_map(|e| e.outcome.as_ref().err().map(|err| (e, err)))
            .map(|(e, err)| serde_json::json!({ "test_case": e.test_case, "error": err.to_string() }))
            .collect();
        println!(
            "{}",
            serde_json::json!({ "drafts": drafts, "failed": failed })
        );
    } else {
        for entry in &entries {
            let name = entry.test_case.as_deref().unwrap_or("(unnamed)");
            match &entry.outcome {
                Ok(result) => println!("{name}: draft written to {}", result.flow.display()),
                Err(err) => println!("{name}: not drafted: {err}"),
            }
        }
        println!(
            "{} of {} test cases drafted — DRAFTS; review every step (a flagged one needs \
             the live app to resolve it), then `flowproof record` each",
            drafted.len(),
            entries.len()
        );
    }
    Ok(match (drafted.is_empty(), failed.is_empty()) {
        (_, true) => EXIT_PASS,
        (false, false) => EXIT_FAIL,
        (true, false) => EXIT_ERROR,
    })
}

fn cmd_author_from_code(opts: code_author::CodeAuthorOptions, json: bool) -> Result<u8, String> {
    use flowproof_agent::draft_assembly::DraftLine;
    // Like record and heal, drafting must see credentials saved by config ai.
    config::seed_env();
    let result = code_author::author_from_code_with_progress(&opts, &mut |event| match event {
        code_author::CodeAuthorEvent::Reading(file) => eprintln!("reading {file}"),
        code_author::CodeAuthorEvent::Drafting => eprintln!("drafting steps"),
    })
    .map_err(|e| e.to_string())?;
    if !json {
        println!(
            "draft spec written to {} - DRAFT; review every step against the code it \
             cites (a flagged one needs you or the live app), then `flowproof record`",
            result.flow.display()
        );
        return Ok(EXIT_PASS);
    }
    let steps: Vec<_> = result
        .lines
        .iter()
        .map(|l| {
            let kind = match &l.line {
                DraftLine::Action(_) => "action",
                DraftLine::Assert(_) => "assert",
                DraftLine::Flagged(_) => "flagged",
                DraftLine::OutOfScope(_) => "out_of_scope",
            };
            let mut step = serde_json::json!({ "kind": kind, "text": l.line.step_text() });
            if let DraftLine::Flagged(observed) | DraftLine::OutOfScope(observed) = &l.line {
                step["observed"] = observed.clone().into();
            }
            if let Some(src) = &l.source {
                step["source"] = serde_json::json!({ "file": src.file, "line": src.line });
            }
            step
        })
        .collect();
    println!(
        "{}",
        serde_json::json!({ "flow": result.flow, "steps": steps })
    );
    Ok(EXIT_PASS)
}

fn cmd_heal(
    spec_path: &Path,
    trace: Option<PathBuf>,
    values: ValuesArgs,
    apply: bool,
    json: bool,
    author: AuthorArg,
) -> Result<u8, String> {
    // Like record and doctor, heal must see credentials saved by config ai.
    config::seed_env();
    // Heal re-records, so it resolves the flow exactly as record does:
    // values, suite context and identity.
    let (spec, _env_overlay) = load_prepared_spec(spec_path, &values)?;
    let trace_path = trace.unwrap_or_else(|| default_trace_path(spec_path));
    if author == AuthorArg::Auto
        && spec.has_plain_steps()
        && matches!(
            flowproof_agent::ConfiguredModel::from_env_result(),
            Ok(None)
        )
    {
        eprintln!(
            "WARNING: no authoring model is configured; plain steps will try deterministic grammar fallback"
        );
    }
    // Healing re-records the spec against the live app and diffs — so a
    // multi-surface flow heals with the same registry recording uses.
    let mut driver = record_driver(&spec)?;
    let report =
        match flowproof_agent::heal_with_author(&spec, &mut driver, &trace_path, author.into()) {
            Ok(report) => report,
            Err(flowproof_agent::HealError::Record(err)) if json => {
                return record_failure_result(&err.into(), json);
            }
            Err(err) => return Err(err.to_string()),
        };

    finish_heal(&spec.name, &trace_path, report, apply, json)
}

/// `heal --from-run`: repair only the steps a replay reached through a
/// fallback selector. Reads the run's report, needs no live app.
fn cmd_heal_fallbacks(
    spec_path: &Path,
    trace: Option<PathBuf>,
    run: &Path,
    only: &[String],
    apply: bool,
    json: bool,
) -> Result<u8, String> {
    let spec = FlowSpec::load(spec_path).map_err(|e| e.to_string())?;
    let trace_path = trace.unwrap_or_else(|| default_trace_path(spec_path));
    let result = if run.is_dir() {
        run.join("result.json")
    } else {
        run.to_path_buf()
    };
    let text = std::fs::read_to_string(&result)
        .map_err(|e| format!("cannot read {}: {e}", result.display()))?;
    let run_report: flowproof_replay::RunReport = serde_json::from_str(&text)
        .map_err(|e| format!("{} is not a run report: {e}", result.display()))?;
    let (header, _) = flowproof_replay::load_trace(&trace_path).map_err(|e| e.to_string())?;
    // A report from another recording names other steps; repairing from it
    // would move selectors the run never tried.
    if run_report.trace_id != header.trace_id {
        return Err(format!(
            "{} replayed another recording than {}; run the flow again, then repair",
            result.display(),
            trace_path.display()
        ));
    }
    let fallbacks: Vec<flowproof_agent::Fallback> = run_report
        .steps
        .iter()
        .filter(|s| s.degraded && s.status == flowproof_replay::StepStatus::Passed)
        .filter_map(|s| {
            Some(flowproof_agent::Fallback {
                step: s.id.clone(),
                tier: s.selector_tier.clone()?,
            })
        })
        .collect();
    let fallbacks = only_steps(fallbacks, only)?;
    let report =
        flowproof_agent::heal_fallbacks(&trace_path, &fallbacks).map_err(|e| e.to_string())?;
    finish_heal(&spec.name, &trace_path, report, apply, json)
}

/// The fallback repairs a reviewer kept (`--step`), or all of them. A step
/// the run did not reach through a fallback is refused, not ignored: there
/// is nothing to repair there, and a silent skip would read as applied.
fn only_steps(
    fallbacks: Vec<flowproof_agent::Fallback>,
    only: &[String],
) -> Result<Vec<flowproof_agent::Fallback>, String> {
    if only.is_empty() {
        return Ok(fallbacks);
    }
    if let Some(missing) = only
        .iter()
        .find(|id| !fallbacks.iter().any(|f| &f.step == *id))
    {
        return Err(format!(
            "step {missing} did not pass through a fallback on that run; nothing to repair there"
        ));
    }
    Ok(fallbacks
        .into_iter()
        .filter(|f| only.contains(&f.step))
        .collect())
}

/// `heal --apply-proposal`: put the proposal an earlier heal wrote in place
/// of the trace. Re-running heal with `--apply` would record again and could
/// apply something other than what the reviewer saw.
fn cmd_heal_apply_proposal(
    spec_path: &Path,
    trace: Option<PathBuf>,
    json: bool,
) -> Result<u8, String> {
    let trace_path = trace.unwrap_or_else(|| default_trace_path(spec_path));
    let proposal = flowproof_agent::proposed_path(&trace_path);
    if !proposal.is_file() {
        return Err(format!(
            "no proposal to apply: {} does not exist; run `flowproof heal` first",
            proposal.display()
        ));
    }
    std::fs::copy(&proposal, &trace_path).map_err(|e| e.to_string())?;
    std::fs::remove_file(&proposal).map_err(|e| e.to_string())?;
    if json {
        let payload = serde_json::json!({ "applied": true, "trace_path": trace_path });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
        );
    } else {
        println!("APPLIED: {} updated in place", trace_path.display());
    }
    Ok(EXIT_PASS)
}

/// Apply (when asked) and print a heal report; shared by both heal modes.
fn finish_heal(
    name: &str,
    trace_path: &Path,
    mut report: flowproof_agent::HealReport,
    apply: bool,
    json: bool,
) -> Result<u8, String> {
    let mut applied = false;
    if apply && report.changed {
        if let Some(proposal) = &report.proposed_path {
            std::fs::copy(proposal, trace_path).map_err(|e| e.to_string())?;
            std::fs::remove_file(proposal).map_err(|e| e.to_string())?;
            report.proposed_path = None;
            applied = true;
        }
    }

    if json {
        let payload = serde_json::json!({ "report": report, "applied": applied });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
        );
    } else {
        for decision in &report.routing {
            println!(
                "  [AUTHOR {}] {}: {}",
                decision.route, decision.step, decision.intent
            );
            if let Some(warning) = &decision.warning {
                eprintln!("WARNING: step {}: {warning}", decision.step);
            }
        }
        if !report.changed {
            println!("HEALTHY: {} — trace matches the live app", name);
        } else {
            for change in &report.steps_changed {
                println!(
                    "  [CHANGED] {} {} ({})",
                    change.id,
                    change.intent,
                    change.fields.join(", ")
                );
            }
            if report.steps_added > 0 || report.steps_removed > 0 {
                println!(
                    "  steps added: {}, removed: {}",
                    report.steps_added, report.steps_removed
                );
            }
            if let Some(page) = &report.diff_html {
                println!("REVIEW: {} (before/after with frames)", page.display());
            }
            if applied {
                println!("APPLIED: {} updated in place", trace_path.display());
            } else if let Some(proposal) = &report.proposed_path {
                println!(
                    "PROPOSED: review {} then apply it with --apply-proposal",
                    proposal.display()
                );
            }
        }
    }
    Ok(if !report.changed || applied {
        EXIT_PASS
    } else {
        EXIT_FAIL
    })
}

/// Run the CLI against `args` (excluding the program name) and return the
/// process exit code. Never panics on user error.
pub fn run_cli<I, T>(args: I) -> u8
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    run_cli_for_engine(args, None)
}

/// Embeddings identify their loaded native engine image for checkpoint
/// compatibility checks. Ordinary binaries use `run_cli` and current_exe.
pub fn run_cli_with_engine<I, T>(args: I, engine_path: PathBuf) -> u8
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    run_cli_for_engine(args, Some(engine_path))
}

fn run_cli_for_engine<I, T>(args: I, engine_path: Option<PathBuf>) -> u8
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    // Force-terminates the shared Chromium process (if `web`-adapter code
    // ever launched one) when this function returns by any path - see
    // `SharedBrowserGuard`'s own doc comment for why this is needed at all
    // (a `static`-held browser has no destructor on normal process exit,
    // and even a graceful CDP close silently swallows failure).
    let _shared_browser_guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut cli = match Cli::try_parse_from(
        std::iter::once(std::ffi::OsString::from("flowproof"))
            .chain(args.into_iter().map(Into::into)),
    ) {
        Ok(cli) => cli,
        Err(e) => {
            // Clap handles --help/--version as "errors" with exit code 0.
            let code = if e.use_stderr() {
                EXIT_ERROR
            } else {
                EXIT_PASS
            };
            let _ = e.print();
            return code;
        }
    };

    // `SharedBrowserGuard`'s `Drop` above only runs on a normal unwind - a
    // `SIGTERM` (a CI job's timeout, a user's `kill`, a stuck-process cleanup
    // script) or a plain Ctrl-C's default disposition terminates the process
    // immediately without one, so the guard never fires and the shared
    // Chrome process tree leaks exactly as before #593/#594. Install an
    // explicit handler for the ordinary standalone binary (not an embedding
    // like the Python bindings, which own the host process's signal
    // handling - see `engine_path`'s doc comment) skipping `capture`, which
    // already installs its own Ctrl-C handler to drain its listener loop
    // cleanly and never touches the shared browser at all; `ctrlc` allows
    // only one handler per process, and capture's takes precedence when it
    // runs.
    if engine_path.is_none() && !matches!(cli.command, Command::Capture { .. }) {
        let _ = ctrlc::set_handler(|| {
            flowproof_adapters::shutdown_shared_browser();
            // 128 + SIGTERM: ctrlc's handler API does not say which signal
            // fired, and SIGTERM is this handler's primary target.
            std::process::exit(143);
        });
    }

    let embedded = engine_path.is_some();
    if let Command::Run { recovery, .. } = &mut cli.command {
        recovery.engine_path = engine_path;
    }
    let is_mcp_stdio = matches!(cli.command, Command::McpStdio { .. } | Command::Mcp { .. });
    let result = match cli.command {
        Command::Config { action } => match action {
            ConfigAction::Sap {
                user,
                password,
                client,
                language,
                connection,
                clear_user,
                clear_password,
                clear_client,
                clear_language,
                clear_connection,
                clear_all,
            } => config::cmd_sap(
                config::SharedArgs {
                    user,
                    password,
                    client,
                    language,
                    clear_user,
                    clear_password,
                    clear_client,
                    clear_language,
                },
                connection,
                clear_connection,
                clear_all,
            ),
            ConfigAction::Fiori {
                user,
                password,
                client,
                language,
                base_url,
                clear_user,
                clear_password,
                clear_client,
                clear_language,
                clear_base_url,
                clear_all,
            } => config::cmd_fiori(
                config::SharedArgs {
                    user,
                    password,
                    client,
                    language,
                    clear_user,
                    clear_password,
                    clear_client,
                    clear_language,
                },
                base_url,
                clear_base_url,
                clear_all,
            ),
            ConfigAction::Ai {
                provider,
                api_key,
                model,
                workspace_id,
                clear_api_key,
                clear_model,
                clear_workspace_id,
            } => config::cmd_ai(config::AiArgs {
                provider,
                api_key,
                model,
                workspace_id,
                clear_api_key,
                clear_model,
                clear_workspace_id,
            }),
            ConfigAction::Show => config::cmd_show(),
            ConfigAction::Path => config::cmd_path(),
            ConfigAction::Skill {
                claude,
                agents,
                dir,
                force,
            } => config::cmd_skill(claude, agents, dir, force),
        },
        Command::Record {
            spec,
            out,
            vars,
            var,
            json,
            author,
            reuse,
            resume,
            note,
            verify,
            keep_open,
            headed,
            headless,
            recording_detail,
            video,
            highlight_cursor,
            no_repair,
            repair_attempts,
            agent_conversation,
            allow_exec,
            invent_data,
        } => {
            if allow_exec {
                allow_suite_exec();
            }
            with_headed_mode(resolve_headed(headed, headless, true), || {
            with_keep_browser_open(keep_open, || {
                cmd_record(
                    &spec,
                    RecordOptions {
                        out,
                        values: ValuesArgs {
                            vars_file: vars,
                            vars: var,
                        },
                        json,
                        author,
                        reuse,
                        resume,
                        note,
                        verify,
                        recording: recording_options(recording_detail, video, highlight_cursor),
                        no_repair,
                        repair_attempts,
                        agent_conversation,
                        invent_data,
                    },
                )
            })
            })
        }
        Command::Run {
            spec,
            trace,
            vars,
            var,
            json,
            retries,
            from,
            until,
            leave_open,
            attach,
            record_missing,
            recovery,
            author,
            strict,
            keep_open,
            headed,
            headless,
            recording_detail,
            video,
            highlight_cursor,
            allow_exec,
        } => {
            if allow_exec {
                allow_suite_exec();
            }
            if keep_open && spec.is_dir() {
                Err("--keep-open accepts one flow, not a suite directory".to_string())
            } else if keep_open && retries > 0 {
                Err("--keep-open cannot be combined with --retries; inspect one final run at a time"
                    .to_string())
            } else if (from.is_some() || until.is_some()) && spec.is_dir() {
                Err("--from/--until select steps of one flow, not a suite directory".to_string())
            } else if (from.is_some() || until.is_some()) && retries > 0 {
                Err("--from/--until cannot be combined with --retries".to_string())
            } else if (leave_open.is_some() || attach.is_some()) && spec.is_dir() {
                Err("--leave-open/--attach keep one flow's browser, not a suite's".to_string())
            } else if (leave_open.is_some() || attach.is_some()) && retries > 0 {
                Err("--leave-open/--attach cannot be combined with --retries".to_string())
            } else {
                let missing = if record_missing {
                    MissingTrace::Record
                } else if strict {
                    MissingTrace::Error
                } else {
                    MissingTrace::Skip
                };
                // A kept browser is shown unless the run says `--headless`:
                // keeping it and showing it are separate choices, and a
                // caller that wants it hidden (a desktop app with its
                // browser turned off) says so. An attached run's browser is
                // as `--leave-open` started it, whatever is resolved here.
                let kept = leave_open.is_some() || attach.is_some();
                with_headed_mode(resolve_headed(headed, headless, kept), || {
                    with_kept_browser(leave_open.as_deref(), attach.as_deref(), || {
                    with_keep_browser_open(keep_open, || {
                        cmd_run(
                            &spec,
                            RunOptions {
                                trace,
                                json,
                                retries,
                                from,
                                until,
                                missing,
                                author,
                                recovery,
                                values: ValuesArgs {
                                    vars_file: vars,
                                    vars: var,
                                },
                                recording: recording_options(
                                    recording_detail,
                                    video,
                                    highlight_cursor,
                                ),
                            },
                        )
                    })
                    })
                })
            }
        }
        Command::Session { action } => match action {
            SessionAction::Close { file } => {
                flowproof_adapters::kept_browser::close(&file).map(|()| EXIT_PASS)
            }
        },
        Command::Audit {
            dir,
            json,
            run,
            since,
        } => cmd_audit(&dir, json, run, since),
        Command::Capture { port, out, json } => capture::cmd_capture(port, Some(out), json),
        Command::Doctor {
            agent,
            sap,
            fiori,
            ai,
            timeout,
            prompt,
            json,
        } => match (agent, sap, fiori, ai) {
            (Some(agent), false, false, false) => {
                agent_flow::cmd_doctor_agent(&agent, timeout, &prompt, json)
            }
            (None, true, false, false) => doctor::cmd_doctor_sap(json),
            (None, false, true, false) => doctor::cmd_doctor_fiori(timeout, json),
            (None, false, false, true) => doctor::cmd_doctor_ai(json),
            (None, false, false, false) => {
                Err("specify one of --agent <command>, --sap, --fiori, or --ai".to_string())
            }
            _ => unreachable!(
                "clap's conflicts_with_all on --agent/--sap/--fiori/--ai already rejects any other combination"
            ),
        },
        Command::AuthorFromDoc {
            doc,
            app,
            name,
            out,
            test_case,
            check,
            json,
        } => cmd_author_from_doc(doc, app, name, out, test_case, check, json),
        Command::AuthorFromVideo {
            video,
            app,
            name,
            url,
            out,
            check,
            frames_out,
            frames_dir,
            json,
        } => match (video, frames_out, frames_dir) {
            (_, _, Some(dir)) => cmd_author_from_frames_dir(&dir, app, name, url, out, json),
            (Some(video), Some(dir), None) => cmd_video_frames_out(&video, &dir, json),
            (Some(video), None, None) => {
                cmd_author_from_video(video, app, name, url, out, check, json)
            }
            (None, _, None) => Err("name a video, or --frames-dir".into()),
        },
        Command::AuthorFromCode {
            repo,
            goal,
            app,
            name,
            url,
            out,
            json,
        } => cmd_author_from_code(code_author::CodeAuthorOptions {
            repo,
            goal,
            app,
            name,
            url,
            out,
        }, json),
        Command::Export { path, format, out } => cmd_export(&path, format, out.as_deref()),
        Command::Heal {
            spec,
            trace,
            apply,
            apply_proposal,
            vars,
            var,
            headed,
            headless,
            json,
            author,
            from_run,
            steps,
        } => match from_run {
            _ if apply_proposal => cmd_heal_apply_proposal(&spec, trace, json),
            Some(run) => cmd_heal_fallbacks(&spec, trace, &run, &steps, apply, json),
            None => with_headed_mode(resolve_headed(headed, headless, false), || {
                let values = ValuesArgs {
                    vars_file: vars,
                    vars: var,
                };
                cmd_heal(&spec, trace, values, apply, json, author)
            }),
        },
        // The stand-in speaks JSON-RPC on stdout, so it must print NOTHING
        // else there; any error goes to stderr and a non-zero exit, which
        // the orchestrator sees as a missing/short out file.
        Command::McpStdio { server } => {
            flowproof_adapters::mcp_stdio::run_stand_in(&server).map(|()| EXIT_PASS)
        }
        // Same stdout contract as the stand-in: JSON-RPC and nothing else.
        Command::Mcp { action: None } => mcp_server::serve(embedded).map(|()| EXIT_PASS),
        Command::Mcp {
            action:
                Some(McpAction::Install {
                    claude,
                    cursor,
                    gemini,
                    claude_desktop,
                    codex,
                    print,
                    force,
                    command,
                    remove,
                }),
        } => mcp_install::cmd_install(
            &mcp_install::Clients {
                claude,
                cursor,
                gemini,
                claude_desktop,
                codex,
            },
            &mcp_install::Options {
                print,
                force,
                remove,
                command: command.as_deref(),
            },
        ),
    };
    // Skipped for mcp-stdio and mcp: those commands' contract is stdout
    // speaks JSON-RPC and nothing else, and their stderr is read by a
    // client that has no use for a human upgrade notice.
    if !is_mcp_stdio {
        update_check::notify_if_outdated(env!("CARGO_PKG_VERSION"));
    }
    match result {
        Ok(code) => code,
        Err(message) => {
            eprintln!("error: {message}");
            EXIT_ERROR
        }
    }
}

// These tests live in `tests/unit/lib.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/lib.rs"]
mod tests;
