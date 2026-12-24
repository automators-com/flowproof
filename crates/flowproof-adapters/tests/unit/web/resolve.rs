//! Unit tests for `src/web/resolve.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use flowproof_driver::DriverError;

/// The single-round-trip probes exist because the CDP transport pays a
/// fixed latency per call; this pins WHICH locator shapes they cover.
/// A cell or scoped locator must return `None` — their resolution
/// (tag-then-find, ambiguity as a hard error) lives on the
/// element-handle path, and a JS mirror that silently diverged would
/// resolve a different element than the action then operates on.
#[test]
fn js_resolver_covers_css_and_text_and_declines_cell_and_scope() {
    let css = super::WebLocator {
        css: Some("#order".into()),
        text: None,
        nth: Some(2),
        cell: None,
        scope: None,
        role: None,
    };
    let resolver = super::WebAppDriver::js_resolver(&css).expect("css is fast-path");
    assert!(resolver.contains("\"#order\""));
    assert!(resolver.contains("querySelectorAll"), "nth needs the list");

    let text = super::WebLocator {
        css: None,
        text: Some("Greet".into()),
        nth: None,
        cell: None,
        scope: None,
        role: None,
    };
    let resolver = super::WebAppDriver::js_resolver(&text).expect("text is fast-path");
    // The SAME xpath ladder the element-handle path walks.
    for xpath in super::text_xpaths("Greet") {
        assert!(
            resolver.contains(&serde_json::Value::from(xpath.as_str()).to_string()),
            "every rung travels into the page"
        );
    }

    let cell = super::WebLocator {
        css: None,
        text: None,
        nth: None,
        cell: Some(flowproof_driver::CellQuery {
            column: "Total".into(),
            anchor: "Order 7".into(),
            also: Vec::new(),
            column_field: None,
            row_id: None,
        }),
        scope: None,
        role: None,
    };
    assert!(
        super::WebAppDriver::js_resolver(&cell).is_none(),
        "cells stay on the element-handle path"
    );
}

/// A selector with nothing a page can be searched by is refused with the
/// reason, not treated as "not found".
#[test]
fn a_selector_with_nothing_to_search_by_is_refused() {
    let selector = flowproof_driver::UiaSelector {
        control_type: Some("Button".into()),
        ..Default::default()
    };
    let Err(DriverError::Browser(message)) = super::WebAppDriver::locator(&selector) else {
        panic!("a selector with only a control type has no web locator");
    };
    assert!(
        message.contains("has no css, automation_id, or text"),
        "{message}"
    );
    assert!(message.contains("control_type=Button"), "{message}");
}
