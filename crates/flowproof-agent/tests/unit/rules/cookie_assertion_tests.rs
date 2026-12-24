//! Unit tests for `src/rules.rs`. Compiled as that file's `cookie_assertion_tests` module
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
fn the_four_facts_parse() {
    for (text, want) in [
        (r#"cookie "sid" exists"#, CookieFact::Exists),
        (r#"cookie "sid" is httpOnly"#, CookieFact::HttpOnly),
        (r#"cookie "sid" is secure"#, CookieFact::Secure),
        (r#"cookie "sid" is persistent"#, CookieFact::Persistent),
    ] {
        let got = assert_step(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert!(
            matches!(
                got.as_slice(),
                [ResolvedAction::AssertText {
                    target: Target::Surface,
                    matcher: TextMatch::Cookie(fact),
                    expected,
                    ..
                }] if *fact == want && expected == "sid"
            ),
            "{text} parsed as {got:?}"
        );
    }
    // The flag spelling is not case-sensitive, like the rest of the grammar.
    assert!(assert_step(r#"cookie "sid" is HTTPONLY"#).is_ok());
}

/// The whole point of the design: a cookie's VALUE is a credential, so
/// there is no form that can compare one. The refusal has to SAY that,
/// because value comparison is the first thing an author reaches for.
#[test]
fn a_value_assertion_is_refused_and_says_why() {
    for text in [
        r#"cookie "sid" is abc123"#,
        r#"cookie "sid" contains abc123"#,
        r#"cookie "sid" is ${SESSION}"#,
    ] {
        let err = assert_step(text).expect_err("a cookie value cannot be asserted");
        assert!(
            err.to_string().contains("credential"),
            "{text} must be refused as a credential: {err}"
        );
    }
}

#[test]
fn an_unnamed_cookie_is_a_parse_error() {
    let err = assert_step("cookie exists").expect_err("a cookie must be named");
    assert!(err.to_string().contains("must be named"), "{err}");
}
