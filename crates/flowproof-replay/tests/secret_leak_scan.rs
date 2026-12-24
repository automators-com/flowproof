//! What a replay reports when the flow asserts that no secret leaks: a
//! secret that shows up on the page fails the run without being quoted, a
//! clean run passes, and a kind of app with nothing to scan is refused.

mod support;

use flowproof_replay::{run_trace_with_secret_scan, RunReport, SecretScan, StepStatus};
use flowproof_trace::secret_scan::LeakAssertion;
use serde_json::json;
use support::{action, header, step, web_trace, write_trace, Page};

fn scan_for(variable: &str) -> SecretScan {
    SecretScan {
        assertions: vec![LeakAssertion {
            step_index: 2,
            selectors: vec![format!("${{{variable}}}")],
        }],
    }
}

fn press_a() -> serde_json::Value {
    step("s1", action("press_key", json!({"key": "a"})), json!([]))
}

/// The scan's own entry in the report, which follows the recorded steps.
fn scan_result(report: &RunReport) -> &flowproof_replay::StepResult {
    report
        .steps
        .iter()
        .find(|step| step.id == "secret-leak-scan")
        .unwrap_or_else(|| panic!("the scan reported nothing: {report:?}"))
}

#[test]
fn a_secret_shown_on_the_page_fails_the_run_without_being_quoted() {
    std::env::set_var("FLOWPROOF_FAILPATH_LEAK", "s3cr3t-session-token");
    let trace = web_trace("leak-found", &[press_a()]);
    let mut page = Page {
        surface: "Signed in. Debug: s3cr3t-session-token".into(),
        ..Page::default()
    };
    let (report, _) =
        run_trace_with_secret_scan(&trace, &mut page, &scan_for("FLOWPROOF_FAILPATH_LEAK"))
            .expect("replay runs");

    assert!(!report.passed, "{report:?}");
    let scan = scan_result(&report);
    assert_eq!(scan.status, StepStatus::Failed);
    let detail = scan.detail.as_deref().unwrap_or_default();
    assert!(
        detail.contains("a declared secret appeared in the run output"),
        "{detail}"
    );
    assert!(detail.contains("${FLOWPROOF_FAILPATH_LEAK}"), "{detail}");
    assert!(!detail.contains("s3cr3t-session-token"), "{detail}");
}

#[test]
fn a_run_that_shows_no_secret_passes_the_scan() {
    std::env::set_var("FLOWPROOF_FAILPATH_KEPT", "s3cr3t-kept-out-of-sight");
    let trace = web_trace("leak-clean", &[press_a()]);
    let mut page = Page {
        surface: "Signed in.".into(),
        ..Page::default()
    };
    let (report, _) =
        run_trace_with_secret_scan(&trace, &mut page, &scan_for("FLOWPROOF_FAILPATH_KEPT"))
            .expect("replay runs");
    assert!(report.passed, "{report:?}");
}

#[test]
fn an_app_with_nothing_to_scan_is_refused_rather_than_passed() {
    std::env::set_var("FLOWPROOF_FAILPATH_UNSCANNED", "s3cr3t-nobody-can-see");
    let trace = write_trace(
        "leak-no-corpus",
        &[header(json!({"name": "calc", "adapter": "uia"})), press_a()],
    );
    let (report, _) = run_trace_with_secret_scan(
        &trace,
        &mut Page::default(),
        &scan_for("FLOWPROOF_FAILPATH_UNSCANNED"),
    )
    .expect("replay runs");

    assert!(!report.passed, "{report:?}");
    let detail = scan_result(&report).detail.clone().unwrap_or_default();
    assert!(
        detail.contains("assert_no_secret_leak cannot certify on an `app: calc` flow"),
        "{detail}"
    );
}
