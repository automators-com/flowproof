//! The other checks on a finished run: the secret-leak scan, the tool-call assertions and the progress guard.

use super::*;

/// The secret-leak corpus for an `app: agent` flow: the model-boundary
/// trajectory (the cassette's request + response bodies) plus each MCP lane,
/// each as a NAMED element so a failure can say WHERE a secret appeared. A
/// closed corpus, not "everything": the audit output lists exactly these so
/// nobody mistakes it for a proof about channels the engine never saw.
pub(super) fn secret_corpus(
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
pub(super) fn check_secret_leak(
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

/// Check the trajectory against the spec's assertions. Returns the first
/// failure, so record can refuse a trace and replay can fail the flow.
pub(super) fn check_assertions(plan: &Plan, cassette: &Cassette) -> Result<(), String> {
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

/// Fail a run that did not actually exercise the agent, so an empty
/// trajectory cannot pass by making zero assertions true.
pub(super) fn require_progress(
    run: &AgentRun,
    cassette: &Cassette,
    plan: &Plan,
) -> Result<(), String> {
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
pub(super) fn names_same_tool(asserted: &str, intercepted: &str) -> bool {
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

pub(super) fn unprotected_tool_warning(
    spec: &FlowSpec,
    plan: &Plan,
    phase: &str,
) -> Option<String> {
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
pub(super) fn warn_unprotected_tools(spec: &FlowSpec, plan: &Plan, phase: &str) {
    if let Some(warning) = unprotected_tool_warning(spec, plan, phase) {
        eprintln!("{warning}");
    }
}

// These tests live in `tests/unit/agent_flow/checks.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/agent_flow/checks.rs"]
mod tests;
