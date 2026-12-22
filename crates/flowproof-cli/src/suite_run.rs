//! `flowproof run <folder>`: run every flow in a folder as one suite.

use crate::args::AuthorArg;
use crate::drivers::{record_driver, replay_with_retries, ReplayOutput};
use crate::run::RunOptions;
use crate::run_context::{
    apply_env_from, apply_suite_env, apply_values_context, run_hook, ValuesArgs,
};
use crate::run_record::{flow_record_from_report, write_run_record};
use crate::{
    agent_flow, config, default_trace_path, suite, suite_checkpoint, EXIT_ERROR, EXIT_FAIL,
    EXIT_PASS,
};
use flowproof_agent::FlowSpec;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Every `*.flow.yaml` under `dir`, recursively, in stable (sorted) order.
/// `.flowproof` artifact directories are skipped.
fn discover_specs(dir: &Path, found: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("reading {}: {e}", dir.display()))?;
    let mut entries: Vec<_> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == ".flowproof") {
                continue;
            }
            discover_specs(&path, found)?;
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".flow.yaml"))
        {
            found.push(path);
        }
    }
    Ok(())
}

/// Reorder discovered specs to honor the manifest's explicit `order`
/// (paths relative to the suite dir); unlisted specs keep their sorted
/// position, after the listed ones.
pub(crate) fn order_specs(specs: &mut [PathBuf], dir: &Path, order: &[String]) {
    if order.is_empty() {
        return;
    }
    let rank = |path: &PathBuf| -> usize {
        let rel = path.strip_prefix(dir).unwrap_or(path);
        order
            .iter()
            .position(|o| Path::new(o) == rel)
            .unwrap_or(order.len())
    };
    specs.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
}

/// What a suite run does with a spec whose trace was never recorded.
/// Adoption reality: a suite's specs land in review before their traces do
/// (37/38 in the first external consumer) — one traceless spec must not
/// hard-fail everyone by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MissingTrace {
    /// Report the flow as junit `skipped` with a reason (default).
    #[default]
    Skip,
    /// Record the missing trace first, then replay (`--record-missing`).
    Record,
    /// Hard error, pre-0.2.2 behavior (`--strict`).
    Error,
}

/// Record a spec in place (suite env already applied by the caller).
/// The core of `cmd_record` without its CLI rendering.
fn record_one(
    spec_path: &Path,
    out: &Path,
    manifest: &flowproof_agent::SuiteManifest,
    author: AuthorArg,
    recording: flowproof_driver::RecordingOptions,
) -> Result<flowproof_agent::RecordSummary, String> {
    let mut spec = FlowSpec::load(spec_path).map_err(|e| e.to_string())?;
    if spec.browser.is_none() {
        spec.browser = manifest.browser.clone();
    }
    // A directory run is a suite context, so a `session: <name>` resolves
    // against the manifest's identities (empty if none declared).
    spec.dereference_session(&manifest.identities, true)?;
    let fallback = author == AuthorArg::Auto
        && spec.has_plain_steps()
        && matches!(
            flowproof_agent::ConfiguredModel::from_env_result(),
            Ok(None)
        );
    let mut driver = record_driver(&spec)?;
    flowproof_agent::record_with_author_and_options(
        &spec,
        &mut driver,
        out,
        author.into(),
        recording,
    )
    .map_err(|e| {
        if fallback {
            format!(
                "no authoring model is configured; plain steps may use deterministic grammar fallback: {e}"
            )
        } else {
            e.to_string()
        }
    })
}

/// Run every recorded flow under `dir` as one suite: per-flow bundles as
/// usual, plus a merged `junit.xml` for CI, and a non-zero exit if ANY flow
/// fails. A failing flow does not stop the suite.
/// Record one flow as ERRORED and keep the suite going. A driver fault, an
/// unreadable trace or a failing seed hook is one flow's problem: before
/// this existed, the first such fault aborted the whole run and no merged
/// junit was written at all, so CI saw nothing (field report, round 3).
fn errored_flow(
    spec_path: &Path,
    name: &str,
    message: String,
    json: bool,
    flows: &mut Vec<serde_json::Value>,
    reports: &mut Vec<flowproof_replay::RunReport>,
) {
    let report = flowproof_replay::RunReport::errored(name, &message);
    if !json {
        println!("[ERROR] {name} ({message})");
    }
    flows.push(serde_json::json!({
        "spec": spec_path,
        "report": report,
        "report_path": null,
    }));
    reports.push(report);
}

/// Replay one agent flow inside a suite run, with the suite's hooks.
///
/// `Err` is a HARNESS fault (a failing seed or cleanup hook); the agent's own
/// verdict comes back as the inner `Result`, so a failing flow is a failing
/// flow rather than a broken suite. Cleanup runs whichever way replay went,
/// matching the ordering the step-replay path uses below.
fn run_agent_flow_in_suite(
    spec_path: &Path,
    spec: &FlowSpec,
    trace_path: &Path,
    manifest: &flowproof_agent::SuiteManifest,
    json: bool,
) -> Result<Result<(), String>, String> {
    if let Some(cmd) = &manifest.before_each {
        run_hook(cmd, spec_path, "before_each")?;
    }
    // The containment tier prints on every agent run, pass or fail - the
    // single-spec path does the same, and a suite must not hide it.
    let predicted = agent_flow::containment(spec);
    if !json {
        println!("{}", predicted.report_line());
    }
    let (tier, outcome) = agent_flow::replay(spec, trace_path);
    if !json && tier != predicted {
        println!("{}", tier.report_line());
    }
    if let Some(cmd) = &manifest.after_each {
        run_hook(cmd, spec_path, "after_each")?;
    }
    Ok(outcome)
}

pub fn run_suite(dir: &Path, json: bool, retries: u8, missing: MissingTrace) -> Result<u8, String> {
    run_suite_with_author(
        dir,
        RunOptions {
            trace: None,
            json,
            retries,
            from: None,
            until: None,
            missing,
            author: AuthorArg::Auto,
            values: ValuesArgs::default(),
            recording: flowproof_driver::RecordingOptions::default(),
            recovery: suite_checkpoint::RecoveryArgs::default(),
        },
    )
}

pub(crate) fn run_suite_with_author(dir: &Path, options: RunOptions) -> Result<u8, String> {
    let RunOptions {
        trace,
        json,
        retries,
        missing,
        author,
        values,
        recording,
        recovery,
        ..
    } = options;
    // Same fill-gaps-only seed `apply_suite_context` does for a single flow
    // (plans/001-credential-config.md, "How it reaches the flow") — this is
    // the other entry point that reaches a driver, and it built its own
    // manifest handling below without ever going through that chokepoint, so
    // the config file was invisible to every suite-mode `run`.
    config::seed_env();
    let mut specs = Vec::new();
    discover_specs(dir, &mut specs)?;
    if specs.is_empty() {
        return Err(format!("no *.flow.yaml specs under {}", dir.display()));
    }

    // An optional suite.yaml declares shared env and per-flow seed/cleanup
    // hooks — the sequencing a hand-written harness otherwise provides.
    let manifest = flowproof_agent::SuiteManifest::load_from_dir(dir)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    manifest.check_min_version(env!("CARGO_PKG_VERSION"))?;
    order_specs(&mut specs, dir, &manifest.order);
    suite::select_specs(&mut specs, dir, &manifest)?;
    suite_checkpoint::validate_mode(&recovery, &manifest, retries, missing, trace.as_deref())?;
    apply_env_from(&manifest, dir)?;
    apply_suite_env(&manifest);

    // Control-id uniqueness is a suite-level property, enforced at load: two
    // flows sharing a control id would corrupt the audit coverage map. Only
    // parseable specs are considered here; a spec that will not parse is
    // reported as one broken flow in the loop below.
    let loaded: Vec<(String, FlowSpec)> = specs
        .iter()
        .filter_map(|p| FlowSpec::load(p).ok().map(|s| (p.display().to_string(), s)))
        .collect();
    flowproof_agent::check_control_ids(loaded.iter().map(|(p, s)| (p.as_str(), s)))?;

    let mut reports: Vec<flowproof_replay::RunReport> = Vec::new();
    let mut flows = Vec::new();
    let mut checkpoint =
        suite_checkpoint::Checkpoint::open(dir, &specs, &manifest, &values, &recovery)?;
    let mut blocked = 0usize;
    let mut paused = false;
    for spec_path in &specs {
        if let Some(checkpoint) = checkpoint.as_ref() {
            if let Some(report) = checkpoint.completed(spec_path) {
                if !json {
                    println!(
                        "[RESUMED] {} (previously confirmed; not executed)",
                        report.name
                    );
                }
                flows.push(serde_json::json!({"spec": spec_path, "report": report, "report_path": null, "resumed": true}));
                reports.push(report.clone());
                checkpoint.restore_exports(spec_path);
                continue;
            }
        }
        if paused {
            blocked += 1;
            let report = flowproof_replay::RunReport::skipped(
                &spec_path.display().to_string(),
                "paused at the requested checkpoint boundary",
            );
            flows.push(
                serde_json::json!({"spec": spec_path, "report": report, "report_path": null}),
            );
            reports.push(report);
            continue;
        }
        if let Some(reason) = suite::blocked_reason(spec_path, dir, &manifest, &specs, &reports) {
            blocked += 1;
            let report =
                flowproof_replay::RunReport::skipped(&spec_path.display().to_string(), &reason);
            if !json {
                println!("[SKIP] {} ({reason})", report.name);
            }
            flows.push(
                serde_json::json!({"spec": spec_path, "report": report, "report_path": null}),
            );
            reports.push(report);
            continue;
        }
        let mut authoring = None;
        // The env-flag gate wins over everything (including --strict's
        // missing-trace error): a deliberately gated flow with no trace
        // is a skip, not a failure. Loading here also surfaces spec parse
        // errors for every suite member.
        let gated_spec = match FlowSpec::load(spec_path).map_err(|e| e.to_string()) {
            Ok(spec) => spec,
            // A spec that will not parse is one broken flow, not a broken
            // suite: record it and keep going.
            Err(e) => {
                errored_flow(
                    spec_path,
                    &spec_path.display().to_string(),
                    e,
                    json,
                    &mut flows,
                    &mut reports,
                );
                continue;
            }
        };
        let values_overlay = match apply_values_context(spec_path, &values) {
            Ok(overlay) => overlay,
            Err(e) => {
                errored_flow(
                    spec_path,
                    &gated_spec.name,
                    e,
                    json,
                    &mut flows,
                    &mut reports,
                );
                continue;
            }
        };
        if let Some(reason) = gated_spec.skip_reason() {
            let report = flowproof_replay::RunReport::skipped(&gated_spec.name, &reason);
            if !json {
                println!("[SKIP] {} ({reason})", report.name);
            }
            flows.push(serde_json::json!({
                "spec": spec_path,
                "report": report,
                "report_path": null,
            }));
            reports.push(report);
            continue;
        }
        let trace_path = default_trace_path(spec_path);
        if !trace_path.exists() {
            match missing {
                MissingTrace::Error => {
                    errored_flow(
                        spec_path,
                        &gated_spec.name,
                        format!(
                            "trace {} not found — run `flowproof record {}` first",
                            trace_path.display(),
                            spec_path.display()
                        ),
                        json,
                        &mut flows,
                        &mut reports,
                    );
                    continue;
                }
                MissingTrace::Record => {
                    if !json {
                        println!("[RECORD] {} (no trace yet)", spec_path.display());
                    }
                    match record_one(spec_path, &trace_path, &manifest, author, recording) {
                        Ok(summary) => {
                            if !json {
                                for decision in &summary.routing {
                                    println!(
                                        "  [AUTHOR {}] {}: {}",
                                        decision.route, decision.step, decision.intent
                                    );
                                    if let Some(warning) = &decision.warning {
                                        eprintln!("WARNING: step {}: {warning}", decision.step);
                                    }
                                }
                            }
                            authoring = Some(summary);
                        }
                        Err(e) => {
                            errored_flow(
                                spec_path,
                                &gated_spec.name,
                                e,
                                json,
                                &mut flows,
                                &mut reports,
                            );
                            continue;
                        }
                    }
                    // Fall through to the normal replay below.
                }
                MissingTrace::Skip => {
                    // The flow never ran: no hooks, no run bundle — just a
                    // visible skipped entry so coverage doesn't silently
                    // shrink.
                    let reason = format!(
                        "no trace recorded — flowproof record {}",
                        spec_path.display()
                    );
                    let report = flowproof_replay::RunReport::skipped(&gated_spec.name, &reason);
                    if !json {
                        println!("[SKIP] {} ({reason})", report.name);
                    }
                    flows.push(serde_json::json!({
                        "spec": spec_path,
                        "report": report,
                        "report_path": null,
                        "authoring": authoring,
                    }));
                    reports.push(report);
                    continue;
                }
            }
        }
        if let Some(checkpoint) = checkpoint.as_mut() {
            checkpoint.begin(spec_path)?;
        }
        // Agent flows replay their CASSETTE, not the step trace, exactly as
        // the single-spec path at `run_one` does.
        //
        // Without this branch the suite fell through to `load_trace` below,
        // which parses a UI trace one JSON object per line. An agent cassette
        // is a single `{app, mocks, cassette}` document, so every agent flow
        // in a directory run errored with "invalid trace line" - traces that
        // `flowproof record` had just written, and that `flowproof run <spec>`
        // replayed fine one at a time. Directory mode is what a suite and CI
        // invoke, so agent flows were effectively unrunnable there.
        if gated_spec.app.id() == "agent" {
            let started = Instant::now();
            match run_agent_flow_in_suite(spec_path, &gated_spec, &trace_path, &manifest, json) {
                Ok(outcome) => {
                    let report = flowproof_replay::RunReport::agent(
                        &gated_spec.name,
                        outcome.as_ref().err().map(String::as_str),
                        started.elapsed().as_millis() as u64,
                    );
                    if !json {
                        match &outcome {
                            Ok(()) => {
                                println!("[PASS] {} ({} ms)", report.name, report.duration_ms)
                            }
                            Err(why) => println!("[FAIL] {} — {why}", report.name),
                        }
                    }
                    // Agent flows produce no run bundle, so there is no
                    // per-flow result path - the suite record below still
                    // carries the verdict.
                    flows.push(serde_json::json!({
                        "spec": spec_path,
                        "report": report,
                        "report_path": null,
                    }));
                    reports.push(report);
                }
                // A hook fault is a harness fault, not a verdict about the
                // agent: same treatment every other flow's hook failure gets.
                Err(e) => {
                    errored_flow(
                        spec_path,
                        &gated_spec.name,
                        e,
                        json,
                        &mut flows,
                        &mut reports,
                    );
                }
            }
            continue;
        }
        // Seed before the flow; a failing hook fails the flow, not the run.
        if let Some(cmd) = &manifest.before_each {
            if let Err(e) = run_hook(cmd, spec_path, "before_each") {
                errored_flow(
                    spec_path,
                    &gated_spec.name,
                    e,
                    json,
                    &mut flows,
                    &mut reports,
                );
                continue;
            }
        }
        // The secret-leak scan is spec-driven (the trace stores no secret-leak
        // steps): replay re-observes the corpus and scans the same names.
        let secret_scan = flowproof_replay::SecretScan {
            assertions: gated_spec.secret_leak_assertions(),
        };
        let replayed = flowproof_replay::load_trace(&trace_path)
            .map_err(|e| e.to_string())
            // A fresh driver per flow: full isolation, like Playwright
            // contexts. A driver fault here ends THIS flow only.
            .and_then(|(header, _)| {
                replay_with_retries(
                    &trace_path,
                    &header,
                    retries,
                    if json {
                        ReplayOutput::Quiet
                    } else {
                        ReplayOutput::Human
                    },
                    &secret_scan,
                    recording,
                    &gated_spec.exports,
                    &gated_spec,
                    None,
                )
            });
        // Cleanup always runs, pass, fail or error.
        let cleanup = match &manifest.after_each {
            Some(cmd) => run_hook(cmd, spec_path, "after_each"),
            None => Ok(()),
        };
        // Replay first, cleanup second, and only then decide the outcome:
        // whichever failed, the cleanup has already run.
        let (report, run_dir, attempts, exported) =
            match replayed.and_then(|tuple| cleanup.map(|()| tuple)) {
                Ok(tuple) => tuple,
                Err(e) => {
                    errored_flow(
                        spec_path,
                        &gated_spec.name,
                        e,
                        json,
                        &mut flows,
                        &mut reports,
                    );
                    continue;
                }
            };
        let result_path = match report.write_into(&run_dir).map_err(|e| e.to_string()) {
            Ok(path) => path,
            Err(e) => {
                errored_flow(
                    spec_path,
                    &gated_spec.name,
                    e,
                    json,
                    &mut flows,
                    &mut reports,
                );
                continue;
            }
        };
        // A passing flow's exports become environment variables for the
        // flows that follow — how a value minted on one surface (an order
        // number off SAP's status bar) reaches a spec driving another (the
        // portal that must show it). Process-local, gone when the run ends.
        // The visible line names WHAT was exported, never what it held: a
        // captured value stays out of CI logs the same way it stays out of
        // the trace.
        if report.passed {
            if let Some(checkpoint) = checkpoint.as_mut() {
                checkpoint.complete(spec_path, &report, &exported)?;
                paused = recovery
                    .stop_after
                    .as_ref()
                    .is_some_and(|path| dir.join(path) == *spec_path);
            }
        }
        let export_names: Vec<&str> = exported.iter().map(|(n, _)| n.as_str()).collect();
        drop(values_overlay);
        if report.passed {
            for (name, value) in &exported {
                std::env::set_var(name, value);
            }
        }
        if !json {
            println!(
                "[{}] {} ({} ms){}{}",
                if report.passed { "PASS" } else { "FAIL" },
                report.name,
                report.duration_ms,
                if report.degraded { " DEGRADED" } else { "" },
                if attempts > 1 {
                    format!(" (after {attempts} attempts)")
                } else {
                    String::new()
                },
            );
            if report.passed && !export_names.is_empty() {
                println!("  [EXPORT] {}", export_names.join(", "));
            }
            if !report.passed {
                for step in report.steps.iter().filter(|s| s.detail.is_some()) {
                    println!(
                        "    [FAIL] {} {} — {}",
                        step.id,
                        step.intent,
                        step.detail.as_deref().unwrap_or("")
                    );
                }
            }
        }
        flows.push(serde_json::json!({
            "spec": spec_path,
            "report": report,
            "report_path": result_path,
            "authoring": authoring,
            // Names only, by the same rule as the [EXPORT] line.
            "exports": export_names,
        }));
        reports.push(report);
    }

    let junit_path = dir.join(".flowproof").join("suite-junit.xml");
    std::fs::create_dir_all(junit_path.parent().expect("suite dir has a parent"))
        .map_err(|e| e.to_string())?;
    std::fs::write(
        &junit_path,
        flowproof_replay::RunReport::suite_junit_xml(reports.iter()),
    )
    .map_err(|e| e.to_string())?;

    // The structured run record: every flow, folded with its control verdict,
    // read from the reports just produced (no re-replay). `flows` and `reports`
    // are pushed in lockstep, so they align 1:1; each flow's spec is looked up
    // for its `control:` block (a spec that would not parse has no control).
    let spec_by_path: std::collections::HashMap<&str, &FlowSpec> =
        loaded.iter().map(|(p, s)| (p.as_str(), s)).collect();
    let flow_records: Vec<flowproof_replay::FlowRecord> = flows
        .iter()
        .zip(&reports)
        // Resumed stages are historical evidence. Re-dating their passing
        // control verdicts would manufacture a fresh successful audit read.
        .filter(|(entry, _)| entry.get("resumed") != Some(&serde_json::Value::Bool(true)))
        .map(|(entry, report)| {
            let spec_path = entry
                .get("spec")
                .and_then(|v| v.as_str())
                .map(PathBuf::from)
                .unwrap_or_default();
            let spec = spec_by_path
                .get(spec_path.to_string_lossy().as_ref())
                .copied();
            flow_record_from_report(&spec_path, dir, spec, report)
        })
        .collect();
    if !flow_records.is_empty() {
        write_run_record(dir, flow_records);
    }

    let skipped = reports.iter().filter(|r| r.trace_id == "skipped").count();
    let errored = reports.iter().filter(|r| r.trace_id == "errored").count();
    let passed = reports.iter().filter(|r| r.passed).count() - skipped;
    let ran = reports.len() - skipped;
    let all_passed = blocked == 0 && reports.iter().all(|r| r.passed);
    if json {
        let payload = serde_json::json!({
            "flows": flows,
            "passed": all_passed,
            "skipped": skipped,
            "blocked": blocked,
            "errored": errored,
            "junit_path": junit_path,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "{}: {passed}/{ran} flows passed{}{} -> {}",
            if all_passed { "PASS" } else { "FAIL" },
            if skipped > 0 {
                format!(", {skipped} skipped")
            } else {
                String::new()
            },
            if errored > 0 {
                format!(", {errored} errored")
            } else {
                String::new()
            },
            junit_path.display()
        );
        if reports.iter().any(|r| r.degraded) {
            println!("DEGRADED: fallback selectors were needed in some flows — heal them");
        }
    }
    Ok(if errored > 0 {
        EXIT_ERROR
    } else if all_passed {
        EXIT_PASS
    } else {
        EXIT_FAIL
    })
}

#[cfg(test)]
#[path = "../tests/unit/suite_run.rs"]
mod tests;
