//! What the replayer reports when a run cannot start or a step around the
//! action goes wrong: a broken trace file, a header missing what its kind
//! of app needs, a screenshot that cannot be compared, a dialog, and the
//! waits before and after a step.

mod support;

use flowproof_replay::{run_trace, ReplayError, RunReport};
use serde_json::{json, Value};
use support::{
    action, css, css_rung, failure, header, step, step_with_sync, web_header, web_trace,
    write_trace, Element, Page,
};

fn page_with_x() -> Page {
    Page::default().with("#x", Element::default())
}

fn run(test: &str, steps: &[Value], page: &mut Page) -> Result<RunReport, ReplayError> {
    let trace = web_trace(test, steps);
    run_trace(&trace, page).map(|(report, _)| report)
}

fn reason(test: &str, one: Value, mut page: Page) -> String {
    let report = run(test, &[one], &mut page).expect("replay runs");
    failure(&report)
}

/// The error a trace made of `lines` refuses to start with.
fn start_error(test: &str, lines: &[Value]) -> String {
    let trace = write_trace(test, lines);
    run_trace(&trace, &mut Page::default())
        .expect_err("the run must not start")
        .to_string()
}

fn press_a() -> Value {
    step("s1", action("press_key", json!({"key": "a"})), json!([]))
}

fn screenshot(masks: Value) -> Value {
    json!({"type": "assert",
           "params": {"kind": "visual_diff", "baseline": "home.png", "masks": masks}})
}

#[test]
fn a_trace_without_exactly_one_leading_header_is_refused() {
    let empty = start_error("trace-empty", &[]);
    assert!(empty.contains("trace has no header line"), "{empty}");

    let step_first = start_error("trace-step-first", &[press_a()]);
    assert!(
        step_first.contains("trace has no header line"),
        "{step_first}"
    );

    let two_headers = start_error("trace-two-headers", &[web_header(), web_header()]);
    assert!(
        two_headers.contains("trace has no header line"),
        "{two_headers}"
    );
}

#[test]
fn a_header_missing_what_its_app_needs_is_refused_by_name() {
    let cases = [
        (
            "web-no-url",
            json!({"name": "web", "adapter": "web"}),
            "web trace without url",
        ),
        (
            "vision-no-title",
            json!({"name": "vision", "adapter": "vision"}),
            "vision trace without window title",
        ),
        (
            "windows-no-command",
            json!({"name": "windows", "adapter": "uia"}),
            "windows trace without a command",
        ),
        (
            "windows-no-title",
            json!({"name": "windows", "adapter": "uia", "command": "app.exe"}),
            "windows trace without a window title",
        ),
        (
            "unknown-app",
            json!({"name": "nonesuch", "adapter": "uia"}),
            "unknown app 'nonesuch'",
        ),
    ];
    for (name, app, wanted) in cases {
        let message = start_error(name, &[header(app), press_a()]);
        assert!(message.contains(wanted), "{name}: {message}");
    }
}

#[test]
fn a_pinned_random_seed_is_staged_before_launch() {
    let mut pinned = web_header();
    pinned["browser"] = json!({"random": {"seed": 7}});
    let trace = write_trace("header-random", &[pinned, press_a()]);
    let (report, _) = run_trace(&trace, &mut Page::default()).expect("replay runs");
    assert!(report.passed, "{report:?}");
}

#[test]
fn a_screenshot_check_says_why_it_cannot_compare() {
    let reason_no_frames = reason(
        "visual-no-capture",
        step("s1", screenshot(json!([])), json!([])),
        Page::default(),
    );
    assert!(
        reason_no_frames.contains("assert_screenshot needs a driver that can capture frames"),
        "{reason_no_frames}"
    );

    let capturing = || Page {
        frame_size: Some((4, 4)),
        ..Page::default()
    };
    let reason_mask = reason(
        "visual-mask",
        step("s1", screenshot(json!(["#clock"])), json!([])),
        capturing(),
    );
    assert!(
        reason_mask.contains("assert_screenshot mask '#clock' does not resolve to an element"),
        "{reason_mask}"
    );

    let reason_no_baseline = reason(
        "visual-no-baseline",
        step("s1", screenshot(json!([])), json!([])),
        capturing(),
    );
    assert!(
        reason_no_baseline.contains("no usable baseline"),
        "{reason_no_baseline}"
    );
}

#[test]
fn a_screenshot_of_another_size_asks_for_a_new_baseline() {
    let trace = web_trace(
        "visual-size",
        &[step("s1", screenshot(json!([])), json!([]))],
    );
    let baseline = flowproof_driver::visual::baselines_dir(&trace).join("home.png");
    flowproof_driver::visual::save_png(&baseline, &image::RgbaImage::new(2, 2))
        .expect("baseline written");
    let mut page = Page {
        frame_size: Some((4, 4)),
        ..Page::default()
    };
    let (report, _) = run_trace(&trace, &mut page).expect("replay runs");
    let reason = failure(&report);
    assert!(
        reason.contains("screenshot is 4x4 but baseline 'home' is 2x2"),
        "{reason}"
    );
}

#[test]
fn a_declared_dialog_must_be_answerable_and_must_open() {
    let reason_unset = reason(
        "dialog-unset-reply",
        step(
            "s1",
            action(
                "click",
                json!({"dialog": {"disposition": "accept",
                                  "reply": "${FLOWPROOF_FAILPATH_UNSET_REPLY}"}}),
            ),
            css("#x"),
        ),
        page_with_x(),
    );
    assert!(
        reason_unset.contains("FLOWPROOF_FAILPATH_UNSET_REPLY"),
        "{reason_unset}"
    );

    let reason_never_opened = reason(
        "dialog-never-opened",
        step(
            "s1",
            action("click", json!({"dialog": {"disposition": "accept"}})),
            css("#x"),
        ),
        page_with_x(),
    );
    assert!(
        reason_never_opened.contains("the declared dialog did not open"),
        "{reason_never_opened}"
    );
}

#[test]
fn a_dialog_nobody_declared_fails_the_step_that_opened_it() {
    let reason = reason(
        "dialog-unexpected",
        step("s1", action("click", json!({})), css("#x")),
        Page {
            unexpected_dialog: Some("Session expired".into()),
            ..page_with_x()
        },
    );
    assert!(
        reason.contains("an unexpected dialog opened: Session expired"),
        "{reason}"
    );
}

#[test]
fn a_wait_after_the_action_that_never_holds_fails_the_step() {
    let reason = reason(
        "postcondition",
        step_with_sync(
            "s1",
            action("click", json!({})),
            json!([css_rung("#x"), css_rung("#gone")]),
            json!({"pre": [],
                   "post": [{"kind": "element_exists", "selector_ref": 1, "timeout_ms": 0}]}),
        ),
        page_with_x(),
    );
    assert!(
        reason.contains("postcondition failed: element did not appear within 0ms"),
        "{reason}"
    );
}

/// The first rung is a kind the replayer cannot look up, so it is passed
/// over; the text rung then earns a near-miss suggestion from the page.
#[test]
fn a_text_target_that_never_appears_suggests_the_closest_text() {
    let selectors = json!([
        {"tier": "visual_template", "provenance": "web", "payload": {}},
        {"tier": "text_anchor", "provenance": "web", "payload": {"text": "Submit order"}}
    ]);
    let reason = reason(
        "precondition-hint",
        step_with_sync(
            "s1",
            action("click", json!({})),
            selectors,
            json!({"pre": [{"kind": "element_exists", "timeout_ms": 0}], "post": []}),
        ),
        Page {
            scene: Some(json!([{"label": "Submit orders"}]).to_string()),
            ..Page::default()
        },
    );
    assert!(
        reason.contains("precondition failed: element did not appear within 0ms"),
        "{reason}"
    );
    assert!(reason.contains("did you mean 'Submit orders'?"), "{reason}");
}

#[test]
fn waits_with_nothing_to_look_for_do_not_hold_a_step_up() {
    let steps = [
        // A wait for an element on a step that names none.
        step_with_sync(
            "s1",
            action("press_key", json!({"key": "a"})),
            json!([]),
            json!({"pre": [{"kind": "element_exists", "timeout_ms": 0}], "post": []}),
        ),
        // A kind of wait the replayer does not act on.
        step_with_sync(
            "s2",
            action("click", json!({})),
            css("#x"),
            json!({"pre": [{"kind": "window_title", "timeout_ms": 0, "equals": "Orders"}],
                   "post": []}),
        ),
    ];
    let report = run("waits-pass", &steps, &mut page_with_x()).expect("replay runs");
    assert!(report.passed, "{report:?}");
}

#[test]
fn a_kind_of_check_the_replayer_does_not_run_is_refused_by_name() {
    let reason = reason(
        "assertion-unsupported",
        step(
            "s1",
            json!({"type": "assert", "params": {"kind": "ocr_text", "text": "Total"}}),
            json!([]),
        ),
        Page::default(),
    );
    assert!(
        reason.contains("assertion kind not supported in this slice"),
        "{reason}"
    );
}
