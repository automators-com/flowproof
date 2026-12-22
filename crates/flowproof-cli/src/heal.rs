//! `flowproof heal`: propose a repair for a flow whose app changed.

use crate::args::AuthorArg;
use crate::drivers::record_driver;
use crate::record::{load_prepared_spec, record_failure_result};
use crate::run_context::ValuesArgs;
use crate::{config, default_trace_path, EXIT_FAIL, EXIT_PASS};
use flowproof_agent::FlowSpec;
use std::path::{Path, PathBuf};

pub(crate) fn cmd_heal(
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
pub(crate) fn cmd_heal_fallbacks(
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
pub(crate) fn only_steps(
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
pub(crate) fn cmd_heal_apply_proposal(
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

#[cfg(test)]
#[path = "../tests/unit/heal.rs"]
mod tests;
