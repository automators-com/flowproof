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

mod trace;
use trace::*;
mod mcp;
use mcp::*;
mod plan;
use plan::*;
mod egress;
pub use egress::*;
mod side_effects;
pub use side_effects::*;
mod checks;
use checks::*;
mod conversation;
pub use conversation::*;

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

pub fn record(spec: &FlowSpec, out: &Path) -> (Containment, Result<(), String>) {
    let mut achieved = None;
    let outcome = record_inner(spec, out, &mut achieved);
    (achieved.unwrap_or_else(|| containment(spec)), outcome)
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
