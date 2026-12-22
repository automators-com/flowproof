//! Unit tests for `src/repair_loop.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

const FLOW: &str =
    "name: demo\napp: web\nurl: https://example.com\nsteps:\n  - Click \"Export to PDF\"\n";

fn patch(step_yaml: Option<&str>, engine_gap: Option<&str>) -> flowproof_agent::ProposedPatch {
    flowproof_agent::ProposedPatch {
        step_yaml: step_yaml.map(String::from),
        rationale: "the button is labelled Export".into(),
        engine_gap: engine_gap.map(String::from),
        widen_timeout_seconds: None,
    }
}

#[test]
fn a_model_sentence_keeps_one_full_stop_before_ours() {
    assert_eq!(without_full_stop("no such button."), "no such button");
    assert_eq!(without_full_stop("no such button.. "), "no such button");
    assert_eq!(without_full_stop("no such button"), "no such button");
}

/// The model saying a failure cannot be fixed does not end repair: the
/// flow runs again, and the note says why nothing changed.
#[test]
fn a_model_that_calls_the_failure_unfixable_still_gets_a_run() {
    let next = next_run(
        FLOW,
        "Click \"Export to PDF\"",
        Ok(patch(None, Some("no such button"))),
        &[],
    );
    assert_eq!(
        next,
        NextRun::Again {
            note: "AI says this can't be fixed in the flow: no such button".into()
        }
    );
}

#[test]
fn a_change_that_applies_is_run_as_a_change() {
    let next = next_run(
        FLOW,
        "Click \"Export to PDF\"",
        Ok(patch(Some("Click \"Export\""), None)),
        &[],
    );
    let NextRun::Changed { yaml, rationale } = next else {
        panic!("expected a change, got {next:?}");
    };
    assert!(yaml.contains("Click \"Export\""), "{yaml}");
    assert_eq!(rationale, "the button is labelled Export");
}

#[test]
fn a_change_back_to_a_version_already_run_is_run_unchanged() {
    let tried: serde_yaml::Value = serde_yaml::from_str(FLOW).expect("the test flow parses");
    let same = next_run(
        FLOW,
        "Click \"Export to PDF\"",
        Ok(patch(Some("Click \"Export to PDF\""), None)),
        &[tried],
    );
    assert_eq!(
        same,
        NextRun::Again {
            note: "AI proposed a change it had already tried".into()
        }
    );
}

#[test]
fn a_refused_change_or_a_failed_call_is_run_unchanged() {
    let check =
        "name: demo\napp: web\nurl: https://example.com\nsteps:\n  - assert: page shows Total 10\n";
    let refused = next_run(
        check,
        "page shows Total 10",
        Ok(patch(Some("assert: page shows Total 11"), None)),
        &[],
    );
    assert!(
        matches!(&refused, NextRun::Again { note } if note.starts_with("AI's change was refused")),
        "{refused:?}"
    );
    let failed = next_run(FLOW, "Click \"Export to PDF\"", Err("timeout".into()), &[]);
    assert_eq!(
        failed,
        NextRun::Again {
            note: "AI could not be asked for a fix: timeout".into()
        }
    );
}

/// A recording starts by clearing the last one's repair report, so a
/// report is always about the latest recording, and one that quoted the
/// screen does not stay beside a flow that has since recorded cleanly.
#[test]
fn a_new_recording_clears_the_last_ones_repair_report() {
    let dir = std::env::temp_dir().join("flowproof-stale-repair-report");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let out = dir.join("greet.trace.jsonl");
    let report = flowproof_agent::RepairReport {
        attempts: Vec::new(),
        outcome: flowproof_agent::RepairOutcome::Passed,
    };
    write_repair_report(&out, &report).expect("the report is written");
    assert!(dir.join("greet.repair.json").exists());
    // Another flow's report in the same folder is not this recording's to remove.
    let other = dir.join("other.repair.json");
    std::fs::write(&other, "{}").expect("another report");

    discard_repair_report(&out);
    assert!(!dir.join("greet.repair.json").exists());
    assert!(other.exists());
    // With nothing to remove it does nothing.
    discard_repair_report(&out);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_repair_prompt_names_each_passed_flow_step_once() {
    let step = |intent: &str| -> flowproof_trace::Step {
        serde_json::from_value(serde_json::json!({
            "id": "s0001",
            "intent": intent,
            "action": {"type": "click", "params": {}},
            "selectors": [],
            "sync": {"pre": [], "post": []},
            "artifacts": {},
        }))
        .expect("a minimal step")
    };
    assert_eq!(
        passed_intents(&[
            step("Fill in the email and continue"),
            step("Fill in the email and continue"),
            step("Save the profile"),
        ]),
        ["Fill in the email and continue", "Save the profile"]
    );
    assert!(passed_intents(&[]).is_empty());
}

#[test]
fn an_unset_repair_budget_keeps_the_default_of_three() {
    assert_eq!(RepairBudget::new(None).max_attempts, 3);
    assert_eq!(
        RepairBudget::new(Some(7)),
        RepairBudget {
            max_attempts: 7,
            used: 0
        }
    );
}
