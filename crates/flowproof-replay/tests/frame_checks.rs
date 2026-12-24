//! What the replayer reports for a check whose target sits inside an
//! iframe: the frame is missing, cross-origin, or reached and judged on
//! what is inside it. Each check carries `timeout_ms: 0`.

mod support;

use flowproof_replay::{run_trace, ReplayError, RunReport};
use serde_json::{json, Value};
use support::{check, failure, framed, step, web_trace, Frame, Page};

/// Replay one check of `#total` inside the iframe `pay`.
fn run_check(test: &str, expect: Value, frame: Option<Frame>) -> Result<RunReport, ReplayError> {
    let trace = web_trace(test, &[step("s1", check(expect), framed("pay", "#total"))]);
    let mut page = Page {
        frame,
        ..Page::default()
    };
    run_trace(&trace, &mut page).map(|(report, _)| report)
}

fn reason(test: &str, expect: Value, frame: Frame) -> String {
    let report = run_check(test, expect, Some(frame)).expect("replay runs");
    failure(&report)
}

fn ready(present: bool, text: &str) -> Frame {
    Frame::Ready {
        present,
        text: text.to_string(),
    }
}

#[test]
fn a_cross_origin_frame_ends_the_run_instead_of_passing() {
    let err = run_check(
        "frame-cross-origin",
        json!({"element_present": false, "timeout_ms": 0}),
        Some(Frame::CrossOrigin),
    )
    .expect_err("a cross-origin frame cannot be judged");
    assert!(
        err.to_string().contains("iframe 'pay' is cross-origin"),
        "{err}"
    );
}

#[test]
fn a_frame_that_never_appears_lists_the_frames_that_did() {
    let reason = reason(
        "frame-missing",
        json!({"element_present": true, "timeout_ms": 0}),
        Frame::Missing(vec!["ads".into()]),
    );
    assert!(
        reason.contains("iframe 'pay' was never found (iframes present: ads)"),
        "{reason}"
    );
}

#[test]
fn presence_inside_a_frame_is_judged_both_ways() {
    let report = run_check(
        "frame-present",
        json!({"element_present": true, "timeout_ms": 0}),
        Some(ready(true, "9.00")),
    )
    .expect("replay runs");
    assert!(report.passed, "{report:?}");

    let reason_absent = reason(
        "frame-never-appeared",
        json!({"element_present": true, "timeout_ms": 0}),
        ready(false, ""),
    );
    assert!(
        reason_absent
            .contains("expected '#total' inside iframe 'pay', but it never appeared there"),
        "{reason_absent}"
    );

    let reason_still = reason(
        "frame-still-there",
        json!({"element_present": false, "timeout_ms": 0}),
        ready(true, "9.00"),
    );
    assert!(
        reason_still
            .contains("expected '#total' to be gone from iframe 'pay', but it is still there"),
        "{reason_still}"
    );
}

#[test]
fn wrong_text_inside_a_frame_names_the_text_it_found() {
    let reason_wrong = reason(
        "frame-text-wrong",
        json!({"value_contains": "10.00", "timeout_ms": 0}),
        ready(true, "9.00"),
    );
    assert!(
        reason_wrong.contains("expected text '10.00' inside iframe 'pay', got '9.00'"),
        "{reason_wrong}"
    );

    let reason_negated = reason(
        "frame-text-negated",
        json!({"value_not_contains": "9.00", "timeout_ms": 0}),
        ready(true, "9.00"),
    );
    assert!(
        reason_negated.contains("expected no text '9.00' inside iframe 'pay', got '9.00'"),
        "{reason_negated}"
    );

    let reason_absent = reason(
        "frame-text-absent",
        json!({"value_contains": "10.00", "timeout_ms": 0}),
        ready(false, ""),
    );
    assert!(
        reason_absent.contains("'#total' was never found inside iframe 'pay'"),
        "{reason_absent}"
    );
}

#[test]
fn text_inside_a_frame_checked_against_a_variable_is_masked() {
    std::env::set_var("FLOWPROOF_FAILPATH_FRAME", "token-alpha");
    let reason = reason(
        "frame-text-masked",
        json!({"value_equals": "${FLOWPROOF_FAILPATH_FRAME}", "timeout_ms": 0}),
        ready(true, "token-beta"),
    );
    assert!(reason.contains("got '<masked>'"), "{reason}");
    assert!(!reason.contains("token-beta"), "{reason}");
}

#[test]
fn a_frame_check_naming_an_unset_variable_fails_by_name() {
    let reason = reason(
        "frame-unset",
        json!({"value_equals": "${FLOWPROOF_FAILPATH_UNSET_FRAME}", "timeout_ms": 0}),
        ready(true, "9.00"),
    );
    assert!(
        reason.contains("FLOWPROOF_FAILPATH_UNSET_FRAME"),
        "{reason}"
    );
}

#[test]
fn a_frame_check_with_nothing_to_compare_is_refused() {
    let reason = reason(
        "frame-unsupported",
        json!({"timeout_ms": 0}),
        ready(true, "9.00"),
    );
    assert!(
        reason.contains("unsupported iframe expectation"),
        "{reason}"
    );
}

#[test]
fn a_frame_that_could_never_be_probed_is_a_driver_error() {
    let trace = web_trace(
        "frame-dead",
        &[step(
            "s1",
            check(json!({"element_present": true, "timeout_ms": 0})),
            framed("pay", "#total"),
        )],
    );
    let mut page = Page {
        dead: true,
        ..Page::default()
    };
    let err = run_trace(&trace, &mut page).expect_err("a dead connection is an error");
    assert!(
        err.to_string().contains("underlying connection is closed"),
        "{err}"
    );
}
