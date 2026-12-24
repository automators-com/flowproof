//! Unit tests for `src/rules.rs`. Compiled as that file's `attribute_style_near_miss_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! An attribute, style or element check that is not finished the way its
//! form needs is answered with that form.

use super::*;

fn assert_step(text: &str) -> Result<Vec<ResolvedAction>, RulesError> {
    resolve_step(
        "web",
        &SpecStep::Assert {
            assert: text.to_string(),
        },
    )
}

/// Why `result` was not understood.
fn reason(result: Result<Vec<ResolvedAction>, RulesError>) -> String {
    match result {
        Err(RulesError::Unresolvable { reason, .. }) => reason,
        other => panic!("expected a check the rules do not understand, got {other:?}"),
    }
}

#[test]
fn an_attribute_check_with_only_a_name_names_the_form() {
    let why = reason(assert_step(r#"the "Link" attribute href"#));
    assert_eq!(why, "expected 'attribute <name> is [not] <value>'");
}

#[test]
fn an_attribute_check_without_is_names_both_forms() {
    let why = reason(assert_step(r#"the "Link" attribute href equals /new"#));
    assert!(
        why.starts_with("expected 'attribute <name> is <value>' or"),
        "{why}"
    );
}

#[test]
fn a_style_check_with_only_a_property_names_the_form() {
    let why = reason(assert_step(r#"the "Link" style color"#));
    assert_eq!(why, "expected 'style <prop> is [not] <value>'");
}

#[test]
fn a_style_check_without_is_names_both_forms() {
    let why = reason(assert_step(r#"the "Link" style color equals red"#));
    assert!(
        why.starts_with("expected 'style <prop> is <value>' or"),
        "{why}"
    );
}

#[test]
fn an_element_check_with_no_known_ending_lists_the_element_forms() {
    for text in [
        r#"the "Save" wobbles"#,
        r#"the "Save"#,
        "the save button wobbles",
        // An ordinal on a bare id is not a form.
        "the 2nd save button wobbles",
    ] {
        let why = reason(assert_step(text));
        assert!(
            why.starts_with("expected 'the \"<label>\" field contains <text>'"),
            "'{text}' -> {why}"
        );
    }
}
