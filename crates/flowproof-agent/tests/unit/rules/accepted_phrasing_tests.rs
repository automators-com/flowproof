//! Unit tests for `src/rules.rs`. Compiled as that file's `accepted_phrasing_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! Phrasings the rules accept that no other test writes out.

use super::*;

fn plain_on(app: &str, text: &str) -> Vec<ResolvedAction> {
    resolve_step(app, &SpecStep::Plain(text.to_string()))
        .unwrap_or_else(|e| panic!("'{text}' must parse: {e}"))
}

#[test]
fn a_checkbox_can_be_named_by_its_id() {
    assert_eq!(
        plain_on("web", "Check the remember checkbox"),
        vec![ResolvedAction::SetChecked {
            target: Target::id("remember"),
            checked: true,
        }]
    );
    assert_eq!(
        plain_on("web", "Uncheck the remember checkbox"),
        vec![ResolvedAction::SetChecked {
            target: Target::id("remember"),
            checked: false,
        }]
    );
}

#[test]
fn a_dropdown_can_be_named_by_its_id() {
    assert_eq!(
        plain_on("web", "Select Admin from the role dropdown"),
        vec![ResolvedAction::TypeText {
            target: Target::id("role"),
            text: "Admin".into(),
        }]
    );
}

#[test]
fn a_count_capture_accepts_the_singular_verb() {
    assert_eq!(
        plain_on("web", r#"Remember how many "Row" appears as rows"#),
        vec![ResolvedAction::Capture {
            target: Target::text("Row"),
            name: "rows".into(),
            count: true,
        }]
    );
}

#[test]
fn a_drag_needs_no_article_on_either_end() {
    assert_eq!(
        plain_on("web", r#"Drag "Card" onto "Done""#),
        vec![ResolvedAction::Drag {
            target: Target::text("Card"),
            label: "Card".into(),
            onto: Target::text("Done"),
            onto_label: "Done".into(),
        }]
    );
}

#[test]
fn the_calculator_knows_every_operator_word() {
    for (word, id, label) in [
        ("minus", "minusButton", "Minus"),
        ("subtract", "minusButton", "Minus"),
        ("times", "multiplyButton", "Multiply by"),
        ("multiply", "multiplyButton", "Multiply by"),
        ("divide", "divideButton", "Divide by"),
        ("clear", "clearButton", "Clear"),
    ] {
        assert_eq!(
            plain_on("calc", &format!("Press {word}")),
            vec![ResolvedAction::Press {
                target: Target::id(id),
                label: label.into(),
                dialog: None,
            }],
            "Press {word}"
        );
    }
}

/// Text that is not all digits is not calculator shorthand, so it is typed
/// as written instead of being pressed key by key.
#[test]
fn the_calculator_types_text_that_is_not_a_number_as_written() {
    assert_eq!(
        plain_on("calc", "Type 5x"),
        vec![ResolvedAction::TypeFocused { text: "5x".into() }]
    );
}

#[test]
fn the_command_key_has_four_spellings() {
    for chord in ["meta+v", "win+v", "cmd+v", "Command+V"] {
        assert_eq!(
            parse_key_chord(chord),
            Some(("v".to_string(), vec![KeyModifier::Win])),
            "{chord}"
        );
    }
}

#[test]
fn a_cookie_fact_reads_the_way_browsers_spell_it() {
    assert_eq!(CookieFact::Exists.label(), "present");
    assert_eq!(CookieFact::HttpOnly.label(), "httpOnly");
    assert_eq!(CookieFact::Secure.label(), "secure");
    assert_eq!(CookieFact::Persistent.label(), "persistent");
}

#[test]
fn the_whole_surface_is_a_target_token() {
    assert_eq!(target_from_token("surface"), Some(Target::Surface));
}

/// A prefix with nothing after it is not a selector: the label is kept
/// as the text it is.
#[test]
fn an_empty_selector_prefix_is_read_as_text() {
    assert_eq!(target_from_label("css:"), Target::text("css:"));
    assert_eq!(target_from_label("id: "), Target::text("id: "));
    assert_eq!(target_from_label("text:"), Target::text("text:"));
}

/// `x times` is not a count, so the words stay part of the expected text.
#[test]
fn a_count_that_is_not_a_number_is_part_of_the_text() {
    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "page shows Total x times".to_string(),
        },
    )
    .expect("parses");
    assert!(
        matches!(
            &actions[..],
            [ResolvedAction::AssertText {
                expected,
                matcher: TextMatch::Contains,
                ..
            }] if expected == "Total x times"
        ),
        "{actions:?}"
    );
}
