//! Unit tests for `src/author.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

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

use super::*;

struct Scripted {
    replies: Vec<String>,
    calls: usize,
}

impl ModelClient for Scripted {
    fn complete(&mut self, _system: &str, _user: &str) -> Result<String, AgentError> {
        let reply = self.replies.get(self.calls).cloned().unwrap_or_default();
        self.calls += 1;
        Ok(reply)
    }

    fn identity(&self) -> (String, String) {
        ("scripted".into(), "test".into())
    }
}

#[test]
fn empty_list_check_cannot_count_an_unrelated_input() {
    let reply = r##"{"action":"assert_count","target":"css:#name","count":1}"##;
    let mut client = Scripted {
        replies: vec![reply.into(), reply.into()],
        calls: 0,
    };
    let error = author_checks(&mut client, &ctx()).expect_err("input count is not a list check");
    assert!(error.to_string().contains("collection target"));
}

#[test]
fn natural_check_rejects_mutation_and_retries_as_assertion() {
    let mut client = Scripted {
        replies: vec![
            r##"{"action":"click","target":"css:#greet"}"##.into(),
            r##"{"action":"assert_visible","target":"css:#greet","present":true}"##.into(),
        ],
        calls: 0,
    };
    let (actions, continues) = author_checks(&mut client, &ctx()).expect("check authored");
    assert_eq!(client.calls, 2);
    assert!(!continues);
    assert!(matches!(
        actions[0],
        ResolvedAction::AssertPresence { present: true, .. }
    ));
}

#[test]
fn natural_check_never_accepts_actions_or_continuations() {
    for reply in [
        r##"{"action":"set_checked","target":"css:#greet","checked":true}"##,
        r##"[{"action":"assert_text","target":"surface","expected":"Done"},{"action":"step_continues"}]"##,
        r##"{"action":"rule_step","step":"Click \"css:#greet\""}"##,
    ] {
        let mut client = Scripted {
            replies: vec![reply.into(), reply.into()],
            calls: 0,
        };
        assert!(
            author_checks(&mut client, &ctx()).is_err(),
            "must refuse {reply}"
        );
    }
}

#[test]
fn natural_checkbox_and_negative_check_use_structured_actions() {
    let mut client = Scripted { replies: vec![
            r##"{"action":"set_checked","target":"css:#greet","checked":true}"##.into(),
            r##"{"action":"assert_text","target":"surface","expected":"Prepare customer demo","negate":true}"##.into(),
        ], calls: 0 };
    let actions = author_steps(&mut client, &ctx()).expect("checkbox authored");
    assert!(matches!(
        actions[0],
        ResolvedAction::SetChecked { checked: true, .. }
    ));
    let (actions, _) = author_checks(&mut client, &ctx()).expect("absence check authored");
    assert!(matches!(
        actions[0],
        ResolvedAction::AssertText {
            matcher: crate::rules::TextMatch::NotContains,
            ..
        }
    ));
}

const SCENE: &str = r##"[
        {"target":"css:#name","css":"#name","tag":"input","label":"Your name"},
        {"target":"css:#greet","css":"#greet","tag":"button","text":"Greet"}
    ]"##;

/// A desktop (UIA) scene: native ids and text anchors, no css anywhere.
const UIA_SCENE: &str = r##"[
        {"target":"id:15","control_type":"Edit","text":"Text editor"},
        {"target":"text:Close","control_type":"Button","text":"Close"}
    ]"##;

const SCOPED_SCENE: &str = r##"[
        {
          "target":"scoped:css:div.row.propertyGrid containing \"order id\" > css:div.col-md-4.border:not(.bg-info)",
          "css":"body > div:nth-of-type(3) > div:nth-of-type(2)",
          "tag":"div",
          "actionable":false,
          "text":"1092875",
          "scope":{
            "container":"css:div.row.propertyGrid",
            "anchor":"order id",
            "inner":"css:div.col-md-4.border:not(.bg-info)"
          }
        }
    ]"##;

const HUMAN_PRIMITIVE_SCENE: &str = r##"[
        {"target":"css:#task-1","tag":"tr","actionable":true,"text":"task 1"},
        {"target":"css:#todo","tag":"tbody","actionable":true,"label":"todo drop area"},
        {"target":"css:#half","tag":"button","actionable":true,"text":"Click into my right half"},
        {"target":"css:#rows tr","tag":"collection","actionable":false,"count":7,"label":"displayed table rows"},
        {"target":"css:#methods","tag":"select","actionable":true,"label":"testing methods"},
        {
          "target":"framed:\"container\" > css:body",
          "tag":"body",
          "actionable":false,
          "label":"scroll surface",
          "scope":{"frame":"container","inner":"css:body"}
        },
        {
          "target":"framed:\"container\" > css:#textfield",
          "tag":"input",
          "actionable":true,
          "label":"text field",
          "scope":{"frame":"container","inner":"css:#textfield"}
        }
    ]"##;

fn ctx<'a>() -> AuthorContext<'a> {
    AuthorContext {
        today: None,
        page_text: None,
        readings: None,
        flow_name: "Greet",
        app: "web",
        url: Some("file:///greeter.html"),
        prior_steps: &[],
        intent: "Put Ada into the box labelled name",
        scene: SCENE,
        captures: &[],
    }
}

fn asks_first(variables: &[&str]) -> DataPolicy {
    DataPolicy {
        variables: variables.iter().map(|name| name.to_string()).collect(),
        invent: false,
    }
}

/// The model hears which values were supplied, by name, and how to type
/// one; whether it may make up the rest is the person's call (#943).
#[test]
fn the_data_rule_names_supplied_values_and_says_whether_to_invent() {
    let asking = data_rule(&asks_first(&["FIRST_NAME", "LAST_NAME"]));
    assert!(
        asking.contains(r#"by name: ["FIRST_NAME","LAST_NAME"]"#),
        "{asking}"
    );
    assert!(asking.contains("written ${NAME}"), "{asking}");
    assert!(asking.contains("Do NOT invent data"), "{asking}");
    assert!(
        asking.contains(r#"{"action":"data_not_supplied","fields":["#),
        "{asking}"
    );

    let allowed = data_rule(&DataPolicy {
        variables: vec!["FIRST_NAME".into()],
        invent: true,
    });
    assert!(allowed.contains(r#"by name: ["FIRST_NAME"]"#), "{allowed}");
    assert!(
        allowed.contains("may you invent plausible, valid data"),
        "{allowed}"
    );
    assert!(!allowed.contains("data_not_supplied"), "{allowed}");
    // The system prompt no longer tells the model to invent on its own.
    assert!(!SYSTEM_PROMPT.contains("Invent plausible"));
    assert!(SYSTEM_PROMPT.contains("follow the DATA RULE in the user message"));
}

#[test]
fn a_step_gives_a_value_it_words_whatever_the_case_and_spacing() {
    assert!(step_gives(
        "Type Ada  Lovelace into the name field",
        "ada lovelace"
    ));
    assert!(step_gives("Search for W-12345", "W-12345"));
    assert!(!step_gives("Fill in the registration form", "Amara"));
}

/// A value the step does not give is refused unless the person agreed
/// to made-up data; a supplied value's reference is always fine, and a
/// reference to a name nobody supplied is not.
#[test]
fn typed_text_is_refused_when_it_is_neither_given_nor_supplied() {
    let policy = asks_first(&["FIRST_NAME"]);
    let step = "Fill in the registration form";
    assert!(matches!(
        refused_text(&policy, step, "First name", "Amara"),
        Some(GroundingError::Invented { field }) if field == "First name"
    ));
    assert!(refused_text(&policy, step, "First name", "${FIRST_NAME}").is_none());
    assert!(refused_text(&policy, "Type Ada into the first name", "First name", "Ada").is_none());
    let unknown = refused_text(&policy, step, "Last name", "${LAST_NAME}");
    assert!(
        matches!(&unknown, Some(GroundingError::Rejected(reason))
                if reason.contains("LAST_NAME") && reason.contains(r#"["FIRST_NAME"]"#)),
        "{unknown:?}"
    );
    // A name the step itself uses needs no supplying here.
    assert!(refused_text(
        &policy,
        "Type ${USER} into the user field",
        "User",
        "${USER}"
    )
    .is_none());
    // The person agreed: the model may fill in what nothing supplies.
    let agreed = DataPolicy {
        variables: vec!["FIRST_NAME".into()],
        invent: true,
    };
    assert!(refused_text(&agreed, step, "First name", "Amara").is_none());
    // No policy set: authoring is as it was.
    assert!(refused_text(&DataPolicy::default(), step, "First name", "Amara").is_none());
    assert!(refused_text(&DataPolicy::default(), step, "First name", "${ANY}").is_none());
}

/// The refusal a person reads names the fields, says nothing was made
/// up, and carries the words the MCP server looks for.
#[test]
fn missing_data_reads_as_a_question_for_the_person() {
    let missing = DataNotSupplied::new(vec![
        "First name".into(),
        " Last name ".into(),
        "First name".into(),
        String::new(),
    ]);
    assert_eq!(missing.fields, ["First name", "Last name"]);
    let message = readable_reason(&missing.reason());
    assert!(
        message.contains("needs data that nothing supplies: First name, Last name"),
        "{message}"
    );
    assert!(message.contains(INVENT_CONSENT_MARKER), "{message}");
    assert!(message.contains("--invent-data"), "{message}");
    assert!(message.contains("${NAME}"), "{message}");
    // Any other reason is left as it is.
    assert_eq!(readable_reason("no element matches"), "no element matches");
    // The correction the model is sent names the reply that ends the step.
    let correction = GroundingError::Invented {
        field: "First name".into(),
    }
    .to_string();
    assert!(
        correction.contains(r#"{"action":"data_not_supplied","fields":["First name"]}"#),
        "{correction}"
    );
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

/// The scene of a small form, shaped like the live web scene: what each
/// field holds, what the page demands, and a dropdown's exact options.
const FORM_SCENE: &str = r##"[
        {"target":"css:#make","tag":"select","actionable":true,"label":"Make","required":true,
         "options":["Audi","BMW","Tesla"]},
        {"target":"css:#seats","tag":"select","actionable":true,"label":"Seats","required":true,
         "options":["1","2","3"]},
        {"target":"css:#plate","tag":"input","actionable":true,"label":"Licence plate","value":""},
        {"target":"css:#next","tag":"button","actionable":true,"text":"Next »"}
    ]"##;

#[test]
fn one_step_may_author_the_whole_form_it_names() {
    // The step is one INTENT over several fields. Before this, a reply
    // could only be one action, so nine of ten fields stayed empty and
    // the form's own validation failed the run.
    let mut client = Scripted {
        replies: vec![r##"[
                {"action":"select_option","target":"css:#make","text":"BMW"},
                {"action":"select_option","target":"css:#seats","text":"2"},
                {"action":"type_text","target":"css:#plate","text":"W-12345"},
                {"action":"click","target":"css:#next"}
            ]"##
        .into()],
        calls: 0,
    };
    let actions = author_steps(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Fill out all the vehicle data and click next",
            scene: FORM_SCENE,
            ..ctx()
        },
    )
    .expect("a whole-form step authors a whole form");
    assert_eq!(
        actions,
        vec![
            ResolvedAction::TypeText {
                target: Target::css("#make"),
                text: "BMW".into()
            },
            ResolvedAction::TypeText {
                target: Target::css("#seats"),
                text: "2".into()
            },
            ResolvedAction::TypeText {
                target: Target::css("#plate"),
                text: "W-12345".into()
            },
            ResolvedAction::Press {
                target: Target::css("#next"),
                label: "Next »".into(),
                dialog: None
            },
        ]
    );
    assert_eq!(client.calls, 1, "one step is still one model call");
}

#[test]
fn a_sequence_grounds_every_action_and_names_the_one_it_rejects() {
    // Partial grounding would be the worst outcome: half a form filled
    // and a trace that looks authored. The step fails, saying which
    // action failed and where in the sequence it was.
    let reply = r##"[
            {"action":"select_option","target":"css:#make","text":"BMW"},
            {"action":"type_text","target":"css:#invented","text":"W-12345"}
        ]"##;
    let mut client = Scripted {
        replies: vec![reply.into(), reply.into()],
        calls: 0,
    };
    let error = author_steps(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Fill out all the vehicle data",
            scene: FORM_SCENE,
            ..ctx()
        },
    )
    .expect_err("one ungrounded action rejects the sequence");
    let reason = error.to_string();
    assert!(reason.contains("action 2 of 2"), "{reason}");
    assert!(
        reason.contains("not one of the listed elements"),
        "{reason}"
    );
}

/// A client that keeps what it was asked, so a test can assert on the
/// correction rather than only on the outcome.
struct Recording {
    replies: Vec<String>,
    prompts: Vec<String>,
}

impl ModelClient for Recording {
    fn complete(&mut self, _system: &str, user: &str) -> Result<String, AgentError> {
        let reply = self
            .replies
            .get(self.prompts.len())
            .cloned()
            .unwrap_or_default();
        self.prompts.push(user.to_string());
        Ok(reply)
    }

    fn identity(&self) -> (String, String) {
        ("recording".into(), "test".into())
    }
}

#[test]
fn a_rejected_sequence_is_corrected_rather_than_re_authored_from_scratch() {
    // The regression this guards. A step naming a whole form authors a
    // long sequence, and one ungrounded action refuses all of it — so the
    // retry has to re-author every action correctly to land anything at
    // all. On a real form that is a coin flip the model must win twice,
    // and losing it fills FEWER fields than the one-action-per-step
    // behaviour this replaced: not some of the form, none of it.
    //
    // The all-or-nothing accept stands — half a form and a trace that
    // looks authored is still the worst outcome. What changes is that the
    // correction stands on the prefix that already grounded.
    let bad = r##"[
            {"action":"select_option","target":"css:#make","text":"BMW"},
            {"action":"select_option","target":"css:#seats","text":"2"},
            {"action":"type_text","target":"css:#invented","text":"W-12345"}
        ]"##;
    let good = r##"[
            {"action":"select_option","target":"css:#make","text":"BMW"},
            {"action":"select_option","target":"css:#seats","text":"2"},
            {"action":"type_text","target":"css:#plate","text":"W-12345"},
            {"action":"click","target":"css:#next"}
        ]"##;
    let mut client = Recording {
        replies: vec![bad.into(), good.into()],
        prompts: Vec::new(),
    };
    let actions = author_steps(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Fill out all the vehicle data and click next",
            scene: FORM_SCENE,
            ..ctx()
        },
    )
    .expect("the corrected sequence grounds");
    assert_eq!(actions.len(), 4, "the whole form lands, not a prefix of it");

    let retry = &client.prompts[1];
    assert!(retry.contains("action 3 of 3"), "{retry}");
    assert!(
        retry.contains("The first 2 of those 3 actions were correct"),
        "the correction has to name the prefix it can stand on: {retry}"
    );
    assert!(
        retry.contains("do not drop the remaining ones"),
        "a shorter reply is the failure mode being guarded: {retry}"
    );
    // The sharpest edge of the regression: a sequence was refused and the
    // correction then asked for ONE JSON *object*. A model that complies
    // authors a single action, so a step meaning a whole form came back
    // filling one field — or none.
    assert!(
        !retry.contains("JSON object"),
        "a rejected sequence must not be asked to come back as one action: {retry}"
    );
}

#[test]
fn a_sequence_wrong_from_its_first_action_claims_no_correct_prefix() {
    // Nothing grounded, so there is no prefix to repeat. Telling the model
    // "the first 0 actions were correct" would be noise at best.
    let bad = r##"[
            {"action":"type_text","target":"css:#invented","text":"W-12345"},
            {"action":"click","target":"css:#next"}
        ]"##;
    let mut client = Recording {
        replies: vec![bad.into(), bad.into()],
        prompts: Vec::new(),
    };
    author_steps(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Fill out all the vehicle data",
            scene: FORM_SCENE,
            ..ctx()
        },
    )
    .expect_err("nothing grounds");
    let retry = &client.prompts[1];
    assert!(!retry.contains("were correct"), "{retry}");
}

/// The Fiori launchpad as #913 met it: the shell title button and the
/// tile the step names, both on the screen.
const LAUNCHPAD: &str = r##"[
        {"target":"css:#shellAppTitle-button","tag":"div","actionable":true,
         "label":"Home - Show All My Apps"},
        {"target":"css:#__tile5","tag":"a","actionable":true,"label":"Procurement Overview Tile"}
    ]"##;
const CLICK_SHELL: &str = r##"{"action":"click","target":"css:#shellAppTitle-button"}"##;
const CLICK_TILE: &str = r##"{"action":"click","target":"css:#__tile5"}"##;

fn launchpad<'a>(intent: &'a str, scene: &'a str) -> AuthorContext<'a> {
    AuthorContext {
        app: "web",
        intent,
        scene,
        ..ctx()
    }
}

fn pressed(actions: &[ResolvedAction]) -> Vec<String> {
    actions
        .iter()
        .map(|action| match action {
            ResolvedAction::Press { label, .. } => label.clone(),
            other => format!("{other:?}"),
        })
        .collect()
}

#[test]
fn a_first_click_past_the_named_target_is_challenged_once() {
    let mut client = Recording {
        replies: vec![CLICK_SHELL.into(), CLICK_TILE.into()],
        prompts: Vec::new(),
    };
    let actions = author_steps(
        &mut client,
        &launchpad("Click \"Procurement Overview\"", LAUNCHPAD),
    )
    .expect("the corrected reply grounds");
    assert_eq!(pressed(&actions), ["Procurement Overview Tile"]);
    let retry = &client.prompts[1];
    assert!(retry.contains("already shows it (css:#__tile5)"), "{retry}");
    assert!(retry.contains("home - show all my apps"), "{retry}");
}

#[test]
fn a_model_that_stands_by_its_first_click_is_believed() {
    let mut client = Recording {
        replies: vec![CLICK_SHELL.into(), CLICK_SHELL.into()],
        prompts: Vec::new(),
    };
    let actions = author_steps(
        &mut client,
        &launchpad("Click \"Procurement Overview\"", LAUNCHPAD),
    )
    .expect("asked once, then taken at its word");
    assert_eq!(pressed(&actions), ["Home - Show All My Apps"]);
    assert_eq!(client.prompts.len(), 2);
}

#[test]
fn a_click_that_opens_the_way_to_an_unseen_target_is_not_challenged() {
    // The tile is not on the screen yet: opening the menu first is the
    // way to it, not a detour.
    let shell_only = r##"[{"target":"css:#shellAppTitle-button","tag":"div",
            "actionable":true,"label":"Home - Show All My Apps"}]"##;
    let mut client = Recording {
        replies: vec![CLICK_SHELL.into()],
        prompts: Vec::new(),
    };
    author_steps(
        &mut client,
        &launchpad("Click \"Procurement Overview\"", shell_only),
    )
    .expect("grounds first time");
    assert_eq!(client.prompts.len(), 1);
}

#[test]
fn only_a_one_label_click_step_is_held_to_its_label() {
    let shell = || {
        vec![ResolvedAction::Press {
            target: Target::Css("#shellAppTitle-button".into()),
            label: "Home - Show All My Apps".into(),
            dialog: None,
        }]
    };
    let detour = |intent: &str| detour_past_named_target(intent, LAUNCHPAD, &shell());
    assert!(detour("Click \"Procurement Overview\"").is_some());
    assert!(
        detour("press  \"procurement   overview\"").is_some(),
        "case and spaces"
    );
    assert!(detour("Tap on the \"Procurement Overview\" tile").is_some());
    for intent in [
        "Open the app list, then \"Procurement Overview\"",
        "Click \"Procurement Overview\" in the \"Home\" menu",
        "Click \"Procurement",
        "Click the Procurement Overview tile",
        "Click \"Home\"",
    ] {
        assert!(detour(intent).is_none(), "{intent}");
    }
}

#[test]
fn the_actions_wrapper_shape_is_accepted() {
    let mut client = Scripted {
        replies: vec![r##"{"actions":[{"action":"click","target":"css:#next"}]}"##.into()],
        calls: 0,
    };
    let actions = author_steps(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Continue",
            scene: FORM_SCENE,
            ..ctx()
        },
    )
    .expect("the wrapper object models reach for is accepted");
    assert!(matches!(actions[..], [ResolvedAction::Press { .. }]));
}

#[test]
fn a_sequence_that_authors_nothing_or_runs_away_is_refused() {
    for (reply, expected) in [
        ("[]", "a step must do something"),
        (
            &format!(
                "[{}]",
                vec![r##"{"action":"click","target":"css:#next"}"##; MAX_STEP_ACTIONS + 1]
                    .join(",")
            ),
            "the bound is 60",
        ),
    ] {
        let mut client = Scripted {
            replies: vec![reply.to_string(), reply.to_string()],
            calls: 0,
        };
        let error = author_steps(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Fill out all the vehicle data",
                scene: FORM_SCENE,
                ..ctx()
            },
        )
        .expect_err("a degenerate sequence is not a step");
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[test]
fn a_capture_made_mid_sequence_is_in_scope_for_the_rest_of_it() {
    let mut client = Scripted {
        replies: vec![r##"[
                {"action":"capture_text","target":"css:#greet","name":"greeting"},
                {"action":"type_captured","target":"css:#name","capture":"greeting"}
            ]"##
        .into()],
        calls: 0,
    };
    let actions = author_steps(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Remember the greeting as the greeting, then put it in the name box",
            ..ctx()
        },
    )
    .expect("the capture is in scope for the action after it");
    assert!(matches!(
        actions[1],
        ResolvedAction::TypeText { ref text, .. } if text == "${captured.greeting}"
    ));
}

/// The sentinel is not an action, so it never grounds — it is the model
/// saying "this screen had no more of the step on it". Legal only as the
/// LAST element, so it cannot be used to skip work in the middle.
#[test]
fn a_trailing_continuation_sentinel_is_split_off_not_grounded() {
    let (body, continues) = split_continuation(
        r#"[{"action":"click","target":"css:#next"},{"action":"step_continues"}]"#,
    );
    assert!(continues, "the model asked to be shown the next screen");
    assert!(
        !body.contains("step_continues"),
        "the sentinel never reaches grounding"
    );
    assert!(
        body.contains("css:#next"),
        "the real action survives: {body}"
    );

    let (plain, none) = split_continuation(r#"[{"action":"click","target":"css:#next"}]"#);
    assert!(!none, "a reply that did not ask for more does not get more");
    assert!(plain.contains("css:#next"));

    // Mid-array it is not a continuation at all, and stays where it is to
    // be refused by grounding as the unknown action it is in that place.
    let (mid, still_none) = split_continuation(
        r#"[{"action":"step_continues"},{"action":"click","target":"css:#next"}]"#,
    );
    assert!(!still_none);
    assert!(mid.contains("step_continues"));
}

/// A code fence is stripped before the sentinel is looked for, so a model
/// that wraps its JSON despite instructions is still understood.
#[test]
fn a_fenced_reply_still_reports_its_continuation() {
    let (body, continues) = split_continuation(
            "```json\n[{\"action\":\"click\",\"target\":\"css:#next\"},{\"action\":\"step_continues\"}]\n```",
        );
    assert!(continues);
    assert!(body.contains("css:#next") && !body.contains("step_continues"));
}

/// `step_complete` answers a CONTINUATION. In a first reply it is the
/// model declining to start, and the refusal says which moment it
/// mistook rather than calling it a typo.
#[test]
fn step_complete_is_refused_in_a_first_reply_by_name() {
    let mut client = Scripted {
        replies: vec![r#"[{"action":"step_complete"}]"#.into(); 2],
        calls: 0,
    };
    let err = author_steps(&mut client, &ctx()).expect_err("a first reply must author");
    let message = err.to_string();
    assert!(
        message.contains("only when you are asked to CONTINUE"),
        "the refusal names the moment, not the vocabulary: {message}"
    );
}

/// The report about the previous step carries the page's own words out
/// intact. It names no target by design, so answering it before any
/// target is resolved is what keeps it from being rejected as an empty
/// selector — losing the evidence it was sent to deliver.
#[test]
fn a_previous_step_report_survives_with_its_evidence() {
    let mut client = Scripted {
        replies: vec![
            r#"{"action":"previous_step_incomplete","evidence":"Enter Vehicle Data1"}"#.into(),
        ],
        calls: 0,
    };
    let err = author_steps(&mut client, &ctx()).expect_err("the report ends the recording");
    assert!(
        matches!(&err, AgentError::PreviousStepIncomplete { evidence, .. }
                if evidence == "Enter Vehicle Data1"),
        "the page's words reach the caller: {err}"
    );
    assert_eq!(
        client.calls, 1,
        "a report is not a grounding failure, so it does not burn the retry"
    );
}

/// #846: a host terminal's status line read `1/01 :Eingabe
/// unvollständig` before the flow's first step and after it, and the model
/// reported it as that step's failure. What was on the screen before the
/// previous step ran cannot be that step's doing: the report is refused
/// and the step authored on the retry.
#[test]
fn a_report_quoting_text_shown_before_the_previous_step_is_refused() {
    let mut client = Recording {
        replies: vec![
            r#"{"action":"previous_step_incomplete","evidence":"1/01 :Eingabe unvollständig"}"#
                .into(),
            r##"{"action":"type_text","target":"css:#name","text":"Ada"}"##.into(),
        ],
        prompts: Vec::new(),
    };
    let actions = author_steps(
        &mut client,
        &AuthorContext {
            readings: Some(ScreenReadings {
                before_previous: "Erfassung BelDat 1/01: Eingabe unvollständig",
                now: "Erfassung BelDat 1/01: Eingabe unvollständig",
                first_step: false,
            }),
            ..ctx()
        },
    )
    .expect("the standing message does not end the recording");
    assert_eq!(actions.len(), 1);
    assert_eq!(client.prompts.len(), 2);
    assert!(
        client.prompts[1].contains("already on the screen before the previous step ran"),
        "the retry says why the report was refused: {}",
        client.prompts[1]
    );
}

/// The other side of #846: text the screen did NOT show before the
/// previous step is still reported intact, on the first reply.
#[test]
fn a_report_quoting_text_the_previous_step_brought_still_stands() {
    let mut client = Scripted {
        replies: vec![
            r#"{"action":"previous_step_incomplete","evidence":"Enter Vehicle Data1"}"#.into(),
        ],
        calls: 0,
    };
    let err = author_steps(
        &mut client,
        &AuthorContext {
            readings: Some(ScreenReadings {
                before_previous: "Enter Vehicle Data7",
                now: "Enter Vehicle Data1",
                first_step: false,
            }),
            ..ctx()
        },
    )
    .expect_err("a new complaint ends the recording");
    assert!(
        matches!(err, AgentError::PreviousStepIncomplete { .. }),
        "{err}"
    );
    assert_eq!(client.calls, 1);
}

fn readings<'a>(before: &'a str, now: &'a str) -> ScreenReadings<'a> {
    ScreenReadings {
        before_previous: before,
        now,
        first_step: false,
    }
}

/// The same status line, read by OCR at two moments and quoted by the
/// model from the screenshot, differs in exactly the ways a thin terminal
/// font is misread (#846): a dropped
/// umlaut, `0` read as `O`, spacing around the colon. It is still the same
/// standing line.
#[test]
fn standing_text_survives_how_ocr_misreads_a_terminal() {
    let line = "1/01 :Eingabe unvollständig";
    for before in [
        "Erfassung BelDat 1/01 :Eingabe unvollständig",
        "Erfassung BelDat 1/O1: Eingabe unvollstandig",
        "Erfassung BelDat 1 / 01 : Eingabe unvoIlständig",
    ] {
        assert!(
            refused_report(&readings(before, before), line).is_some(),
            "{before}"
        );
    }
    assert!(
        refused_report(
            &readings("Enter Vehicle Data7", "Enter Vehicle Data1"),
            "Enter Vehicle Data1"
        )
        .is_none(),
        "new text the previous step brought is believed"
    );
    assert!(
        refused_report(&readings("Datum 12", "Datum 1 Fehler"), "Datum 1 Fehler").is_none(),
        "a longer reading before is not the same words"
    );
}

/// Nothing can be left behind before the first step, and a report must
/// quote what the screen shows: a paraphrase or a guess is refused.
#[test]
fn a_report_on_the_first_step_or_not_on_the_screen_is_refused() {
    let first = ScreenReadings {
        first_step: true,
        ..readings("Feld ungültig", "Feld ungültig")
    };
    assert!(refused_report(&first, "Feld ungültig")
        .expect("refused")
        .contains("no step has run before this one"));
    assert!(
        refused_report(&readings("Erfassung", "Erfassung"), "document incomplete")
            .expect("refused")
            .contains("does not show")
    );
}

/// A model that insists is refused again, and the refusals do not use up
/// the attempt a normal grounding correction needs (#846).
#[test]
fn refusals_do_not_use_up_the_retry() {
    let insist =
        r#"{"action":"previous_step_incomplete","evidence":"1/01 :Eingabe unvollständig"}"#;
    let mut client = Recording {
        replies: vec![
            insist.into(),
            insist.into(),
            r##"{"action":"type_text","target":"css:#nowhere","text":"Ada"}"##.into(),
            r##"{"action":"type_text","target":"css:#name","text":"Ada"}"##.into(),
        ],
        prompts: Vec::new(),
    };
    let line = "Erfassung 1/01 :Eingabe unvollständig";
    let actions = author_steps(
        &mut client,
        &AuthorContext {
            readings: Some(readings(line, line)),
            ..ctx()
        },
    )
    .expect("two refusals and one grounding correction, then the step");
    assert_eq!(actions.len(), 1);
    assert_eq!(client.prompts.len(), 4);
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

/// The narrowest reading that is still useful. Everything else is
/// someone's prose, and guessing at it is how a tool starts inventing
/// refusals the application never made.
#[test]
fn only_a_plainly_stated_range_is_read() {
    assert_eq!(
        stated_range("Must be a number between 1 and 1000"),
        Some((1.0, 1000.0))
    );
    assert_eq!(stated_range("Must be a valid date"), None);
    assert_eq!(stated_range("Required"), None);
    assert_eq!(stated_range("between one and ten"), None);
    assert_eq!(stated_range("between 90 and 10"), None, "backwards bounds");
}

/// A value the page says it will not take is questioned BEFORE a
/// keystroke reaches the browser - cheaper than a rejected form, and it
/// leaves the recorder's one correction for a problem it has not already
/// been warned about.
#[test]
fn a_value_outside_the_stated_range_is_challenged() {
    let scene = r##"[{"target":"css:#payload","tag":"input","label":"Payload",
             "actionable":true,"rule":"Must be a number between 1 and 1000"}]"##;
    let mut client = Scripted {
        replies: vec![
            r##"[{"action":"type_text","target":"css:#payload","text":"5000"}]"##.into(),
            r##"[{"action":"type_text","target":"css:#payload","text":"800"}]"##.into(),
        ],
        calls: 0,
    };
    let actions = author_steps(
        &mut client,
        &AuthorContext {
            scene,
            intent: "Fill out all the vehicle data",
            ..ctx()
        },
    )
    .expect("the corrected value grounds");
    assert!(
        matches!(&actions[0], ResolvedAction::TypeText { text, .. } if text == "800"),
        "the value the page will accept is the one recorded: {actions:?}"
    );
    assert_eq!(client.calls, 2, "one challenge, then the correction");
}

/// And it YIELDS. The rule is scraped from copy written for a person: it
/// may describe a length rather than a value, or belong to the field next
/// door, or be advice the form does not enforce - and a step may mean to
/// enter something the page refuses, to see what it says. A model that
/// repeats its value after being asked is taken at its word, and the
/// page decides. Being wrong here costs a question, never a recording.
#[test]
fn a_value_repeated_after_the_challenge_is_grounded() {
    let scene = r##"[{"target":"css:#payload","tag":"input","label":"Payload",
             "actionable":true,"rule":"Must be a number between 1 and 1000"}]"##;
    let mut client = Scripted {
        replies: vec![
            r##"[{"action":"type_text","target":"css:#payload","text":"5000"}]"##.into(),
            r##"[{"action":"type_text","target":"css:#payload","text":"5000"}]"##.into(),
        ],
        calls: 0,
    };
    let actions = author_steps(
        &mut client,
        &AuthorContext {
            scene,
            intent: "Enter a payload the form will refuse",
            ..ctx()
        },
    )
    .expect("a value the model stands by is grounded");
    assert!(
        matches!(&actions[0], ResolvedAction::TypeText { text, .. } if text == "5000"),
        "the page, not this reading, is the authority: {actions:?}"
    );
}

/// A value that is not a number is left entirely to the page - which is
/// what keeps thousands separators, units in the field, and decimal
/// commas from ever being questioned.
#[test]
fn a_value_that_is_not_a_number_challenges_nothing() {
    let scene = r##"[{"target":"css:#price","tag":"input","label":"Price",
             "actionable":true,"rule":"Must be a number between 1 and 1000"}]"##;
    let mut client = Scripted {
        replies: vec![
            r##"[{"action":"type_text","target":"css:#price","text":"1.500,00"}]"##.into(),
        ],
        calls: 0,
    };
    let actions = author_steps(
        &mut client,
        &AuthorContext {
            scene,
            intent: "Type the price",
            ..ctx()
        },
    )
    .expect("a value this reading cannot judge is not judged");
    assert!(matches!(&actions[0], ResolvedAction::TypeText { text, .. } if text == "1.500,00"));
    assert_eq!(client.calls, 1, "no challenge was spent");
}

/// A LENGTH rule reads as a value rule - "between 3 and 20 characters"
/// is the same six words - and this is the cost of that: one question.
/// Blocklisting the nouns would mean modelling someone else's copy, and
/// the yield is what makes being wrong affordable. Pinned so the price
/// stays visible: a challenge, never a refusal.
#[test]
fn a_length_rule_misread_as_a_value_rule_costs_one_question() {
    let scene = r##"[{"target":"css:#plate","tag":"input","label":"Plate",
             "actionable":true,"rule":"Must be between 3 and 20 characters"}]"##;
    let mut client = Scripted {
        replies: vec![
            r##"[{"action":"type_text","target":"css:#plate","text":"25"}]"##.into(),
            r##"[{"action":"type_text","target":"css:#plate","text":"25"}]"##.into(),
        ],
        calls: 0,
    };
    let actions = author_steps(
        &mut client,
        &AuthorContext {
            scene,
            intent: "Type the plate",
            ..ctx()
        },
    )
    .expect("the value still records");
    assert!(matches!(&actions[0], ResolvedAction::TypeText { text, .. } if text == "25"));
    assert_eq!(client.calls, 2, "one question, then it yields");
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
fn happy_path_grounds_to_listed_element() {
    let mut client = Scripted {
        replies: vec![r##"{"action":"type_text","target":"css:#name","text":"Ada"}"##.into()],
        calls: 0,
    };
    let action = author_step(&mut client, &ctx()).expect("authored");
    assert_eq!(
        action,
        ResolvedAction::TypeText {
            target: Target::css("#name"),
            text: "Ada".into()
        }
    );
    assert_eq!(client.calls, 1);
}

#[test]
fn uia_scene_grounds_native_id_and_text_tokens() {
    let mut client = Scripted {
        replies: vec![r##"{"action":"type_text","target":"id:15","text":"hello"}"##.into()],
        calls: 0,
    };
    let action = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            app: "notepad",
            url: None,
            scene: UIA_SCENE,
            ..ctx()
        },
    )
    .expect("authored");
    assert_eq!(
        action,
        ResolvedAction::TypeText {
            target: Target::id("15"),
            text: "hello".into()
        }
    );

    let mut client = Scripted {
        replies: vec![r##"{"action":"click","target":"text:Close"}"##.into()],
        calls: 0,
    };
    let action = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            app: "notepad",
            url: None,
            scene: UIA_SCENE,
            ..ctx()
        },
    )
    .expect("authored");
    assert!(matches!(
        action,
        ResolvedAction::Press {
            ref target,
            ref label,
            ..
        } if *target == Target::text("Close") && label == "Close"
    ));
}

#[test]
fn legacy_reply_and_scene_shapes_still_ground() {
    // Old-style scene (css key only) + old-style reply (target_css field,
    // bare selector): both sides of the legacy contract keep working.
    let mut client = Scripted {
        replies: vec![r##"{"action":"type_text","target_css":"#name","text":"Ada"}"##.into()],
        calls: 0,
    };
    let legacy_scene = r##"[{"css":"#name","tag":"input"}]"##;
    let action = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            scene: legacy_scene,
            ..ctx()
        },
    )
    .expect("authored");
    assert_eq!(
        action,
        ResolvedAction::TypeText {
            target: Target::css("#name"),
            text: "Ada".into()
        }
    );
}

#[test]
fn invalid_json_gets_one_retry() {
    let mut client = Scripted {
        replies: vec![
            "sure! here's the JSON you asked for".into(),
            r##"```json
{"action":"click","target":"css:#greet"}
```"##
                .into(),
        ],
        calls: 0,
    };
    let action = author_step(&mut client, &ctx()).expect("authored on retry");
    assert!(matches!(action, ResolvedAction::Press { .. }));
    assert_eq!(client.calls, 2);
}

#[test]
fn invented_selectors_are_rejected() {
    let mut client = Scripted {
        replies: vec![
            r##"{"action":"click","target":"css:#made-up"}"##.into(),
            r##"{"action":"click","target":"id:not-listed"}"##.into(),
        ],
        calls: 0,
    };
    let err = author_step(&mut client, &ctx()).expect_err("ungrounded must fail");
    assert!(err.to_string().contains("not one of the listed elements"));
    assert_eq!(client.calls, 2, "exactly one retry");
}

#[test]
fn assert_on_surface_is_allowed() {
    let mut client = Scripted {
            replies: vec![
                r##"{"action":"assert_text","target":"surface","expected":"Hello, Ada","contains":true}"##
                    .into(),
            ],
            calls: 0,
        };
    let action = author_step(&mut client, &ctx()).expect("authored");
    assert_eq!(
        action,
        ResolvedAction::AssertText {
            target: Target::Surface,
            expected: "Hello, Ada".into(),
            matcher: crate::rules::TextMatch::Contains,
            timeout_ms: crate::rules::ASSERT_TIMEOUT_MS,
        }
    );
}

#[test]
fn model_authored_wait_honors_an_explicit_within_clause() {
    // Regression: the model never supplies its own timeout (see
    // `AuthoredAction` - there is no such field), so this used to always
    // ground to the short assert default regardless of what the step
    // itself asked for - silently discarding an explicit `within 60s`
    // and replacing it with 10s.
    let mut client = Scripted {
        replies: vec![
            r##"{"action":"assert_text","target":"surface","expected":"Home","contains":true}"##
                .into(),
        ],
        calls: 0,
    };
    let intent_ctx = AuthorContext {
        intent: "Wait until page shows Home within 60s",
        ..ctx()
    };
    let action = author_step(&mut client, &intent_ctx).expect("authored");
    assert_eq!(
        action,
        ResolvedAction::AssertText {
            target: Target::Surface,
            expected: "Home".into(),
            matcher: crate::rules::TextMatch::Contains,
            timeout_ms: 60_000,
        }
    );
}

#[test]
fn model_authored_wait_until_defaults_to_the_long_timeout() {
    // No explicit `within Ns` on a `wait until` step: the model path
    // must default the same way the deterministic grammar does for the
    // identical phrasing (rules.rs's own `wait until page shows`
    // arm), not to the short plain-assert default.
    let mut client = Scripted {
        replies: vec![
            r##"{"action":"assert_text","target":"surface","expected":"Home","contains":true}"##
                .into(),
        ],
        calls: 0,
    };
    let intent_ctx = AuthorContext {
        intent: "Wait until page shows Home",
        ..ctx()
    };
    let action = author_step(&mut client, &intent_ctx).expect("authored");
    assert_eq!(
        action,
        ResolvedAction::AssertText {
            target: Target::Surface,
            expected: "Home".into(),
            matcher: crate::rules::TextMatch::Contains,
            timeout_ms: crate::rules::WAIT_STEP_TIMEOUT_MS,
        }
    );
}

#[test]
fn legacy_body_alias_maps_to_surface() {
    let mut client = Scripted {
        replies: vec![
            r##"{"action":"assert_text","target_css":"body","expected":"Hello, Ada"}"##.into(),
        ],
        calls: 0,
    };
    let action = author_step(&mut client, &ctx()).expect("authored");
    assert!(
        matches!(action, ResolvedAction::AssertText { ref target, .. } if *target == Target::Surface)
    );
}

#[test]
fn surface_is_assert_only() {
    let mut client = Scripted {
        replies: vec![
            r##"{"action":"click","target":"surface"}"##.into(),
            r##"{"action":"click","target":"surface"}"##.into(),
        ],
        calls: 0,
    };
    let err = author_step(&mut client, &ctx()).expect_err("surface click must fail");
    assert!(err
        .to_string()
        .contains("only a valid target for assert_text"));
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

#[test]
fn capture_text_grounds_to_a_listed_target() {
    let mut client = Scripted {
        replies: vec![
            r##"{"action":"capture_text","target":"css:#greet","name":"greeting"}"##.into(),
        ],
        calls: 0,
    };
    let action = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Remember the greeting as greeting",
            ..ctx()
        },
    )
    .expect("capture authored");
    assert_eq!(
        action,
        ResolvedAction::Capture {
            target: Target::css("#greet"),
            name: "greeting".into(),
            count: false,
        }
    );
}

#[test]
fn capture_text_grounds_a_scoped_scene_token_without_persisting_it() {
    let token = r#"scoped:css:div.row.propertyGrid containing "order id" > css:div.col-md-4.border:not(.bg-info)"#;
    let mut client = Scripted {
        replies: vec![format!(
            r##"{{"action":"capture_text","target":{},"name":"order_id"}}"##,
            serde_json::to_string(token).expect("token serializes")
        )],
        calls: 0,
    };
    let action = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Remember the value beside \"order id\" as the order ID",
            scene: SCOPED_SCENE,
            ..ctx()
        },
    )
    .expect("scoped capture authored");
    assert_eq!(
        action,
        ResolvedAction::Capture {
            target: Target::Scoped {
                container: "css:div.row.propertyGrid".into(),
                anchor: "order id".into(),
                also: Vec::new(),
                inner: Box::new(Target::css("div.col-md-4.border:not(.bg-info)")),
            },
            name: "order_id".into(),
            count: false,
        }
    );
}

#[test]
fn human_language_primitives_ground_without_rules_in_the_input() {
    let cases = [
        (
            "Double-click task 1 to activate its editor",
            r#"{"action":"double_click","target":"css:#task-1"}"#,
            ResolvedAction::DoubleClick {
                target: Target::css("#task-1"),
                label: "task 1".into(),
                dialog: None,
            },
        ),
        (
            "Drag task 1 into the todo drop area",
            r#"{"action":"drag","target":"css:#task-1","onto":"css:#todo"}"#,
            ResolvedAction::Drag {
                target: Target::css("#task-1"),
                label: "task 1".into(),
                onto: Target::css("#todo"),
                onto_label: "todo drop area".into(),
            },
        ),
        (
            "Click the right half of \"Click into my right half\"",
            r#"{"action":"click_at","target":"css:#half","x_pct":75,"y_pct":50}"#,
            ResolvedAction::ClickAt {
                target: Target::css("#half"),
                x_pct: 75.0,
                y_pct: 50.0,
            },
        ),
        (
            "Remember the number of displayed table rows as the row count",
            r#"{"action":"capture_count","target":"css:#rows tr","name":"row_count"}"#,
            ResolvedAction::Capture {
                target: Target::css("#rows tr"),
                name: "row_count".into(),
                count: true,
            },
        ),
        (
            "Choose WebDriver in the second dropdown",
            r#"{"action":"select_option","target":"css:#methods","text":"WebDriver"}"#,
            ResolvedAction::TypeText {
                target: Target::css("#methods"),
                text: "WebDriver".into(),
            },
        ),
        (
            "Select Functional, End2End, GUI, and Exploratory testing together",
            r#"{"action":"select_options","target":"css:#methods","values":["Functional testing","End2End testing","GUI testing","Exploratory testing"]}"#,
            ResolvedAction::SelectOptions {
                target: Target::css("#methods"),
                values: vec![
                    "Functional testing".into(),
                    "End2End testing".into(),
                    "GUI testing".into(),
                    "Exploratory testing".into(),
                ],
            },
        ),
        (
            "Scroll the embedded challenge to 147 pixels",
            r#"{"action":"scroll","target":"framed:\"container\" > css:body","to_px":147}"#,
            ResolvedAction::Scroll {
                target: Some(Target::Framed {
                    frame: "container".into(),
                    inner: Box::new(Target::css("body")),
                }),
                to: crate::rules::ScrollTo::Offset(147),
            },
        ),
        (
            "Enter Tosca in the text field inside the embedded challenge",
            r#"{"action":"type_text","target":"framed:\"container\" > css:#textfield","text":"Tosca"}"#,
            ResolvedAction::TypeText {
                target: Target::Framed {
                    frame: "container".into(),
                    inner: Box::new(Target::css("#textfield")),
                },
                text: "Tosca".into(),
            },
        ),
        (
            "Move focus to the next field",
            r#"{"action":"press_key","key":"Tab"}"#,
            ResolvedAction::PressKey {
                key: "Tab".into(),
                modifiers: Vec::new(),
            },
        ),
    ];

    for (intent, reply, expected) in cases {
        assert!(
            !intent.contains("rules:") && !intent.contains("css:") && !intent.contains("id:"),
            "the human input must stay free of authoring syntax"
        );
        let mut client = Scripted {
            replies: vec![reply.into()],
            calls: 0,
        };
        let action = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent,
                scene: HUMAN_PRIMITIVE_SCENE,
                ..ctx()
            },
        )
        .unwrap_or_else(|error| panic!("{intent}: {error}"));
        assert_eq!(action, expected, "{intent}");
    }
}

/// A model writes a chord the way a person says it — `Alt+F4` — and the
/// whole string used to go to the driver as one key name, so SAP refused
/// "no virtual key for 'Alt+F4'" and the UIA driver had no code for it.
/// A `Press Alt+F4` spec step split it correctly; the model's own
/// `press_key` now goes through the same chord grammar.
#[test]
fn a_model_authored_key_chord_is_split_into_key_and_modifiers() {
    use flowproof_trace::format::KeyModifier;

    let cases = [
        (
            r#"{"action":"press_key","key":"Alt+F4"}"#,
            ResolvedAction::PressKey {
                key: "F4".into(),
                modifiers: vec![KeyModifier::Alt],
            },
        ),
        (
            r#"{"action":"press_key","key":"ctrl+shift+f2"}"#,
            ResolvedAction::PressKey {
                key: "F2".into(),
                modifiers: vec![KeyModifier::Ctrl, KeyModifier::Shift],
            },
        ),
        // A bare key is canonicalised and keeps no modifiers.
        (
            r#"{"action":"press_key","key":"tab"}"#,
            ResolvedAction::PressKey {
                key: "Tab".into(),
                modifiers: Vec::new(),
            },
        ),
    ];
    for (reply, expected) in cases {
        let mut client = Scripted {
            replies: vec![reply.into()],
            calls: 0,
        };
        let action = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Close the window",
                scene: HUMAN_PRIMITIVE_SCENE,
                ..ctx()
            },
        )
        .unwrap_or_else(|error| panic!("{reply}: {error}"));
        assert_eq!(action, expected, "{reply}");
    }
}

#[test]
fn collection_scroll_is_rejected_and_reauthored_as_reveal_cell() {
    let mut client = Scripted {
        replies: vec![
            r#"{"action":"scroll","target":"css:#rows tr","to_px":0}"#.into(),
            r#"{"action":"scroll_into_view","target":"css:#task-1"}"#.into(),
        ],
        calls: 0,
    };
    let result = author_step(
        &mut client,
        &AuthorContext {
            intent: "Bring the first task into view",
            scene: HUMAN_PRIMITIVE_SCENE,
            ..ctx()
        },
    )
    .expect("collection rejection should reauthor an individual target");
    assert_eq!(client.calls, 2);
    assert_eq!(
        result,
        ResolvedAction::Scroll {
            target: Some(Target::css("#task-1")),
            to: crate::rules::ScrollTo::IntoView,
        }
    );
}

#[test]
fn rule_step_covers_grounded_actions_outside_the_small_json_vocabulary() {
    let mut client = Scripted {
        replies: vec![r##"{"action":"rule_step","step":"Clear the \"css:#name\" field"}"##.into()],
        calls: 0,
    };
    let action = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Empty the name field",
            ..ctx()
        },
    )
    .expect("grounded deterministic action authored");
    assert_eq!(
        action,
        ResolvedAction::Clear {
            target: Target::css("#name")
        }
    );
}

/// A pixels-only scene lists nothing but `text:` tokens, so a rule_step
/// copying one into quotes is the ONLY way a vision clear/check/select
/// is ever authored. Found running Cypress's kitchensink under
/// `app: vision`: `Clear the "text:fake@email.com" field` was rejected
/// although that exact token was listed, because the quoted label kept
/// its `text:` prefix and resolved to `Text("text:fake@email.com")`.
#[test]
fn rule_step_grounds_a_quoted_text_token_from_a_vision_scene() {
    let mut client = Scripted {
        replies: vec![
            r##"{"action":"rule_step","step":"Clear the \"text:fake@email.com\" field"}"##.into(),
        ],
        calls: 0,
    };
    let action = author_step(
            &mut client,
            &AuthorContext {
                app: "vision",
                url: None,
                intent: "Clear the email field",
                scene: r#"[{"target":"text:Email address","text":"Email address","rect":[1086,426,90,18]},{"target":"text:fake@email.com","text":"fake@email.com","rect":[1098,459,110,18]}]"#,
                ..ctx()
            },
        )
        .expect("a listed text token grounds");
    assert_eq!(
        action,
        ResolvedAction::Clear {
            target: Target::text("fake@email.com")
        }
    );
}

#[test]
fn rule_step_rejects_an_invented_selector() {
    let reply = r##"{"action":"rule_step","step":"Clear the \"css:#invented\" field"}"##;
    let mut client = Scripted {
        replies: vec![reply.into(), reply.into()],
        calls: 0,
    };
    let err = author_step(&mut client, &ctx()).expect_err("invented target must fail");
    assert!(err
        .to_string()
        .contains("not one of the listed scene targets"));
}

/// The `evals/fiori/dev/medium-05-search-retry-after-no-match.flow.yaml`
/// finding: a rule_step naming an iframe-scoped element failed because
/// the model's authored step lost the frame scope, resolving to a bare
/// `Text("Material")` that the flat top-level scene never lists. The
/// system prompt's own generic advice ("copy listed target tokens into
/// quoted targets") cannot be followed correctly for a compound
/// `framed:"<frame>" > <inner>` token either - its embedded quote marks
/// cannot be nested inside rule_step's own `"..."` quoting
/// (`quoted_label` finds the FIRST `"`, not a balanced one), so pasting
/// it verbatim silently mis-parses instead of failing loudly. This
/// proves the correct, already-working escape hatch end to end:
/// `scope.inner` in quotes plus an explicit `in the iframe "<frame>"`
/// clause resolves to the properly framed target the scene actually
/// offers, using the exact iframe-scoped fixture already in
/// HUMAN_PRIMITIVE_SCENE.
#[test]
fn rule_step_grounds_a_framed_target_via_the_scope_clause_not_the_raw_token() {
    let mut client = Scripted {
            replies: vec![
                r##"{"action":"rule_step","step":"Clear the \"css:#textfield\" field in the iframe \"container\""}"##
                    .into(),
            ],
            calls: 0,
        };
    let action = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Empty the text field inside the frame",
            scene: HUMAN_PRIMITIVE_SCENE,
            ..ctx()
        },
    )
    .expect("the scope clause resolves to a listed, correctly framed target");
    assert_eq!(
        action,
        ResolvedAction::Clear {
            target: Target::Framed {
                frame: "container".into(),
                inner: Box::new(Target::css("#textfield")),
            }
        }
    );
}

/// The failure mode this whole finding is about: pasting the scene's own
/// compound `framed:"..."` token verbatim into rule_step's quotes, per a
/// literal (but, for this one token shape, unfollowable) reading of the
/// generic "copy listed target tokens" advice. `quoted_label` finds the
/// FIRST `"` - inside `framed:`'s own embedded quote, not a balanced
/// one - so the label comes out as just `framed:` and everything after
/// is leftover garbage that cannot match any known step shape. This must
/// fail loudly and cleanly (a grammar parse error), not silently
/// misresolve to whatever `framed:` alone would mean.
#[test]
fn rule_step_rejects_a_raw_framed_token_pasted_into_quotes() {
    let reply = r##"{"action":"rule_step","step":"Clear the \"framed:\\\"container\\\" > css:#textfield\" field"}"##;
    let mut client = Scripted {
        replies: vec![reply.into(), reply.into()],
        calls: 0,
    };
    let err = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Empty the text field inside the frame",
            scene: HUMAN_PRIMITIVE_SCENE,
            ..ctx()
        },
    )
    .expect_err("a raw compound token pasted into quotes must not silently resolve");
    assert!(
        err.to_string()
            .contains("expected 'Clear the [2nd ]\"<label>\" field' or 'Clear the <id> field'"),
        "{err}"
    );
}

#[test]
fn rule_step_allows_a_valid_targetless_action_on_an_empty_scene() {
    let mut client = Scripted {
        replies: vec![r##"{"action":"rule_step","step":"Go to /settings"}"##.into()],
        calls: 0,
    };
    let action = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Open settings",
            scene: "[]",
            ..ctx()
        },
    )
    .expect("navigation needs no element target");
    assert_eq!(
        action,
        ResolvedAction::Navigate {
            path: "/settings".into()
        }
    );
}

#[test]
fn sap_transaction_intent_can_ground_to_deterministic_navigation() {
    let mut client = Scripted {
        replies: vec![r##"{"action":"rule_step","step":"Go to /nVA01"}"##.into()],
        calls: 0,
    };
    let action = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            flow_name: "Create an order",
            app: "sap",
            url: None,
            prior_steps: &[],
            intent: "Open transaction VA01 to create a sales order",
            scene: "[]",
            captures: &[],
        },
    )
    .expect("SAP transaction intent needs no element selector");
    assert_eq!(
        action,
        ResolvedAction::Navigate {
            path: "/nVA01".into()
        }
    );
}

#[test]
fn capture_text_rejects_unsafe_names() {
    let reply = r##"{"action":"capture_text","target":"css:#greet","name":"Order Number"}"##;
    let mut client = Scripted {
        replies: vec![reply.into(), reply.into()],
        calls: 0,
    };
    let err = author_step(&mut client, &ctx()).expect_err("unsafe name must fail");
    assert!(err.to_string().contains("[a-z][a-z0-9_]*"));
    assert_eq!(client.calls, 2, "ordinary schema rejection gets one retry");
}

#[test]
fn type_captured_emits_the_existing_reference() {
    let captures = vec!["order_number".into()];
    let mut client = Scripted {
        replies: vec![
            r##"{"action":"type_captured","target":"css:#name","capture":"order_number"}"##.into(),
        ],
        calls: 0,
    };
    let action = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Enter it in the name field",
            captures: &captures,
            ..ctx()
        },
    )
    .expect("single capture makes the pronoun unambiguous");
    assert_eq!(
        action,
        ResolvedAction::TypeText {
            target: Target::css("#name"),
            text: "${captured.order_number}".into(),
        }
    );
}

#[test]
fn ordinary_type_text_remains_literal_when_captures_exist() {
    let captures = vec!["order_number".into()];
    let mut client = Scripted {
        replies: vec![r##"{"action":"type_text","target":"css:#name","text":"it"}"##.into()],
        calls: 0,
    };
    let action = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Type the literal word it in the name field",
            captures: &captures,
            ..ctx()
        },
    )
    .expect("literal authored");
    assert!(matches!(
        action,
        ResolvedAction::TypeText { ref text, .. } if text == "it"
    ));
}

#[test]
fn type_text_cannot_smuggle_a_capture_reference_past_ambiguity_checks() {
    let captures = vec!["customer_id".into(), "order_number".into()];
    let reply =
        r##"{"action":"type_text","target":"css:#name","text":"${captured.order_number}"}"##;
    let mut client = Scripted {
        replies: vec![reply.into(), reply.into()],
        calls: 0,
    };
    let err = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Enter it in the name field",
            captures: &captures,
            ..ctx()
        },
    )
    .expect_err("capture references must use the guarded action");
    assert!(err.to_string().contains("use type_captured"));
}

#[test]
fn an_existing_capture_name_cannot_be_silently_overwritten() {
    let captures = vec!["order_number".into()];
    let reply = r##"{"action":"capture_text","target":"css:#greet","name":"order_number"}"##;
    let mut client = Scripted {
        replies: vec![reply.into(), reply.into()],
        calls: 0,
    };
    let err = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Remember the customer number",
            captures: &captures,
            ..ctx()
        },
    )
    .expect_err("model-authored captures need distinct names");
    assert!(err.to_string().contains("already in scope"));
}

#[test]
fn an_unnamed_reference_with_multiple_captures_is_structured_ambiguity() {
    let captures = vec!["customer_id".into(), "order_number".into()];
    let mut client = Scripted {
        replies: vec![
            r##"{"action":"type_captured","target":"css:#name","capture":"order_number"}"##.into(),
        ],
        calls: 0,
    };
    let err = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Enter it in the name field",
            captures: &captures,
            ..ctx()
        },
    )
    .expect_err("the model may not guess which capture 'it' means");
    let reason = match err {
        AgentError::Authoring { reason, .. } => reason,
        other => panic!("unexpected error: {other}"),
    };
    let ambiguity: CaptureAmbiguity =
        serde_json::from_str(&reason).expect("machine-readable ambiguity");
    assert_eq!(ambiguity.kind, CAPTURE_AMBIGUITY_KIND);
    assert_eq!(ambiguity.reference, "Enter it in the name field");
    assert_eq!(ambiguity.candidates, vec!["customer_id", "order_number"]);
    assert_eq!(
        client.calls, 1,
        "ambiguity stops instead of retrying into a guess"
    );
}

#[test]
fn destination_words_do_not_disambiguate_a_pronoun() {
    let captures = vec!["name".into(), "order_number".into()];
    let mut client = Scripted {
        replies: vec![
            r##"{"action":"type_captured","target":"css:#name","capture":"name"}"##.into(),
        ],
        calls: 0,
    };
    let err = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Enter it in the name field",
            captures: &captures,
            ..ctx()
        },
    )
    .expect_err("the destination name must not choose the capture");
    let AgentError::Authoring { reason, .. } = err else {
        panic!("expected authoring ambiguity")
    };
    let ambiguity: CaptureAmbiguity = serde_json::from_str(&reason).expect("structured");
    assert_eq!(ambiguity.candidates, vec!["name", "order_number"]);
}

#[test]
fn bare_pronouns_do_not_disambiguate_from_destination_words() {
    for pronoun in ["that", "this", "them"] {
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"type_captured","target":"css:#name","capture":"name"}"##.to_string(),
            ],
            calls: 0,
        };
        let captures = vec!["name".into(), "order_number".into()];
        let error = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                flow_name: "f",
                app: "web",
                url: None,
                prior_steps: &[],
                intent: &format!("Enter {pronoun} in the name field"),
                scene: r##"[{"target":"css:#name"}]"##,
                captures: &captures,
            },
        )
        .expect_err("a bare pronoun with multiple captures must be ambiguous");
        assert!(error.to_string().contains(CAPTURE_AMBIGUITY_KIND));
    }
}

#[test]
fn rule_step_rejects_targetless_typing() {
    let mut client = Scripted {
        replies: vec![
            r##"{"action":"rule_step","step":"Type Alice"}"##.into(),
            r##"{"action":"rule_step","step":"Type Alice"}"##.into(),
        ],
        calls: 0,
    };
    let error = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            flow_name: "f",
            app: "web",
            url: None,
            prior_steps: &[],
            intent: "Enter Alice in the email field",
            scene: r##"[{"target":"css:#email"}]"##,
            captures: &[],
        },
    )
    .expect_err("model-authored typing must name a grounded target");
    assert!(error.to_string().contains("targetless typing"));
}

#[test]
fn rule_step_can_expand_one_intent_into_multiple_grounded_actions() {
    let mut client = Scripted {
        replies: vec![
            r##"{"action":"rule_step","step":"Replace the \"css:#name\" field with Ada"}"##.into(),
        ],
        calls: 0,
    };
    let actions = author_steps(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            flow_name: "f",
            app: "web",
            url: None,
            prior_steps: &[],
            intent: "Put Ada in the name field, replacing what is there",
            scene: r##"[{"target":"css:#name","actionable":true}]"##,
            captures: &[],
        },
    )
    .expect("the deterministic expansion remains grounded");
    assert_eq!(actions.len(), 2);
    assert!(matches!(actions[0], ResolvedAction::Clear { .. }));
    assert!(matches!(actions[1], ResolvedAction::TypeText { .. }));
}

#[test]
fn model_controlled_ambiguity_text_is_ignored() {
    let captures = vec!["customer_id".into(), "order_number".into()];
    let mut client = Scripted {
            replies: vec![
                r##"{"action":"capture_ambiguity","reference":"SECRET-ON-SCREEN","candidates":["customer_id","order_number"]}"##.into(),
            ],
            calls: 0,
        };
    let err = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Enter it in the confirmation field",
            captures: &captures,
            ..ctx()
        },
    )
    .expect_err("model-declared ambiguity stops");
    let AgentError::Authoring { reason, .. } = err else {
        panic!("expected authoring ambiguity")
    };
    let ambiguity: CaptureAmbiguity = serde_json::from_str(&reason).expect("structured");
    assert_eq!(ambiguity.reference, "Enter it in the confirmation field");
    assert!(!reason.contains("SECRET-ON-SCREEN"));
}

#[test]
fn an_explicit_capture_name_disambiguates_multiple_captures() {
    let captures = vec!["customer_id".into(), "order_number".into()];
    let mut client = Scripted {
        replies: vec![
            r##"{"action":"type_captured","target":"css:#name","capture":"order_number"}"##.into(),
        ],
        calls: 0,
    };
    let action = author_step(
        &mut client,
        &AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            intent: "Enter the order number in the name field",
            captures: &captures,
            ..ctx()
        },
    )
    .expect("the named capture is unambiguous");
    assert!(matches!(
        action,
        ResolvedAction::TypeText { ref text, .. } if text == "${captured.order_number}"
    ));
}

// ---- replies grounding refuses, and the sentence the model gets back ----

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

#[test]
fn a_drag_has_two_targets_and_a_scroll_of_an_element_has_one() {
    let drag = ResolvedAction::Drag {
        label: "Card".into(),
        target: Target::css("#card"),
        onto_label: "Done".into(),
        onto: Target::css("#done"),
    };
    assert_eq!(
        action_targets(&drag),
        vec![&Target::css("#card"), &Target::css("#done")]
    );
    let scroll = ResolvedAction::Scroll {
        target: Some(Target::css("#list")),
        to: crate::rules::ScrollTo::IntoView,
    };
    assert_eq!(action_targets(&scroll), vec![&Target::css("#list")]);
}

#[test]
fn only_a_lone_step_complete_action_means_the_step_is_done() {
    assert!(is_step_complete(r##"{"action":"step_complete"}"##));
    assert!(is_step_complete(r##"[{"action":"step_complete"}]"##));
    assert!(!is_step_complete("not json"));
    assert!(!is_step_complete("7"));
}

#[test]
fn a_single_step_that_expands_to_several_actions_is_refused() {
    let reply =
        r##"[{"action":"click","target":"css:#greet"},{"action":"click","target":"css:#greet"}]"##;
    let mut client = Scripted {
        replies: vec![reply.into()],
        calls: 0,
    };
    let err = author_step(&mut client, &ctx()).expect_err("one action was asked for");
    assert!(
        err.to_string()
            .contains("authored step expanded to 2 actions; use author_steps"),
        "{err}"
    );
}

#[test]
fn a_capture_name_that_is_not_safe_stops_authoring_before_the_model_is_asked() {
    let captures = vec!["Order Number".to_string()];
    let mut client = Scripted {
        replies: vec![r##"{"action":"click","target":"css:#greet"}"##.into()],
        calls: 0,
    };
    let err = author_steps(
        &mut client,
        &AuthorContext {
            captures: &captures,
            ..ctx()
        },
    )
    .expect_err("an unsafe capture name");
    assert!(
        err.to_string()
            .contains("capture 'Order Number' in the authoring context is not a safe name"),
        "{err}"
    );
    assert_eq!(client.calls, 0);
}

/// The error `author_remainder` gives for `replies` with `captures` in scope.
fn remainder_error(replies: &[&str], captures: &[String]) -> (String, usize) {
    let mut client = Scripted {
        replies: replies.iter().map(|reply| reply.to_string()).collect(),
        calls: 0,
    };
    let progress = StepProgress {
        executed: &[],
        refusal: "",
        page_text: "",
    };
    let result = author_remainder(&mut client, &AuthorContext { captures, ..ctx() }, &progress);
    match result {
        Ok(_) => panic!("the remainder must be refused"),
        Err(err) => (err.to_string(), client.calls),
    }
}

/// Continuing a step gets one correction, like starting one: the second
/// refusal is the error.
#[test]
fn continuing_a_step_gives_up_after_one_correction() {
    let teleport = r##"{"action":"teleport","target":"css:#greet"}"##;
    let (message, calls) = remainder_error(&[teleport, teleport], &[]);
    assert!(message.contains("unknown action 'teleport'"), "{message}");
    assert_eq!(calls, 2);
}

/// An ambiguity only the person can settle is not retried.
#[test]
fn continuing_a_step_stops_at_an_ambiguous_capture() {
    let captures = vec!["customer_id".to_string(), "order_number".to_string()];
    let (message, calls) = remainder_error(&[r##"{"action":"capture_ambiguity"}"##], &captures);
    assert!(message.contains("customer_id"), "{message}");
    assert!(message.contains("order_number"), "{message}");
    assert_eq!(calls, 1);
}
