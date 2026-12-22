//! The repair loop of `flowproof record`: when a step fails, ask the
//! authoring model for a fix and try again, within a budget.

use crate::args::AuthorArg;
use crate::drivers::record_driver;
use crate::record::{load_prepared_spec, stopped_for_missing_data};
use crate::run_context::ValuesArgs;
use std::path::{Path, PathBuf};

pub(crate) enum RepairLoopOutcome {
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
pub(crate) struct RepairBudget {
    pub(crate) max_attempts: usize,
    pub(crate) used: usize,
}

impl RepairBudget {
    pub(crate) fn new(repair_attempts: Option<u8>) -> Self {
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
pub(crate) fn without_full_stop(text: &str) -> &str {
    text.trim_end().trim_end_matches('.')
}

/// What the loop runs after a failure, from the model's answer.
#[derive(Debug, PartialEq)]
pub(crate) enum NextRun {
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
pub(crate) fn next_run(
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
pub(crate) fn run_repair_loop(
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
pub(crate) fn passed_intents(steps: &[flowproof_trace::Step]) -> Vec<String> {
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

/// Remove the repair report an earlier recording of this flow left. Each
/// recording starts without one and writes its own only if repair runs, so
/// the report never describes a recording older than the latest. Best-effort:
/// a report that cannot be removed is stale, not a reason to stop recording.
pub(crate) fn discard_repair_report(out: &Path) {
    let _ = std::fs::remove_file(repair_report_path(out));
}

pub(crate) fn write_repair_report(
    out: &Path,
    report: &flowproof_agent::RepairReport,
) -> Result<(), String> {
    write_json_report(out, report)
}

fn write_json_report(out: &Path, report: &impl serde::Serialize) -> Result<(), String> {
    let path = repair_report_path(out);
    let json = serde_json::to_string_pretty(report).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

pub(crate) fn print_repair_report(report: &flowproof_agent::RepairReport) {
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

#[cfg(test)]
#[path = "../tests/unit/repair_loop.rs"]
mod tests;
