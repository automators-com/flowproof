//! `flowproof audit`: report which controls a suite's last run covered.

use crate::{EXIT_FAIL, EXIT_PASS};
use std::path::Path;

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

/// `flowproof audit <dir>`: render a suite's control-coverage map by READING
/// the persisted run record `flowproof run` wrote (never re-replaying). The
/// latest record by default, a specific one with `--run <id>`, or a cross-run
/// diff with `--since <run-id>`. Emitted as YAML (default) or JSON. When no
/// record exists, a clear error points the user at `run` rather than silently
/// re-replaying.
pub(crate) fn cmd_audit(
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
