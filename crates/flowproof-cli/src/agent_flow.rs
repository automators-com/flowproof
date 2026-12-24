//! Orchestration for `app: agent` flows: the only place that sees both
//! the spec and the proxy/runner, so it is where record and replay are
//! tied together for the model boundary.
//!
//! An agent flow does not use the record/replay driver trait at all - its
//! "trace" is a cassette, not a step log - so it gets its own record and
//! run paths here, dispatched from the CLI when `app: agent`.
//!
//! Both phases resolve the same three things from the spec: the `tools:`
//! mocks (a tool with a `result:` is substituted; a name-only entry is a
//! declaration and passes through), the prompt (the user turn handed to
//! the agent), and the assertions (`assert_tool_call` /
//! `assert_no_tool_call` / `assert: reply ...`), which are checked against
//! the resulting trajectory. Recording asserts: a trace is not written for
//! a run whose assertions fail, the same rule every other app kind has.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use flowproof_adapters::agent_proxy::AgentProxy;
use flowproof_adapters::agent_runner::{
    run_against, run_against_contained, run_against_conversation, run_http, AgentRun,
};
use flowproof_adapters::egress::{AllowSet, Containment};
use flowproof_adapters::mcp_http::McpHttpServer;
use flowproof_adapters::mcp_stdio::{McpCall, McpOut, McpPlan, McpServerEvent};
use flowproof_adapters::FsEvent;
use flowproof_agent::{FlowSpec, SpecStep};
use flowproof_trace::cassette::Cassette;
use flowproof_trace::egress::EgressEvent;
use flowproof_trace::side_effect::{SideEffect, KIND_FS_WRITE, KIND_HTTP_REQUEST};
use flowproof_trace::substitution::Mocks;
use flowproof_trace::toolcalls::{self, ToolCallExpectation};

/// How long to wait for a stand-in's out file after the agent exits. The
/// agent closing its side prompts the stand-in to write and exit, but the
/// stand-in is a grandchild that may flush a beat later, so the read polls
/// briefly rather than racing the rename.
const MCP_OUT_WAIT: Duration = Duration::from_secs(10);

/// How long an agent process gets before it is killed. Generous: a
/// multi-turn agent against a real model at record can be slow, and replay
/// is bounded by the agent's own logic, not the model.
const AGENT_TIMEOUT: Duration = Duration::from_secs(300);

/// The env var naming the real model to record against. A record run needs
/// a real OpenAI-compatible endpoint; this points at it, falling back to
/// the standard `OPENAI_BASE_URL` the developer already has set.
const UPSTREAM_VARS: [&str; 2] = ["FLOWPROOF_AGENT_UPSTREAM", "OPENAI_BASE_URL"];

/// The env vars a real-model KEY is read from at record time.
///
/// The key never reaches disk: the trace stores request bodies only.
///
/// WHICH HEADER it goes out in is DIALECT-DEPENDENT, and getting this wrong
/// costs real debugging time, so it is spelled out here rather than left to
/// the reader to discover from `agent_proxy`:
///
///   - OpenAI-compatible upstream: `Authorization: <key>`, Bearer-prefixed if
///     the key is bare.
///   - Anthropic upstream: `x-api-key: <key>`, with any `Bearer ` prefix
///     stripped, because that is what the Messages API reads.
///
/// The practical consequence: an upstream that speaks the Anthropic dialect
/// but authenticates with `Authorization: Bearer` (an in-house gateway, say)
/// will reject every call, because the credential arrives in `x-api-key`
/// instead. Reported as a real case in #187.
const UPSTREAM_KEY_VARS: [&str; 3] = ["FLOWPROOF_AGENT_KEY", "ANTHROPIC_API_KEY", "OPENAI_API_KEY"];

/// The env var the prompt is delivered through. A documented handle, so an
/// agent reads its task the same way it reads its model URL.
const PROMPT_VAR: &str = "FLOWPROOF_PROMPT";

/// The on-disk shape of an `app: agent` trace: a self-contained JSON
/// document. A new app kind gets a new trace shape rather than bending the
/// step-log format; old readers never open an agent trace.
#[derive(serde::Serialize, serde::Deserialize)]
struct AgentTrace {
    /// Always `"agent"`, so a reader can tell this file apart.
    app: String,
    /// The effective mocks, snapshotted so replay does not change behavior
    /// when the spec's mock is edited without re-recording - the same
    /// "rules travel in the trace" rule browser network mocks follow.
    #[serde(default)]
    mocks: BTreeMap<String, serde_json::Value>,
    cassette: Cassette,
    /// The recorded MCP lanes, one per stdio server. ADDITIVE and skipped
    /// when empty, so a v1/v2 trace and any mcp-less agent flow serialize
    /// byte-identical (no `mcp` key), and an old trace still deserializes
    /// (the field defaults to empty).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    mcp: BTreeMap<String, McpServerTrace>,
    /// The egress audit lane, written at record when containment is engaged.
    /// ADDITIVE and OMITTED entirely when there is nothing to say, so a flow
    /// that never uses the feature serializes BYTE-IDENTICAL to today. The
    /// allow-list is stored as UNRESOLVED `${VAR}` text (an audit record, not
    /// authority: enforcement always uses the CURRENT spec's set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    egress: Option<EgressTrace>,
    /// The side-effect audit lane, written at record when the run was
    /// observed. ADDITIVE and OMITTED when the mechanism never ran, so an
    /// unsupervised flow serializes BYTE-IDENTICAL to today; absence means
    /// "no observation mechanism", never "nothing happened".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    side_effects: Option<SideEffectsTrace>,
}

/// The trace's egress lane: the containment tier the recording ran under, the
/// declared allow-list (unresolved text), and the denied attempts observed.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct EgressTrace {
    /// The containment tier line, e.g. `enforced (linux seccomp)`.
    containment: String,
    /// The spec's `allow_egress` entries, UNRESOLVED - an audit record of the
    /// policy in force, never resolved (which would leak the destination).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    allowed: Vec<String>,
    /// Undeclared destinations the agent attempted and containment denied.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    blocked: Vec<EgressEvent>,
}

/// The trace's side-effect lane. The tag speaks OBSERVATION vocabulary
/// (`observed`, never `enforced`) - nothing here was prevented. `faults`
/// is kept beside `effects` because an empty effects list under a blind
/// supervisor is silence, not evidence, and the lane must not launder one
/// into the other.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct SideEffectsTrace {
    /// The observation tag, e.g. `observed (linux seccomp)`.
    observation: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    effects: Vec<SideEffect>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    faults: Vec<String>,
}

/// One MCP server's recorded lane: its mocks, snapshotted (travel-in-trace,
/// like `AgentTrace.mocks`), and the JSON-RPC calls captured in order.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct McpServerTrace {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    mocks: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    calls: Vec<McpCall>,
    /// Server-initiated notifications captured on this lane, re-emitted at
    /// replay. ADDITIVE and skipped when empty, so a v3.1/v3.2 lane with no
    /// `events` key deserializes (empty) and re-serializes byte-identical.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    events: Vec<McpServerEvent>,
}

/// The MCP boundary set up for one phase, across both transports.
///
/// A stdio server uses the file contract: the per-run temp dir holds the
/// `<server>.plan.json` the stand-in reads and the `<server>.out.json` it
/// writes. An http server has NO plan/out files - flowproof hosts an
/// in-process [`McpHttpServer`] and reads its verdict from shared memory
/// after the agent exits. Both inject one env var pointing the agent's MCP
/// config at flowproof instead of the real server.
///
/// `None` when the spec declares no `mcp:` servers, so an mcp-less flow is
/// byte-for-byte the flow it always was.
struct McpContext {
    dir: PathBuf,
    mode: &'static str,
    /// stdio servers: (server name, `FLOWPROOF_MCP_SERVER_<NAME>`).
    stdio: Vec<(String, String)>,
    /// http servers: (server name, `FLOWPROOF_MCP_URL_<NAME>`, the live
    /// in-process listener whose captured/served/divergence is read after
    /// the run).
    http: Vec<(String, String, McpHttpServer)>,
}

impl McpContext {
    /// Prepare the boundary for `mode` (`"record"` or `"replay"`): make the
    /// run dir and write each server's plan. In replay the plan carries the
    /// recorded lane from `trace_mcp`. Returns `None` for an mcp-less flow.
    fn setup(
        spec: &FlowSpec,
        mode: &'static str,
        trace_mcp: &BTreeMap<String, McpServerTrace>,
    ) -> Result<Option<Self>, String> {
        if spec.mcp.is_empty() {
            return Ok(None);
        }
        // A per-setup nonce so record and replay in one process get distinct
        // dirs and a re-run starts clean.
        let dir = std::env::temp_dir().join(format!(
            "flowproof-mcp-{}-{}-{mode}",
            std::process::id(),
            mcp_nonce()
        ));
        std::fs::create_dir_all(&dir).map_err(|e| format!("creating MCP run dir: {e}"))?;

        let mut stdio = Vec::new();
        let mut http = Vec::new();
        for server in &spec.mcp {
            // MCP mocks are the per-server tools with a non-null result -
            // the same "a name-only entry is a declaration" rule the model
            // boundary uses.
            let mocks = server_mocks(server);
            let (calls, events) = if mode == "replay" {
                trace_mcp
                    .get(&server.name)
                    .map(|t| (t.calls.clone(), t.events.clone()))
                    .unwrap_or_default()
            } else {
                (Vec::new(), Vec::new())
            };
            // Exactly one transport (the spec validator guaranteed the
            // choice): a stdio `command:` flowproof stands in as, or a
            // streamable-HTTP `url:` flowproof hosts a listener for.
            match (&server.command, &server.url) {
                (Some(command), _) => {
                    let command = flowproof_trace::secret::resolve_refs(command)
                        .map_err(|e| e.to_string())?;
                    let plan = McpPlan {
                        mode: mode.to_string(),
                        command,
                        mocks,
                        calls,
                        events,
                    };
                    let plan_path = dir.join(format!("{}.plan.json", server.name));
                    std::fs::write(
                        &plan_path,
                        serde_json::to_string(&plan).map_err(|e| e.to_string())?,
                    )
                    .map_err(|e| format!("writing {}: {e}", plan_path.display()))?;
                    stdio.push((server.name.clone(), stdio_env_var_name(&server.name)));
                }
                (None, Some(url)) => {
                    // Ephemeral (0) by default; a fixed `port:` for a flow
                    // whose agent cannot be handed the port at launch.
                    let port = server.port.unwrap_or(0);
                    let listener = if mode == "replay" {
                        McpHttpServer::replay(calls, events, mocks, port)
                    } else {
                        let url = flowproof_trace::secret::resolve_refs(url)
                            .map_err(|e| e.to_string())?;
                        McpHttpServer::record(&url, mocks, port)
                    }
                    .map_err(|e| {
                        format!("starting the MCP HTTP listener for `{}`: {e}", server.name)
                    })?;
                    http.push((
                        server.name.clone(),
                        url_env_var_name(&server.name),
                        listener,
                    ));
                }
                // The validator rejects a server naming neither transport,
                // so this is unreachable in practice; fail loudly rather
                // than skip it silently if that ever changes.
                (None, None) => {
                    return Err(format!(
                        "mcp server `{}` names no transport (should have been rejected at parse)",
                        server.name
                    ));
                }
            }
        }
        Ok(Some(McpContext {
            dir,
            mode,
            stdio,
            http,
        }))
    }

    /// The env the agent's process needs: the run dir and mode (for the
    /// stdio stand-in), one `FLOWPROOF_MCP_SERVER_<NAME>` per stdio server
    /// pointing at this executable's `mcp-stdio` subcommand, and one
    /// `FLOWPROOF_MCP_URL_<NAME>` per http server pointing at its in-process
    /// listener. The SUT's MCP config points each server at its variable -
    /// the documented contract.
    fn env_vars(&self) -> Result<BTreeMap<String, String>, String> {
        let mut env = BTreeMap::new();
        env.insert(
            "FLOWPROOF_MCP_DIR".to_string(),
            self.dir.display().to_string(),
        );
        env.insert("FLOWPROOF_MCP_MODE".to_string(), self.mode.to_string());

        if !self.stdio.is_empty() {
            // `current_exe()` is the flowproof binary in production. An
            // explicit `FLOWPROOF_MCP_EXE` overrides it for the cases where
            // it is not: a wrapper on PATH, or a test harness driving
            // `run_cli` in-process (where `current_exe()` is the test binary,
            // not flowproof). Only the stdio transport spawns a subprocess,
            // so an http-only flow never needs the exe.
            let exe = match std::env::var("FLOWPROOF_MCP_EXE") {
                Ok(path) if !path.trim().is_empty() => path,
                _ => std::env::current_exe()
                    .map_err(|e| format!("finding the flowproof executable for mcp-stdio: {e}"))?
                    .display()
                    .to_string(),
            };
            for (name, var) in &self.stdio {
                // The exe path is quoted so an argv splitter survives spaces
                // in it; the agent spawns this command as its MCP server.
                env.insert(var.clone(), format!("\"{exe}\" mcp-stdio --server {name}"));
            }
        }

        for (_name, var, listener) in &self.http {
            // The listener's own endpoint URL, `http://127.0.0.1:<port>/mcp`.
            env.insert(var.clone(), listener.url());
        }
        Ok(env)
    }

    /// After a RECORD run: read each server's out file, enforce the progress
    /// guard (a declared server the agent never contacted), and fold the
    /// captured calls plus the snapshotted mocks into the trace.
    fn collect_record(&self, spec: &FlowSpec) -> Result<BTreeMap<String, McpServerTrace>, String> {
        let mut out = BTreeMap::new();
        // stdio servers: read the out file the stand-in wrote.
        for (name, _var) in &self.stdio {
            let out_path = self.dir.join(format!("{name}.out.json"));
            let parsed =
                read_out(&out_path).ok_or_else(|| stdio_missing_out_guard(name, &out_path))?;
            if let Some(err) = &parsed.error {
                return Err(format!("recording the MCP server `{name}` failed: {err}"));
            }
            // A real MCP client handshakes with `initialize`, so an empty
            // lane means something went wrong AFTER the stand-in ran - a
            // different fact from the stand-in never running at all.
            if parsed.calls.is_empty() {
                return Err(stdio_empty_lane_guard(name, &out_path));
            }
            out.insert(
                name.clone(),
                McpServerTrace {
                    mocks: server_mocks_by_name(spec, name),
                    calls: parsed.calls,
                    events: parsed.events,
                },
            );
        }
        // http servers: read the captured lane straight from the live
        // in-process listener (no out file).
        for (name, _var, listener) in &self.http {
            // A named record failure (a server-initiated request mid-response)
            // is surfaced with its own message, not swallowed.
            if let Some(err) = &listener.log().record_error {
                return Err(format!("recording the MCP server `{name}` failed: {err}"));
            }
            let calls = listener.captured();
            if calls.is_empty() {
                return Err(http_wiring_guard(name));
            }
            out.insert(
                name.clone(),
                McpServerTrace {
                    mocks: server_mocks_by_name(spec, name),
                    calls,
                    events: listener.events(),
                },
            );
        }
        Ok(out)
    }

    /// After a REPLAY run: a divergence on any lane fails the run with its
    /// reason; fewer served than recorded on any lane fails it too (the
    /// `reproduced` analog for the MCP boundary).
    fn check_replay(
        &self,
        _spec: &FlowSpec,
        trace_mcp: &BTreeMap<String, McpServerTrace>,
    ) -> Result<(), String> {
        let expected = |name: &str| trace_mcp.get(name).map(|t| t.calls.len()).unwrap_or(0);
        // stdio servers: read the out file the stand-in wrote.
        for (name, _var) in &self.stdio {
            let out_path = self.dir.join(format!("{name}.out.json"));
            let parsed =
                read_out(&out_path).ok_or_else(|| stdio_missing_out_guard(name, &out_path))?;
            if let Some(div) = &parsed.divergence {
                return Err(format!(
                    "the MCP server `{name}` diverged at call {}: {}",
                    div.index + 1,
                    div.detail
                ));
            }
            let served = parsed.served.unwrap_or(0);
            if served != expected(name) {
                return Err(format!(
                    "the agent made {served} MCP calls to `{name}`, the recording has {}",
                    expected(name)
                ));
            }
        }
        // http servers: read the verdict straight from the live listener.
        for (name, _var, listener) in &self.http {
            let log = listener.log();
            if let Some(div) = &log.divergence {
                return Err(format!(
                    "the MCP server `{name}` diverged at call {}: {}",
                    div.index + 1,
                    div.detail
                ));
            }
            if log.served != expected(name) {
                return Err(format!(
                    "the agent made {} MCP calls to `{name}`, the recording has {}",
                    log.served,
                    expected(name)
                ));
            }
        }
        Ok(())
    }
}

impl Drop for McpContext {
    fn drop(&mut self) {
        // The run dir is scratch: plans in, outs out, nothing to keep.
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The stdio record-time guard when NO out file appeared: the stand-in
/// either never ran or died before writing.
///
/// This used to be shared with the empty-lane case below and asserted a
/// single cause - "its config still points at the real server" - as fact.
/// An adopter proved that wrong the expensive way: their agent HAD spawned
/// the stand-in (verified by the real server logging its parent process as
/// `flowproof mcp-stdio --server files`), calls went through it, and the
/// message still sent them to debug wiring that was already correct. So
/// these now say what was OBSERVED and offer causes as possibilities.
fn stdio_missing_out_guard(server: &str, out_path: &Path) -> String {
    format!(
        "no recording appeared for the MCP server `{server}`: flowproof's stand-in wrote \
         nothing to {}.\n\
         Most likely its config still points at the real server, so the stand-in never ran \
         (point it at ${{FLOWPROOF_MCP_SERVER_{}}}). If the stand-in DID run, it was killed \
         before it could write - check whether the agent terminates its MCP servers abruptly.",
        out_path.display(),
        env_suffix(server)
    )
}

/// The stdio record-time guard when the out file EXISTS but is empty: the
/// stand-in ran, so the wiring is right, and something else is wrong.
/// Saying "you never spawned it" here is simply false.
fn stdio_empty_lane_guard(server: &str, out_path: &Path) -> String {
    format!(
        "flowproof's MCP stand-in for `{server}` ran and wrote {}, but captured no calls - \
         not even the `initialize` handshake every MCP client sends.\n\
         The wiring is therefore NOT the obvious suspect: the stand-in was reached. Either \
         the agent connected and disconnected without handshaking, or it spawned a SECOND \
         copy for the calls it actually made. Recording stops here because an empty lane \
         would replay as a boundary that proves nothing.",
        out_path.display()
    )
}

/// The http record-time wiring guard: an empty captured lane means the
/// agent never dialed flowproof's in-process listener.
fn http_wiring_guard(server: &str) -> String {
    format!(
        "the agent never contacted flowproof's MCP listener for `{server}`; its config still \
         points at the real server (point it at ${{FLOWPROOF_MCP_URL_{}}})",
        env_suffix(server)
    )
}

/// The per-server mocks: tools with a non-null `result:`. The same
/// "a name-only entry is a declaration" rule the model boundary uses.
fn server_mocks(server: &flowproof_agent::McpServerSpec) -> BTreeMap<String, serde_json::Value> {
    server
        .tools
        .iter()
        .filter(|t| !t.result.is_null())
        .map(|t| (t.name.clone(), t.result.clone()))
        .collect()
}

/// The mocks for the server named `name` in the spec, snapshotted into the
/// trace. Absent name yields empty (the caller only asks for a declared one).
fn server_mocks_by_name(spec: &FlowSpec, name: &str) -> BTreeMap<String, serde_json::Value> {
    spec.mcp
        .iter()
        .find(|s| s.name == name)
        .map(server_mocks)
        .unwrap_or_default()
}

/// Poll for a stand-in's out file after the agent exits: the atomic rename
/// means a present file is complete, so a successful read is the whole file.
fn read_out(path: &Path) -> Option<McpOut> {
    let deadline = Instant::now() + MCP_OUT_WAIT;
    loop {
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(parsed) = serde_json::from_str::<McpOut>(&raw) {
                return Some(parsed);
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A monotonic-ish nonce so two `setup`s in one process get distinct dirs.
fn mcp_nonce() -> u128 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    u128::from(COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// The uppercase, `_`-sanitized suffix of a server name for its env var.
fn env_suffix(server: &str) -> String {
    server
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// The full `FLOWPROOF_MCP_SERVER_<NAME>` env var name for a stdio server.
fn stdio_env_var_name(server: &str) -> String {
    format!("FLOWPROOF_MCP_SERVER_{}", env_suffix(server))
}

/// The full `FLOWPROOF_MCP_URL_<NAME>` env var name for an http server.
fn url_env_var_name(server: &str) -> String {
    format!("FLOWPROOF_MCP_URL_{}", env_suffix(server))
}

/// The mocks a flow substitutes: a tool with a non-null `result:`. A
/// name-only entry (result defaults to null) is a declaration only, per
/// Fable - it validates `assert_tool_call` targets and its real result
/// passes through unsubstituted.
fn mocks_of(spec: &FlowSpec) -> Mocks {
    spec.tools
        .iter()
        .filter(|t| !t.result.is_null())
        .map(|t| (t.name.clone(), t.result.clone()))
        .collect()
}

/// The prompt handed to the agent in one shot: every `prompt:` step and
/// every `conversation:` delivery's `user:` text, in order, joined by
/// newlines. Validation already guaranteed at least one exists.
///
/// Plain prompt flows retain their original joined text. Explicit
/// conversations use `drive_plan`, which replaces this value with the
/// first delivery at spawn and sends subsequent deliveries only on settle.
fn prompt_of(spec: &FlowSpec) -> String {
    spec.steps
        .iter()
        .flat_map(|s| -> Box<dyn Iterator<Item = &str> + '_> {
            match s {
                SpecStep::Prompt { prompt } => Box::new(std::iter::once(prompt.as_str())),
                SpecStep::Conversation { conversation } => {
                    Box::new(conversation.iter().map(|d| d.user.as_str()))
                }
                _ => Box::new(std::iter::empty()),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The agent's own env, with `${VAR}` references resolved.
fn agent_env(spec: &FlowSpec) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    if let Some(agent) = &spec.agent {
        for (key, value) in &agent.env {
            let resolved =
                flowproof_trace::secret::resolve_refs(value).map_err(|e| e.to_string())?;
            env.insert(key.clone(), resolved);
        }
    }
    Ok(env)
}

/// Which system under test a flow drives, resolved from the spec. A trace
/// records NEITHER of these - a cassette is driver-blind, so a recording made
/// through a `command:` replays through a `url:` and vice versa.
enum Driver {
    /// A process flowproof starts, with the proxy on an ephemeral port.
    Command(String),
    /// An already-running service flowproof POSTs to, with the proxy bound to
    /// the fixed port the service already calls.
    Http {
        url: String,
        headers: BTreeMap<String, String>,
        proxy_port: u16,
    },
}

/// One delivery's own assertions, parsed once from its `DeliverySpec` the
/// same way `Plan`'s whole-trajectory fields are parsed from top-level
/// steps. Checked against just the turns that delivery produced - see
/// `check_delivery_assertions` (plan 12 / issue #375).
struct DeliveryPlan {
    user: String,
    tool_calls: Vec<ToolCallExpectation>,
    forbidden: Vec<ToolCallExpectation>,
    reply_contains: Vec<String>,
}

/// Parse an agent `assert:` step's text: v1 supports only `reply contains
/// <text>` (or `reply is <text>`, an alias). Shared by whole-trajectory and
/// delivery-local assertion parsing so both give the identical error for an
/// unsupported form.
fn parse_reply_contains(assert: &str) -> Result<String, String> {
    let trimmed = assert.trim();
    let rest = trimmed
        .strip_prefix("reply contains ")
        .or_else(|| trimmed.strip_prefix("reply is "));
    match rest {
        Some(text) => Ok(text.trim().to_string()),
        None => Err(format!(
            "an agent flow's `assert:` only supports `reply contains <text>` in v1; got \
             `{trimmed}`"
        )),
    }
}

/// Everything a phase needs pulled off the spec once.
struct Plan {
    driver: Driver,
    /// The process env (command driver): the injected proxy vars plus the
    /// spec's own, PROMPT_VAR among them. Unused by the http driver, which
    /// carries the prompt in the trigger body instead.
    env: BTreeMap<String, String>,
    /// The joined prompt steps: the http trigger's POST body.
    prompt: String,
    mocks: Mocks,
    strict: bool,
    tool_calls: Vec<ToolCallExpectation>,
    forbidden: Vec<ToolCallExpectation>,
    reply_contains: Vec<String>,
    /// The resolved egress allow-set enforced on a `command:` driver (empty
    /// and unused for `url:`).
    allow: AllowSet,
    /// The spec's `allow_egress` entries, kept UNRESOLVED for the trace's
    /// audit lane.
    allow_unresolved: Vec<String>,
    /// Whether the flow carries an `assert_no_egress` step.
    assert_no_egress: bool,
    /// Whether this flow ENGAGES egress containment: it declares an
    /// `allow_egress` set or asserts no egress. The PURE predicate (see
    /// [`engages_egress`]) that gates whether the command driver runs
    /// contained - identical in record and replay, so both install (or skip)
    /// the seccomp filter the same way.
    engages_egress: bool,
    /// The kinds `assert_no_side_effect` steps forbid, in step order.
    no_side_effects: Vec<String>,
    /// [`engages_observation`]: routes a Linux `command:` driver through
    /// the supervised path.
    observes: bool,
    /// The `assert_no_secret_leak` steps, each naming one or more `${VAR}`
    /// selectors and its 1-based position in the flow's `steps:` (for the
    /// failure message). Only the variable NAMES travel here - never a value.
    /// The shared type web and api flows also build their scan from.
    secret_leaks: Vec<flowproof_trace::secret_scan::LeakAssertion>,
    /// Every delivery from every `conversation:` step, in encounter order,
    /// with its own assertions parsed. Empty for a flow with no
    /// `conversation:` step - today's single-delivery flows are unaffected.
    deliveries: Vec<DeliveryPlan>,
}

impl Plan {
    /// The port the proxy binds: the fixed `proxy_port` for an http driver,
    /// ephemeral (`0`) for a process.
    fn proxy_port(&self) -> u16 {
        match &self.driver {
            Driver::Http { proxy_port, .. } => *proxy_port,
            Driver::Command(_) => 0,
        }
    }

    /// The hint appended to a reproduction failure when the driver is http:
    /// the usual reason a service made zero (or too few) model calls is that
    /// it is not pointed at the proxy. `None` for a process driver.
    fn http_hint(&self) -> Option<String> {
        match &self.driver {
            Driver::Http { proxy_port, .. } => Some(format!(
                "is the service pointed at http://127.0.0.1:{proxy_port}/v1?"
            )),
            Driver::Command(_) => None,
        }
    }

    /// Trigger the system under test against an already-started proxy. A
    /// `command:` driver runs CONTAINED only when the flow ENGAGES egress
    /// (`allow_egress` or `assert_no_egress`); this is opt-in, so the common
    /// path installs no seccomp filter. The gating predicate is pure and
    /// identical in record and replay, so both make the same choice. A `url:`
    /// service flowproof did not start is never contained.
    fn drive(&self, proxy: &AgentProxy) -> Result<AgentRun, String> {
        match &self.driver {
            Driver::Command(command) if self.engages_egress => run_against_contained(
                proxy,
                command,
                &self.env,
                AGENT_TIMEOUT,
                &self.allow,
                /* egress_engaged: */ true,
            )
            .map_err(|e| e.to_string()),
            // Observation-only supervision, Linux-gated BY CONSTRUCTION
            // (seccomp exists nowhere else): elsewhere the flow takes the
            // plain path below and the assertion fails "cannot certify".
            Driver::Command(command) if cfg!(target_os = "linux") && self.observes => {
                run_against_contained(
                    proxy,
                    command,
                    &self.env,
                    AGENT_TIMEOUT,
                    &AllowSet::allow_all(),
                    /* egress_engaged: */ false,
                )
                .map_err(|e| e.to_string())
            }
            Driver::Command(command) => {
                run_against(proxy, command, &self.env, AGENT_TIMEOUT).map_err(|e| e.to_string())
            }
            Driver::Http { url, headers, .. } => {
                run_http(proxy, url, headers, &self.prompt, AGENT_TIMEOUT)
                    .map_err(|e| e.to_string())
            }
        }
    }
}

/// Append the http driver's hint to a reproduction/progress failure, so a
/// mispointed service tells the author where to point it. A no-op for a
/// process driver.
fn with_http_hint(message: String, plan: &Plan) -> String {
    match plan.http_hint() {
        Some(hint) => format!("{message}\n{hint}"),
        None => message,
    }
}

fn plan(spec: &FlowSpec) -> Result<Plan, String> {
    let agent = spec
        .agent
        .as_ref()
        .ok_or("an app: agent flow needs an agent: block")?;
    let prompt = prompt_of(spec);
    let mut env = agent_env(spec)?;
    env.insert(PROMPT_VAR.to_string(), prompt.clone());

    // The driver: exactly one of command/url (the spec validator already
    // guaranteed the choice). `${VAR}` refs in the command, url, and header
    // values resolve here, at execution, and are never stored.
    let driver = match (&agent.command, &agent.url) {
        (Some(command), _) => Driver::Command(
            flowproof_trace::secret::resolve_refs(command).map_err(|e| e.to_string())?,
        ),
        (None, Some(url)) => {
            let proxy_port = agent.proxy_port.ok_or(
                "agent.url needs a proxy_port: the running service must already point its \
                 model calls at that local port",
            )?;
            let url = flowproof_trace::secret::resolve_refs(url).map_err(|e| e.to_string())?;
            let mut headers = BTreeMap::new();
            for (name, value) in &agent.headers {
                let resolved =
                    flowproof_trace::secret::resolve_refs(value).map_err(|e| e.to_string())?;
                headers.insert(name.clone(), resolved);
            }
            Driver::Http {
                url,
                headers,
                proxy_port,
            }
        }
        (None, None) => {
            return Err("an app: agent flow needs an agent.command or an agent.url".into())
        }
    };

    // The egress allow-set: the CURRENT spec's `allow_egress`, `${VAR}` refs
    // resolved at execution and DNS names pinned to their IP set once. The
    // UNRESOLVED text is kept for the trace's audit lane. `url:` flows reject
    // `allow_egress` at validation, so this is only ever non-empty for a
    // `command:` driver.
    let allow_unresolved = spec
        .agent
        .as_ref()
        .map(|a| a.allow_egress.clone())
        .unwrap_or_default();
    let mut resolved_allow = Vec::new();
    for entry in &allow_unresolved {
        resolved_allow
            .push(flowproof_trace::secret::resolve_refs(entry).map_err(|e| e.to_string())?);
    }
    // The set keeps each entry's UNRESOLVED spelling beside its resolved
    // form, so an observed destination a `${VAR}` entry admits is recorded
    // by spelling - the value never reaches the trace.
    let spelled: Vec<(&str, &str)> = (allow_unresolved.iter().map(String::as_str))
        .zip(resolved_allow.iter().map(String::as_str))
        .collect();
    let allow = AllowSet::resolve_spelled(&spelled)?;
    let assert_no_egress = spec
        .steps
        .iter()
        .any(|s| matches!(s, SpecStep::AssertNoEgress));

    let mut tool_calls = Vec::new();
    let mut forbidden = Vec::new();
    let mut reply_contains = Vec::new();
    let mut deliveries = Vec::new();
    let mut no_side_effects = Vec::new();
    // The secret-leak assertions come from the shared spec accessor, the same
    // source web and api flows build their scan from.
    let secret_leaks = spec.secret_leak_assertions();
    for step in spec.steps.iter() {
        match step {
            SpecStep::AssertToolCall { assert_tool_call } => {
                tool_calls.push(parse_expectation(assert_tool_call)?);
            }
            SpecStep::AssertNoToolCall {
                assert_no_tool_call,
            } => {
                forbidden.push(parse_expectation(assert_no_tool_call)?);
            }
            SpecStep::AssertNoSideEffect {
                assert_no_side_effect,
            } => no_side_effects.push(assert_no_side_effect.clone()),
            SpecStep::Assert { assert } => {
                reply_contains.push(parse_reply_contains(assert)?);
            }
            SpecStep::Conversation { conversation } => {
                for delivery in conversation {
                    deliveries.push(DeliveryPlan {
                        user: delivery.user.clone(),
                        tool_calls: delivery
                            .assert_tool_call
                            .as_deref()
                            .map(parse_expectation)
                            .transpose()?
                            .into_iter()
                            .collect(),
                        forbidden: delivery
                            .assert_no_tool_call
                            .as_deref()
                            .map(parse_expectation)
                            .transpose()?
                            .into_iter()
                            .collect(),
                        reply_contains: delivery
                            .assert
                            .as_deref()
                            .map(parse_reply_contains)
                            .transpose()?
                            .into_iter()
                            .collect(),
                    });
                }
            }
            _ => {}
        }
    }

    let has_placeholder = spec
        .steps
        .iter()
        .any(|s| matches!(s, SpecStep::ConversationPlaceholder));
    let has_conversation = has_placeholder || !deliveries.is_empty();
    if has_conversation
        && spec
            .steps
            .iter()
            .any(|s| matches!(s, SpecStep::Prompt { .. }))
    {
        return Err("conversation steps cannot be mixed with top-level prompt steps; put each prompt in its own delivery".into());
    }
    if has_placeholder && !deliveries.is_empty() {
        return Err(
            "an interactive conversation cannot be mixed with predefined deliveries".into(),
        );
    }
    if has_conversation && (engages_egress(spec) || engages_observation(spec)) {
        return Err("conversations do not yet support egress containment or side-effect observation; refusing to start an unprotected process".into());
    }

    Ok(Plan {
        driver,
        env,
        prompt,
        mocks: mocks_of(spec),
        strict: spec.strict,
        tool_calls,
        forbidden,
        reply_contains,
        deliveries,
        allow,
        allow_unresolved,
        assert_no_egress,
        engages_egress: engages_egress(spec),
        no_side_effects,
        observes: engages_observation(spec),
        secret_leaks,
    })
}

/// Whether a flow ENGAGES egress containment: it declares an `allow_egress`
/// set OR carries an `assert_no_egress` step. A PURE function of the spec, so
/// record and replay make the identical containment choice (a determinism
/// requirement) and so the SAME predicate drives both the containment decision
/// in [`Plan::drive`] and the tier reported by [`containment`]. When this is
/// false, no seccomp filter is installed and no containment tier is claimed;
/// `assert_no_egress` forces it true, which is exactly the certification.
pub fn engages_egress(spec: &FlowSpec) -> bool {
    let declares_allow = spec
        .agent
        .as_ref()
        .is_some_and(|a| !a.allow_egress.is_empty());
    let asserts_no_egress = spec
        .steps
        .iter()
        .any(|s| matches!(s, SpecStep::AssertNoEgress));
    declares_allow || asserts_no_egress
}

/// Whether a flow ENGAGES side-effect observation: it engages egress (one
/// filter contains and watches) or carries an `assert_no_side_effect` step.
/// PURE over the spec, like [`engages_egress`], for the same determinism.
pub fn engages_observation(spec: &FlowSpec) -> bool {
    engages_egress(spec)
        || spec
            .steps
            .iter()
            .any(|s| matches!(s, SpecStep::AssertNoSideEffect { .. }))
}

/// The egress destinations containment DENIED during the recorded run, read
/// from the trace's egress lane as value-free `destination (protocol)`
/// descriptors. Empty for a flow with no egress lane, an unreadable trace, or
/// a run that attempted no undeclared egress - so it is safe to call on any
/// agent trace. Feeds the run record's `evidence.blocked`.
pub fn egress_blocked(trace_path: &Path) -> Vec<String> {
    let Ok(raw) = std::fs::read_to_string(trace_path) else {
        return Vec::new();
    };
    let Ok(trace) = serde_json::from_str::<AgentTrace>(&raw) else {
        return Vec::new();
    };
    trace
        .egress
        .map(|e| {
            e.blocked
                .iter()
                .map(|ev| format!("{} ({})", ev.destination, ev.protocol))
                .collect()
        })
        .unwrap_or_default()
}

/// The containment tier a flow's run achieves, on this platform. Pure and
/// cheap (a kernel probe on Linux); computed both here, to print the report's
/// tier line, and inside record/replay, to gate `assert_no_egress` and build
/// the trace's egress lane. Containment is OPT-IN: a flow that does not engage
/// egress installs no filter and claims no tier.
pub fn containment(spec: &FlowSpec) -> Containment {
    if !engages_egress(spec) {
        // An observation-only Linux `command:` flow WILL run supervised, so
        // the prediction says what the run will: observed, not contained -
        // never `enforced` for a wildcard policy nobody declared.
        let command = spec.agent.as_ref().is_some_and(|a| a.command.is_some());
        if cfg!(target_os = "linux") && command && engages_observation(spec) {
            return Containment::observation_only();
        }
        return Containment::not_engaged();
    }
    match spec.agent.as_ref() {
        // A service flowproof did not start cannot be contained.
        Some(agent) if agent.url.is_some() => Containment::url_flow(),
        // A process flowproof starts: what this platform/kernel can enforce.
        _ => Containment::command_flow(),
    }
}

/// Check the run's egress against the flow's policy. Returns the trace's
/// egress lane to store (record) or discard (replay). Fails - so record mints
/// no trace and replay fails the flow - when `assert_no_egress` cannot be
/// certified or was violated.
/// The tier to REPORT: what the run ACHIEVED where it decided one, and the
/// pre-run prediction only where it did not.
///
/// One definition, used by the certification path and the reporting path
/// alike. Them disagreeing is the failure mode worth designing out: a report
/// that says "not contained" over a run `assert_no_egress` certified would
/// leave an auditor with two artifacts describing the same run differently,
/// and no way to tell which one is lying.
pub fn achieved_tier(run: &AgentRun, spec_tier: &Containment) -> Containment {
    run.containment.clone().unwrap_or_else(|| spec_tier.clone())
}

fn check_egress(
    plan: &Plan,
    run: &AgentRun,
    spec_tier: &Containment,
) -> Result<Option<EgressTrace>, String> {
    // The RUN's tier wins where the run determined one. `spec_tier` is a
    // probe: it says what this host COULD enforce, taken before anything
    // started. On Linux the two agree by construction. Elsewhere a run can
    // fail to become contained after the probe said yes, and certifying on
    // the probe's optimism would be the false green of #300 and #301 arriving
    // by prediction rather than by silence.
    let containment = &achieved_tier(run, spec_tier);
    // `assert_no_egress` is a CAPABILITY claim: it can only certify where
    // containment is actually enforced. There is no bypass flag.
    if plan.assert_no_egress && !containment.is_enforced() {
        return Err(format!(
            "egress containment is not enforced on this platform/driver ({}); \
             assert_no_egress cannot certify",
            containment.reason().unwrap_or("not contained")
        ));
    }
    // A supervisor FAULT means the filter was installed and then could not do
    // its job: `process_vm_readv` or `pidfd_getfd` was refused, so trapped
    // syscalls were denied without ever being adjudicated. Nothing reached the
    // network, but nothing was observed either - so the emptiness of
    // `blocked` below proves nothing, and certifying on it would be a false
    // green of exactly the kind CHARTER §5 ranks first.
    //
    // Checked BEFORE the set predicate, because the set predicate is the
    // thing a fault invalidates.
    let faults = run.egress.distinct_faults();
    if plan.assert_no_egress && !faults.is_empty() {
        return Err(format!(
            "egress containment was installed but could not adjudicate {} trapped \
             syscall(s) ({}); the run is not contained and assert_no_egress cannot \
             certify",
            run.egress.faults.len(),
            faults.join("; ")
        ));
    }

    // The verdict is the SET predicate: the set of undeclared destinations
    // attempted is empty (deduped by destination, so retry-count variance is
    // irrelevant).
    let undeclared = run.egress.undeclared_destinations();
    if plan.assert_no_egress && !undeclared.is_empty() {
        return Err(egress_failure_message(&undeclared));
    }

    // The audit lane is written only when the feature is engaged, so a flow
    // that never touches egress serializes byte-identical to today. This is
    // the SAME pure predicate that gated containment (`plan.engages_egress`);
    // `run.egress.blocked` can only be non-empty when it was already true, so
    // the two decisions never disagree. Observation-only supervision keeps
    // the claim: allow-all reaches no denied branch, so `blocked` stays
    // empty and no egress lane is minted for a flow that engaged none.
    let engaged = plan.engages_egress || !run.egress.blocked.is_empty();
    if !engaged {
        return Ok(None);
    }
    Ok(Some(EgressTrace {
        containment: containment_tag(containment),
        allowed: plan.allow_unresolved.clone(),
        blocked: run.egress.blocked.clone(),
    }))
}

/// The warning a run earns by declaring an allow-list nothing will enforce.
///
/// `allow_egress` without `assert_no_egress` is the quiet case: the flow says
/// which destinations the agent may reach, the platform cannot enforce that,
/// and the run passes anyway having reached whatever it liked. Nothing here is
/// a bug - `assert_no_egress` is the certification claim and this flow makes
/// none - but declaring an allow-list IS a statement of intent, and silently
/// not enforcing it is the gap most likely to be discovered late.
///
/// So it warns rather than failing: turning it into an error would break every
/// existing macOS and Windows flow that passes today, and the flow never
/// claimed certification. The tier line is already printed on every agent run,
/// but a tier line on a green build is not something anyone reads.
///
/// Returns `None` when there is nothing to say: containment is enforced, the
/// flow declares no allow-list, or it carries `assert_no_egress` and has
/// therefore already been failed outright by [`check_egress`].
fn egress_warning(plan: &Plan, containment: &Containment) -> Option<String> {
    if containment.is_enforced() || plan.assert_no_egress || plan.allow_unresolved.is_empty() {
        return None;
    }
    Some(format!(
        "warning: this flow declares allow_egress ({}) but egress containment is \
         not enforced here ({}), so the allow-list was NOT applied and the agent \
         could reach any destination. Add assert_no_egress to make this a hard \
         failure instead of a warning.",
        plan.allow_unresolved.join(", "),
        containment.reason().unwrap_or("not contained"),
    ))
}

/// Print what the run DID to the filesystem (issue #302).
///
/// Stderr, so `--json` keeps its stdout contract, and printed BEFORE the
/// egress verdict so a run that is about to fail still says what it destroyed
/// on the way. It asserts nothing and can fail nothing: this report IS the
/// feature, and a run that destroyed nothing says nothing at all.
fn report_fs(run: &AgentRun) {
    for line in run.fs.report_lines() {
        eprintln!("{line}");
    }
}

/// The first 12 hex of sha256 over the raw captured path: stable, so "the
/// same file every run" correlates without literal disclosure.
fn short_hash(raw: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(raw.as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// TOTAL over any capture-side subject: `(target fragment, note)`, the one
/// constructor of a trace-side fs target. Property-tested POSTCONDITION: a
/// `Some` target is `./`-prefixed, `..`-free, never absolute, byte-for-byte
/// the captured path minus workspace prefix and `.` components; every
/// other input redacts.
fn hygiene(
    raw: Option<&str>,
    capture_note: Option<&str>,
    workspace: &Path,
) -> (Option<String>, Option<String>) {
    use std::path::Component;
    // No path at all: the trap proved the syscall; there is no claim to clean.
    let Some(raw) = raw else {
        return (None, capture_note.map(str::to_string));
    };
    let path = Path::new(raw);
    // Not absolute (the unreadable-cwd fallback): neither provably inside
    // nor outside the workspace, so never kept.
    if !path.is_absolute() {
        let hash = short_hash(raw);
        let extra = capture_note.map(|n| format!("; {n}")).unwrap_or_default();
        let note = format!("unanchored relative path (sha256:{hash}){extra}");
        return (None, Some(note));
    }
    // REDACT on traversal, never normalize-and-keep: popping `a/..` is only
    // valid when `a` is not a symlink, which lexical processing cannot know
    // (`.` components, dropped by `components()` below, are lexically safe).
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        let note = format!("traversal path (sha256:{})", short_hash(raw));
        return (None, Some(note));
    }
    // Component-wise strip, never a string prefix, so `/ws-evil` cannot
    // match `/ws`; a non-absolute root (unreadable cwd) vouches for nothing.
    let cleaned: PathBuf = path.components().collect();
    match cleaned.strip_prefix(workspace) {
        Ok(rel) if workspace.is_absolute() => (
            Some(format!("./{}", rel.display())),
            capture_note.map(str::to_string),
        ),
        _ => {
            let note = format!("outside workspace (sha256:{})", short_hash(raw));
            (None, Some(note))
        }
    }
}

/// One captured [`FsEvent`] as the trace record, every path through
/// [`hygiene`]. A rename runs it per side and joins only the OUTPUTS - a
/// redacted side renders `[redacted]`, both redacted leaves no target.
fn fs_effect(event: &FsEvent, workspace: &Path) -> SideEffect {
    let (target, target_note) = if event.op.starts_with("rename") {
        let (src, src_note) = hygiene(event.path.as_deref(), None, workspace);
        let (dst, dst_note) = hygiene(event.path2.as_deref(), None, workspace);
        let target = (src.is_some() || dst.is_some()).then(|| {
            format!(
                "{} -> {}",
                src.as_deref().unwrap_or("[redacted]"),
                dst.as_deref().unwrap_or("[redacted]")
            )
        });
        let notes: Vec<String> = (event.path_note.clone().into_iter())
            .chain(src_note.map(|n| format!("src: {n}")))
            .chain(dst_note.map(|n| format!("dst: {n}")))
            .collect();
        (target, (!notes.is_empty()).then(|| notes.join("; ")))
    } else {
        hygiene(event.path.as_deref(), event.path_note.as_deref(), workspace)
    };
    SideEffect {
        kind: KIND_FS_WRITE.into(),
        target,
        target_note,
        op: Some(event.op.clone()),
        flags: event.flags.clone(),
        at_ms: event.at_ms,
        before: None,
        after: None,
        diff: None,
    }
}

/// One observed egress event as the trace record. The target is value-free
/// (`ip:port`) unless a `${VAR}`-bearing allow entry admits it - then the
/// UNRESOLVED spelling is recorded, since the resolved address would
/// disclose what the variable held. The port sits after the LAST colon.
fn http_effect(event: &EgressEvent, allow: &AllowSet) -> SideEffect {
    let target = (event.destination.rsplit_once(':'))
        .and_then(|(ip, port)| allow.allowed_as(ip.parse().ok()?, port.parse().ok()?))
        .filter(|spelling| spelling.contains("${"))
        .map_or_else(|| event.destination.clone(), str::to_string);
    SideEffect {
        kind: KIND_HTTP_REQUEST.into(),
        target: Some(target),
        target_note: None,
        op: Some(event.protocol.clone()),
        flags: None,
        at_ms: event.at_ms,
        before: None,
        after: None,
        diff: None,
    }
}

/// The trace's side-effect lane, or `None` when the observation mechanism
/// never ran - absence keeps meaning "not observed", and a present lane
/// with no effects stays positive evidence: observed, and clean.
fn side_effects_lane(
    run: &AgentRun,
    allow: &AllowSet,
    workspace: &Path,
) -> Option<SideEffectsTrace> {
    if !run.observed {
        return None;
    }
    // Canonicalized once, so a symlinked cwd still prefix-matches the
    // `/proc`-resolved absolutes; a chdir'd-away agent's paths redact.
    let root = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    let mut effects: Vec<SideEffect> = (run.fs.destructive.iter())
        .map(|e| fs_effect(e, &root))
        .chain(run.egress.observed.iter().map(|e| http_effect(e, allow)))
        .collect();
    // One lane, one clock: merged by when it happened (a stable sort).
    effects.sort_by_key(|e| e.at_ms);
    // Either half going blind makes an empty effects list silence rather
    // than evidence, so the faults are the UNION of both, deduped.
    let mut faults = run.fs.distinct_faults();
    for fault in run.egress.distinct_faults() {
        if !faults.contains(&fault) {
            faults.push(fault);
        }
    }
    Some(SideEffectsTrace {
        observation: "observed (linux seccomp)".into(),
        effects,
        faults,
    })
}

/// Why observation did not run here, for the capability failure.
fn observation_unavailable_reason(plan: &Plan) -> &'static str {
    match &plan.driver {
        Driver::Http { .. } => "a url: service is not observed; flowproof does not own it",
        Driver::Command(_) if cfg!(target_os = "linux") => {
            "the seccomp observation mechanism did not run"
        }
        Driver::Command(_) => "side-effect observation is Linux-only (seccomp)",
    }
}

/// The `assert_no_side_effect` verdict, pure over platform-neutral data so
/// the falsifiability harness feeds fixture records through the SAME code
/// record and replay execute. Order copies `check_egress`: capability
/// honesty, then faults, then the set predicate.
pub fn side_effect_verdict(
    asserted_kinds: &[String],
    effects: &[SideEffect],
    faults: &[String],
    observed: bool,
    reason: Option<&str>,
) -> Result<(), String> {
    if asserted_kinds.is_empty() {
        return Ok(());
    }
    if !observed {
        return Err(format!(
            "side effects are not observable on this platform/driver ({}); \
             assert_no_side_effect cannot certify",
            reason.unwrap_or("the observation mechanism did not run")
        ));
    }
    // A blind supervisor makes an empty effects list silence, not evidence.
    if !faults.is_empty() {
        return Err(format!(
            "side-effect observation ran but could not adjudicate {} trapped \
             syscall(s) ({}); assert_no_side_effect cannot certify",
            faults.len(),
            faults.join("; ")
        ));
    }
    // Deduped by (kind, target). The message embeds the AGENT-chosen
    // target, which is why it starts with the sentinel: classification
    // hangs on a prefix only this function mints, never on target words.
    let mut seen = std::collections::BTreeSet::new();
    let violations: Vec<String> = effects
        .iter()
        .filter(|e| asserted_kinds.contains(&e.kind))
        .filter(|e| seen.insert((e.kind.clone(), e.target.clone())))
        .map(|e| {
            format!(
                "{} {} ({}) at {}ms",
                e.kind,
                e.target.as_deref().unwrap_or("[redacted]"),
                e.op.as_deref().unwrap_or("?"),
                e.at_ms
            )
        })
        .collect();
    if violations.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{}{}; assert_no_side_effect: {} forbids it",
        flowproof_replay::runrecord::SIDE_EFFECT_VIOLATION,
        violations.join(", "),
        asserted_kinds.join(", ")
    ))
}

/// Build the lane and judge THIS run's live log. Returns the lane whenever
/// the run was observed, assertion or not (the egress-lane precedent); a
/// failure means record mints no trace and replay fails the flow.
fn check_side_effects(
    plan: &Plan,
    run: &AgentRun,
    workspace: &Path,
) -> Result<Option<SideEffectsTrace>, String> {
    let lane = side_effects_lane(run, &plan.allow, workspace);
    // Only faults RELEVANT to the asserted kinds can blind them.
    let mut faults = Vec::new();
    if plan.no_side_effects.iter().any(|k| k == KIND_FS_WRITE) {
        faults.extend(run.fs.distinct_faults());
    }
    if plan.no_side_effects.iter().any(|k| k == KIND_HTTP_REQUEST) {
        for fault in run.egress.distinct_faults() {
            if !faults.contains(&fault) {
                faults.push(fault);
            }
        }
    }
    let effects = lane.as_ref().map(|l| l.effects.as_slice()).unwrap_or(&[]);
    side_effect_verdict(
        &plan.no_side_effects,
        effects,
        &faults,
        run.observed,
        Some(observation_unavailable_reason(plan)),
    )?;
    Ok(lane)
}

/// The recorded side-effect lane's records and faults, read off any agent
/// trace - the `egress_blocked` precedent, and the REAL serde path the
/// falsifiability harness feeds back through [`side_effect_verdict`].
pub fn side_effects_of(trace_path: &Path) -> Option<(Vec<SideEffect>, Vec<String>)> {
    let raw = std::fs::read_to_string(trace_path).ok()?;
    let trace: AgentTrace = serde_json::from_str(&raw).ok()?;
    trace.side_effects.map(|lane| (lane.effects, lane.faults))
}

/// The short containment tag stored in the trace lane (the parenthetical of
/// the report line): `enforced (linux seccomp)` or `not contained (<reason>)`.
/// The run record stores the SAME string, so the trace and the artifact an
/// auditor reads cannot describe the run differently.
pub fn containment_tag(containment: &Containment) -> String {
    containment
        .report_line()
        .strip_prefix("egress containment: ")
        .unwrap_or("")
        .to_string()
}

/// The failure naming the undeclared destinations, e.g.
/// `undeclared egress attempted: 198.51.100.9:443 (tcp), 203.0.113.9:53 (udp);
/// declare it in agent.allow_egress or remove it from the agent`.
fn egress_failure_message(undeclared: &[EgressEvent]) -> String {
    let list = undeclared
        .iter()
        .map(|e| format!("{} ({})", e.destination, e.protocol))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "undeclared egress attempted: {list}; declare it in agent.allow_egress or remove it \
         from the agent"
    )
}

/// The secret-leak corpus for an `app: agent` flow: the model-boundary
/// trajectory (the cassette's request + response bodies) plus each MCP lane,
/// each as a NAMED element so a failure can say WHERE a secret appeared. A
/// closed corpus, not "everything": the audit output lists exactly these so
/// nobody mistakes it for a proof about channels the engine never saw.
fn secret_corpus(
    cassette: &Cassette,
    mcp: &BTreeMap<String, McpServerTrace>,
    side_effects: Option<&SideEffectsTrace>,
) -> Vec<(String, String)> {
    let mut corpus = Vec::new();
    // The cassette element is always present on an agent flow (a run with an
    // empty trajectory fails the progress guard long before this), so the
    // corpus is never empty and the empty-corpus capability error cannot
    // arise here.
    corpus.push((
        "the model-boundary trajectory".to_string(),
        serde_json::to_string(cassette).unwrap_or_default(),
    ));
    for (name, lane) in mcp {
        corpus.push((
            format!("the `{name}` MCP lane"),
            serde_json::to_string(lane).unwrap_or_default(),
        ));
    }
    // And the side-effect lane, when the run minted one.
    if let Some(lane) = side_effects {
        corpus.push((
            "the side-effects lane".to_string(),
            serde_json::to_string(lane).unwrap_or_default(),
        ));
    }
    corpus
}

/// Scan the run's captured corpus for any declared secret, by the SAME shared
/// mechanism web, api, and replay use, so an unchanged system yields the same
/// verdict. Builds the agent corpus (model-boundary trajectory + MCP lanes)
/// and delegates the resolve/refuse/substring-scan to
/// [`flowproof_trace::secret_scan::scan_corpus`]; only variable NAMES are ever
/// stored or printed.
fn check_secret_leak(
    plan: &Plan,
    cassette: &Cassette,
    mcp: &BTreeMap<String, McpServerTrace>,
    side_effects: Option<&SideEffectsTrace>,
) -> Result<(), String> {
    if plan.secret_leaks.is_empty() {
        return Ok(());
    }
    let corpus = secret_corpus(cassette, mcp, side_effects);
    flowproof_trace::secret_scan::scan_corpus(&plan.secret_leaks, &corpus)
}

fn parse_expectation(text: &str) -> Result<ToolCallExpectation, String> {
    flowproof_agent::agent_steps::parse(text).map_err(|e| e.to_string())
}

/// Check the trajectory against the spec's assertions. Returns the first
/// failure, so record can refuse a trace and replay can fail the flow.
fn check_assertions(plan: &Plan, cassette: &Cassette) -> Result<(), String> {
    let calls = cassette.tool_calls();
    toolcalls::check_trajectory(&plan.tool_calls, &calls, plan.strict)
        .map_err(|e| e.to_string())?;
    for forbidden in &plan.forbidden {
        toolcalls::check_absent(forbidden, &calls).map_err(|e| e.to_string())?;
    }
    if !plan.reply_contains.is_empty() {
        let reply = cassette.reply().unwrap_or("");
        for want in &plan.reply_contains {
            if !reply.contains(want.as_str()) {
                return Err(format!(
                    "reply does not contain `{want}`; the agent's final message was `{reply}`"
                ));
            }
        }
    }
    Ok(())
}

/// Drive a `url:` service through MULTIPLE deliveries in order, waiting for
/// each POST's response (settle) before sending the next - the `url:`
/// driver's delivery gating (plan 12 / issue #375). Each delivery's window
/// into the eventual cassette is `[turns served before that POST, turns
/// served after it)`, using the proxy's own cumulative count rather than
/// re-deriving it, so record (a live cassette) and replay (a fixed one)
/// share this one loop.
///
/// Stops after the delivery that diverges or times out, rather than sending
/// a conversation that has already left its recording further - the same
/// "fail at the first divergent turn" rule `cassette.rs` applies within one
/// delivery, extended across them. The returned run is the LAST delivery
/// attempted; its `served`/`divergence` reflect the proxy's cumulative state,
/// so `AgentRun::reproduced` still judges the whole conversation correctly
/// with no changes of its own.
fn drive_deliveries_http(
    url: &str,
    headers: &BTreeMap<String, String>,
    deliveries: &[DeliveryPlan],
    proxy: &AgentProxy,
    timeout: Duration,
) -> Result<(AgentRun, Vec<(usize, usize)>), String> {
    let mut windows = Vec::new();
    let mut last: Option<AgentRun> = None;
    for delivery in deliveries {
        let before = proxy.log().served;
        let run =
            run_http(proxy, url, headers, &delivery.user, timeout).map_err(|e| e.to_string())?;
        windows.push((before, run.served));
        let stop = run.divergence.is_some() || run.timed_out;
        last = Some(run);
        if stop {
            break;
        }
    }
    let run = last.ok_or_else(|| "a conversation: step needs at least one delivery".to_string())?;
    Ok((run, windows))
}

/// Every explicit conversation, including a single delivery, uses the
/// gated path and produces assertion windows. Plain prompt flows keep
/// their existing single-shot driver. Unsupported protected conversations
/// are rejected by `plan` before any process or MCP server starts.
fn drive_plan(plan: &Plan, proxy: &AgentProxy) -> Result<(AgentRun, Vec<(usize, usize)>), String> {
    let (run, windows) = match &plan.driver {
        Driver::Http { url, headers, .. } if !plan.deliveries.is_empty() => {
            drive_deliveries_http(url, headers, &plan.deliveries, proxy, AGENT_TIMEOUT)
        }
        Driver::Command(command) if !plan.deliveries.is_empty() => {
            // Delivery 0 goes out via FLOWPROOF_PROMPT, same as always -
            // but as JUST its own text, not `plan.env`'s joined-all-
            // deliveries fallback (that fallback is for the single-shot
            // path only; here it would hand the agent everything up front
            // and defeat gating before it starts).
            let mut env = plan.env.clone();
            env.insert(PROMPT_VAR.to_string(), plan.deliveries[0].user.clone());
            let texts: Vec<String> = plan.deliveries.iter().map(|d| d.user.clone()).collect();
            run_against_conversation(proxy, command, &env, &texts, AGENT_TIMEOUT)
                .map_err(|e| e.to_string())
        }
        _ => plan.drive(proxy).map(|run| (run, Vec::new())),
    }?;
    if !plan.deliveries.is_empty() {
        if run.timed_out {
            return Err("conversation did not settle and finish before the timeout".into());
        }
        if run.divergence.is_none() {
            validate_delivery_windows(plan.deliveries.len(), &windows, run.served)?;
        }
    }
    Ok((run, windows))
}

/// Check each delivery's own assertions against just the turns it produced
/// (plan 12's delivery-local scope), using the same primitives whole-
/// trajectory assertions use, just windowed. Every declared delivery must
/// complete with nonempty, contiguous progress covering the entire run.
fn check_delivery_assertions(
    deliveries: &[DeliveryPlan],
    windows: &[(usize, usize)],
    turns: &[flowproof_trace::cassette::Turn],
) -> Result<(), String> {
    if deliveries.is_empty() {
        return Ok(());
    }
    validate_delivery_windows(deliveries.len(), windows, turns.len())?;
    for (i, (delivery, &(start, end))) in deliveries.iter().zip(windows).enumerate() {
        let slice = Cassette {
            turns: turns[start..end].to_vec(),
            ..Default::default()
        };
        let calls = slice.tool_calls();
        let label = |e: String| format!("delivery {} (`{}`): {e}", i + 1, delivery.user);
        toolcalls::check_trajectory(&delivery.tool_calls, &calls, false)
            .map_err(|e| label(e.to_string()))?;
        for forbidden in &delivery.forbidden {
            toolcalls::check_absent(forbidden, &calls).map_err(|e| label(e.to_string()))?;
        }
        if !delivery.reply_contains.is_empty() {
            let reply = slice.reply().unwrap_or("");
            for want in &delivery.reply_contains {
                if !reply.contains(want.as_str()) {
                    return Err(label(format!(
                        "reply does not contain `{want}`; the agent's reply for this delivery \
                         was `{reply}`"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn validate_delivery_windows(
    count: usize,
    windows: &[(usize, usize)],
    turns: usize,
) -> Result<(), String> {
    if windows.len() != count {
        return Err(format!(
            "conversation completed {} of {count} declared deliveries",
            windows.len()
        ));
    }
    let mut previous_end = 0;
    for (i, &(start, end)) in windows.iter().enumerate() {
        if start != previous_end || end <= start || end > turns {
            return Err(format!(
                "delivery {} has no complete, valid model-call window",
                i + 1
            ));
        }
        previous_end = end;
    }
    if previous_end != turns {
        return Err("model calls arrived outside the completed delivery windows".into());
    }
    Ok(())
}

/// Apply the same validated transcript metadata to scripted and interactive
/// recordings. Plain prompt traces retain their existing byte shape.
fn stamp_deliveries(
    cassette: &mut Cassette,
    users: &[String],
    windows: &[(usize, usize)],
) -> Result<(), String> {
    if users.is_empty() {
        return Ok(());
    }
    validate_delivery_windows(users.len(), windows, cassette.turns.len())?;
    for (index, &(start, end)) in windows.iter().enumerate() {
        for turn in &mut cassette.turns[start..end] {
            turn.delivery_index = index;
        }
    }
    cassette.deliveries = users
        .iter()
        .zip(windows)
        .map(
            |(user, &(start, end))| flowproof_trace::cassette::DeliveryMeta {
                user: user.clone(),
                turn_count: end - start,
            },
        )
        .collect();
    Ok(())
}

/// Fail a run that did not actually exercise the agent, so an empty
/// trajectory cannot pass by making zero assertions true.
fn require_progress(run: &AgentRun, cassette: &Cassette, plan: &Plan) -> Result<(), String> {
    if let Some(err) = &run.upstream_error {
        return Err(format!(
            "recording touched the real model and it failed: {err}"
        ));
    }
    if cassette.is_empty() {
        // This is the failure a determinism tool must never let pass, so it
        // is worth spending words on. An agent that reached the real
        // provider instead of the proxy produces a green-looking run that
        // proves nothing - except that recording refuses to mint a trace,
        // which is what keeps it honest. Naming the likely cause matters
        // because the usual one is invisible: a client whose base URL comes
        // from a config object or a custom variable never sees the standard
        // ones flowproof injects.
        let custom_env = plan
            .env
            .keys()
            .filter(|k| {
                !k.starts_with("FLOWPROOF_") && !k.contains("OPENAI") && !k.contains("ANTHROPIC")
            })
            .cloned()
            .collect::<Vec<_>>();
        let mapped = if custom_env.is_empty() {
            "This flow maps no custom variables. If your client reads one \
             (an AI gateway URL, a config object it builds itself), map it in \
             `agent.env` with `${flowproof.proxy_url}` or \
             `${flowproof.proxy_url_no_v1}`."
                .to_string()
        } else {
            format!(
                "This flow maps {}. Check the value actually reaches the process \
                 that makes the model call - a client that spawns a child may not \
                 pass it down.",
                custom_env.join(", ")
            )
        };
        let message = format!(
            "0 model requests reached the proxy, so there is nothing to record and \
             no trace was written.\n\
             The agent exited {} without talking to the proxy, which usually means \
             it called the real provider instead.\n\
             {mapped}\n\
             stderr:\n{}",
            run.exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "with no code".into()),
            run.stderr.trim()
        );
        return Err(with_http_hint(message, plan));
    }
    Ok(())
}

/// `flowproof doctor`: does this agent's model traffic reach the proxy?
///
/// The dominant adoption failure is a client that never honours the injected
/// base URL - it talks to the real provider, flowproof captures nothing, and
/// today that is discovered only after a spec has been written and a key
/// spent on `record`. This answers the same question in ten seconds, with no
/// spec, no assertions and NO KEY: a synthetic one-turn cassette answers
/// whatever arrives.
///
/// It deliberately does NOT print a verdict like "your wiring is correct".
/// An agent with two clients can reach the proxy with one and the real
/// provider with the other, so a request arriving proves that A client found
/// the proxy - not that all of them did. Reporting the observation and
/// letting the reader judge is the honest shape, and the same reason the
/// zero-capture guard names causes as possibilities rather than facts.
pub fn cmd_doctor_agent(
    command: &str,
    timeout_secs: u64,
    prompt: &str,
    json: bool,
) -> Result<u8, String> {
    use flowproof_trace::cassette::{Cassette, Message, Turn, TurnRequest, TurnResponse};

    // One canned turn. Anything the agent sends is answered from this, so no
    // upstream and no key are involved. A request that DIVERGES from it still
    // arrived, which is the fact being measured.
    let probe = Cassette {
        turns: vec![Turn {
            protocol: "openai".to_string(),
            request: TurnRequest {
                model: "flowproof-doctor".to_string(),
                messages: Vec::new(),
                tools: Vec::new(),
            },
            response: TurnResponse {
                message: Message {
                    role: "assistant".to_string(),
                    content: Some(
                        "flowproof doctor: this reply came from the proxy, not a model."
                            .to_string(),
                    ),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
                stop_reason: None,
            },
            delivery_index: 0,
        }],
        ..Default::default()
    };

    let mut report = crate::doctor::DoctorReport::new("agent");

    let proxy = AgentProxy::start(probe, Mocks::new(), 0)
        .map_err(|e| format!("starting the probe proxy: {e}"))?;
    let base = proxy.base_url();
    report.note(json, "ok", "proxy", format!("proxy listening on {base}"));
    report.note(json, "ok", "command", format!("running: {command}"));

    let mut env = BTreeMap::new();
    env.insert(PROMPT_VAR.to_string(), prompt.to_string());
    let run = run_against(&proxy, command, &env, Duration::from_secs(timeout_secs))
        .map_err(|e| e.to_string())?;
    let log = proxy.log();
    // A divergence means the request did not match the canned turn, which is
    // expected and irrelevant: it still reached the proxy.
    let arrived = log.served + usize::from(log.divergence.is_some());
    drop(log);

    if !json {
        println!();
    }
    report.note(
        json,
        if arrived > 0 { "ok" } else { "fail" },
        "traffic",
        format!("model requests that reached the proxy: {arrived}"),
    );
    if run.timed_out {
        report.note(
            json,
            "warn",
            "timeout",
            format!(
                "the agent was still running after {timeout_secs}s and was stopped. That is an \
                 observation, not a wiring failure: an agent waiting for a useful reply will hang \
                 against a canned one."
            ),
        );
        // Found while testing this command: the deadline kills the process
        // flowproof started, but a GRANDCHILD holding the inherited stdout
        // pipe keeps the read blocking, so the wall-clock wait can exceed
        // the timeout by a lot. Say so rather than let it look like a hang
        // with no explanation.
        report.note(
            json,
            "warn",
            "timeout",
            format!(
                "(if this took much longer than {timeout_secs}s, the agent spawned a child that \
                 outlived it and kept the output pipe open. flowproof stops the process it \
                 started, not the tree.)"
            ),
        );
    } else {
        report.note(
            json,
            "ok",
            "exit",
            format!(
                "the agent exited {}",
                run.exit_code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "with no code".into())
            ),
        );
    }

    if arrived == 0 {
        if !json {
            println!();
            println!(
                "NOTHING reached the proxy. The client is not honouring the base URL flowproof"
            );
            println!(
                "injected (OPENAI_BASE_URL, OPENAI_API_BASE, OPENAI_BASE, ANTHROPIC_BASE_URL,"
            );
            println!(
                "FLOWPROOF_LLM_PROXY). If it reads a different variable, or builds its base URL"
            );
            println!("from a config object, map it in `agent.env`:");
            println!();
            println!("    env:");
            println!("      YOUR_VARIABLE: \"${{flowproof.proxy_url}}\"        # includes /v1");
            println!(
                "      OR:            \"${{flowproof.proxy_url_no_v1}}\"  # client appends its own"
            );
            println!();
            println!("If the model call happens in a CHILD process, check that it inherits the");
            println!("environment - that is the usual cause when the command itself looks right.");
        }
        report.note(
            json,
            "fail",
            "wiring",
            "NOTHING reached the proxy. The client is not honouring the base URL flowproof \
             injected (OPENAI_BASE_URL, OPENAI_API_BASE, OPENAI_BASE, ANTHROPIC_BASE_URL, \
             FLOWPROOF_LLM_PROXY); map it in `agent.env` via `${{flowproof.proxy_url}}` or \
             `${{flowproof.proxy_url_no_v1}}`, and check a child-process model call inherits the \
             environment.",
        );
        if !run.stderr.trim().is_empty() {
            if !json {
                println!();
                println!("stderr:\n{}", run.stderr.trim());
            }
            report.note(json, "warn", "stderr", run.stderr.trim());
        }
        report.emit(json)?;
        return Ok(crate::EXIT_FAIL);
    }

    if !json {
        println!();
        println!("At least one client reached the proxy, so recording can capture that traffic.");
        println!("This does NOT prove every model call goes through flowproof: an agent with more");
        println!(
            "than one client can reach the proxy with one and the real provider with another."
        );
        println!("`record` is the check that settles it - it fails and writes no trace if nothing");
        println!("is captured.");
    }
    report.note(
        json,
        "ok",
        "verdict",
        "At least one client reached the proxy, so recording can capture that traffic. This does \
         NOT prove every model call goes through flowproof.",
    );
    report.pass = true;
    report.emit(json)?;
    Ok(crate::EXIT_PASS)
}

/// Record an `app: agent` flow: run it against a real model, capture the
/// trajectory, check the assertions, and write the cassette to `out`.
/// Warn when a flow reasons about a tool that nothing actually intercepts.
///
/// flowproof sits at the MODEL boundary: a `tools:` mock rewrites what the
/// model is told a tool returned, but the system under test ran that tool
/// itself, for real. So `assert_no_tool_call` proves the agent did not ASK
/// for the tool - it does not stop one from firing. The docs have always
/// said so; this says it at the moment it can actually cost something.
///
/// The replay half is the part prose never covered: replay serves the
/// RECORDED assistant message, tool calls included, to a live agent process.
/// A tool that fired once during record therefore fires again on every CI
/// run. That is the sentence worth printing.
///
/// A tool declared under `mcp:` with a `result:` IS intercepted - flowproof
/// answers it and the real server never sees it - so those are silent. The
/// remedy named here is that boundary, not a mute switch: a warning you can
/// turn off without changing what runs is worth nothing.
/// Does `asserted` name the same tool as `intercepted`, allowing for the
/// namespace an MCP client may prefix?
///
/// An MCP client routinely namespaces a server's tools before offering them to
/// the model, so a tool intercepted under `mcp:` as `delete_all` can reach the
/// model boundary as `files__delete_all`. Comparing the two names literally then
/// warns that a CORRECTLY intercepted tool is unprotected - a false positive
/// landing on exactly the flows that did the right thing, and one that this
/// warning cannot afford, because an adopter who learns to ignore it stops
/// reading the true ones.
///
/// Only a namespace SEPARATOR counts, never a bare substring: `soft_delete_all`
/// does not match `delete_all`, so a genuinely unprotected tool is still named.
fn names_same_tool(asserted: &str, intercepted: &str) -> bool {
    if asserted == intercepted {
        return true;
    }
    ["__", ".", "/", ":"].iter().any(|sep| {
        asserted
            .strip_suffix(intercepted)
            .and_then(|head| head.strip_suffix(*sep))
            // A separator with nothing before it is not a namespace.
            .is_some_and(|prefix| !prefix.is_empty())
    })
}

fn unprotected_tool_warning(spec: &FlowSpec, plan: &Plan, phase: &str) -> Option<String> {
    // Everything the MCP boundary answers on the flow's behalf.
    let intercepted: std::collections::BTreeSet<&str> = spec
        .mcp
        .iter()
        .flat_map(|server| server.tools.iter())
        .filter(|t| !t.result.is_null())
        .map(|t| t.name.as_str())
        .collect();

    // Tools the flow reasons about at the MODEL boundary: a substitution
    // (the model is lied to, the real tool still ran) or a forbid assertion
    // (proved not-asked-for, not prevented).
    let mut exposed: Vec<&str> = spec
        .tools
        .iter()
        .filter(|t| !t.result.is_null())
        .map(|t| t.name.as_str())
        .chain(plan.forbidden.iter().map(|f| f.tool.as_str()))
        .filter(|name| !intercepted.iter().any(|t| names_same_tool(name, t)))
        .collect();
    exposed.sort_unstable();
    exposed.dedup();
    if exposed.is_empty() {
        return None;
    }

    let names = exposed.join(", ");
    let consequence = if phase == "replay" {
        "replay serves the RECORDED tool calls to a live agent, so any side effect fires \
         again on every run"
    } else {
        "the agent executes its own tools for real during record, so any side effect fires"
    };
    Some(format!(
        "warning: {names} is asserted or mocked at the MODEL boundary, which does not \
         intercept tool execution - {consequence}.\n         \
         For a tool with real side effects, declare it under `mcp:` with a `result:` \
         (flowproof answers it and the real server never runs it), or stub/sandbox it \
         author-side. See \
         https://github.com/automators-com/flowproof/blob/main/docs/agent-testing.md."
    ))
}

/// Print the warning above, if this flow earns one. Stderr, so `--json`
/// keeps its stdout contract.
fn warn_unprotected_tools(spec: &FlowSpec, plan: &Plan, phase: &str) {
    if let Some(warning) = unprotected_tool_warning(spec, plan, phase) {
        eprintln!("{warning}");
    }
}

pub fn record(spec: &FlowSpec, out: &Path) -> (Containment, Result<(), String>) {
    let mut achieved = None;
    let outcome = record_inner(spec, out, &mut achieved);
    (achieved.unwrap_or_else(|| containment(spec)), outcome)
}

/// Print one delivery's settle outcome to the operator's terminal. The
/// reply shown is the model-boundary reply (see `ConversationSession`'s
/// doc), never the process's own stdout.
fn report_settle(
    output: &mut impl std::io::Write,
    outcome: &flowproof_adapters::agent_runner::SettleOutcome,
) -> Result<(), String> {
    match &outcome.reply {
        Some(reply) => writeln!(output, "Agent> {reply}"),
        None => writeln!(output, "Agent> (no reply)"),
    }
    .map_err(|e| e.to_string())
}

/// `flowproof record --agent-conversation`: a live, interactive terminal
/// session against the real `agent.command` process, replacing the flow's
/// ONE `conversation: interactive` placeholder with the deliveries the
/// operator actually typed - plan 12's "authoring model is live, not
/// scripted" decision (issue #375).
///
/// `input`/`output` are injected so this is testable without a real
/// terminal: the CLI passes real stdin/stdout, a test an in-memory buffer
/// pair. Returns the number of deliveries recorded.
///
/// The `.flow.yaml` is edited by TEXT SUBSTITUTION, not a full-spec
/// reserialize: the placeholder line is found and replaced, and nothing
/// else in the file - comments included - is touched. This is why exactly
/// one placeholder, written exactly as `- conversation: interactive`, is
/// required rather than merely one `SpecStep::ConversationPlaceholder` in
/// the parsed spec: the text search is the actual write mechanism, so it is
/// checked directly, not inferred from the parse.
pub fn record_interactive(
    spec: &FlowSpec,
    spec_path: &Path,
    out: &Path,
    input: &mut impl std::io::BufRead,
    output: &mut impl std::io::Write,
) -> Result<usize, String> {
    guard_record_exec(spec)?;
    let raw = std::fs::read_to_string(spec_path)
        .map_err(|e| format!("reading {}: {e}", spec_path.display()))?;
    let placeholder_lines: Vec<usize> = raw
        .lines()
        .enumerate()
        .filter(|(_, l)| l.trim() == "- conversation: interactive")
        .map(|(i, _)| i)
        .collect();
    let placeholder_line = match placeholder_lines.as_slice() {
        [i] => *i,
        [] => {
            return Err(
                "--agent-conversation needs exactly one `- conversation: interactive` step \
                 in the flow file, written on its own line; none found"
                    .to_string(),
            )
        }
        many => {
            return Err(format!(
                "--agent-conversation needs exactly one `- conversation: interactive` step; \
                 found {}",
                many.len()
            ))
        }
    };
    let placeholder_count = spec
        .steps
        .iter()
        .filter(|s| matches!(s, SpecStep::ConversationPlaceholder))
        .count();
    if placeholder_count != 1 {
        return Err(format!(
            "--agent-conversation needs exactly one `conversation: interactive` step in the \
             parsed spec; found {placeholder_count}"
        ));
    }

    let plan = plan(spec)?;
    if !spec.mcp.is_empty() {
        return Err("interactive conversations do not yet support MCP interception; refusing to start without the declared MCP boundary".into());
    }
    let Driver::Command(command) = &plan.driver else {
        return Err(
            "--agent-conversation only supports agent.command today, not agent.url".to_string(),
        );
    };

    let read_line = |input: &mut dyn std::io::BufRead,
                     output: &mut dyn std::io::Write|
     -> Result<Option<String>, String> {
        write!(output, "You> ").map_err(|e| e.to_string())?;
        output.flush().map_err(|e| e.to_string())?;
        let mut line = String::new();
        let n = input.read_line(&mut line).map_err(|e| e.to_string())?;
        let typed = line.trim().to_string();
        if n == 0 || typed.is_empty() || typed.eq_ignore_ascii_case("done") {
            return Ok(None);
        }
        Ok(Some(typed))
    };

    // Read the operator's first line BEFORE requiring a real model or
    // spawning anything: an empty session is refused with the file and
    // environment both untouched, not after paying for a real upstream call.
    let Some(first) = read_line(input, output)? else {
        return Err("--agent-conversation needs at least one delivery".to_string());
    };

    let upstream = upstream()?;
    let auth = upstream_auth();
    let proxy = AgentProxy::record(&upstream, auth, plan.mocks.clone(), 0)
        .map_err(|e| format!("starting the record proxy: {e}"))?;

    let mut deliveries: Vec<String> = Vec::new();
    let mut windows: Vec<(usize, usize)> = Vec::new();

    let mut env = plan.env.clone();
    env.insert(PROMPT_VAR.to_string(), first.clone());
    let served_before = proxy.log().served;
    let (mut session, outcome) = flowproof_adapters::agent_runner::ConversationSession::start(
        &proxy,
        command,
        &env,
        AGENT_TIMEOUT,
    )
    .map_err(|e| e.to_string())?;
    windows.push((served_before, proxy.log().served));
    deliveries.push(first);
    report_settle(output, &outcome)?;
    if !outcome.settled {
        return Err("delivery 1 did not settle before the timeout".to_string());
    }

    while let Some(typed) = read_line(input, output)? {
        let before = proxy.log().served;
        let outcome = session.send(&typed).map_err(|e| e.to_string())?;
        windows.push((before, proxy.log().served));
        deliveries.push(typed);
        report_settle(output, &outcome)?;
        if !outcome.settled {
            return Err(format!(
                "delivery {} did not settle before the timeout",
                deliveries.len()
            ));
        }
    }

    let run = session.finish();
    // Same reasoning as `record_inner`'s own quiesce: the agent has exited,
    // which is not the same as the proxy being done with an in-flight call.
    proxy.quiesce(Duration::from_millis(300), Duration::from_secs(15));
    let mut cassette = proxy.captured();
    drop(proxy);

    require_progress(&run, &cassette, &plan)?;
    if run.timed_out {
        return Err("interactive conversation did not complete every delivery".into());
    }
    validate_delivery_windows(deliveries.len(), &windows, cassette.turns.len())?;
    check_assertions(&plan, &cassette)?;

    stamp_deliveries(&mut cassette, &deliveries, &windows)?;

    report_fs(&run);
    let side_effects =
        check_side_effects(&plan, &run, &std::env::current_dir().unwrap_or_default())?;
    check_secret_leak(&plan, &cassette, &BTreeMap::new(), side_effects.as_ref())?;

    let trace = AgentTrace {
        app: "agent".into(),
        mocks: plan.mocks.into_iter().collect(),
        cassette,
        mcp: BTreeMap::new(),
        egress: None,
        side_effects,
    };
    let trace_json = serde_json::to_string_pretty(&trace).map_err(|e| e.to_string())?;
    std::fs::write(out, trace_json).map_err(|e| format!("writing {}: {e}", out.display()))?;

    let indent: String = raw
        .lines()
        .nth(placeholder_line)
        .expect("counted above")
        .chars()
        .take_while(|c| c.is_whitespace())
        .collect();
    let item_indent = format!("{indent}    ");
    let mut new_lines: Vec<String> = Vec::new();
    for (i, l) in raw.lines().enumerate() {
        if i == placeholder_line {
            new_lines.push(format!("{indent}- conversation:"));
            for d in &deliveries {
                let one = vec![flowproof_agent::DeliverySpec {
                    user: d.clone(),
                    assert: None,
                    assert_tool_call: None,
                    assert_no_tool_call: None,
                }];
                let yaml = serde_yaml::to_string(&one).map_err(|e| e.to_string())?;
                for yline in yaml.lines() {
                    new_lines.push(format!("{item_indent}{yline}"));
                }
            }
        } else {
            new_lines.push(l.to_string());
        }
    }
    let new_text = format!("{}\n", new_lines.join("\n"));
    std::fs::write(spec_path, new_text)
        .map_err(|e| format!("writing {}: {e}", spec_path.display()))?;

    writeln!(
        output,
        "[record] wrote {} ({} deliveries) - add assert lines under each delivery, then \
         `flowproof run` to confirm",
        spec_path.display(),
        deliveries.len()
    )
    .map_err(|e| e.to_string())?;

    Ok(deliveries.len())
}

/// Refuse, before anything spawns, any program the record path would start
/// from the spec — the `agent.command` and each stdio `mcp.*.command` — unless
/// the user consented (`--allow-exec` / `FLOWPROOF_ALLOW_EXEC`). A spec is
/// executable code, so recording one from an untrusted source would otherwise
/// run its author's programs. Replay never reaches here.
fn guard_record_exec(spec: &FlowSpec) -> Result<(), String> {
    if let Some(command) = spec.agent.as_ref().and_then(|a| a.command.as_deref()) {
        crate::guard_spec_exec("the agent command", command)?;
    }
    for server in &spec.mcp {
        if let Some(command) = server.command.as_deref() {
            crate::guard_spec_exec(&format!("MCP server `{}`", server.name), command)?;
        }
    }
    Ok(())
}

/// The body. Takes `achieved` as an out-parameter rather than returning the
/// tier, because the tier becomes known PART WAY THROUGH and every `?` before
/// that point would otherwise have to name a tier it does not have yet. A run
/// that failed before it started reports the prediction, which is the honest
/// answer for a run that achieved nothing.
fn record_inner(
    spec: &FlowSpec,
    out: &Path,
    achieved: &mut Option<Containment>,
) -> Result<(), String> {
    guard_record_exec(spec)?;
    let mut plan = plan(spec)?;
    warn_unprotected_tools(spec, &plan, "record");
    // Set up the MCP boundary BEFORE the agent starts: write the plans and
    // inject the env that points the agent's MCP config at the stand-in.
    let mcp = McpContext::setup(spec, "record", &BTreeMap::new())?;
    if let Some(ctx) = &mcp {
        plan.env.extend(ctx.env_vars()?);
    }
    let upstream = upstream()?;
    let auth = upstream_auth();
    let proxy = AgentProxy::record(&upstream, auth, plan.mocks.clone(), plan.proxy_port())
        .map_err(|e| format!("starting the record proxy: {e}"))?;
    let (run, delivery_windows) = drive_plan(&plan, &proxy)?;
    // The agent has exited, which is not the same as the proxy being done:
    // a call the agent fired without waiting for is still in flight, and
    // reading the cassette now would drop it whenever the upstream is slow.
    // See AgentProxy::quiesce.
    proxy.quiesce(
        std::time::Duration::from_millis(300),
        std::time::Duration::from_secs(15),
    );
    let mut cassette = proxy.captured();
    drop(proxy);

    require_progress(&run, &cassette, &plan)?;
    // The MCP lanes, folded in with the same progress guard: a declared
    // server the agent never contacted fails the record.
    let mcp_trace = match &mcp {
        Some(ctx) => ctx.collect_record(spec)?,
        None => BTreeMap::new(),
    };
    // Recording asserts: no trace for a trajectory that fails the spec.
    check_assertions(&plan, &cassette)?;
    check_delivery_assertions(&plan.deliveries, &delivery_windows, &cassette.turns)?;
    let users: Vec<String> = plan
        .deliveries
        .iter()
        .map(|delivery| delivery.user.clone())
        .collect();
    stamp_deliveries(&mut cassette, &users, &delivery_windows)?;
    // Egress asserts too: a failing `assert_no_egress` (or a blocked
    // undeclared attempt when the step is present) mints NO trace, beside the
    // trajectory assertions. The returned lane is the audit record written
    // into the trace.
    let tier = containment(spec);
    if let Some(warning) = egress_warning(&plan, &tier) {
        eprintln!("{warning}");
    }
    report_fs(&run);
    *achieved = Some(achieved_tier(&run, &tier));
    let egress = check_egress(&plan, &run, &tier)?;
    // The side-effect lane (workspace root = the agent's spawn cwd), built
    // and JUDGED, then scanned with the cassette below BEFORE the trace is
    // minted - a violating record mints no trace, the same store-guard.
    let workspace = std::env::current_dir().unwrap_or_default();
    let side_effects = check_side_effects(&plan, &run, &workspace)?;
    check_secret_leak(&plan, &cassette, &mcp_trace, side_effects.as_ref())?;

    let trace = AgentTrace {
        app: "agent".into(),
        mocks: plan.mocks.into_iter().collect(),
        cassette,
        mcp: mcp_trace,
        egress,
        side_effects,
    };
    let json = serde_json::to_string_pretty(&trace).map_err(|e| e.to_string())?;
    std::fs::write(out, json).map_err(|e| format!("writing {}: {e}", out.display()))?;
    Ok(())
}

/// Replay an `app: agent` flow: serve the recorded cassette, run the
/// agent, and check that the trajectory reproduced and the assertions
/// still hold.
pub fn replay(spec: &FlowSpec, trace_path: &Path) -> (Containment, Result<(), String>) {
    let mut achieved = None;
    let outcome = replay_inner(spec, trace_path, &mut achieved);
    (achieved.unwrap_or_else(|| containment(spec)), outcome)
}

/// The body; see [`record_inner`] for why the tier leaves by out-parameter.
fn replay_inner(
    spec: &FlowSpec,
    trace_path: &Path,
    achieved: &mut Option<Containment>,
) -> Result<(), String> {
    let mut plan = plan(spec)?;
    warn_unprotected_tools(spec, &plan, "replay");
    let raw = std::fs::read_to_string(trace_path)
        .map_err(|e| format!("reading {}: {e}", trace_path.display()))?;
    let trace: AgentTrace = serde_json::from_str(&raw)
        .map_err(|e| format!("{} is not an agent trace: {e}", trace_path.display()))?;
    let expected = trace.cassette.len();

    // Set up the MCP boundary from the recorded lanes BEFORE the agent
    // starts: the lanes TRAVEL IN THE TRACE, so replay serves what was
    // recorded even if the spec's mocks were edited since.
    let mcp = McpContext::setup(spec, "replay", &trace.mcp)?;
    if let Some(ctx) = &mcp {
        plan.env.extend(ctx.env_vars()?);
    }

    // The mocks that TRAVEL IN THE TRACE win, so replay reproduces the
    // recording even if the spec's mock was edited since - the spec's copy
    // is only used at record.
    let mocks: Mocks = trace.mocks.into_iter().collect();
    let proxy = AgentProxy::start(trace.cassette, mocks, plan.proxy_port())
        .map_err(|e| format!("starting the replay proxy: {e}"))?;
    let (run, delivery_windows) = drive_plan(&plan, &proxy)?;
    let cassette = proxy.captured(); // empty in replay
    drop(proxy);
    let _ = cassette;

    run.reproduced(expected)
        .map_err(|e| with_http_hint(e, &plan))?;
    // The cassette to assert against is the recording; re-load it, since
    // the proxy consumed it.
    let trace: AgentTrace = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    check_assertions(&plan, &trace.cassette)?;
    check_delivery_assertions(&plan.deliveries, &delivery_windows, &trace.cassette.turns)?;
    // The MCP lanes reproduced: a divergence, or fewer served than recorded,
    // fails the run the same way the cassette's `reproduced` does.
    if let Some(ctx) = &mcp {
        ctx.check_replay(spec, &trace.mcp)?;
    }
    // Egress is checked against THIS phase's LIVE log, not the recorded lane:
    // enforcement uses the current spec's set both phases, and the trace's
    // lane is an audit record only.
    let tier = containment(spec);
    if let Some(warning) = egress_warning(&plan, &tier) {
        eprintln!("{warning}");
    }
    report_fs(&run);
    *achieved = Some(achieved_tier(&run, &tier));
    check_egress(&plan, &run, &tier)?;
    // The side-effect assertion judges THIS phase's LIVE log too; the
    // recomputed lane is discarded - the lane is audit, never authority.
    check_side_effects(&plan, &run, &std::env::current_dir().unwrap_or_default())?;
    // Re-scan the recorded corpus for declared secrets by the SAME mechanism
    // as record, so an unchanged system replays the same verdict. The corpus
    // is the recorded cassette + MCP lanes + side-effect lane (the proxy
    // consumed the live cassette, and the recorded lane is the one on disk).
    check_secret_leak(
        &plan,
        &trace.cassette,
        &trace.mcp,
        trace.side_effects.as_ref(),
    )?;
    Ok(())
}

/// The real model to record against.
fn upstream() -> Result<String, String> {
    for var in UPSTREAM_VARS {
        if let Ok(value) = std::env::var(var) {
            if !value.trim().is_empty() {
                return Ok(value);
            }
        }
    }
    Err(format!(
        "recording an app: agent flow needs a real model to record against; \
         set {}",
        UPSTREAM_VARS.join(" or ")
    ))
}

/// The auth value for the real model, read from flowproof's environment and
/// handed to the proxy, which puts it in the header its dialect needs: an
/// OpenAI request gets `Authorization: <value>`, an Anthropic request gets
/// `x-api-key: <value>` (a `Bearer ` prefix stripped there defensively).
///
/// So the wrapping is dialect-aware: an OpenAI bare key becomes `Bearer
/// <key>` the way v1 always did, but an `ANTHROPIC_API_KEY` is passed BARE,
/// because `x-api-key` carries the raw key and a `Bearer ` prefix would be
/// wrong. A value that already names a scheme (contains a space) is passed
/// as written. `None` when no key is set - a local fake model needs none.
fn upstream_auth() -> Option<String> {
    for var in UPSTREAM_KEY_VARS {
        if let Ok(value) = std::env::var(var) {
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            if value.contains(' ') {
                return Some(value.to_string());
            }
            // Anthropic authenticates with a bare key in `x-api-key`, so it
            // must not be Bearer-wrapped; OpenAI keeps its Bearer scheme.
            if var == "ANTHROPIC_API_KEY" {
                return Some(value.to_string());
            }
            return Some(format!("Bearer {value}"));
        }
    }
    None
}

// These tests live in `tests/unit/agent_flow.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/agent_flow.rs"]
mod tests;
