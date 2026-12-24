//! Unit tests for `src/rules.rs`. Compiled as that file's `page_title_tests` module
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

#[test]
fn the_title_pair_parses_as_a_surface_assertion() {
    assert!(matches!(
        assert_step("page title is Settings").as_deref(),
        Ok([ResolvedAction::AssertText {
            target: Target::Surface,
            matcher: TextMatch::TitleEquals,
            expected,
            ..
        }]) if expected == "Settings"
    ));
    assert!(matches!(
        assert_step("page title contains Strapi").as_deref(),
        Ok([ResolvedAction::AssertText {
            target: Target::Surface,
            matcher: TextMatch::TitleContains,
            ..
        }])
    ));
}

/// A title runs to the end of the line, spaces and all - titles are
/// human-facing strings, not locators.
#[test]
fn a_title_may_contain_spaces_and_punctuation() {
    assert!(matches!(
        assert_step("page title is Settings - Strapi Admin").as_deref(),
        Ok([ResolvedAction::AssertText { expected, .. }])
            if expected == "Settings - Strapi Admin"
    ));
}

/// An empty title cannot assert anything, so it is rejected rather than
/// matching whatever the page happens to have. The step is trimmed
/// before parsing, so this lands on the near-miss - which names the
/// form, exactly as it should.
#[test]
fn an_empty_expected_title_is_a_parse_error() {
    let err = assert_step("page title is ").expect_err("an empty title asserts nothing");
    assert!(
        err.to_string().contains("page title is|contains"),
        "the error must name the form: {err}"
    );
    // Same story for the same reason as the url sibling.
    assert!(assert_step("page url is ").is_err());
}

/// The near-miss message must name the form, or the grammar is
/// undiscoverable from the error a typo produces.
#[test]
fn the_near_miss_names_the_title_form() {
    let err = assert_step("page titel is Settings").expect_err("a typo is a near miss");
    assert!(err.to_string().contains("page title is|contains"), "{err}");
}
