//! The run record a run leaves behind: one entry per flow, with the
//! controls it exercised.

use crate::{agent_flow, default_trace_path};
use flowproof_agent::FlowSpec;
use std::path::{Path, PathBuf};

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
pub(crate) fn rel(dir: &Path, path: &Path) -> String {
    path.strip_prefix(dir).unwrap_or(path).display().to_string()
}

/// The suite directory containing a single spec, for a single-spec run's
/// record. `.` when the spec has no parent component.
pub(crate) fn spec_dir(spec_path: &Path) -> PathBuf {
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
pub(crate) fn build_control_record(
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
pub(crate) fn flow_record_from_report(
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
pub(crate) fn write_run_record(dir: &Path, flows: Vec<flowproof_replay::FlowRecord>) {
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

#[cfg(test)]
#[path = "../tests/unit/run_record.rs"]
mod tests;
