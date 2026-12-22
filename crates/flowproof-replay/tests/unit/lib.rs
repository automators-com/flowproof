//! Unit tests for `src/lib.rs`. Compiled as that file's `failure_hint_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

/// Plan 15: a vision target below the fold timed out in this wait
/// before its action's scroll search ran. The wait reveals once before
/// polling and once before giving up - never per poll.
#[test]
fn the_existence_wait_reveals_before_polling_and_before_giving_up() {
    let mut driver = flowproof_driver::mock::MockAppDriver::new(&[]);
    let selector: Selector = serde_json::from_value(serde_json::json!({
        "tier": "text_anchor", "provenance": "vision", "payload": { "text": "Submit" }
    }))
    .expect("selector");
    let wait: Condition =
        serde_json::from_value(serde_json::json!({ "kind": "element_exists", "timeout_ms": 30 }))
            .expect("condition");
    let verdict = wait_for_condition(&mut driver, &wait, &[selector]).expect("runs");
    assert!(verdict.is_err(), "never appeared");
    assert_eq!(driver.revealed, vec!["Submit".to_string(); 2]);
}

/// `page shows` on a vision surface takes the OCR rung; the same text
/// read from a DOM does not, and `does not show` never does - widening
/// the negative form would fail traces that used to pass.
#[test]
fn ocr_text_widens_only_the_positive_contains_form() {
    let shows = serde_json::json!({ "value_contains": "Hello, Ada" });
    assert!(text_matches(
        &shows,
        "Hello, Ada",
        false,
        "Hello Adal",
        true
    ));
    assert!(!text_matches(
        &shows,
        "Hello, Ada",
        false,
        "Hello Adal",
        false
    ));
    let hides = serde_json::json!({ "value_not_contains": "Hello, Ada" });
    assert!(text_matches(&hides, "Hello, Ada", true, "Hello Adal", true));
}

#[test]
fn edit_distance_is_levenshtein() {
    assert_eq!(edit_distance("save", "save"), 0);
    assert_eq!(edit_distance("save", "sale"), 1);
    assert_eq!(edit_distance("save", "safes"), 2);
    assert_eq!(edit_distance("", "abc"), 3);
    assert_eq!(edit_distance("kitten", "sitting"), 3);
}

#[test]
fn hints_rank_close_labels_and_skip_exact_and_far() {
    let scene = r#"[
            {"label": "Save changes", "tag": "button"},
            {"text": "Sace change", "tag": "button"},
            {"label": "Delete everything"},
            {"label": "Save change"}
        ]"#;
    // Exact-equal candidates are excluded; far ones filtered; rest
    // best-first.
    let hints = nearest_anchor_hints("Save change", scene);
    assert_eq!(hints, vec!["Sace change", "Save changes"]);
    assert!(nearest_anchor_hints("Save change", "not json").is_empty());
}

/// A `kind: "scoped"` rung decodes into a container query - never into
/// a bare css/text selector that would resolve page-wide.
#[test]
fn a_scoped_rung_decodes_into_a_container_query() {
    let selector: Selector = serde_json::from_str(
        r#"{"tier":"structural","provenance":"web","confidence":0.9,
                "payload":{"kind":"scoped","container":"item",
                           "container_anchor":"Invoice 4711","inner_text":"Amount",
                           "container_id":"transaction-183"}}"#,
    )
    .expect("selector parses");
    let uia = selector_to_uia(&selector).expect("decodes");
    let scope = uia.scope.clone().expect("carries a scope query");
    assert_eq!(scope.container, "item");
    assert_eq!(scope.anchor, "Invoice 4711");
    assert_eq!(scope.inner_text.as_deref(), Some("Amount"));
    assert_eq!(scope.container_id.as_deref(), Some("transaction-183"));
    // Nothing leaked into the unscoped fields.
    assert!(uia.css.is_none() && uia.name.is_none() && uia.automation_id.is_none());

    // Existing cell payloads keep decoding, untouched.
    let cell: Selector = serde_json::from_str(
        r#"{"tier":"structural","provenance":"web",
                "payload":{"kind":"cell","column_text":"Status","row_anchor":"Grace Hopper"}}"#,
    )
    .expect("selector parses");
    let uia = selector_to_uia(&cell).expect("decodes");
    assert_eq!(uia.cell.expect("cell query").column, "Status");
}

/// The whole reason the inner keys are PREFIXED: an engine that
/// predates this rung reads bare `css`/`text`/`automation_id` off any
/// structural payload. With prefixed keys it decodes to an EMPTY
/// selector, skips the rung, and fails loudly - instead of resolving
/// "Amount" page-wide and passing on some other item's amount.
#[test]
fn an_older_engine_cannot_resolve_a_scoped_rung_unscoped() {
    let payload: serde_json::Map<String, serde_json::Value> = serde_json::from_str(
        r#"{"kind":"scoped","container":"item","container_anchor":"Invoice 4711",
                "inner_text":"Amount","inner_css":".amount","inner_id":"amount"}"#,
    )
    .expect("payload parses");
    // Verbatim the pre-scoped decode: bare keys only.
    let get = |key: &str| {
        payload
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    let legacy = UiaSelector {
        automation_id: get("automation_id").or_else(|| get("id")),
        name: get("name"),
        control_type: get("control_type"),
        css: get("css"),
        ..UiaSelector::default()
    };
    assert!(
        legacy.is_empty(),
        "an older engine must skip this rung, not resolve it page-wide: {legacy:?}"
    );
}

#[test]
fn hints_are_case_insensitive_and_capped_at_three() {
    let scene = r#"[
            {"label": "LOGIN"}, {"label": "Logins"}, {"label": "Log in"},
            {"label": "Loginn"}, {"label": "Logging"}
        ]"#;
    let hints = nearest_anchor_hints("login", scene);
    assert_eq!(hints.len(), 3, "top three only: {hints:?}");
    // "LOGIN" differs only by case = exact match, excluded.
    assert!(!hints.iter().any(|h| h == "LOGIN"), "{hints:?}");
}
