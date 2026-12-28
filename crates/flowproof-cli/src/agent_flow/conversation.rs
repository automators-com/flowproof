//! Multi-delivery conversations: driving each delivery, its assertions, and the typed recording session.

use super::*;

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
pub(super) fn drive_deliveries_http(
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
pub(super) fn drive_plan(
    plan: &Plan,
    proxy: &AgentProxy,
) -> Result<(AgentRun, Vec<(usize, usize)>), String> {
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
pub(super) fn check_delivery_assertions(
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

pub(super) fn validate_delivery_windows(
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
pub(super) fn stamp_deliveries(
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

/// Print one delivery's settle outcome to the operator's terminal. The
/// reply shown is the model-boundary reply (see `ConversationSession`'s
/// doc), never the process's own stdout.
pub(super) fn report_settle(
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

// These tests live in `tests/unit/agent_flow/conversation.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/agent_flow/conversation.rs"]
mod tests;
