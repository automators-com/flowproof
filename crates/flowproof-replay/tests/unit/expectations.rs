//! Unit tests for `src/expectations.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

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
