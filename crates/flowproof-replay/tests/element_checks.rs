//! What the replayer reports when a check about one element does not
//! hold: how many there are, whether it is visible, enabled or checked,
//! an attribute, a style, its text, or a value remembered earlier.
//! Each check carries `timeout_ms: 0`, so it gives up after one reading.

mod support;

use std::collections::HashMap;

use flowproof_replay::{run_trace, ReplayError, RunReport};
use serde_json::{json, Value};
use support::{action, check, css, failure, step, web_trace, Element, Page};

/// Replay one check of the element `#x` against `page`.
fn run_check(test: &str, expect: Value, page: &mut Page) -> Result<RunReport, ReplayError> {
    let trace = web_trace(test, &[step("s1", check(expect), css("#x"))]);
    run_trace(&trace, page).map(|(report, _)| report)
}

/// The reason a check of `#x` failed against `page`.
fn reason(test: &str, expect: Value, mut page: Page) -> String {
    let report = run_check(test, expect, &mut page).expect("replay runs");
    failure(&report)
}

/// The error a check of `#x` ends the run with when no reading succeeds.
fn dead_error(test: &str, expect: Value) -> String {
    let mut page = Page {
        dead: true,
        ..Page::default()
    };
    run_check(test, expect, &mut page)
        .expect_err("a dead connection is an error")
        .to_string()
}

fn page_with(element: Element) -> Page {
    Page::default().with("#x", element)
}

fn with_attribute(name: &str, value: &str) -> Element {
    Element {
        attributes: HashMap::from([(name.to_string(), value.to_string())]),
        ..Element::default()
    }
}

fn with_style(prop: &str, value: &str) -> Element {
    Element {
        styles: HashMap::from([(prop.to_string(), value.to_string())]),
        ..Element::default()
    }
}

#[test]
fn a_wrong_count_says_how_many_there_were_up_to_the_cap() {
    let many = Element {
        count: 60,
        ..Element::default()
    };
    let reason = reason(
        "count-many",
        json!({"element_count": 2, "timeout_ms": 0}),
        page_with(many),
    );
    assert!(
        reason.contains("expected 2 matching elements, found 50 or more"),
        "{reason}"
    );
}

#[test]
fn a_count_with_nothing_to_count_ends_the_run() {
    let trace = web_trace(
        "count-no-selector",
        &[step(
            "s1",
            check(json!({"element_count": 2, "timeout_ms": 0})),
            json!([]),
        )],
    );
    let err = run_trace(&trace, &mut Page::default()).expect_err("nothing to count");
    assert!(
        err.to_string().contains("count without a selector"),
        "{err}"
    );
}

#[test]
fn a_count_that_could_never_be_read_is_a_driver_error() {
    let message = dead_error("count-dead", json!({"element_count": 2, "timeout_ms": 0}));
    assert!(
        message.contains("underlying connection is closed"),
        "{message}"
    );
}

#[test]
fn a_missing_element_is_not_clickable() {
    let reason = reason(
        "receives-missing",
        json!({"element_receives_events": true, "timeout_ms": 0}),
        Page::default(),
    );
    assert!(
        reason.contains("expected the element to be clickable, it is not clickable"),
        "{reason}"
    );
}

#[test]
fn a_hidden_element_and_a_missing_one_are_told_apart() {
    let hidden = Element {
        visible: Some(false),
        ..Element::default()
    };
    let reason_hidden = reason(
        "present-hidden",
        json!({"element_present": true, "timeout_ms": 0}),
        page_with(hidden),
    );
    assert!(
        reason_hidden.contains("it is present and not rendered"),
        "{reason_hidden}"
    );

    let reason_missing = reason(
        "present-missing",
        json!({"element_present": true, "timeout_ms": 0}),
        Page::default(),
    );
    assert!(
        reason_missing.contains("but it never appeared"),
        "{reason_missing}"
    );
}

#[test]
fn a_presence_check_that_could_never_be_read_is_a_driver_error() {
    let message = dead_error(
        "present-dead",
        json!({"element_present": true, "timeout_ms": 0}),
    );
    assert!(
        message.contains("underlying connection is closed"),
        "{message}"
    );
}

#[test]
fn a_capture_nobody_remembered_names_what_is_in_scope() {
    let err = run_check(
        "capture-none",
        json!({"capture": "total", "timeout_ms": 0}),
        &mut page_with(Element::default()),
    )
    .expect_err("an unknown capture ends the run");
    assert!(
        err.to_string()
            .contains("capture 'total' was never remembered (no captures in scope)"),
        "{err}"
    );

    let trace = web_trace(
        "capture-other",
        &[
            step(
                "s1",
                action("capture", json!({"name": "subtotal"})),
                css("#x"),
            ),
            step(
                "s2",
                check(json!({"capture": "total", "timeout_ms": 0})),
                css("#x"),
            ),
        ],
    );
    let err = run_trace(&trace, &mut page_with(Element::default()))
        .expect_err("an unknown capture ends the run");
    assert!(err.to_string().contains("(in scope: subtotal)"), "{err}");
}

#[test]
fn a_capture_compared_with_an_offset_must_be_a_number() {
    let words = Element {
        text: "twelve".into(),
        ..Element::default()
    };
    let trace = web_trace(
        "capture-offset-text",
        &[
            step("s1", action("capture", json!({"name": "total"})), css("#x")),
            step(
                "s2",
                check(json!({"capture": "total", "offset": 1.0, "timeout_ms": 0})),
                css("#x"),
            ),
        ],
    );
    let (report, _) = run_trace(&trace, &mut page_with(words)).expect("replay runs");
    let reason = failure(&report);
    assert!(!reason.is_empty());
}

#[test]
fn a_wrong_checkbox_state_names_the_state_it_found() {
    let unticked = Element {
        checked: Some(false),
        ..Element::default()
    };
    let reason_unticked = reason(
        "checked-wrong",
        json!({"checked": true, "timeout_ms": 0}),
        page_with(unticked),
    );
    assert!(
        reason_unticked.contains("expected checkbox checked, got not checked"),
        "{reason_unticked}"
    );

    let reason_missing = reason(
        "checked-missing",
        json!({"checked": true, "timeout_ms": 0}),
        Page::default(),
    );
    assert!(
        reason_missing.contains("expected checkbox checked, got <element not found>"),
        "{reason_missing}"
    );
}

#[test]
fn a_checkbox_that_could_never_be_read_is_a_driver_error() {
    let message = dead_error("checked-dead", json!({"checked": true, "timeout_ms": 0}));
    assert!(
        message.contains("underlying connection is closed"),
        "{message}"
    );
}

#[test]
fn a_wrong_enabled_state_names_the_state_it_found() {
    let disabled = Element {
        enabled: false,
        ..Element::default()
    };
    let reason_disabled = reason(
        "enabled-wrong",
        json!({"enabled": true, "timeout_ms": 0}),
        page_with(disabled),
    );
    assert!(
        reason_disabled.contains("expected element to be enabled, got disabled"),
        "{reason_disabled}"
    );

    let reason_missing = reason(
        "enabled-missing",
        json!({"enabled": false, "timeout_ms": 0}),
        Page::default(),
    );
    assert!(
        reason_missing.contains("expected element to be disabled, got <element not found>"),
        "{reason_missing}"
    );
}

#[test]
fn an_enabled_check_that_could_never_be_read_is_a_driver_error() {
    let message = dead_error("enabled-dead", json!({"enabled": true, "timeout_ms": 0}));
    assert!(
        message.contains("underlying connection is closed"),
        "{message}"
    );
}

#[test]
fn an_attribute_expected_present_or_absent_says_which_it_found() {
    let reason_absent = reason(
        "attr-absent",
        json!({"attribute": "data-state", "present": true, "timeout_ms": 0}),
        page_with(Element::default()),
    );
    assert!(
        reason_absent.contains("expected attribute `data-state` present, got absent"),
        "{reason_absent}"
    );

    let reason_present = reason(
        "attr-present",
        json!({"attribute": "data-state", "present": false, "timeout_ms": 0}),
        page_with(with_attribute("data-state", "open")),
    );
    assert!(
        reason_present.contains("expected attribute `data-state` absent, got present"),
        "{reason_present}"
    );
}

#[test]
fn a_wrong_attribute_value_names_the_value_it_found() {
    let reason_wrong = reason(
        "attr-wrong",
        json!({"attribute": "data-state", "value_equals": "open", "timeout_ms": 0}),
        page_with(with_attribute("data-state", "closed")),
    );
    assert!(
        reason_wrong.contains(
            "expected attribute `data-state` = 'open', got attribute `data-state` = 'closed'"
        ),
        "{reason_wrong}"
    );

    let reason_negated = reason(
        "attr-negated",
        json!({"attribute": "data-state", "value_equals": "open", "negate": true,
               "timeout_ms": 0}),
        page_with(with_attribute("data-state", "open")),
    );
    assert!(
        reason_negated.contains("expected attribute `data-state` not 'open'"),
        "{reason_negated}"
    );

    let reason_none = reason(
        "attr-none",
        json!({"attribute": "data-state", "value_equals": "open", "timeout_ms": 0}),
        page_with(Element::default()),
    );
    assert!(
        reason_none.contains("the element has no `data-state` attribute"),
        "{reason_none}"
    );
}

#[test]
fn an_attribute_checked_against_a_variable_is_masked_in_the_failure() {
    std::env::set_var("FLOWPROOF_FAILPATH_ATTR", "tenant-alpha");
    let reason = reason(
        "attr-masked",
        json!({"attribute": "data-tenant", "value_equals": "${FLOWPROOF_FAILPATH_ATTR}",
               "timeout_ms": 0}),
        page_with(with_attribute("data-tenant", "tenant-beta")),
    );
    assert!(reason.contains("<masked>"), "{reason}");
    assert!(!reason.contains("tenant-beta"), "{reason}");
}

#[test]
fn an_attribute_check_on_a_missing_element_says_so() {
    let reason = reason(
        "attr-missing",
        json!({"attribute": "data-state", "value_equals": "open", "timeout_ms": 0}),
        Page::default(),
    );
    assert!(
        reason.contains("expected attribute `data-state`, but the element was not found"),
        "{reason}"
    );
}

#[test]
fn an_attribute_check_naming_an_unset_variable_fails_by_name() {
    let reason = reason(
        "attr-unset",
        json!({"attribute": "data-state", "value_equals": "${FLOWPROOF_FAILPATH_UNSET_ATTR}",
               "timeout_ms": 0}),
        page_with(Element::default()),
    );
    assert!(reason.contains("FLOWPROOF_FAILPATH_UNSET_ATTR"), "{reason}");
}

#[test]
fn an_attribute_that_could_never_be_read_is_a_driver_error() {
    let message = dead_error(
        "attr-dead",
        json!({"attribute": "data-state", "present": true, "timeout_ms": 0}),
    );
    assert!(
        message.contains("underlying connection is closed"),
        "{message}"
    );
}

#[test]
fn a_wrong_style_names_the_computed_value() {
    let reason_wrong = reason(
        "style-wrong",
        json!({"style": "text-transform", "value_equals": "uppercase", "timeout_ms": 0}),
        page_with(with_style("text-transform", "none")),
    );
    assert!(
        reason_wrong.contains(
            "expected style text-transform is 'uppercase', got computed text-transform 'none'"
        ),
        "{reason_wrong}"
    );

    let reason_negated = reason(
        "style-negated",
        json!({"style": "text-transform", "value_equals": "none", "negate": true,
               "timeout_ms": 0}),
        page_with(with_style("text-transform", "none")),
    );
    assert!(
        reason_negated.contains("expected style text-transform is not 'none'"),
        "{reason_negated}"
    );

    let reason_missing = reason(
        "style-missing",
        json!({"style": "text-transform", "value_equals": "uppercase", "timeout_ms": 0}),
        Page::default(),
    );
    assert!(
        reason_missing.contains("got <element not found>"),
        "{reason_missing}"
    );
}

#[test]
fn a_colour_check_against_something_that_is_not_a_colour_says_so() {
    let reason = reason(
        "style-not-a-colour",
        json!({"style": "color", "value_equals": "red", "timeout_ms": 0}),
        page_with(with_style("color", "banana")),
    );
    assert!(reason.contains("which is not a color value"), "{reason}");
}

#[test]
fn a_style_check_naming_an_unset_variable_fails_by_name() {
    let reason = reason(
        "style-unset",
        json!({"style": "color", "value_equals": "${FLOWPROOF_FAILPATH_UNSET_STYLE}",
               "timeout_ms": 0}),
        page_with(Element::default()),
    );
    assert!(
        reason.contains("FLOWPROOF_FAILPATH_UNSET_STYLE"),
        "{reason}"
    );
}

#[test]
fn a_style_that_could_never_be_read_is_a_driver_error() {
    let message = dead_error(
        "style-dead",
        json!({"style": "color", "value_equals": "red", "timeout_ms": 0}),
    );
    assert!(
        message.contains("underlying connection is closed"),
        "{message}"
    );
}

#[test]
fn an_element_check_with_nothing_to_compare_is_refused() {
    let reason = reason(
        "element-unsupported",
        json!({"timeout_ms": 0}),
        page_with(Element::default()),
    );
    assert!(
        reason.contains("unsupported element_state expectation"),
        "{reason}"
    );
}

#[test]
fn element_text_that_should_be_gone_names_the_text_still_there() {
    let shown = Element {
        text: "Draft".into(),
        ..Element::default()
    };
    let reason = reason(
        "text-negated",
        json!({"value_not_contains": "Draft", "timeout_ms": 0}),
        page_with(shown),
    );
    assert!(
        reason.contains("expected no element text 'Draft', got 'Draft'"),
        "{reason}"
    );
}

#[test]
fn element_text_checked_against_a_variable_is_masked_in_the_failure() {
    std::env::set_var("FLOWPROOF_FAILPATH_TEXT", "token-alpha");
    let shown = Element {
        text: "token-beta".into(),
        ..Element::default()
    };
    let reason = reason(
        "text-masked",
        json!({"value_equals": "${FLOWPROOF_FAILPATH_TEXT}", "timeout_ms": 0}),
        page_with(shown),
    );
    assert!(reason.contains("got '<masked>'"), "{reason}");
    assert!(!reason.contains("token-beta"), "{reason}");
}

#[test]
fn an_element_text_check_naming_an_unset_variable_fails_by_name() {
    let reason = reason(
        "text-unset",
        json!({"value_equals": "${FLOWPROOF_FAILPATH_UNSET_TEXT}", "timeout_ms": 0}),
        page_with(Element::default()),
    );
    assert!(reason.contains("FLOWPROOF_FAILPATH_UNSET_TEXT"), "{reason}");
}

#[test]
fn element_text_that_could_never_be_read_is_a_driver_error() {
    let message = dead_error(
        "text-dead",
        json!({"value_equals": "Done", "timeout_ms": 0}),
    );
    assert!(
        message.contains("underlying connection is closed"),
        "{message}"
    );
}
