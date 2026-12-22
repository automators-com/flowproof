//! `flowproof record`: record one flow and report how it went.

use crate::args::AuthorArg;
use crate::drivers::record_driver;
use crate::exec_guard::guard_launch_exec;
use crate::record_checkpoint::{
    discard_checkpoint, keep_checkpoint, resume_steps, stuck_after, stuck_step,
};
use crate::repair_loop::{
    discard_repair_report, print_repair_report, run_repair_loop, write_repair_report, RepairBudget,
    RepairLoopOutcome,
};
use crate::run::{cmd_run, RunOptions};
use crate::run_context::{
    apply_suite_context, apply_values_context, dereference_identity, EnvOverlay, ValuesArgs,
};
use crate::suite_run::MissingTrace;
use crate::{agent_flow, default_trace_path, suite_checkpoint, EXIT_ERROR, EXIT_PASS};
use flowproof_agent::FlowSpec;
use std::path::{Path, PathBuf};

/// JSON rendering of a record failure for `--json` callers: always one
/// object, so a caller never has to scrape stderr for the reason. `error` is
/// the one-line message; `failure` names the step, the kind of failure, what
/// the app was showing and what to try. A clarification also keeps its
/// structured payload, which the driving agent acts on.
pub(crate) fn record_failure_json(err: &flowproof_agent::LocatedRecordError) -> serde_json::Value {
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
pub(crate) fn setup_failure_json(message: &str) -> serde_json::Value {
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
pub(crate) fn failure_kind(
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
pub(crate) fn failure_hint(kind: &str, screen: Option<&flowproof_driver::FailureScreen>) -> String {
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

pub(crate) struct RecordOptions {
    pub(crate) out: Option<PathBuf>,
    pub(crate) values: ValuesArgs,
    pub(crate) json: bool,
    pub(crate) author: AuthorArg,
    pub(crate) reuse: bool,
    pub(crate) resume: bool,
    pub(crate) note: Option<String>,
    pub(crate) verify: bool,
    pub(crate) recording: flowproof_driver::RecordingOptions,
    pub(crate) no_repair: bool,
    pub(crate) repair_attempts: Option<u8>,
    pub(crate) agent_conversation: bool,
    pub(crate) invent_data: bool,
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
pub(crate) fn stopped_for_missing_data(err: &flowproof_agent::LocatedRecordError) -> bool {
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
pub(crate) fn load_prepared_spec(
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

pub(crate) fn cmd_record(spec_path: &Path, options: RecordOptions) -> Result<u8, String> {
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
pub(crate) fn record_failure_result(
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

#[cfg(test)]
#[path = "../tests/unit/record.rs"]
mod tests;
