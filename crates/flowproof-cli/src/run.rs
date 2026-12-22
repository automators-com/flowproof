//! `flowproof run <flow>`: replay one flow and report each step.

use crate::args::AuthorArg;
use crate::drivers::{replay_with_retries, ReplayOutput};
use crate::run_context::{
    apply_suite_context, apply_values_context, dereference_identity, run_hook, ValuesArgs,
};
use crate::run_record::{
    build_control_record, flow_record_from_report, rel, spec_dir, write_run_record,
};
use crate::suite_run::{run_suite_with_author, MissingTrace};
use crate::{
    agent_flow, default_trace_path, kept_browser_requested, suite_checkpoint, EXIT_FAIL, EXIT_PASS,
};
use flowproof_agent::FlowSpec;
use flowproof_replay::StepStatus;
use std::path::{Path, PathBuf};

pub(crate) struct RunOptions {
    pub(crate) trace: Option<PathBuf>,
    pub(crate) json: bool,
    pub(crate) retries: u8,
    /// `--from`/`--until`: replay part of one flow.
    pub(crate) from: Option<u32>,
    pub(crate) until: Option<u32>,
    pub(crate) missing: MissingTrace,
    pub(crate) author: AuthorArg,
    pub(crate) values: ValuesArgs,
    pub(crate) recording: flowproof_driver::RecordingOptions,
    pub(crate) recovery: suite_checkpoint::RecoveryArgs,
}

pub(crate) fn cmd_run(spec_path: &Path, options: RunOptions) -> Result<u8, String> {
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

pub(crate) fn step_detail_suffix(detail: &str) -> String {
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

#[cfg(test)]
#[path = "../tests/unit/run.rs"]
mod tests;
