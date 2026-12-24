//! Unit tests for `src/rules/text.rs`. Compiled as that file's `tests` module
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
fn an_option_list_with_an_unclosed_or_empty_option_says_so() {
    for list in [r#""Admin", "Editor"#, r#""", "Editor""#] {
        let reason = why(quoted_list("step", list).expect_err("a broken list"));
        assert_eq!(reason, "an option is missing its closing quote", "{list}");
    }
}
