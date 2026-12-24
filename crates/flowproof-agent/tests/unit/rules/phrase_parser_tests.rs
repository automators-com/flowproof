//! Unit tests for `src/rules.rs`. Compiled as that file's `phrase_parser_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! The small parsers behind a step's phrases: a dialog suffix, an iframe
//! or container scope, a quoted list, a capture reference.

use super::*;

fn why(err: RulesError) -> String {
    match err {
        RulesError::Unresolvable { reason, .. } => reason,
        other => panic!("expected a phrase the rules do not understand, got {other:?}"),
    }
}

#[test]
fn a_dialog_suffix_that_is_not_one_of_the_three_names_them() {
    for clause in [
        "answering the question",
        r#"answering the prompt with "yes" please"#,
        "confirming the dialog",
    ] {
        let reason = why(parse_dialog_clause("step", clause).expect_err("not a dialog suffix"));
        assert!(
            reason.starts_with("expected a dialog suffix"),
            "'{clause}' -> {reason}"
        );
    }
}

#[test]
fn a_dialog_message_must_be_followed_by_the_word_dialog() {
    let reason =
        why(parse_dialog_message("step", r#" the "Delete?" popup"#).expect_err("not a dialog"));
    assert!(
        reason.starts_with("expected 'the \"<message>\" dialog' or 'the dialog'"),
        "{reason}"
    );
}

/// A comma in ordinary text does not start a dialog suffix.
#[test]
fn a_comma_without_a_dialog_word_is_left_alone() {
    let (dialog, rest) = split_dialog("step", "Save, then leave").expect("parses");
    assert_eq!(dialog, None);
    assert_eq!(rest, "Save, then leave");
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

#[test]
fn an_option_list_with_an_unclosed_or_empty_option_says_so() {
    for list in [r#""Admin", "Editor"#, r#""", "Editor""#] {
        let reason = why(quoted_list("step", list).expect_err("a broken list"));
        assert_eq!(reason, "an option is missing its closing quote", "{list}");
    }
}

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
