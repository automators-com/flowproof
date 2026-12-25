//! Unit tests for `src/rules.rs`. Compiled as that file's `phrase_parser_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! The small parsers that live in `rules.rs` itself: a capture reference
//! and a scroll edge. The ones for a dialog suffix, a scope and a quoted
//! list are tested beside their own files under `rules/`.

use super::*;

#[test]
fn a_capture_reference_takes_one_lowercase_name_and_one_plain_number() {
    assert_eq!(parse_capture_ref("${captured.Total}"), None);
    assert_eq!(parse_capture_ref("${captured.total} + 1.2.3"), None);
    assert_eq!(parse_capture_ref("${captured.total} + x"), None);
    assert_eq!(
        parse_capture_ref("${captured.total} - 2"),
        Some(("total".to_string(), Some(-2.0)))
    );
}

/// Only a `Type … into the …` step may carry a captured value.
#[test]
fn a_capture_outside_a_type_step_is_not_typed() {
    assert!(!capture_ref_is_typed("Press ${captured.total}"));
    assert!(!capture_ref_is_typed("Type ${captured.total}"));
}

#[test]
fn a_scroll_edge_is_the_top_or_the_bottom() {
    assert!(parse_scroll_edge("to the middle").is_none());
}
