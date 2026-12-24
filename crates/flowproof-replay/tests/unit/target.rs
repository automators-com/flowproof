//! Unit tests for `src/target.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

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
