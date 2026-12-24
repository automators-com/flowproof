//! What the replayer reports when an action cannot be carried out: its
//! target is not on the page, the step lacks something it needs, the
//! element cannot take the action, or the driver refuses it.

mod support;

use flowproof_replay::{run_trace, ReplayError, RunReport};
use serde_json::{json, Value};
use support::{
    action, css, css_rung, exists_now, failure, step, step_with_sync, web_trace, Element, Page,
};

fn run(test: &str, steps: &[Value], page: &mut Page) -> Result<RunReport, ReplayError> {
    let trace = web_trace(test, steps);
    run_trace(&trace, page).map(|(report, _)| report)
}

/// The reason a one-step run failed.
fn reason(test: &str, one: Value, mut page: Page) -> String {
    let report = run(test, &[one], &mut page).expect("replay runs");
    failure(&report)
}

fn page_with_x() -> Page {
    Page::default().with("#x", Element::default())
}

fn disabled_x() -> Page {
    Page::default().with(
        "#x",
        Element {
            enabled: false,
            ..Element::default()
        },
    )
}

#[test]
fn every_action_on_a_missing_target_says_no_selector_resolved() {
    let actions = [
        ("click", action("click", json!({}))),
        ("capture", action("capture", json!({"name": "total"}))),
        (
            "set-checked",
            action("set_checked", json!({"checked": true})),
        ),
        ("type", action("type_text", json!({"text": "hello"}))),
        ("upload", action("upload", json!({"path": "report.csv"}))),
        ("right-click", action("right_click", json!({}))),
        ("double-click", action("double_click", json!({}))),
        ("hover", action("hover", json!({}))),
        ("scroll", action("scroll", json!({"into_view": true}))),
    ];
    for (name, one) in actions {
        let reason = reason(
            &format!("missing-{name}"),
            step("s1", one, css("#gone")),
            Page::default(),
        );
        assert!(
            reason.contains("no selector rung resolved to a live element"),
            "{name}: {reason}"
        );
    }
}

#[test]
fn a_launch_step_needs_an_address_or_a_reload() {
    let reason_bare = reason(
        "launch-bare",
        step("s1", action("launch", json!({})), json!([])),
        Page::default(),
    );
    assert!(
        reason_bare.contains("launch step without url or reload"),
        "{reason_bare}"
    );

    let reason_unset = reason(
        "launch-unset",
        step(
            "s1",
            action("launch", json!({"url": "${FLOWPROOF_FAILPATH_UNSET_NAV}"})),
            json!([]),
        ),
        Page::default(),
    );
    assert!(
        reason_unset.contains("FLOWPROOF_FAILPATH_UNSET_NAV"),
        "{reason_unset}"
    );
}

#[test]
fn a_capture_needs_a_name_and_something_to_count() {
    let reason_nameless = reason(
        "capture-nameless",
        step("s1", action("capture", json!({})), css("#x")),
        page_with_x(),
    );
    assert!(
        reason_nameless.contains("capture step has no name"),
        "{reason_nameless}"
    );

    // Present to a plain lookup, but matching no numbered occurrence.
    let none = Element {
        count: 0,
        ..Element::default()
    };
    let reason_zero = reason(
        "capture-count-zero",
        step(
            "s1",
            action("capture", json!({"name": "rows", "count": true})),
            css("#x"),
        ),
        Page::default().with("#x", none),
    );
    assert!(
        reason_zero.contains("nothing matched, so the count would be a guess"),
        "{reason_zero}"
    );
}

#[test]
fn a_download_capture_needs_a_name_and_a_download() {
    let reason_nameless = reason(
        "download-nameless",
        step("s1", action("capture_download", json!({})), json!([])),
        Page::default(),
    );
    assert!(
        reason_nameless.contains("capture-download step has no name"),
        "{reason_nameless}"
    );

    let reason_none = reason(
        "download-none",
        step(
            "s1",
            action(
                "capture_download",
                json!({"name": "report", "timeout_ms": 0}),
            ),
            json!([]),
        ),
        Page::default(),
    );
    assert!(reason_none.contains("no download started"), "{reason_none}");

    let mut page = Page {
        download: Some(std::path::PathBuf::from("report.csv")),
        ..Page::default()
    };
    let report = run(
        "download-lands",
        &[step(
            "s1",
            action("capture_download", json!({"name": "report"})),
            json!([]),
        )],
        &mut page,
    )
    .expect("replay runs");
    assert!(report.passed, "{report:?}");
}

#[test]
fn an_element_that_cannot_take_the_action_names_the_gate() {
    let actions = [
        (
            "set-checked",
            action("set_checked", json!({"checked": true})),
        ),
        ("type", action("type_text", json!({"text": "hello"}))),
        ("right-click", action("right_click", json!({}))),
        ("double-click", action("double_click", json!({}))),
        ("hover", action("hover", json!({}))),
    ];
    for (name, one) in actions {
        let reason = reason(
            &format!("gate-{name}"),
            step_with_sync("s1", one, css("#x"), exists_now()),
            disabled_x(),
        );
        assert!(
            reason.contains("element exists but is disabled after 0ms"),
            "{name}: {reason}"
        );
    }
}

#[test]
fn a_driver_that_cannot_tick_a_box_fails_the_step_with_its_reason() {
    let reason = reason(
        "set-checked-unsupported",
        step(
            "s1",
            action("set_checked", json!({"checked": true})),
            css("#x"),
        ),
        page_with_x(),
    );
    assert!(
        reason.contains("set_checked is not supported by this driver"),
        "{reason}"
    );
}

#[test]
fn typing_that_never_shows_up_fails_the_step() {
    let nothing_arrives = || Page {
        typed_arrives: Some(false),
        ..page_with_x()
    };
    let reason_focused = reason(
        "type-focused-lost",
        step(
            "s1",
            action("type_text", json!({"text": "hello"})),
            json!([]),
        ),
        nothing_arrives(),
    );
    assert!(
        reason_focused.contains("typed 'hello' but it never appeared on screen"),
        "{reason_focused}"
    );

    let reason_field = reason(
        "type-field-lost",
        step(
            "s1",
            action("type_text", json!({"text": "hello"})),
            css("#x"),
        ),
        nothing_arrives(),
    );
    assert!(
        reason_field.contains("typed 'hello' but it never appeared on screen"),
        "{reason_field}"
    );
}

#[test]
fn typing_an_unset_variable_fails_by_name() {
    let reason = reason(
        "type-focused-unset",
        step(
            "s1",
            action(
                "type_text",
                json!({"text": "${FLOWPROOF_FAILPATH_UNSET_TYPED}"}),
            ),
            json!([]),
        ),
        Page::default(),
    );
    assert!(
        reason.contains("FLOWPROOF_FAILPATH_UNSET_TYPED"),
        "{reason}"
    );
}

#[test]
fn picking_several_options_on_a_driver_without_them_fails_the_step() {
    let reason = reason(
        "select-unsupported",
        step(
            "s1",
            action("type_text", json!({"text": "", "values": ["Red", "Blue"]})),
            css("#x"),
        ),
        page_with_x(),
    );
    assert!(
        reason.contains("selecting several options at once is not suppor"),
        "{reason}"
    );
}

#[test]
fn every_modifier_key_is_passed_through() {
    let mut page = Page::default();
    let report = run(
        "press-modifiers",
        &[step(
            "s1",
            action(
                "press_key",
                json!({"key": "a", "modifiers": ["ctrl", "alt", "shift", "win", "mod"]}),
            ),
            json!([]),
        )],
        &mut page,
    )
    .expect("replay runs");
    assert!(report.passed, "{report:?}");
}

#[test]
fn a_drag_needs_both_ends_and_both_must_take_it() {
    let onto_y = json!({"onto": [css_rung("#y")]});

    let reason_source = reason(
        "drag-no-source",
        step("s1", action("drag", onto_y.clone()), css("#gone")),
        Page::default().with("#y", Element::default()),
    );
    assert!(
        reason_source.contains("no selector rung resolved the drag source"),
        "{reason_source}"
    );

    let reason_target = reason(
        "drag-no-target",
        step("s1", action("drag", onto_y.clone()), css("#x")),
        page_with_x(),
    );
    assert!(
        reason_target.contains("no selector rung resolved the drop target"),
        "{reason_target}"
    );

    let reason_gate = reason(
        "drag-gate",
        step_with_sync(
            "s1",
            action("drag", onto_y.clone()),
            css("#x"),
            exists_now(),
        ),
        disabled_x().with("#y", Element::default()),
    );
    assert!(
        reason_gate.contains("element exists but is disabled after 0ms"),
        "{reason_gate}"
    );

    let mut page = page_with_x().with("#y", Element::default());
    let report = run(
        "drag-lands",
        &[step("s1", action("drag", onto_y), css("#x"))],
        &mut page,
    )
    .expect("replay runs");
    assert!(report.passed, "{report:?}");
}

#[test]
fn a_scroll_needs_a_direction_and_reports_a_refusal() {
    let reason_bare = reason(
        "scroll-bare",
        step("s1", action("scroll", json!({})), json!([])),
        Page::default(),
    );
    assert!(
        reason_bare.contains("scroll step has neither `to` nor `into_view`"),
        "{reason_bare}"
    );

    let reason_refused = reason(
        "scroll-refused",
        step(
            "s1",
            action("scroll", json!({"into_view": true})),
            css("#x"),
        ),
        Page {
            refuse_scroll: true,
            ..page_with_x()
        },
    );
    assert!(
        reason_refused.contains("this page cannot be scrolled"),
        "{reason_refused}"
    );

    let mut page = Page::default();
    let report = run(
        "scroll-top",
        &[step(
            "s1",
            action("scroll", json!({"to": "top"})),
            json!([]),
        )],
        &mut page,
    )
    .expect("replay runs");
    assert!(report.passed, "{report:?}");
}

#[test]
fn an_action_the_replayer_does_not_run_is_refused_by_name() {
    let reason = reason(
        "action-unsupported",
        step("s1", action("wait", json!({})), json!([])),
        Page::default(),
    );
    assert!(
        reason.contains("action not supported in this slice"),
        "{reason}"
    );
}
