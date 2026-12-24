//! Unit tests for `src/rules.rs`. Compiled as that file's `role_noun_tail_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

fn assert_step(text: &str) -> Result<Vec<ResolvedAction>, RulesError> {
    resolve_step(
        "web",
        &SpecStep::Assert {
            assert: text.to_string(),
        },
    )
}

/// The noun is dropped, not enforced: `the "Username" field is
/// visible` must resolve to EXACTLY the action of `the "Username" is
/// visible`.
#[test]
fn role_nouns_compose_with_visibility_enabled_and_empty_tails() {
    for (with_noun, bare) in [
        (
            r#"the "Username" field is visible"#,
            r#"the "Username" is visible"#,
        ),
        (
            r#"the "Username" field is not visible"#,
            r#"the "Username" is not visible"#,
        ),
        (
            r#"the "Save" button is enabled"#,
            r#"the "Save" is enabled"#,
        ),
        (
            r#"the "Save" button is disabled"#,
            r#"the "Save" is disabled"#,
        ),
        (
            r#"the "Country" dropdown is empty"#,
            r#"the "Country" is empty"#,
        ),
        (
            r#"the "Country" dropdown is not empty"#,
            r#"the "Country" is not empty"#,
        ),
        (
            r#"the "Terms" checkbox is visible"#,
            r#"the "Terms" is visible"#,
        ),
        (r#"the "Docs" link is visible"#, r#"the "Docs" is visible"#),
        // The noun composes with a scope: split_scope rebinds the
        // tail, then the noun drops in the rebound tail.
        (
            r#"the "Amount" field in the item containing "Invoice 4711" is visible"#,
            r#"the "Amount" in the item containing "Invoice 4711" is visible"#,
        ),
    ] {
        let noun_actions =
            assert_step(with_noun).unwrap_or_else(|e| panic!("'{with_noun}' must parse: {e}"));
        let bare_actions = assert_step(bare).unwrap_or_else(|e| panic!("'{bare}' must parse: {e}"));
        assert_eq!(
            noun_actions, bare_actions,
            "'{with_noun}' must resolve like '{bare}'"
        );
    }
}

/// `checkbox is checked` keeps its REQUIRED noun: the form is
/// untouched by the optional-noun rule, and the bare spelling stays
/// an error.
#[test]
fn checkbox_is_checked_keeps_its_required_noun() {
    assert!(matches!(
        assert_step(r#"the "Terms" checkbox is checked"#).as_deref(),
        Ok([ResolvedAction::AssertChecked { checked: true, .. }])
    ));
    assert!(matches!(
        assert_step(r#"the "Terms" checkbox is not checked"#).as_deref(),
        Ok([ResolvedAction::AssertChecked { checked: false, .. }])
    ));
    assert!(assert_step(r#"the "Terms" is checked"#).is_err());
}

/// A noun with anything OTHER than a state tail after it is still the
/// error it always was, and the error now teaches the optional noun.
#[test]
fn a_noun_without_a_state_tail_is_still_an_error() {
    let err = assert_step(r#"the "Username" field is huge"#).expect_err("must not resolve");
    assert!(err.to_string().contains("role noun"), "{err}");
}
