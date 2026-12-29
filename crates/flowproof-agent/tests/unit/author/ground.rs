//! Unit tests for `src/author/ground.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test.

use super::*;
use crate::author::tests::*;

#[test]
fn model_key_chords_are_split_before_they_reach_native_input() {
    use flowproof_trace::format::KeyModifier;
    for (chord, key, modifiers) in [
        ("Control+l", "l", vec![KeyModifier::Ctrl]),
        (
            "Ctrl+Shift+L",
            "l",
            vec![KeyModifier::Ctrl, KeyModifier::Shift],
        ),
        ("Alt+F4", "F4", vec![KeyModifier::Alt]),
        ("Meta", "Meta", vec![]),
        ("Win", "Meta", vec![]),
        ("Windows", "Meta", vec![]),
        ("L", "l", vec![]),
    ] {
        let actions = ground_one(
            serde_json::json!({"action":"press_key", "key":chord}),
            &[],
            "[]",
            "vision",
            "Focus the address bar",
            &[],
            &mut std::collections::BTreeSet::new(),
        )
        .expect("valid key chord");
        assert_eq!(
            actions,
            vec![ResolvedAction::PressKey {
                key: key.into(),
                modifiers
            }]
        );
    }
    for invalid in ["Hyper+l", "Control+", "the \"Delete\" button"] {
        assert!(ground_one(
            serde_json::json!({"action":"press_key", "key":invalid}),
            &[],
            "[]",
            "vision",
            "Focus the address bar",
            &[],
            &mut std::collections::BTreeSet::new()
        )
        .is_err());
    }
}

/// A scene with one of each kind of entry grounding treats differently: an
/// ordinary control, text that can be read but not acted on, a collection,
/// a target that is no token, and a target that only its `css` can ground.
const GROUNDING_SCENE: &str = r##"[
        {"target":"css:#go","tag":"button","label":"Go"},
        {"target":"css:#note","tag":"p","label":"Note","actionable":false},
        {"target":"css:#rows","tag":"collection","label":"Rows"},
        {"target":"bad token","tag":"button","label":"Broken"},
        {"target":"Save","css":"#save","tag":"button","label":"Save"}
    ]"##;

fn ground(
    reply: &str,
    scene: &str,
    intent: &str,
    captures: &[&str],
) -> Result<Vec<ResolvedAction>, GroundingError> {
    let captures: Vec<String> = captures.iter().map(|name| name.to_string()).collect();
    parse_and_ground(
        reply,
        &scene_targets(scene),
        scene,
        "web",
        intent,
        &captures,
        &mut std::collections::BTreeSet::new(),
    )
}

/// What grounding refuses `reply` with.
fn refusal(reply: &str, scene: &str, intent: &str, captures: &[&str]) -> GroundingError {
    match ground(reply, scene, intent, captures) {
        Ok(actions) => panic!("the reply must be refused, but grounded to {actions:?}"),
        Err(error) => error,
    }
}

/// The refusal for `reply` on [`GROUNDING_SCENE`], as the model reads it.
fn refused(reply: &str) -> String {
    refusal(reply, GROUNDING_SCENE, "Do the thing", &[]).to_string()
}

/// What `reply` grounds to on [`GROUNDING_SCENE`].
fn grounded(reply: &str) -> Vec<ResolvedAction> {
    match ground(reply, GROUNDING_SCENE, "Do the thing", &[]) {
        Ok(actions) => actions,
        Err(error) => panic!("the reply must ground, but was refused: {error}"),
    }
}

#[test]
fn an_action_outside_the_vocabulary_is_refused_by_name() {
    let message = refused(r##"{"action":"teleport","target":"css:#go"}"##);
    assert_eq!(message, "unknown action 'teleport'");
}

#[test]
fn a_reply_that_is_not_an_action_or_a_list_of_them_is_refused() {
    let message = refused(r##"{"action":5}"##);
    assert!(message.contains("reply is not a valid action"), "{message}");
    let message = refused(r##"{"actions":5}"##);
    assert_eq!(message, "'actions' must be an array of action objects");
    let message = refused("7");
    assert_eq!(
        message,
        "reply must be an action object or an array of them, not 7"
    );
}

#[test]
fn a_listed_target_that_is_not_a_token_is_refused() {
    let message = refused(r##"{"action":"click","target":"bad token"}"##);
    assert_eq!(
        message,
        "listed target 'bad token' is not a well-formed token"
    );
}

/// A scene entry marked not actionable can be asserted on, never acted on:
/// every action kind refuses it, each in its own words.
#[test]
fn an_element_that_can_only_be_read_cannot_be_acted_on() {
    for (reply, what) in [
        (
            r##"{"action":"set_checked","target":"css:#note","checked":true}"##,
            "checkbox target",
        ),
        (
            r##"{"action":"click","target":"css:#note"}"##,
            "click target",
        ),
        (
            r##"{"action":"click_at","target":"css:#note","x_pct":50,"y_pct":50}"##,
            "click_at target",
        ),
        (
            r##"{"action":"drag","target":"css:#note","onto":"css:#go"}"##,
            "drag source",
        ),
        (
            r##"{"action":"drag","target":"css:#go","onto":"css:#note"}"##,
            "drag destination",
        ),
        (
            r##"{"action":"type_text","target":"css:#note","text":"x"}"##,
            "type_text target",
        ),
        (
            r##"{"action":"select_options","target":"css:#note","values":["a"]}"##,
            "select_options target",
        ),
        (
            r##"{"action":"select_option","target":"css:#note","text":"a"}"##,
            "select_option target",
        ),
    ] {
        assert_eq!(
            refused(reply),
            format!("{what} is readable but not actionable"),
            "{reply}"
        );
    }
    let message = refusal(
        r##"{"action":"type_captured","target":"css:#note","capture":"order_number"}"##,
        GROUNDING_SCENE,
        "Type the order number",
        &["order_number"],
    )
    .to_string();
    assert_eq!(
        message,
        "type_captured target is readable but not actionable"
    );
}

#[test]
fn a_checked_state_can_be_asserted_and_needs_its_value() {
    let actions = grounded(r##"{"action":"assert_checked","target":"css:#go","checked":true}"##);
    assert!(
        matches!(
            actions.as_slice(),
            [ResolvedAction::AssertChecked { target, checked: true, .. }] if *target == Target::css("#go")
        ),
        "{actions:?}"
    );
    let message = refused(r##"{"action":"assert_checked","target":"css:#go"}"##);
    assert_eq!(message, "assert_checked needs boolean checked");
}

#[test]
fn a_listed_collection_can_be_counted_and_needs_its_count() {
    let actions = grounded(r##"{"action":"assert_count","target":"css:#rows","count":0}"##);
    assert!(
        matches!(
            actions.as_slice(),
            [ResolvedAction::AssertCount { target, count: 0, .. }] if *target == Target::css("#rows")
        ),
        "{actions:?}"
    );
    let message = refused(r##"{"action":"assert_count","target":"css:#rows"}"##);
    assert_eq!(message, "assert_count needs integer count");
}

#[test]
fn a_drag_needs_a_listed_well_formed_destination() {
    let message = refused(r##"{"action":"drag","target":"css:#go","onto":"css:#nowhere"}"##);
    assert_eq!(
        message,
        "drag target 'css:#nowhere' is not one of the listed elements"
    );
    let message = refused(r##"{"action":"drag","target":"css:#go","onto":"bad token"}"##);
    assert_eq!(
        message,
        "listed drag target 'bad token' is not a well-formed token"
    );
}

#[test]
fn scrolling_an_element_into_view_takes_no_offset() {
    let message = refused(r##"{"action":"scroll_into_view","target":"css:#go","to_px":40}"##);
    assert_eq!(message, "scroll_into_view does not accept to_px");
}

#[test]
fn an_exact_text_check_is_grounded_as_equals() {
    let actions = grounded(
        r##"{"action":"assert_text","target":"css:#go","expected":"Go","contains":false}"##,
    );
    assert!(
        matches!(
            actions.as_slice(),
            [ResolvedAction::AssertText {
                matcher: crate::rules::TextMatch::Equals,
                ..
            }]
        ),
        "{actions:?}"
    );
}

/// A scene entry whose `target` is not a token still grounds through the
/// `css` it carries.
#[test]
fn a_scene_entry_is_grounded_through_its_css_when_its_target_is_no_token() {
    let actions = grounded(r##"{"action":"click","target":"Save"}"##);
    assert_eq!(
        actions,
        vec![ResolvedAction::Press {
            target: Target::css("#save"),
            label: "Save".into(),
            dialog: None,
        }]
    );
}

#[test]
fn a_typed_capture_must_be_the_one_the_step_means() {
    const TYPE_ORDER: &str =
        r##"{"action":"type_captured","target":"css:#go","capture":"order_number"}"##;
    let both = ["order_number", "invoice_number"];

    // Not remembered at all.
    let message = refusal(
        r##"{"action":"type_captured","target":"css:#go","capture":"invoice_number"}"##,
        GROUNDING_SCENE,
        "Type the invoice number",
        &["order_number"],
    )
    .to_string();
    assert_eq!(
        message,
        "capture 'invoice_number' is not one of the remembered captures in scope"
    );

    // The step names the other capture.
    let message = refusal(
        TYPE_ORDER,
        GROUNDING_SCENE,
        "Enter the invoice number in the field",
        &both,
    )
    .to_string();
    assert_eq!(
        message,
        "the step names capture 'invoice_number', not 'order_number'"
    );

    // The step names neither, or both: only the person can say which.
    for intent in [
        "Enter the number in the field",
        "Enter the order number or the invoice number in the field",
    ] {
        let error = refusal(TYPE_ORDER, GROUNDING_SCENE, intent, &both);
        assert!(
            matches!(error, GroundingError::CaptureAmbiguity(_)),
            "{intent}: {error}"
        );
        let message = error.to_string();
        assert!(message.contains("order_number"), "{message}");
        assert!(message.contains("invoice_number"), "{message}");
    }
}

/// Reports that name no element are answered before any target is resolved.
#[test]
fn a_report_reply_is_answered_without_resolving_a_target() {
    // Made-up data is allowed unless a recording says otherwise, so a model
    // that reports missing data is told to invent it.
    let message = refused(r##"{"action":"data_not_supplied","fields":["Email"]}"##);
    assert!(
        message.contains("data_not_supplied is not a reply for this recording"),
        "{message}"
    );

    let message = refused(r##"{"action":"previous_step_incomplete"}"##);
    assert_eq!(
        message,
        "the previous step left a problem behind; the page reports: the page reports an \
         outstanding problem"
    );

    let message = refusal(
        r##"{"action":"capture_ambiguity"}"##,
        GROUNDING_SCENE,
        "Type it",
        &["order_number"],
    )
    .to_string();
    assert_eq!(
        message,
        "capture_ambiguity needs at least two remembered captures in scope"
    );
}

/// One bad action in a sequence is reported with its position, so the retry
/// is a correction and not a second attempt at the whole step.
#[test]
fn a_refusal_inside_a_sequence_says_which_action_it_was() {
    let message = refused(
        r##"[{"action":"click","target":"css:#go"},{"action":"teleport","target":"css:#go"}]"##,
    );
    assert_eq!(
        message,
        "action 2 of 2 was rejected: unknown action 'teleport'"
    );
}

#[test]
fn refusals_read_as_their_reason() {
    assert_eq!(
        GroundingError::from(String::from("no such thing")).to_string(),
        "no such thing"
    );
    let missing = DataNotSupplied::new(vec![]);
    assert!(
        missing.message().contains("a value the step does not give"),
        "{}",
        missing.message()
    );
    assert_eq!(
        GroundingError::DataNotSupplied(missing.clone()).to_string(),
        missing.reason()
    );
}

/// A rule step is held to the same scene as any other action, and cannot be
/// used to get around the checks the dedicated actions make.
#[test]
fn a_rule_step_cannot_get_around_the_grounding_checks() {
    let message = refused(r##"{"action":"rule_step","step":"Clear the \"css:#note\" field"}"##);
    assert!(
        message.contains("is readable but not actionable"),
        "{message}"
    );

    let message = refusal(
        r##"{"action":"rule_step","step":"Drag \"css:#name\" onto \"css:#greet\""}"##,
        SCENE,
        "Move the name",
        &[],
    )
    .to_string();
    assert!(
        message.contains("rule_step cannot smuggle a drag"),
        "{message}"
    );

    let message = refusal(
        r##"{"action":"rule_step","step":"Remember the \"css:#greet\" as order_number"}"##,
        SCENE,
        "Remember the greeting",
        &["order_number"],
    )
    .to_string();
    assert_eq!(
        message,
        "capture 'order_number' is already in scope; choose a distinct name"
    );

    let message = refusal(
        r##"{"action":"rule_step","step":"Type ${captured.order_number} into the \"css:#name\" field"}"##,
        SCENE,
        "Type the order number",
        &["order_number"],
    )
    .to_string();
    assert_eq!(
        message,
        "rule_step cannot type a capture reference; use type_captured"
    );
}
