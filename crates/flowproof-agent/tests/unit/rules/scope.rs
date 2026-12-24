//! Unit tests for `src/rules/scope.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn the_whole_surface_is_a_target_token() {
    assert_eq!(target_from_token("surface"), Some(Target::Surface));
}

/// A prefix with nothing after it is not a selector: the label is kept
/// as the text it is.
#[test]
fn an_empty_selector_prefix_is_read_as_text() {
    assert_eq!(target_from_label("css:"), Target::text("css:"));
    assert_eq!(target_from_label("id: "), Target::text("id: "));
    assert_eq!(target_from_label("text:"), Target::text("text:"));
}

#[test]
fn an_iframe_must_have_a_closed_name_that_is_not_blank() {
    assert_eq!(
        parse_frame_phrase(r#"iframe "pay"#),
        Some(Err("unterminated iframe name".to_string()))
    );
    assert_eq!(
        parse_frame_phrase(r#"iframe " ""#),
        Some(Err(FRAME_FORM.to_string()))
    );
}

/// `containing` followed by unquoted words is ordinary prose.
#[test]
fn containing_without_a_quoted_anchor_is_not_a_scope() {
    assert_eq!(parse_container_phrase("item containing nothing"), None);
}

/// Every place the word could split the phrase is tried, and the first
/// reason is the one reported.
#[test]
fn a_container_named_by_plain_text_is_refused_once() {
    assert_eq!(
        parse_container_phrase(r#""Card" containing "A" containing "B""#),
        Some(Err(CONTAINER_FORM.to_string()))
    );
}

#[test]
fn row_anchors_must_be_quoted() {
    assert_eq!(
        quoted_anchors("Alice", "row anchor"),
        Err("expected a quoted row anchor after 'containing'".to_string())
    );
}

/// `and` followed by unquoted words ends the anchors; the words are handed
/// back as the rest of the step.
#[test]
fn and_before_unquoted_words_ends_the_anchors() {
    assert_eq!(
        quoted_anchors(r#""Alice" and then some"#, "row anchor"),
        Ok(("Alice".to_string(), vec![], "and then some".to_string()))
    );
}
