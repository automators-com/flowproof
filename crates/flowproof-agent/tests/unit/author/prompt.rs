//! Unit tests for `src/author/prompt.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test.

use super::*;
use crate::author::tests::*;

#[test]
fn the_blank_start_page_is_named_as_intentional() {
    let ctx = |url| AuthorContext {
        flow_name: "x",
        app: "web",
        url,
        prior_steps: &[],
        intent: "open https://a.example.test and sign in",
        scene: "[]",
        captures: &[],
        today: None,
        page_text: None,
        readings: None,
    };
    assert!(user_prompt(&ctx(Some(crate::recorder::BLANK_START))).contains("blank page on purpose"));
    assert!(!user_prompt(&ctx(Some("https://a.example.test/"))).contains("blank page on purpose"));
}

#[test]
fn prompt_contract_is_semantic_and_framework_grounded() {
    assert!(SYSTEM_PROMPT.contains("Interpret the user's meaning"));
    assert!(SYSTEM_PROMPT.contains("terse, conversational, indirect, or use synonyms"));
    assert!(SYSTEM_PROMPT.contains("user never needs to provide selectors"));
    assert!(SYSTEM_PROMPT.contains("Never invent a selector"));

    for instruction in [
        "Put Ada in the name field",
        "The person's name should be Ada",
        "Could you fill in Ada where this page asks who I am?",
        "name = Ada please",
    ] {
        let prompt = user_prompt(&AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: instruction,
            ..ctx()
        });
        assert!(
            prompt.contains(&format!("Current step to perform: {instruction}")),
            "the raw wording must reach the semantic model unchanged"
        );
        assert!(
            prompt.contains("css:#name"),
            "the live deterministic target inventory must accompany the intent"
        );
    }
}

/// On a pixels-only screen the model is told up front that a standing
/// message is not the previous step's failure; elsewhere it is not.
#[test]
fn the_prompt_explains_standing_messages_on_vision_only() {
    let line = "1/01 :Eingabe unvollständig";
    assert!(user_prompt(&AuthorContext {
        readings: Some(readings(line, line)),
        ..ctx()
    })
    .contains("standing messages"));
    assert!(!user_prompt(&ctx()).contains("standing messages"));
}

#[test]
fn prompt_contract_asks_for_the_whole_step() {
    assert!(SYSTEM_PROMPT.contains("a unit of INTENT, not a single click"));
    assert!(SYSTEM_PROMPT.contains("CARRY OUT THE WHOLE STEP"));
    assert!(SYSTEM_PROMPT.contains("cover EVERY field it names"));
    assert!(
        SYSTEM_PROMPT.contains("`options`"),
        "the model is told a dropdown's options are authoritative"
    );
    assert!(
        SYSTEM_PROMPT.contains("`rule`") && SYSTEM_PROMPT.contains("`invalid`"),
        "the model is told what the page states and what it has already refused"
    );
}

/// A flow may pin the browser clock, so the model's own sense of now is
/// not the application's. Without the date in front of it, an invented
/// start date lands in the app's past, the form refuses it, and the
/// wizard stops moving for a reason no element carries a mark for.
#[test]
fn the_prompt_carries_the_date_the_application_believes_it_is() {
    let dated = user_prompt(&AuthorContext {
        today: Some("2026-08-04"),
        ..ctx()
    });
    assert!(
        dated.contains("2026-08-04") && dated.contains("not to your own sense of now"),
        "the authoring prompt states the application's own date: {dated}"
    );
    assert!(
        !user_prompt(&ctx()).contains("Today, as the application sees it"),
        "a driver that cannot tell contributes nothing rather than guessing"
    );
}

/// The elements say what exists; only the words say why the page refused.
#[test]
fn the_prompt_carries_what_the_screen_reads() {
    let spoken = user_prompt(&AuthorContext {
        page_text: Some("Please, select a price option to send the quote."),
        readings: None,
        ..ctx()
    });
    assert!(
        spoken.contains("Please, select a price option"),
        "the page's own words reach the model: {spoken}"
    );
    assert!(
        !user_prompt(&ctx()).contains("What the screen reads right now"),
        "a page that said nothing adds nothing"
    );
}

#[test]
fn prompt_lists_capture_names_without_values() {
    let captures = vec!["order_number".into(), "customer_id".into()];
    let prompt = user_prompt(&AuthorContext {
        today: None,
        page_text: None,
        readings: None,
        captures: &captures,
        ..ctx()
    });
    assert!(prompt.contains(r#"Remembered captures in scope: ["order_number","customer_id"]"#));
}
