//! Unit tests for `src/rules.rs`. Compiled as that file's `missing_piece_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! A step that names its action but leaves a piece out says which piece.

use super::*;

fn plain(text: &str) -> Result<Vec<ResolvedAction>, RulesError> {
    resolve_step("web", &SpecStep::Plain(text.to_string()))
}

/// Why `result` was not understood.
fn reason(result: Result<Vec<ResolvedAction>, RulesError>) -> String {
    match result {
        Err(RulesError::Unresolvable { reason, .. }) => reason,
        other => panic!("expected a step the rules do not understand, got {other:?}"),
    }
}

fn assert_step(text: &str) -> Result<Vec<ResolvedAction>, RulesError> {
    resolve_step(
        "web",
        &SpecStep::Assert {
            assert: text.to_string(),
        },
    )
}

#[test]
fn a_type_step_with_no_text_says_the_text_is_missing() {
    // Two spaces: the text between `Type` and `into` is empty.
    let why = reason(plain(r#"Type  into the "Name" field"#));
    assert_eq!(why, "missing text to type");
}

#[test]
fn an_upload_step_with_no_path_says_the_path_is_missing() {
    let why = reason(plain(r#"Upload  into the "Avatar" field"#));
    assert_eq!(why, "missing file path to upload");
    // A pair of quotes with nothing between them is no path either.
    let why = reason(plain(r#"Upload "" into the "Avatar" field"#));
    assert_eq!(why, "missing file path to upload");
}

#[test]
fn a_cookie_check_with_an_unclosed_name_says_so() {
    let why = reason(assert_step(r#"cookie "sid exists"#));
    assert_eq!(why, "unterminated cookie name");
}

#[test]
fn a_cookie_check_with_a_blank_name_says_so() {
    let why = reason(assert_step(r#"cookie " " exists"#));
    assert_eq!(why, "no cookie name");
}
