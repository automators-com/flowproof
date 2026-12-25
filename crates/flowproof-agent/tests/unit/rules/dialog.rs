//! Unit tests for `src/rules/dialog.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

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
