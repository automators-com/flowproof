//! Unit tests for `src/rules.rs`. Compiled as that file's `element_count_tests` module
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
fn is_empty_and_is_not_empty_resolve() {
    let empty = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "the \"Balance\" is empty".to_string(),
        },
    )
    .expect("resolves");
    assert!(matches!(
        empty.as_slice(),
        [ResolvedAction::AssertText {
            matcher: TextMatch::Empty(true),
            ..
        }]
    ));
    let not_empty = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "the \"Balance\" is not empty".to_string(),
        },
    )
    .expect("resolves");
    assert!(matches!(
        not_empty.as_slice(),
        [ResolvedAction::AssertText {
            matcher: TextMatch::Empty(false),
            ..
        }]
    ));
}

#[test]
fn the_count_form_resolves() {
    let actions = assert_step("the \"Row\" appears 3 times").expect("resolves");
    match actions.as_slice() {
        [ResolvedAction::AssertCount { count, .. }] => assert_eq!(*count, 3),
        other => panic!("expected a count assertion, got {other:?}"),
    }
    // Singular reads naturally for one, and zero is a real question.
    assert!(matches!(
        assert_step("the \"Row\" appears 1 time").as_deref(),
        Ok([ResolvedAction::AssertCount { count: 1, .. }])
    ));
    assert!(matches!(
        assert_step("the \"Row\" appears 0 times").as_deref(),
        Ok([ResolvedAction::AssertCount { count: 0, .. }])
    ));
    // A css target counts too - the anchor is whatever addresses the
    // element, same as every other assertion.
    assert!(assert_step("the \"css:.row\" appears 2 times").is_ok());
}

/// Counting an ordinal has no answer: `the 2nd "Row"` is ONE element by
/// construction. Saying so beats silently counting something else.
#[test]
fn an_ordinal_cannot_be_counted() {
    let err = assert_step("the 2nd \"Row\" appears 3 times").expect_err("no answer");
    assert!(err.to_string().contains("ordinal"), "{err}");
}

#[test]
fn a_missing_or_bad_count_is_a_clean_error() {
    for step in [
        "the \"Row\" appears 3",
        "the \"Row\" appears many times",
        "the \"Row\" appears times",
    ] {
        let err = assert_step(step).expect_err("must not resolve");
        let m = err.to_string();
        assert!(
            m.contains("appears <N> times") || m.contains("whole number"),
            "step '{step}': {m}"
        );
    }
}

/// The element count and the SUBSTRING count are different questions
/// and stay different forms: three rows whose labels repeat a word are
/// still three rows.
#[test]
fn the_surface_text_count_is_untouched() {
    assert!(matches!(
        assert_step("page shows Row 3 times").as_deref(),
        Ok([ResolvedAction::AssertText { .. }])
    ));
}
