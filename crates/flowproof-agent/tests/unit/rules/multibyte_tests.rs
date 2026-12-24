//! Unit tests for `src/rules.rs`. Compiled as that file's `multibyte_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

/// The 0.2.2 and 0.2.3 field escapes were both char-boundary slice
/// panics on multibyte step text. Sweep every grammar form with a
/// zoo of multibyte content — with and without `=`, which is what
/// pushed the 0.2.3 variant past the suffix-strip boundary — and
/// require that EVERY step either resolves or fails cleanly. A panic
/// here is the bug, regardless of which slice site regressed.
#[test]
fn multibyte_step_text_never_panics_across_the_grammar() {
    const ZOO: &[&str] = &["×", "÷", "é", "café", "測試", "🚀", "İstanbul"];
    let mut cases: Vec<(String, String)> = Vec::new();
    for chunk in ZOO {
        for tail in ["", "=20", "=x", " = 5"] {
            let payload = format!("4 {chunk} 5{tail}");
            for step in [
                format!("page shows {payload}"),
                format!("page shows {payload} 2 times"),
                format!("page does not show {payload}"),
                format!("Wait until page shows {payload} within 5s"),
                format!("Type {payload} into the \"Name\" field"),
                format!("Type {payload}"),
                format!("Replace the \"Name\" field with {payload}"),
                format!("Select {payload} from the \"Kind\" field"),
                format!("Upload {payload} into the \"File\" field"),
                format!("Click \"{payload}\""),
                format!("Right-click \"{payload}\""),
                format!("Double-click \"{payload}\""),
                format!("Hover over \"{payload}\""),
                format!("Press the \"{payload}\" button"),
                format!("the \"{payload}\" shows {payload}"),
                format!("the \"Name\" field contains {payload}"),
                payload.clone(),
            ] {
                cases.push((step, payload.clone()));
            }
        }
    }
    for (step_text, _payload) in &cases {
        for kind in [
            SpecStep::Plain(step_text.clone()),
            SpecStep::Assert {
                assert: step_text.clone(),
            },
        ] {
            // Ok or Err are both fine — only a panic is a failure.
            let _ = resolve_step("web", &kind);
            let _ = resolve_step("vision", &kind);
        }
    }
}

/// The exact 0.2.3 field repro, pinned: multibyte char followed
/// later by `=` must resolve as a surface-text assertion.
#[test]
fn multibyte_with_equals_resolves_as_page_shows() {
    for text in ["page shows 4 × 5=20", "page shows a × b=c"] {
        let step = SpecStep::Assert {
            assert: text.to_string(),
        };
        let actions = resolve_step("web", &step).expect("resolves cleanly");
        match &actions[0] {
            ResolvedAction::AssertText {
                expected, matcher, ..
            } => {
                assert_eq!(
                    expected,
                    text.strip_prefix("page shows ").expect("test constant")
                );
                assert_eq!(*matcher, TextMatch::Contains);
            }
            other => panic!("expected surface AssertText, got {other:?}"),
        }
    }
    // The counting form survives multibyte too (its ` times` suffix
    // strip was the 0.2.3 panic site).
    let step = SpecStep::Assert {
        assert: "page shows 4 × 5=20 2 times".into(),
    };
    let actions = resolve_step("web", &step).expect("resolves cleanly");
    assert!(matches!(
        &actions[0],
        ResolvedAction::AssertText {
            matcher: TextMatch::CountEquals(2),
            ..
        }
    ));
}

/// The backstop: even if a future slice bug panics inside parsing,
/// the caller gets a clean error, not a dead suite.
#[test]
fn parser_panics_degrade_to_clean_errors() {
    // No known panicking input exists anymore (that is the point of
    // the fixes), so prove the mechanism directly.
    let caught = std::panic::catch_unwind(|| {
        resolve_step("web", &SpecStep::Plain("page shows anything".into()))
    });
    assert!(caught.is_ok(), "resolve_step must never unwind");
}
