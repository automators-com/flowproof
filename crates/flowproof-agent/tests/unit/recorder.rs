//! Unit tests for `src/recorder.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` at its end), not as an integration test: nothing in this
//! folder is a test target of its own.

use flowproof_driver::mock::MockAppDriver;
use flowproof_trace::TraceLine;

use super::*;

#[test]
fn a_trace_names_the_agent_that_authored_it() {
    use flowproof_trace::format::AgentBackend;
    assert_eq!(agent_backend("claude-code"), AgentBackend::ClaudeCode);
    assert_eq!(agent_backend("codex"), AgentBackend::Codex);
    assert_eq!(agent_backend("anthropic"), AgentBackend::Anthropic);
    assert_eq!(agent_backend("openai"), AgentBackend::OpenaiCompatible);
}
use crate::spec::FlowSpec;

/// A carousel mid-rotation: covered for the first few probes, then not.
/// Recording must wait it out rather than refuse a page that is merely
/// mid-animation — the trace it used to refuse would have replayed.
#[test]
fn a_transient_occluder_is_waited_out_rather_than_refused() {
    let answers = std::cell::RefCell::new(vec![Some(false), Some(false), Some(false), Some(true)]);
    let mut pauses = 0;
    let clear = super::wait_until_receives_events(
        || Ok(answers.borrow_mut().remove(0)),
        || pauses += 1,
        || Duration::ZERO,
        Duration::from_secs(5),
    )
    .expect("probe succeeds");
    assert!(clear, "the occluder cleared, so the click is recordable");
    assert_eq!(pauses, 3, "waited exactly as long as it had to");
}

/// A datepicker that never goes away is a real refusal, and it must still
/// be one — bounded, so recording cannot hang on it.
#[test]
fn a_persistent_occluder_is_still_refused_within_the_budget() {
    let spent = std::cell::Cell::new(Duration::ZERO);
    let mut pauses = 0;
    let clear = super::wait_until_receives_events(
        || Ok(Some(false)),
        || {
            pauses += 1;
            spent.set(spent.get() + Duration::from_millis(250));
        },
        || spent.get(),
        Duration::from_secs(1),
    )
    .expect("probe succeeds");
    assert!(!clear, "a cover that never clears is refused");
    assert_eq!(pauses, 4, "bounded by the budget, not by the page");
}

/// The bound is WALL CLOCK. Counting polls omits the probe round-trips
/// between them, and on a slow transport recording would out-wait replay
/// — accepting a click replay then refuses, which mints a trace whose
/// very first replay fails.
#[test]
fn a_slow_probe_spends_the_budget_it_actually_consumed() {
    let spent = std::cell::Cell::new(Duration::ZERO);
    let mut pauses = 0;
    let clear = super::wait_until_receives_events(
        || {
            spent.set(spent.get() + Duration::from_millis(900));
            Ok(Some(false))
        },
        || pauses += 1,
        || spent.get(),
        Duration::from_secs(1),
    )
    .expect("probe succeeds");
    assert!(!clear);
    assert_eq!(pauses, 1, "gives up on elapsed time, not on a poll count");
}

/// `None` is "this driver cannot tell", not "this is covered". Every
/// non-web adapter answers `None`, and recording on them must not pay the
/// whole wait to learn nothing.
#[test]
fn a_driver_that_cannot_tell_does_not_wait() {
    let mut pauses = 0;
    let clear = super::wait_until_receives_events(
        || Ok(None),
        || pauses += 1,
        || Duration::ZERO,
        Duration::from_secs(5),
    )
    .expect("probe succeeds");
    assert!(clear);
    assert_eq!(pauses, 0, "unknown is satisfied immediately");
}

/// The invariant that sets the budget: recording waits exactly what it
/// writes into the trace for replay to wait, so the two agree by
/// construction rather than by a constant someone must keep in step.
#[test]
fn recording_waits_exactly_what_it_writes_for_replay() {
    assert_eq!(
        super::occlusion_budget(),
        Duration::from_millis(step_timeout_ms())
    );
}

/// An inventory that was true when it was read and false by the time it
/// was acted on.
///
/// The scene is captured before the step runs, so a control the page
/// swaps out mid-step is named in good faith and then is not there.
/// Plan 15: on `app: vision` the model is shown only the visible frame,
/// so a step naming a field below the fold must bring that field into
/// view first - or the model reports it missing and the step stops
/// before the driver's own scroll search is ever asked.
/// Plan 15, finding 21: a vision type step whose value never reached its
/// field recorded and replayed green. A driver that reads the value
/// back and does not see it now fails the step - except for a value
/// from a `${...}` reference, which a masked field never shows.
/// A bare `Type X` is read back too: typed into nothing, it fails.
#[test]
fn a_focused_type_that_never_arrived_fails_the_step() {
    let spec = FlowSpec::parse("name: x\napp: vision\nwindow: W\nsteps:\n  - Type Zebra42\n")
        .expect("spec parses");
    let mut driver = MockAppDriver::new(&[]);
    driver.typed_arrived = Some(false);
    let out = std::env::temp_dir().join("flowproof-focused-readback.trace.jsonl");
    let err = record(&spec, &mut driver, &out).expect_err("typed into nothing");
    assert!(
        err.to_string().contains("never appeared on screen"),
        "{err}"
    );
    std::fs::remove_file(out).ok();
}

#[test]
fn a_typed_value_that_never_arrived_fails_the_step_unless_it_is_a_reference() {
    let spec = |value: &str| {
        FlowSpec::parse(&format!(
            "name: x\napp: vision\nwindow: W\nsteps:\n  - Type {value} into the \"Name\" field\n"
        ))
        .expect("spec parses")
    };
    let mut driver = MockAppDriver::new(&["Name"]);
    driver.typed_arrived = Some(false);
    let out = std::env::temp_dir().join("flowproof-readback.trace.jsonl");
    let err = record(&spec("Ada"), &mut driver, &out).expect_err("typed into nothing");
    assert!(
        err.to_string().contains("never appeared on screen"),
        "{err}"
    );

    std::env::set_var("FLOWPROOF_READBACK_TEST_PW", "hunter2");
    let mut driver = MockAppDriver::new(&["Name"]);
    driver.typed_arrived = Some(false);
    record(&spec("${FLOWPROOF_READBACK_TEST_PW}"), &mut driver, &out)
        .expect("a referenced value is not read back");
    std::env::remove_var("FLOWPROOF_READBACK_TEST_PW");
    std::fs::remove_file(out).ok();
}

/// Stadtwerke Flensburg's postcode field only takes a value picked from
/// its list: typed and never picked, the list stayed open over "Preis
/// berechnen" and the click was refused as occluded. The pick is now
/// clicked, and written into the trace as its own click, so replay is
/// a plain type and a plain click.
#[test]
fn a_typed_value_its_field_suggests_is_picked_and_traced_as_a_click() {
    let spec = FlowSpec::parse(
        "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - Type 24944 Flensburg into the \"PLZ und Ort\" field\n",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["PLZ und Ort", "24944 Flensburg"]);
    driver
        .suggestions
        .insert("PLZ und Ort".into(), "24944 Flensburg".into());
    let out = std::env::temp_dir().join("flowproof-suggestion-pick.trace.jsonl");
    record(&spec, &mut driver, &out).expect("records");
    assert_eq!(driver.invoked, vec!["24944 Flensburg".to_string()]);
    let trace = std::fs::read_to_string(&out).expect("trace written");
    let typed = trace.find("type_text").expect("the type is traced");
    let clicked = trace.find("\"click\"").expect("the pick is traced");
    assert!(typed < clicked, "the pick follows the type:\n{trace}");
    std::fs::remove_file(out).ok();
}

/// A `${...}` value is never written into the trace as a click target,
/// so its suggestion is left alone, as before.
#[test]
fn a_referenced_value_is_never_picked_from_suggestions() {
    let spec = FlowSpec::parse(
        "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - Type ${FLOWPROOF_SUGGESTION_TEST_STREET} into the \"Street\" field\n",
    )
    .expect("spec parses");
    std::env::set_var("FLOWPROOF_SUGGESTION_TEST_STREET", "Schottweg");
    let mut driver = MockAppDriver::new(&["Street", "Schottweg"]);
    driver
        .suggestions
        .insert("Street".into(), "Schottweg".into());
    let out = std::env::temp_dir().join("flowproof-suggestion-ref.trace.jsonl");
    record(&spec, &mut driver, &out).expect("records");
    std::env::remove_var("FLOWPROOF_SUGGESTION_TEST_STREET");
    assert!(driver.invoked.is_empty(), "{:?}", driver.invoked);
    std::fs::remove_file(out).ok();
}

/// Plan 15, finding 14: a web-style form puts each label ABOVE its box.
/// The user name is tried beside its label, does not arrive, is typed
/// below and arrives - and the trace says `below`. The password, from a
/// reference that cannot be read back, follows the layout the form has
/// shown and is typed below once, never beside first.
/// Plan 15: with grammar-authored vision steps, the recorder's up-front
/// existence check ran before anything scrolled, so an off-screen field
/// was "not found". It reveals the target first, as replay does.
#[test]
fn recording_reveals_a_target_before_requiring_it() {
    let spec = FlowSpec::parse(
            "name: x\napp: vision\nwindow: W\nsteps:\n  - Type HALFOFF into the \"Coupon Code\" field\n",
        )
        .expect("spec parses");
    let mut driver = MockAppDriver::new(&["Coupon Code"]);
    let out = std::env::temp_dir().join("flowproof-record-reveal.trace.jsonl");
    record(&spec, &mut driver, &out).expect("records");
    assert_eq!(driver.revealed, vec!["Coupon Code".to_string()]);
    std::fs::remove_file(out).ok();
}

/// A Clear on a field the form has shown sits below its label is
/// cleared below it, and the trace records that for replay.
#[test]
fn a_vision_clear_follows_the_layout_its_form_has_shown() {
    let spec = FlowSpec::parse(
            "name: x\napp: vision\nwindow: W\nsteps:\n  - Type ada into the \"User\" field\n  - Clear the \"User\" field\n",
        )
        .expect("spec parses");
    let mut driver = MockAppDriver::new(&["User"]);
    driver.fields_below = true;
    let out = std::env::temp_dir().join("flowproof-clear-below.trace.jsonl");
    record(&spec, &mut driver, &out).expect("records");
    let trace = std::fs::read_to_string(&out).expect("trace written");
    assert_eq!(trace.matches(r#""relation":"below""#).count(), 2, "{trace}");
    std::fs::remove_file(out).ok();
}

#[test]
fn a_vision_form_with_labels_above_its_fields_records_below() {
    std::env::set_var("FLOWPROOF_BELOW_TEST_PW", "hunter2");
    let spec = FlowSpec::parse(
            "name: x\napp: vision\nwindow: W\nsteps:\n  - Type ada into the \"User\" field\n  - Type ${FLOWPROOF_BELOW_TEST_PW} into the \"Password\" field\n",
        )
        .expect("spec parses");
    let mut driver = MockAppDriver::new(&["User", "Password"]);
    driver.fields_below = true;
    let out = std::env::temp_dir().join("flowproof-below.trace.jsonl");
    record(&spec, &mut driver, &out).expect("records below the labels");
    std::env::remove_var("FLOWPROOF_BELOW_TEST_PW");
    let below = Some("below".to_string());
    assert_eq!(
        driver.typed_relations,
        vec![None, below.clone(), below],
        "user: beside then below; password: below only"
    );
    let trace = std::fs::read_to_string(&out).expect("trace written");
    assert_eq!(trace.matches(r#""relation":"below""#).count(), 2, "{trace}");
    std::fs::remove_file(out).ok();
}

#[test]
fn a_vision_step_scrolls_its_off_screen_label_into_view_before_authoring() {
    let step = r#"Type HALFOFF into the "Coupon Code" field"#;
    let mut below = MockAppDriver::new(&[]).with_surface_text("Actions\nEmail address");
    reveal_quoted_label(&mut below, "vision", step).expect("reveals");
    assert_eq!(
        below.scrolls,
        vec![(Some("Coupon Code".to_string()), "into_view".to_string())]
    );

    let mut visible = MockAppDriver::new(&[]).with_surface_text("Coupon Code\nSubmit");
    reveal_quoted_label(&mut visible, "vision", step).expect("nothing to do");
    assert!(visible.scrolls.is_empty(), "already on screen");

    let mut web = MockAppDriver::new(&[]).with_surface_text("Actions");
    reveal_quoted_label(&mut web, "web", step).expect("not vision");
    assert!(web.scrolls.is_empty(), "a DOM driver scrolls when it acts");
}

/// Aborting was the old answer, and it threw away a recording the very
/// next look would have completed.
#[test]
fn a_web_flow_without_a_url_starts_blank_and_its_steps_navigate() {
    let spec = FlowSpec::parse(
            "name: Two sites\napp: web\nsteps:\n  - Go to https://a.example.test/start\n  - Go to https://b.example.test/next\n",
        )
        .expect("a web flow without url: parses");
    let mut driver = MockAppDriver::default();
    let out = std::env::temp_dir().join("flowproof-blank-start.trace.jsonl");
    record(&spec, &mut driver, &out).expect("records without a url");
    assert_eq!(
        driver.launched.as_ref().map(|l| l.0.as_str()),
        Some(BLANK_START)
    );
    assert_eq!(
        driver.navigations,
        vec![
            "https://a.example.test/start",
            "https://b.example.test/next"
        ]
    );
    std::fs::remove_file(out).ok();
}

#[test]
fn a_go_to_on_the_blank_start_page_never_asks_the_model() {
    let spec =
        FlowSpec::parse("name: x\napp: web\nsteps:\n  - Go to https://a.example.test/start\n")
            .expect("spec parses");
    let mut driver = MockAppDriver {
        url: Some(BLANK_START.into()),
        scene: Some("[]".into()),
        ..Default::default()
    };
    // What a model shown an empty page has been seen to answer.
    let mut client = CountingClient {
        reply: r##"{"action":"previous_step_incomplete","evidence":"No elements are present"}"##
            .into(),
        calls: 0,
    };
    let out = std::env::temp_dir().join("flowproof-blank-go-to.trace.jsonl");
    let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("a full address needs no model");
    assert_eq!(client.calls, 0);
    assert_eq!(summary.routing[0].route, StepAuthoringRoute::Rules);
    assert_eq!(driver.navigations, vec!["https://a.example.test/start"]);
    std::fs::remove_file(out).ok();
}

/// Plan 15, findings 18 and 19, on a vision flow: a bare `Type` names no
/// element, so the model is never asked (it refused one live), and a
/// `page shows` whose text was on screen before the typing is flagged
/// as unable to fail (one replayed green with the value never typed).
#[test]
fn a_vision_flow_types_bare_text_without_the_model_and_flags_a_check_that_could_not_fail() {
    let spec = FlowSpec::parse(
            "name: x\napp: vision\nwindow: Kitchen\nsteps:\n  - Type Zebra42\n  - assert: page shows slow.typing@email.com\n",
        )
        .expect("spec parses");
    let mut driver = MockAppDriver {
        scene: Some("[]".into()),
        ..Default::default()
    }
    .with_surface_text("cy.get('.action-email').type('slow.typing@email.com')");
    let mut client = CountingClient {
        reply: r##"{"action":"previous_step_incomplete","evidence":"Double click to edit"}"##
            .into(),
        calls: 0,
    };
    let out = std::env::temp_dir().join("flowproof-vision-honest.trace.jsonl");
    let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("records");
    assert_eq!(
        client.calls, 0,
        "a bare Type has nothing for the model to ground"
    );
    assert_eq!(summary.routing[0].route, StepAuthoringRoute::Rules);
    let warning = summary.routing[1].warning.as_deref().expect("flagged");
    assert!(warning.contains("already held before"), "{warning}");
    std::fs::remove_file(out).ok();
}

/// #846: a host terminal's status line, on screen before the first step
/// and after it, was reported by the model as the first step's failure
/// and the recording stopped. The recorder now hands the model what the
/// screen read before the previous step, the report is refused, and the
/// step is authored on the retry.
#[test]
fn a_vision_status_line_shown_all_along_does_not_stop_the_recording() {
    let spec = FlowSpec::parse(
            "name: x\napp: vision\nwindow: Erfassung\nsteps:\n  - Type Zebra42\n  - Move keyboard focus into the editable field directly below the BelDat label\n",
        )
        .expect("spec parses");
    let mut driver = MockAppDriver {
        scene: Some(r#"[{"target":"text:BelDat","text":"BelDat"}]"#.into()),
        ..MockAppDriver::new(&["BelDat"])
    }
    .with_surface_text("Erfassung BelDat\n1/01 :Eingabe unvollständig");
    let mut client = ScriptedClient::new(&[
        r#"{"action":"previous_step_incomplete","evidence":"1/01 :Eingabe unvollständig"}"#,
        r#"{"action":"click","target":"text:BelDat"}"#,
    ]);
    let out = std::env::temp_dir().join("flowproof-vision-status-line.trace.jsonl");
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("the status line is not the first step's failure");
    assert_eq!(client.prompts.len(), 2, "refused once, then authored");
    assert_eq!(driver.invoked, vec!["BelDat".to_string()]);
    std::fs::remove_file(out).ok();
}

/// #846: told to move focus into the field under a label, the model
/// clicked the label itself - protected text. The click goes into the
/// field and the trace says `below`.
#[test]
fn a_click_on_a_label_with_its_field_under_it_goes_into_the_field() {
    let spec = FlowSpec::parse(
        "name: x
app: vision
window: Erfassung
steps:
  - Click \"BelDat\"
",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver {
        fields_drawn_below: vec!["BelDat".into()],
        ..MockAppDriver::new(&["BelDat"])
    };
    let out = std::env::temp_dir().join("flowproof-click-field-below.trace.jsonl");
    record_with_client(
        &spec,
        &mut driver,
        &out,
        Author::Rules,
        None::<&mut CountingClient>,
    )
    .expect("records");
    let trace = std::fs::read_to_string(&out).expect("trace");
    assert!(trace.contains(r#""relation":"below""#), "{trace}");
    std::fs::remove_file(out).ok();
}

/// #846: the model typed a value one key at a time onto a terminal's
/// protected text; no key alone is checked, so the step passed with the
/// field empty. A run of keys is typed as text and must appear.
#[test]
fn keys_pressed_one_by_one_are_typed_as_text_on_vision() {
    let key = |k: &str| ResolvedAction::PressKey {
        key: k.into(),
        modifiers: Vec::new(),
    };
    let plan = keys_typed_as_text(
        vec![key("1"), key("2"), key("3"), key("Enter"), key("y")],
        true,
    );
    assert_eq!(
        Vec::from(plan),
        vec![
            ResolvedAction::TypeFocused { text: "123".into() },
            key("Enter"),
            key("y"),
        ]
    );
    let plan = keys_typed_as_text(vec![key("1"), key("2")], false);
    assert_eq!(Vec::from(plan), vec![key("1"), key("2")], "only on vision");
}

/// #846: a terminal draws a label's field on the line under it. The
/// recorder types there first and records `below`, so replay types in
/// the same place instead of beside the label, where the default
/// `right_of` would send it.
#[test]
fn a_field_drawn_under_its_label_is_recorded_below() {
    let spec = FlowSpec::parse(
            "name: x\napp: vision\nwindow: Erfassung\nsteps:\n  - Type 120345678 into the \"BelDat\" field\n",
        )
        .expect("spec parses");
    let mut driver = MockAppDriver {
        fields_drawn_below: vec!["BelDat".into()],
        ..MockAppDriver::new(&["BelDat"])
    };
    let out = std::env::temp_dir().join("flowproof-field-below-label.trace.jsonl");
    record_with_client(
        &spec,
        &mut driver,
        &out,
        Author::Rules,
        None::<&mut CountingClient>,
    )
    .expect("records");
    let trace = std::fs::read_to_string(&out).expect("trace");
    assert!(trace.contains(r#""relation":"below""#), "{trace}");
    std::fs::remove_file(out).ok();
}

/// Plan 15, finding 21: shown only a label's OCR text, the model twice
/// refused to type into the field under it. On vision a quoted step the
/// grammar reads is the same anchor the model would have produced.
#[test]
fn a_vision_step_naming_a_quoted_field_never_asks_the_model() {
    let spec = FlowSpec::parse(
        "name: x\napp: vision\nwindow: W\nsteps:\n  - Type ada into the \"Email address\" field\n",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver {
        scene: Some(r#"[{"target":"text:Email address","text":"Email address"}]"#.into()),
        ..MockAppDriver::new(&["Email address"])
    };
    let mut client = CountingClient {
        reply: r##"{"action":"previous_step_incomplete","evidence":"only a label"}"##.into(),
        calls: 0,
    };
    let out = std::env::temp_dir().join("flowproof-vision-quoted.trace.jsonl");
    let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("records");
    assert_eq!(client.calls, 0);
    assert_eq!(summary.routing[0].route, StepAuthoringRoute::Rules);
    assert_eq!(
        driver.typed,
        vec![("Email address".to_string(), "ada".to_string())]
    );
    std::fs::remove_file(out).ok();
}

#[test]
fn a_check_for_text_the_actions_produced_is_not_flagged() {
    let shows = |text: &str| ResolvedAction::AssertText {
        target: Target::Surface,
        expected: text.into(),
        matcher: TextMatch::Contains,
        timeout_ms: 1000,
    };
    let before = Some("Double click to edit");
    assert!(vacuous_check("x", &[shows("Zebra42")], before).is_none());
    assert!(vacuous_check("x", &[shows("Double click")], before).is_some());
    assert!(
        vacuous_check("x", &[shows("Double click")], None).is_none(),
        "no snapshot (not vision, or no actions before it): nothing to judge"
    );
}

/// "the 8 shows 8" is found by the very text it checks for, so it passes
/// on a Calculator showing 5 - on the 8 key. A target found by something
/// else, or a value the anchor does not contain, is a real check.
#[test]
fn a_check_found_by_the_text_it_expects_is_flagged() {
    let check = |target: Target, expected: &str| ResolvedAction::AssertText {
        target,
        expected: expected.into(),
        matcher: TextMatch::Contains,
        timeout_ms: 1000,
    };
    let warning = self_matching_check(
        "Verify that the calculator displays \"8\"",
        &[check(Target::text("8"), "8")],
    )
    .expect("the 8 shows 8 cannot fail");
    assert!(warning.contains("cannot fail"), "{warning}");
    assert!(
        self_matching_check("x", &[check(Target::nth(2, Target::text("Total: 8")), "8")]).is_some()
    );
    assert!(self_matching_check("x", &[check(Target::text("Total"), "8")]).is_none());
    assert!(self_matching_check("x", &[check(Target::css("#display"), "8")]).is_none());
    assert!(self_matching_check("x", &[check(Target::Surface, "8")]).is_none());
    assert!(
        self_matching_check(
            "x",
            &[check(
                Target::text("${captured.total}"),
                "${captured.total}"
            )]
        )
        .is_none(),
        "a reference is resolved at run time, not judged here"
    );
}

/// #815: a web flow that says nothing about consent records rejecting
/// it, and says so in its trace; `consent: keep` turns it off; a
/// surface without a browser gets nothing staged at all.
#[test]
fn a_web_flow_records_rejecting_consent_dialogs_unless_it_keeps_them() {
    let record_web = |extra: &str| {
        let spec = FlowSpec::parse(&format!(
            "name: x\napp: web\nurl: https://e.test/x\n{extra}steps:\n  - Click the \"8\"\n"
        ))
        .expect("parses");
        let mut driver = MockAppDriver::new(&["8"]);
        let out =
            std::env::temp_dir().join(format!("flowproof-consent-{}.trace.jsonl", extra.len()));
        record(&spec, &mut driver, &out).expect("records");
        let trace = std::fs::read_to_string(&out).expect("trace written");
        std::fs::remove_file(&out).ok();
        (driver.staged_browser, trace)
    };

    let (staged, trace) = record_web("");
    assert!(staged.expect("browser staged").reject_consent);
    assert!(trace.contains(r#""consent":"reject""#), "{trace}");

    let (staged, trace) = record_web("browser:\n  consent: keep\n");
    assert!(!staged.expect("browser staged").reject_consent);
    assert!(trace.contains(r#""consent":"keep""#), "{trace}");

    let spec = FlowSpec::parse("name: x\napp: vision\nwindow: W\nsteps:\n  - Type Zebra42\n")
        .expect("parses");
    let mut driver = MockAppDriver::new(&[]);
    let out = std::env::temp_dir().join("flowproof-consent-vision.trace.jsonl");
    record(&spec, &mut driver, &out).expect("records");
    std::fs::remove_file(out).ok();
    assert!(driver.staged_browser.is_none());
}

/// End to end through the recorder: the warning reaches the step's
/// routing diagnostic, which `record` prints and `--json` carries.
#[test]
fn recording_a_self_matching_check_warns_on_that_step() {
    let spec = FlowSpec::parse(
        "name: Calc\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - Click the \"8\"\n  \
             - assert: the \"8\" shows 8\n",
    )
    .expect("parses");
    let mut driver = MockAppDriver::new(&["8"]).with_text("8", "8");
    let out = std::env::temp_dir().join("flowproof-self-matching-check.trace.jsonl");
    let summary = record_with_client(
        &spec,
        &mut driver,
        &out,
        Author::Rules,
        None::<&mut CountingClient>,
    )
    .expect("records - a warning, not a refusal");
    assert!(summary.routing[0].warning.is_none());
    let warning = summary.routing[1]
        .warning
        .as_deref()
        .expect("the check is flagged");
    assert!(warning.contains("cannot fail"), "{warning}");
    std::fs::remove_file(out).ok();
}

#[test]
fn a_relative_go_to_without_a_url_says_what_to_write() {
    let spec =
        FlowSpec::parse("name: x\napp: web\nsteps:\n  - Go to /settings\n").expect("spec parses");
    let mut driver = MockAppDriver::default();
    let out = std::env::temp_dir().join("flowproof-blank-relative.trace.jsonl");
    let err = record(&spec, &mut driver, &out).expect_err("nothing to resolve against");
    assert!(matches!(err, RecordError::BlankStart { .. }), "{err}");
    assert!(driver.navigations.is_empty());
    assert!(err.to_string().contains("Go to https://"), "{err}");
}

#[test]
fn a_relative_go_to_after_a_page_opened_is_recorded_in_full() {
    let spec = FlowSpec::parse(
        "name: x\napp: web\nsteps:\n  - Go to https://a.example.test/start\n  - Go to /next\n",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver {
        url: Some("https://a.example.test/start".into()),
        ..Default::default()
    };
    let out = std::env::temp_dir().join("flowproof-blank-relative-after.trace.jsonl");
    record(&spec, &mut driver, &out).expect("resolves against the open page");
    assert_eq!(
        driver.navigations,
        vec![
            "https://a.example.test/start",
            "https://a.example.test/next"
        ]
    );
    let trace = std::fs::read_to_string(&out).expect("trace written");
    assert!(
        trace.contains("https://a.example.test/next"),
        "stored in full"
    );
    std::fs::remove_file(out).ok();
}

#[test]
fn a_step_on_the_blank_page_says_the_flow_never_opened_one() {
    let spec =
        FlowSpec::parse("name: x\napp: web\nsteps:\n  - Click \"Submit\"\n").expect("spec parses");
    let mut driver = MockAppDriver::new(&[]);
    driver.url = Some(BLANK_START.into());
    let out = std::env::temp_dir().join("flowproof-blank-click.trace.jsonl");
    let err = record(&spec, &mut driver, &out).expect_err("no page to click on");
    assert!(matches!(err, RecordError::BlankStart { .. }), "{err}");
}

#[test]
fn an_element_named_too_early_is_re_authored_against_what_the_screen_became() {
    let spec = FlowSpec::parse(ADDRESS_SPEC).expect("spec parses");
    // `#billing-next` is in the inventory but not on the page — the
    // shape of a scene that has gone stale under the step using it.
    let stale = r##"[{"target":"css:#expand","tag":"button","text":"Add billing address"},
             {"target":"css:#billing-next","tag":"button","text":"Continue"}]"##;
    let current = r##"[{"target":"css:#billing","tag":"button","text":"Billing"}]"##;
    let mut driver = MockAppDriver::new(&["#expand"])
        .with_scene_sequence(&[stale, current])
        .revealing("#expand", &["#billing"]);
    driver.scene = Some(current.into());
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"click","target":"css:#expand"},
                 {"action":"click","target":"css:#billing-next"}]"##,
        r##"[{"action":"click","target":"css:#billing"}]"##,
        r##"[{"action":"step_complete"}]"##,
    ]);
    let out = std::env::temp_dir().join("flowproof-named-too-early.trace.jsonl");
    std::fs::remove_file(&out).ok();
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("the step recovers against the screen as it now is");

    assert_eq!(
        driver.invoked,
        vec!["#expand", "#billing"],
        "the control that was really there was clicked; the stale one never was"
    );
    assert_eq!(client.prompts.len(), 3);
    assert!(
        client.prompts[1].contains("not on the current screen")
            && client.prompts[1].contains("css=#billing-next"),
        "the correction names what was missing: {}",
        client.prompts[1]
    );
    std::fs::remove_file(&out).ok();
}

/// Records "Click Haushaltsstrom" where the model first reopens the
/// "Produkte" menu; `open` says whether the menu is already open.
fn record_menu_step(open: bool) -> String {
    let spec = FlowSpec::parse(
        "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  - Click Haushaltsstrom\n",
    )
    .expect("spec parses");
    let scene = r##"[{"target":"css:#produkte","tag":"a","text":"Produkte"},
             {"target":"css:#haushaltsstrom","tag":"a","text":"Haushaltsstrom"}]"##;
    let mut driver = MockAppDriver::new(&["#produkte", "#haushaltsstrom"])
        .revealing("#produkte", &["#haushaltsstrom"]);
    driver.scene = Some(scene.into());
    driver.a11y.insert(
        "#haushaltsstrom".into(),
        flowproof_driver::A11yHints {
            role: "link".into(),
            name: "Haushaltsstrom".into(),
            ancestor_role: Some("navigation".into()),
            ancestor_name: Some("Hauptnavigation".into()),
        },
    );
    if !open {
        driver.obscured = vec!["#haushaltsstrom".into()];
    }
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"click","target":"css:#produkte"},
                 {"action":"click","target":"css:#haushaltsstrom"}]"##,
        r##"[{"action":"step_complete"}]"##,
    ]);
    let out = std::env::temp_dir().join(format!("flowproof-reveal-{open}.trace.jsonl"));
    std::fs::remove_file(&out).ok();
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client)).expect("records");
    assert_eq!(driver.invoked, vec!["#produkte", "#haushaltsstrom"]);
    let trace = std::fs::read_to_string(&out).expect("trace written");
    std::fs::remove_file(&out).ok();
    trace
}

/// The Stadtwerke Flensburg menu closed while the model authored the
/// next step, so the step reopened it. That click is only right while
/// the link it reveals cannot be clicked, and the trace now says so.
#[test]
fn a_click_that_reveals_the_next_target_runs_only_while_it_is_out_of_reach() {
    let trace = record_menu_step(false);
    let steps: Vec<&str> = trace.lines().filter(|l| l.contains("\"action\"")).collect();
    let reveal = steps
        .iter()
        .find(|l| l.contains("#produkte"))
        .expect("the reveal click is traced");
    assert!(
        reveal.contains(r#""element_receives_events":false"#),
        "{reveal}"
    );
    // Named as a person reads it, not by its selector.
    assert!(
        reveal.contains(r#"\"Haushaltsstrom\" cannot be clicked yet"#),
        "{reveal}"
    );
    let target = steps
        .iter()
        .find(|l| l.contains("#haushaltsstrom") && !l.contains("#produkte"))
        .expect("the target click is traced");
    assert!(!target.contains("guards"), "{target}");
}

#[test]
fn a_click_whose_next_target_was_already_reachable_gets_no_guard() {
    let trace = record_menu_step(true);
    assert!(!trace.contains("element_receives_events"), "{trace}");
}

/// The budget, spent on distinct refusals until it is gone.
///
/// Each new refusal earns a look; `MAX_STEP_REPLANS` caps how many. A
/// step still arguing with the page after that is one flowproof should
/// refuse rather than keep paying for, and the refusal is the ordinary
/// one for the last thing it could not find.
#[test]
fn the_replan_budget_bounds_a_step_that_keeps_naming_ghosts() {
    let spec = FlowSpec::parse(ADDRESS_SPEC).expect("spec parses");
    let scene = r##"[{"target":"css:#ghost1","tag":"button","text":"One"},
             {"target":"css:#ghost2","tag":"button","text":"Two"},
             {"target":"css:#ghost3","tag":"button","text":"Three"},
             {"target":"css:#ghost4","tag":"button","text":"Four"}]"##;
    let mut driver = MockAppDriver::new(&["#anchor"]);
    driver.scene = Some(scene.into());
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"click","target":"css:#ghost1"}]"##,
        r##"[{"action":"click","target":"css:#ghost2"}]"##,
        r##"[{"action":"click","target":"css:#ghost3"}]"##,
        r##"[{"action":"click","target":"css:#ghost4"}]"##,
    ]);
    let out = std::env::temp_dir().join("flowproof-replan-budget.trace.jsonl");
    std::fs::remove_file(&out).ok();
    let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect_err("a step that never grounds is refused");

    assert_eq!(
        err.to_string(),
        "element for step 'Fill in the delivery address and continue' not found: \
             [css=#ghost4]"
    );
    assert_eq!(
        client.prompts.len(),
        usize::try_from(MAX_STEP_REPLANS).expect("the budget fits a usize") + 1,
        "the first authoring plus the whole budget, and then it stops"
    );
    assert!(driver.invoked.is_empty());
    std::fs::remove_file(&out).ok();
}

/// it authored after the page refused those values.
struct ScriptedClient {
    replies: std::collections::VecDeque<String>,
    prompts: Vec<String>,
}

impl ScriptedClient {
    fn new(replies: &[&str]) -> Self {
        Self {
            replies: replies.iter().map(|r| (*r).to_string()).collect(),
            prompts: Vec::new(),
        }
    }
}

impl crate::ModelClient for ScriptedClient {
    fn complete(&mut self, _system: &str, user: &str) -> Result<String, crate::AgentError> {
        self.prompts.push(user.to_string());
        self.replies
            .pop_front()
            .ok_or_else(|| crate::AgentError::Authoring {
                step: "scripted".into(),
                reason: "the recorder asked for more replies than the test scripted".into(),
            })
    }

    fn identity(&self) -> (String, String) {
        ("openai-compatible".into(), "test-model".into())
    }
}

/// The refusal that names the overlay is worth paying for only if the
/// name reaches somewhere that can act on it.
///
/// Recording refuses a click another element would receive, because a
/// trace of a click the page never saw cannot replay. The refusal names
/// the occluder; the loop hands that name to the model, which dismisses
/// the thing by name rather than guessing at Escape.
#[test]
fn an_overlay_is_named_dismissed_and_the_click_then_lands() {
    let spec = FlowSpec::parse(
        "name: Submit\napp: web\nurl: https://shop.test/submit\nsteps:\n  \
             - Submit the order\n",
    )
    .expect("spec parses");
    let scene = r##"[{"target":"css:#submit","tag":"button","text":"Submit"},
             {"target":"css:#close-toast","tag":"button","text":"Dismiss"}]"##;
    let mut driver = MockAppDriver::new(&["#submit", "#close-toast"])
        .with_occluder("a `div.toast`", &["#submit"])
        .dismissing("#close-toast", &["#submit"]);
    driver.scene = Some(scene.into());
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"click","target":"css:#submit"}]"##,
        r##"[{"action":"click","target":"css:#close-toast"},
                 {"action":"click","target":"css:#submit"}]"##,
        r##"[{"action":"step_complete"}]"##,
    ]);
    let out = std::env::temp_dir().join("flowproof-overlay-dismissed.trace.jsonl");
    std::fs::remove_file(&out).ok();
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("the overlay is dismissed and the click records");

    assert_eq!(
        driver.invoked,
        vec!["#close-toast", "#submit"],
        "dismissed first, then the click the page could finally receive"
    );
    assert_eq!(client.prompts.len(), 3);
    assert!(
        client.prompts[1].contains("a `div.toast` would receive that click"),
        "the correction names the occluder, not just that one exists: {}",
        client.prompts[1]
    );
    std::fs::remove_file(&out).ok();
}

const ADDRESS_SPEC: &str = "\
name: Checkout
app: web
url: https://shop.test/checkout
steps:
  - Fill in the delivery address and continue
";

/// A form the page rejects, offered a correction the page rejects the
/// same way.
///
/// The guard used to dedupe the whole recovery on the set of rejected
/// fields, so the second identical rejection failed to claim the key,
/// fell out of the `if`, and clicked — recording the wizard walking away
/// from a red form as a success. That is a false green, priority 1: the
/// only defect class that destroys the product's value. It must be a
/// refusal, and the refusal must name the fields that stayed wrong.
#[test]
fn a_second_identical_rejection_refuses_instead_of_clicking_through() {
    let spec = FlowSpec::parse(
        "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the email and continue\n",
    )
    .expect("spec parses");
    let rejected_scene = r##"[{"target":"css:#email","tag":"input","label":"Email",
             "invalid":true,"rule":"must be a work address"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
    let mut driver = MockAppDriver::new(&["#email", "#next"]);
    driver.scene = Some(rejected_scene.into());
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"type_text","target":"css:#email","text":"me@home.example"},
                 {"action":"click","target":"css:#next"}]"##,
        r##"[{"action":"type_text","target":"css:#email","text":"me@else.example"},
                 {"action":"click","target":"css:#next"}]"##,
    ]);
    let out = std::env::temp_dir().join("flowproof-rejected-twice.trace.jsonl");
    std::fs::remove_file(&out).ok();
    let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect_err("a form the page still rejects is not recordable");

    assert!(
        driver.invoked.is_empty(),
        "the click must never land on a rejected form, but it did: {:?}",
        driver.invoked
    );
    let message = err.to_string();
    assert!(
        message.contains("css:#email") && message.contains("must be a work address"),
        "the refusal names the field and the rule it kept breaking: {message}"
    );
    assert!(
        message.contains("was not recorded"),
        "and says the click was not written to the trace: {message}"
    );
    assert!(
        !out.exists(),
        "and no trace is left behind claiming the step succeeded"
    );
    // Exactly one correction was asked for: the first reply, then the
    // remainder. A third would mean the dedupe key stopped working.
    assert_eq!(client.prompts.len(), 2);
    assert!(
        client.prompts[1].contains("REJECTED"),
        "the second prompt is the correction request: {}",
        client.prompts[1]
    );
    std::fs::remove_file(&out).ok();
}

/// The other half, so the refusal above cannot be satisfied by refusing
/// everything: when the correction DOES take, the click still leaves the
/// screen and the step records normally.
#[test]
fn a_rejection_the_correction_fixes_still_leaves_the_screen() {
    let spec = FlowSpec::parse(
        "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the email and continue\n",
    )
    .expect("spec parses");
    let rejected_scene = r##"[{"target":"css:#email","tag":"input","label":"Email",
             "invalid":true,"rule":"must be a work address"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
    let accepted_scene = r##"[{"target":"css:#email","tag":"input","label":"Email"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
    // Three reads happen while the page is still refusing: authoring,
    // the guard that catches it, and the re-authoring against it. The
    // fourth is the guard looking again after the correction was typed,
    // and by then the page has accepted it.
    let mut driver = MockAppDriver::new(&["#email", "#next"]).with_scene_sequence(&[
        rejected_scene,
        rejected_scene,
        rejected_scene,
    ]);
    driver.scene = Some(accepted_scene.into());
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"type_text","target":"css:#email","text":"me@home.example"},
                 {"action":"click","target":"css:#next"}]"##,
        r##"[{"action":"type_text","target":"css:#email","text":"me@work.example"},
                 {"action":"click","target":"css:#next"}]"##,
        r##"[{"action":"step_complete"}]"##,
    ]);
    let out = std::env::temp_dir().join("flowproof-rejected-then-fixed.trace.jsonl");
    std::fs::remove_file(&out).ok();
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("the corrected form records");

    assert_eq!(
        driver.invoked,
        vec!["#next"],
        "the click lands exactly once — the corrected plan carries it, so nothing \
             is held back and replayed on top"
    );
    assert_eq!(
        driver.typed,
        vec![
            ("#email".to_string(), "me@home.example".to_string()),
            ("#email".to_string(), "me@work.example".to_string()),
        ],
        "the refused value, then the one the page accepted"
    );
    std::fs::remove_file(&out).ok();
}

/// A write the guard never saw refused is untouched, however many times
/// its neighbour fumbled - and the click that leaves the screen is
/// recorded exactly once, not once per attempt.
#[test]
fn an_unrefused_neighbour_survives_the_prune_and_the_click_lands_once() {
    let spec = FlowSpec::parse(
        "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the form and continue\n",
    )
    .expect("spec parses");
    let rejected = r##"[{"target":"css:#name","tag":"input","label":"Name","value":"Ada"},
             {"target":"css:#email","tag":"input","label":"Email",
              "value":"me@home.example","invalid":true,"rule":"must be a work address"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
    let accepted = r##"[{"target":"css:#name","tag":"input","label":"Name","value":"Ada"},
             {"target":"css:#email","tag":"input","label":"Email","value":"me@work.example"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
    let mut driver = MockAppDriver::new(&["#name", "#email", "#next"])
        .with_scene_sequence(&[rejected, rejected, rejected]);
    driver.scene = Some(accepted.into());
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"type_text","target":"css:#name","text":"Ada"},
                 {"action":"type_text","target":"css:#email","text":"me@home.example"},
                 {"action":"click","target":"css:#next"}]"##,
        r##"[{"action":"type_text","target":"css:#email","text":"me@work.example"},
                 {"action":"click","target":"css:#next"}]"##,
        r##"[{"action":"step_complete"}]"##,
    ]);
    let out = std::env::temp_dir().join("flowproof-neighbour-survives.trace.jsonl");
    std::fs::remove_file(&out).ok();
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("the corrected form records");
    let trace = std::fs::read_to_string(&out).expect("trace readable");
    assert_eq!(
        trace.matches(r#""text":"Ada""#).count(),
        1,
        "the write nobody refused stays exactly where it was:\n{trace}"
    );
    assert!(!trace.contains("me@home.example"));
    assert_eq!(
        trace.matches(r#""type":"click""#).count(),
        1,
        "the click that leaves the screen is recorded once:\n{trace}"
    );
    std::fs::remove_file(&out).ok();
}

/// A capture between the refused write and the correction read the page
/// WITH the fumble in it. A trace without the fumble would replay a
/// different observation than the one recording verified - so the prune
/// stands down and the journal is kept, refused value and all.
#[test]
fn an_observer_between_fumble_and_correction_blocks_the_prune() {
    let spec = FlowSpec::parse(
        "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the email, remember the preview, and continue\n",
    )
    .expect("spec parses");
    let rejected = r##"[{"target":"css:#email","tag":"input","label":"Email",
             "value":"me@home.example","invalid":true,"rule":"must be a work address"},
             {"target":"css:#preview","tag":"div","text":"me@home.example"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
    let accepted = r##"[{"target":"css:#email","tag":"input","label":"Email",
             "value":"me@work.example"},
             {"target":"css:#preview","tag":"div","text":"me@work.example"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
    let mut driver = MockAppDriver::new(&["#email", "#preview", "#next"])
        .with_scene_sequence(&[rejected, rejected, rejected]);
    driver.scene = Some(accepted.into());
    driver
        .texts
        .insert("#preview".into(), "me@home.example".into());
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"type_text","target":"css:#email","text":"me@home.example"},
                 {"action":"capture_text","target":"css:#preview","name":"preview"},
                 {"action":"click","target":"css:#next"}]"##,
        r##"[{"action":"type_text","target":"css:#email","text":"me@work.example"},
                 {"action":"click","target":"css:#next"}]"##,
        r##"[{"action":"step_complete"}]"##,
    ]);
    let out = std::env::temp_dir().join("flowproof-observer-blocks-prune.trace.jsonl");
    std::fs::remove_file(&out).ok();
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("the corrected form records");
    let trace = std::fs::read_to_string(&out).expect("trace readable");
    assert!(
        trace.contains("me@home.example"),
        "the capture saw the fumbled page, so the fumble stays in the record:\n{trace}"
    );
    std::fs::remove_file(&out).ok();
}

/// A value the page refused does not reach the trace. The correction
/// still ran against the live app - the fumble happened - but the record
/// reads as the one line a person would have left: the value that stuck.
///
/// The rejection here is a non-numeric rule, so the grounding-time range
/// challenge does not pre-empt it - the page is the one that says no, and
/// this is the path that drops what the page refused from the trace.
#[test]
fn a_refused_value_is_dropped_and_only_the_accepted_one_is_recorded() {
    let spec = FlowSpec::parse(
        "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the email and continue\n",
    )
    .expect("spec parses");
    let rejected = r##"[{"target":"css:#email","tag":"input","label":"Email",
             "value":"me@home.example","invalid":true,"rule":"must be a work address"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
    let accepted = r##"[{"target":"css:#email","tag":"input","label":"Email",
             "value":"me@work.example"},{"target":"css:#next","tag":"button","text":"Next"}]"##;
    let mut driver = MockAppDriver::new(&["#email", "#next"])
        .with_scene_sequence(&[rejected, rejected, rejected]);
    driver.scene = Some(accepted.into());
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"type_text","target":"css:#email","text":"me@home.example"},
                 {"action":"click","target":"css:#next"}]"##,
        r##"[{"action":"type_text","target":"css:#email","text":"me@work.example"},
                 {"action":"click","target":"css:#next"}]"##,
        r##"[{"action":"step_complete"}]"##,
    ]);
    let out = std::env::temp_dir().join("flowproof-refused-value-dropped.trace.jsonl");
    std::fs::remove_file(&out).ok();
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("the corrected form records");

    // The live app saw the fumble: both values were typed.
    assert_eq!(
        driver.typed,
        vec![
            ("#email".to_string(), "me@home.example".to_string()),
            ("#email".to_string(), "me@work.example".to_string()),
        ],
        "the correction ran against the app - the refused value, then the accepted one"
    );

    // The trace did not.
    let trace = std::fs::read_to_string(&out).expect("trace readable");
    assert!(
        !trace.contains("me@home.example"),
        "the value the page refused is not in the trace:\n{trace}"
    );
    assert_eq!(
        trace.matches(r#""text":"me@work.example""#).count(),
        1,
        "the accepted value is recorded exactly once:\n{trace}"
    );
    // And the ids that survived are contiguous - a middle removal
    // renumbered, so no gap.
    let ids: Vec<String> = trace
        .lines()
        .skip(1)
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| v["id"].as_str().map(str::to_string))
        .collect();
    let expected: Vec<String> = (1..=ids.len()).map(|n| format!("s{n:04}")).collect();
    assert_eq!(ids, expected, "step ids stay contiguous after the drop");
    std::fs::remove_file(&out).ok();
}

/// What a failed recording hands back is what a repair retry replays:
/// every step that passed, none of the one that failed, so the retry
/// asks the model only about the step it patched.
#[test]
fn a_failed_recording_hands_back_the_steps_that_passed() {
    let spec = FlowSpec::parse(
        "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the email and continue\n  - Save the profile\n  - Publish it\n",
    )
    .expect("spec parses");
    let scene = r##"[{"target":"css:#email","tag":"input","label":"Email"},
             {"target":"css:#next","tag":"button","text":"Next"},
             {"target":"css:#save","tag":"button","text":"Save"},
             {"target":"css:#publish","tag":"button","text":"Publish"}]"##;
    let dir = std::env::temp_dir().join("flowproof-failed-hands-back-passed");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let out = dir.join("signup.trace.jsonl");
    let _ = std::fs::remove_file(&out);
    let options = flowproof_driver::RecordingOptions::default;

    // The model answers the first two steps and has nothing for the third.
    let mut driver = MockAppDriver::new(&["#email", "#next", "#save", "#publish"]);
    driver.scene = Some(scene.into());
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"type_text","target":"css:#email","text":"me@work.example"},
                 {"action":"click","target":"css:#next"}]"##,
        r##"[{"action":"click","target":"css:#save"}]"##,
    ]);
    let failed = record_with_reuse_located(
        &spec,
        &mut driver,
        &out,
        Author::Auto,
        Some(&mut client),
        None,
        options(),
        None,
    )
    .expect_err("the third step has no answer");
    let intents: Vec<&str> = failed.completed.iter().map(|s| s.intent.as_str()).collect();
    assert_eq!(
        intents,
        [
            "Fill in the email and continue",
            "Fill in the email and continue",
            "Save the profile"
        ]
    );
    let ids: Vec<&str> = failed.completed.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["s0001", "s0002", "s0003"]);
    assert!(!out.exists(), "a failed recording writes no trace");

    // Replaying them, the model is asked about the third step only.
    let mut driver = MockAppDriver::new(&["#email", "#next", "#save", "#publish"]);
    driver.scene = Some(scene.into());
    let mut client = ScriptedClient::new(&[r##"[{"action":"click","target":"css:#publish"}]"##]);
    let summary = record_with_reuse_located(
        &spec,
        &mut driver,
        &out,
        Author::Auto,
        Some(&mut client),
        Some(&failed.completed),
        options(),
        None,
    )
    .expect("the retry records");
    assert_eq!(
        client.prompts.len(),
        1,
        "only the step that failed is authored"
    );
    assert_eq!(summary.reused_steps, 3);
    assert_eq!(summary.steps, 4);
    std::fs::remove_dir_all(&dir).ok();
}

/// What an earlier recording left about the step it stopped at reaches
/// the model for that step and no other: the note is about one screen,
/// and on any other step it would be noise at best.
#[test]
fn only_the_step_a_recording_stopped_at_is_authored_with_its_guidance() {
    let spec = FlowSpec::parse(
        "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the email\n  - Save the profile\n  - Publish it\n",
    )
    .expect("spec parses");
    let dir = std::env::temp_dir().join("flowproof-guided-stuck-step");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let out = dir.join("signup.trace.jsonl");
    let mut driver = MockAppDriver::new(&["#email", "#save", "#publish"]);
    driver.scene = Some(
        r##"[{"target":"css:#email","tag":"input","label":"Email"},
             {"target":"css:#save","tag":"button","text":"Save"},
             {"target":"css:#publish","tag":"button","text":"Publish"}]"##
            .into(),
    );
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"type_text","target":"css:#email","text":"me@work.example"}]"##,
        r##"[{"action":"click","target":"css:#save"}]"##,
        r##"[{"action":"click","target":"css:#publish"}]"##,
    ]);
    let guidance = crate::StepGuidance {
        intent: "Save the profile".into(),
        earlier: vec!["Pressed the Publish button instead.".into()],
        note: Some("Save is the button under the form, not the one in the header.".into()),
    };
    record_with_reuse_located(
        &spec,
        &mut driver,
        &out,
        Author::Auto,
        Some(&mut client),
        None,
        flowproof_driver::RecordingOptions::default(),
        Some(&guidance),
    )
    .expect("records");
    assert_eq!(client.prompts.len(), 3);
    assert!(client.prompts[1].contains("Pressed the Publish button instead."));
    assert!(client.prompts[1].contains("the button under the form"));
    for other in [&client.prompts[0], &client.prompts[2]] {
        assert!(!other.contains("the button under the form"));
        assert!(!other.contains("An earlier recording of this flow"));
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// The rejected-form guard is scoped to model authoring, and stays that
/// way.
///
/// It exists because the authoring scene is captured before the step
/// types anything, so only a plan the model is still holding can be
/// corrected by what validation then said. A REUSED step carries a
/// decision a human already reviewed in a trace; second-guessing it
/// would make an incremental re-record start refusing pages it recorded
/// yesterday.
#[test]
fn a_reused_step_is_not_second_guessed_by_the_rejected_form_guard() {
    let spec = FlowSpec::parse(
        "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the email and continue\n",
    )
    .expect("spec parses");
    let accepted = r##"[{"target":"css:#email","tag":"input","label":"Email"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
    let rejected = r##"[{"target":"css:#email","tag":"input","label":"Email",
             "invalid":true,"rule":"must be a work address"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
    let dir = std::env::temp_dir().join("flowproof-reused-not-second-guessed");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let out = dir.join("signup.trace.jsonl");

    let mut driver = MockAppDriver::new(&["#email", "#next"]);
    driver.scene = Some(accepted.into());
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"type_text","target":"css:#email","text":"me@work.example"},
                 {"action":"click","target":"css:#next"}]"##,
    ]);
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("the original records");
    let (_, old_steps) = load_steps(&out);

    // Re-record against a page that is now flagging the field. The
    // reused plan runs unchanged and nothing is asked of the model.
    let mut driver = MockAppDriver::new(&["#email", "#next"]);
    driver.scene = Some(rejected.into());
    let mut client =
        ScriptedClient::new(&[r##"[{"action":"click","target":"css:#WRONG-IF-CALLED"}]"##]);
    let summary = record_with_reuse(
        &spec,
        &mut driver,
        &out,
        Author::Auto,
        Some(&mut client),
        Some(&old_steps),
    )
    .expect("the reused step records");

    assert!(
        client.prompts.is_empty(),
        "a reused step consults nothing — the loop must not have given it a reason to"
    );
    assert_eq!(summary.routing[0].route, StepAuthoringRoute::Reused);
    assert_eq!(summary.reused_steps, 2);
    assert_eq!(driver.invoked, vec!["#next"]);
    assert_eq!(
        driver.typed,
        vec![("#email".to_string(), "me@work.example".to_string())]
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// One screen, one spec step, and a click the page moved out from under
/// the plan: accepting the cookie notice re-renders the form, taking
/// `#continue` away and putting `#next` in its place.
///
/// The scene is deliberately held still while the ELEMENTS change. Both
/// tests below turn on which actions ran, not on what the model could
/// see, and a scene that also moved would make the two recordings ground
/// against different inventories for reasons unrelated to the claim.
const COOKIE_SCENE: &str = r##"[{"target":"css:#accept-cookies","tag":"button","text":"Accept"},
         {"target":"css:#email","tag":"input","label":"Email"},
         {"target":"css:#continue","tag":"button","text":"Continue"},
         {"target":"css:#next","tag":"button","text":"Next"}]"##;

fn cookie_spec() -> FlowSpec {
    FlowSpec::parse(
        "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Accept the cookie notice, enter the email and continue\n",
    )
    .expect("spec parses")
}

/// The page as it behaves in both recordings: accepting the notice
/// swaps the button, so `#continue` is gone by the time a plan built
/// against it gets there.
fn cookie_page() -> MockAppDriver {
    let mut driver = MockAppDriver::new(&["#accept-cookies", "#email", "#continue"])
        .with_surface_text("Accept cookies to continue. Email. Next.")
        .revealing("#accept-cookies", &["#next"])
        .hiding("#accept-cookies", &["#continue"]);
    driver.scene = Some(COOKIE_SCENE.into());
    driver
}

/// The "Already performed" block of a continuation prompt, verbatim.
///
/// Read as a block rather than by searching the whole prompt: the prompt
/// also carries the refusal and the element inventory, so every selector
/// in the flow appears in it somewhere. Only this block claims anything
/// HAPPENED.
fn already_performed(prompt: &str) -> Vec<String> {
    let head = "Already performed - never repeat these:\n";
    let start = prompt.find(head).expect("the prompt is a continuation") + head.len();
    let rest = &prompt[start..];
    let end = rest
        .find("\nThe next planned action was refused:")
        .expect("the block is closed by the refusal");
    rest[..end]
        .lines()
        .map(|line| line.trim().to_string())
        .collect()
}

/// A step is re-authored from where it actually got to, not from where
/// its plan got to.
///
/// The two are different the moment an action is refused: the click on
/// `#continue` was planned, was rejected before it reached the driver,
/// and never happened. Listing it as "already performed" would tell the
/// model the step is further along than it is - so it would author the
/// remainder AFTER a click that never landed, and the recording would
/// silently lose the action that leaves the screen. The prompt therefore
/// lists exactly the two actions that ran, in order, and nothing else.
#[test]
fn a_continuation_prompt_lists_only_the_actions_that_ran() {
    let spec = cookie_spec();
    let mut driver = cookie_page();
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"click","target":"css:#accept-cookies"},
                 {"action":"type_text","target":"css:#email","text":"ada@example.test"},
                 {"action":"click","target":"css:#continue"}]"##,
        r##"[{"action":"click","target":"css:#next"}]"##,
        r##"[{"action":"step_complete"}]"##,
    ]);
    let out = std::env::temp_dir().join("flowproof-continuation-prompt.trace.jsonl");
    std::fs::remove_file(&out).ok();
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("the re-authored step records");

    assert_eq!(
        client.prompts.len(),
        3,
        "one authoring call, one continuation and its step_complete, no more"
    );
    let performed = already_performed(&client.prompts[1]);
    assert_eq!(
        performed,
        vec![
            "1. clicked Css(\"#accept-cookies\")".to_string(),
            "2. typed \"ada@example.test\" into Css(\"#email\")".to_string(),
        ],
        "only what ran, in the order it ran: {performed:?}"
    );
    assert!(
        !performed.iter().any(|line| line.contains("#continue")),
        "the refused click never ran and must not be reported as done: {performed:?}"
    );
    // The other half of the same fact, seen from the driver: the plan
    // named three actions and the page took two.
    assert_eq!(driver.invoked, vec!["#accept-cookies", "#next"]);
    std::fs::remove_file(&out).ok();
}

/// A step whose remainder is on a screen that does not exist yet.
///
/// The model can only ground against the inventory it was given, so a
/// step spanning two screens used to be unauthorable: name the second
/// screen's controls and the reply is refused as ungrounded, omit them
/// and the step is silently half done. It now ends its reply with
/// `step_continues`, flowproof performs what was grounded, reads the
/// screen those actions produced, and asks for the rest against that.
///
/// The trace is unaffected — it records the actions that ran, never the
/// deliberation — so this replays exactly like a single-reply step.
#[test]
fn a_step_that_spans_two_screens_is_authored_in_two_installments() {
    let spec = FlowSpec::parse(ADDRESS_SPEC).expect("spec parses");
    let first_screen = r##"[{"target":"css:#street","tag":"input","label":"Street"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
    let second_screen = r##"[{"target":"css:#city","tag":"input","label":"City"},
             {"target":"css:#finish","tag":"button","text":"Finish"}]"##;
    // Read once to author, once by the rejected-form guard ahead of the
    // click, and a third time by the replan — which is the first read
    // that can see what that click produced.
    let mut driver = MockAppDriver::new(&["#street", "#next"])
        .with_scene_sequence(&[first_screen, first_screen, second_screen])
        .revealing("#next", &["#city", "#finish"]);
    driver.scene = Some(second_screen.into());
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"type_text","target":"css:#street","text":"1 Main"},
                 {"action":"click","target":"css:#next"},
                 {"action":"step_continues"}]"##,
        r##"[{"action":"type_text","target":"css:#city","text":"Vienna"},
                 {"action":"click","target":"css:#finish"}]"##,
        r##"[{"action":"step_complete"}]"##,
    ]);
    let out = std::env::temp_dir().join("flowproof-two-installments.trace.jsonl");
    std::fs::remove_file(&out).ok();
    let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("a step spanning two screens records");

    assert_eq!(
        driver.typed,
        vec![
            ("#street".to_string(), "1 Main".to_string()),
            ("#city".to_string(), "Vienna".to_string()),
        ],
        "both screens were filled in, in the order the page offered them"
    );
    assert_eq!(driver.invoked, vec!["#next", "#finish"]);
    assert_eq!(
        summary.steps, 4,
        "one spec step, four trace actions — the installments are an authoring \
             detail and leave no seam in the trace"
    );
    assert_eq!(
        summary.routing.len(),
        1,
        "and still exactly one routing decision, on the Llm route"
    );
    assert_eq!(summary.routing[0].route, StepAuthoringRoute::Llm);
    assert_eq!(
        client.prompts.len(),
        3,
        "authored, asked for the rest, then asked to confirm it is done"
    );
    assert!(
        client.prompts[1].contains("PARTWAY DONE")
            && client.prompts[1].contains("typed \"1 Main\""),
        "the second prompt names what already ran so it is not repeated: {}",
        client.prompts[1]
    );
    std::fs::remove_file(&out).ok();
}

/// A step can span more than two screens. The sentence the system prompt
/// teaches for a first reply has to mean the same thing in a
/// continuation, or the second installment fails as an unknown action -
/// after the model followed the instruction it was given.
#[test]
fn a_step_may_be_authored_across_three_screens() {
    let spec = FlowSpec::parse(
            "name: Quote\napp: web\nurl: https://example.test\nsteps:\n               - Fill in what sending the quote needs and send it\n",
        )
        .expect("spec parses");
    let one = r##"[{"target":"css:#a","tag":"button","text":"A"}]"##;
    let two = r##"[{"target":"css:#b","tag":"button","text":"B"}]"##;
    let three = r##"[{"target":"css:#c","tag":"button","text":"C"}]"##;
    // Two reads per screen: the authoring (or re-authoring) call, and the
    // guard that looks for rejected fields before the click that leaves.
    let mut driver = MockAppDriver::new(&["#a", "#b", "#c"])
        .with_scene_sequence(&[one, one, two, two, three, three]);
    driver.scene = Some(three.into());
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"click","target":"css:#a"},{"action":"step_continues"}]"##,
        r##"[{"action":"click","target":"css:#b"},{"action":"step_continues"}]"##,
        r##"[{"action":"click","target":"css:#c"}]"##,
        r##"[{"action":"step_complete"}]"##,
    ]);
    let out = std::env::temp_dir().join("flowproof-three-screens.trace.jsonl");
    std::fs::remove_file(&out).ok();
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("a three-screen step records");
    assert_eq!(
        driver.invoked,
        vec!["#a", "#b", "#c"],
        "every installment ran, in order"
    );
    std::fs::remove_file(&out).ok();
}

/// A continuation reply that simply stops does not end the step. The
/// page refused the first "Send code", the model sent it again and
/// stopped there, and the step used to record green without ever
/// signing in. Once a step has needed a second look, only the model's own
/// `step_complete` ends it.
#[test]
fn a_continued_step_ends_only_on_step_complete() {
    let spec = FlowSpec::parse(
        "name: Login\napp: web\nurl: https://example.test\nsteps:\n  \
             - Sign in with ada@example.test and code 123456\n",
    )
    .expect("spec parses");
    let scene = r##"[{"target":"css:#email","tag":"input","label":"Email"},
             {"target":"css:#send","tag":"button","text":"Send code"},
             {"target":"css:#code","tag":"input","label":"Code"},
             {"target":"css:#verify","tag":"button","text":"Verify"}]"##;
    let mut driver = MockAppDriver::new(&["#email", "#send", "#code", "#verify"]);
    driver.scene = Some(scene.into());
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"type_text","target":"css:#email","text":"ada@example.test"},
                 {"action":"click","target":"css:#send"},
                 {"action":"step_continues"}]"##,
        r##"[{"action":"click","target":"css:#send"}]"##,
        r##"[{"action":"type_text","target":"css:#code","text":"123456"},
                 {"action":"click","target":"css:#verify"}]"##,
        r##"[{"action":"step_complete"}]"##,
    ]);
    let out = std::env::temp_dir().join("flowproof-continued-step-complete.trace.jsonl");
    std::fs::remove_file(&out).ok();
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("the step records once the model says it is complete");
    assert_eq!(
        driver.invoked,
        vec!["#send", "#send", "#verify"],
        "the retried send did not end the step; the code was entered and verified"
    );
    assert_eq!(
        client.prompts.len(),
        4,
        "authored, continued twice, confirmed"
    );
    std::fs::remove_file(&out).ok();
}

/// A value the flow never gets, or an app it cannot drive, fails the same
/// way on every attempt, so repair must not spend another run on it.
#[test]
fn only_configuration_failures_are_setup_errors() {
    let missing = RecordError::Secret(flowproof_trace::secret::MissingSecret {
        var: "SAP_INVOICE_DOCUMENT".into(),
    });
    assert!(missing.is_setup_error());
    assert!(RecordError::UnknownApp("teletype".into()).is_setup_error());
    let not_found = RecordError::ElementNotFound {
        intent: "Click Save".into(),
        selector: "css:#save".into(),
        hint: None,
    };
    assert!(
        !not_found.is_setup_error(),
        "a missing element may be repairable"
    );
}

/// Calculator's `=` is drawn only as strokes, and vision never finds it.
/// The recording says why, and what to write instead - only for a
/// driver that reads by OCR, and only for a symbol.
#[test]
fn a_symbol_an_ocr_driver_cannot_find_says_why() {
    let symbol = UiaSelector {
        name: Some("=".into()),
        ..UiaSelector::default()
    };
    let word = UiaSelector {
        name: Some("Submit".into()),
        ..UiaSelector::default()
    };
    let mut vision = flowproof_driver::mock::MockAppDriver::new(&[]);
    vision.ocr = true;
    let hint = ocr_symbol_hint(&mut vision, &symbol)
        .expect("asks")
        .expect("a hint");
    assert!(hint.contains("`Type <symbol>`"), "{hint}");
    assert!(ocr_symbol_hint(&mut vision, &word).expect("asks").is_none());
    let mut uia = flowproof_driver::mock::MockAppDriver::new(&[]);
    assert!(ocr_symbol_hint(&mut uia, &symbol).expect("asks").is_none());
    let err = RecordError::ElementNotFound {
        intent: "Click the \"=\" button".into(),
        selector: "name==".into(),
        hint: Some(hint),
    };
    assert!(
        err.to_string().ends_with("presses that key instead"),
        "{err}"
    );
}

/// A step the model never stops continuing is REFUSED, not quietly
/// recorded as finished. Breaking here would write down a step the model
/// itself said was unfinished, and a trace short of actions replays green
/// for ever while asserting less than it claims to.
#[test]
fn a_step_that_never_stops_continuing_is_refused_by_name() {
    let spec = FlowSpec::parse(
            "name: Quote\napp: web\nurl: https://example.test\nsteps:\n               - Fill in what sending the quote needs and send it\n",
        )
        .expect("spec parses");
    let scene = r##"[{"target":"css:#a","tag":"button","text":"A"}]"##;
    let mut driver = MockAppDriver::new(&["#a"]);
    driver.scene = Some(scene.into());
    let forever = r##"[{"action":"click","target":"css:#a"},{"action":"step_continues"}]"##;
    let mut client = ScriptedClient::new(&[forever, forever, forever, forever, forever]);
    let out = std::env::temp_dir().join("flowproof-never-stops.trace.jsonl");
    std::fs::remove_file(&out).ok();
    let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect_err("a step that never finishes is refused");
    let message = err.to_string();
    assert!(
        message.contains("still had more to do"),
        "the refusal names the promise that was left outstanding: {message}"
    );
    assert!(
        !out.exists(),
        "a step the model left unfinished writes no trace"
    );
    std::fs::remove_file(&out).ok();
}

/// The floor stays where it is. `step_continues` alone is not an answer
/// in a FIRST reply: a step must do something, and lifting that for the
/// sentinel's sake is exactly how a step comes to record zero actions and
/// report success - a trace that replays green having asserted nothing.
#[test]
fn a_lone_continuation_sentinel_cannot_start_a_step() {
    let spec = FlowSpec::parse(
            "name: Quote\napp: web\nurl: https://example.test\nsteps:\n               - Fill in the applicant name\n",
        )
        .expect("spec parses");
    let scene = r##"[{"target":"css:#a","tag":"button","text":"A"}]"##;
    let mut driver = MockAppDriver::new(&["#a"]);
    driver.scene = Some(scene.into());
    let mut client = ScriptedClient::new(&[
        r##"[{"action":"step_continues"}]"##,
        r##"[{"action":"step_complete"}]"##,
    ]);
    let out = std::env::temp_dir().join("flowproof-lone-sentinel.trace.jsonl");
    std::fs::remove_file(&out).ok();
    let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect_err("a step that authors nothing is refused");
    assert!(
        driver.invoked.is_empty(),
        "nothing was performed, so nothing may be recorded: {:?}",
        driver.invoked
    );
    assert!(
        !out.exists(),
        "a step that did nothing writes no trace: {err}"
    );
    std::fs::remove_file(&out).ok();
}

/// The runaway bound survives being authored in pieces.
///
/// A per-reply cap cannot see a step assembled across installments, so
/// the bound that matters is the one counting what actually RAN. Without
/// it the closed loop is a way to spend a whole budget one reply at a
/// time.
#[test]
fn the_runaway_bound_still_bites_when_a_step_is_authored_in_installments() {
    let spec = FlowSpec::parse(
        "name: Notes\napp: web\nurl: https://example.test\nsteps:\n  \
             - Write the note\n",
    )
    .expect("spec parses");
    let scene = r##"[{"target":"css:#note","tag":"input","label":"Note"}]"##;
    let mut driver = MockAppDriver::new(&["#note"]);
    driver.scene = Some(scene.into());

    // Exactly the per-reply maximum, then one more in the remainder.
    let mut lines: Vec<String> = (0..crate::author::MAX_STEP_ACTIONS)
        .map(|i| format!(r##"{{"action":"type_text","target":"css:#note","text":"line {i}"}}"##))
        .collect();
    lines.push(r##"{"action":"step_continues"}"##.to_string());
    let first = format!("[{}]", lines.join(","));
    let mut client = ScriptedClient::new(&[
        first.as_str(),
        r##"[{"action":"type_text","target":"css:#note","text":"one too many"}]"##,
    ]);
    let out = std::env::temp_dir().join("flowproof-installment-runaway.trace.jsonl");
    std::fs::remove_file(&out).ok();
    let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect_err("a step that never ends is refused");

    let message = err.to_string();
    assert!(
        message.contains(&format!(
            "one step to finish within {} actions",
            crate::author::MAX_STEP_ACTIONS
        )) && message.contains("a model looping"),
        "the bound names itself: {message}"
    );
    assert_eq!(
        driver.typed.len(),
        crate::author::MAX_STEP_ACTIONS + 1,
        "it stops on the action that crosses the bound, not a moment later"
    );
    assert!(!out.exists());
    std::fs::remove_file(&out).ok();
}

const CALC_SPEC: &str = "\
name: Add two numbers
app: calc
steps:
  - Type 5
  - Press plus
  - Type 3
  - Press equals
  - assert: display shows 8
";

const CALC_ELEMENTS: [&str; 5] = [
    "num5Button",
    "num3Button",
    "plusButton",
    "equalButton",
    "CalculatorResults",
];

#[test]
fn records_the_calc_flow_against_a_mock() {
    let spec = FlowSpec::parse(CALC_SPEC).expect("spec parses");
    let mut driver =
        MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
    let dir = std::env::temp_dir().join("flowproof-recorder-test");
    let out = dir.join("calc.trace.jsonl");
    let summary = record(&spec, &mut driver, &out).expect("recording succeeds");

    assert_eq!(summary.steps, 5); // 4 presses + 1 assert
    assert_eq!(
        driver.launched,
        Some(("calc.exe".to_string(), "Calculator".to_string()))
    );
    // Recording really performed the flow.
    assert_eq!(
        driver.invoked,
        vec!["num5Button", "plusButton", "num3Button", "equalButton"]
    );

    let contents = std::fs::read_to_string(&out).expect("trace written");
    let lines: Vec<_> = contents.lines().collect();
    assert_eq!(lines.len(), 6);
    assert!(matches!(
        TraceLine::parse(lines[0]).expect("header parses"),
        TraceLine::Header(_)
    ));
    for line in &lines[1..] {
        assert!(matches!(
            TraceLine::parse(line).expect("step parses"),
            TraceLine::Step(_)
        ));
    }
    std::fs::remove_dir_all(&dir).ok();
}

const LOOP_SPEC: &str = "\
name: Press until it settles
app: calc
steps:
  - repeat:
      until: page shows Done
      max: 5
      steps:
        - Press plus
  - when: page shows Error
    steps:
      - Press equals
  - assert: display shows 8
";

fn surface_reads(driver: &mut MockAppDriver, reads: &[&str]) {
    driver.text_sequence.insert(
        MockAppDriver::SURFACE.to_string(),
        reads.iter().map(|s| s.to_string()).collect(),
    );
}

#[test]
fn a_repeat_records_the_passes_that_actually_ran() {
    let spec = FlowSpec::parse(LOOP_SPEC).expect("spec parses");
    let mut driver =
        MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
    // Read before the first pass, then after each: it settles on the
    // third. The fourth read is the `when`, which does not hold.
    surface_reads(
        &mut driver,
        &["counting", "counting", "Done", "all is well"],
    );
    let out = std::env::temp_dir().join("flowproof-recorder-repeat.trace.jsonl");
    let summary = record(&spec, &mut driver, &out).expect("recording succeeds");

    // Two passes ran, so two presses - not a loop, not the `max` of five -
    // and no equalButton, because the `when` guarding it was false.
    assert_eq!(driver.invoked, vec!["plusButton", "plusButton"]);
    assert_eq!(summary.steps, 3);
    let contents = std::fs::read_to_string(&out).expect("trace written");
    let lines: Vec<&str> = contents.lines().collect();
    assert!(
        lines[1].contains("\"pass\":1") && lines[2].contains("\"pass\":2"),
        "the trace holds the passes that ran, each numbered"
    );
    std::fs::remove_file(&out).ok();
}

/// The block's steps carry the condition as a guard, in the form
/// replay reads: the same assertion with its auto-wait set to zero.
#[test]
fn a_when_that_holds_records_its_condition_as_a_guard() {
    let spec = FlowSpec::parse(LOOP_SPEC).expect("spec parses");
    let mut driver =
        MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
    surface_reads(&mut driver, &["Done", "Error"]);
    let out = std::env::temp_dir().join("flowproof-recorder-when-guard.trace.jsonl");
    record(&spec, &mut driver, &out).expect("recording succeeds");

    let contents = std::fs::read_to_string(&out).expect("trace written");
    let step = |n: usize| match TraceLine::parse(contents.lines().nth(n).expect("line")) {
        Ok(TraceLine::Step(step)) => step,
        other => panic!("expected a step, got {other:?}"),
    };
    let guard = step(1).guards.pop().expect("the press is guarded");
    assert_eq!(guard.id, "g0001");
    assert_eq!(guard.condition, "page shows Error");
    assert_eq!(guard.expect["value_contains"], "Error");
    assert_eq!(guard.expect["scope"], "surface");
    assert_eq!(guard.expect["timeout_ms"], 0, "a condition never waits");
    assert!(step(2).guards.is_empty(), "the assert is outside the block");
    std::fs::remove_file(&out).ok();
}

/// A condition reads `${VAR}` the way replay's guard does. Recording
/// compared the raw `${X}` against the page, so `when: page shows ${X}`
/// never held, its block was never recorded, and replay passed without
/// ever running the checks inside it.
#[test]
fn a_condition_resolves_its_references_and_the_guard_keeps_them() {
    std::env::set_var("FP_RECORDER_WHEN_ERROR", "Error");
    std::env::set_var("FP_RECORDER_WHEN_DISPLAY", "Display is 8");
    let spec = FlowSpec::parse(
            "name: x\napp: calc\nsteps:\n  \
             - when: page shows ${FP_RECORDER_WHEN_ERROR}\n    steps:\n      - Press plus\n  \
             - when: the \"id:CalculatorResults\" shows ${FP_RECORDER_WHEN_DISPLAY}\n    steps:\n      - Press equals\n",
        )
        .expect("spec parses");
    let mut driver =
        MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
    surface_reads(&mut driver, &["Error"]);
    let out = std::env::temp_dir().join("flowproof-recorder-when-ref.trace.jsonl");
    record(&spec, &mut driver, &out).expect("recording succeeds");
    std::env::remove_var("FP_RECORDER_WHEN_ERROR");
    std::env::remove_var("FP_RECORDER_WHEN_DISPLAY");

    assert_eq!(driver.invoked, vec!["plusButton", "equalButton"]);
    let contents = std::fs::read_to_string(&out).expect("trace written");
    assert!(
        contents.contains("page shows ${FP_RECORDER_WHEN_ERROR}")
            && !contents.contains("\"value_contains\":\"Error\""),
        "the guard keeps the reference, not the value:\n{contents}"
    );
    std::fs::remove_file(&out).ok();
}

/// An unset variable in a condition fails the recording by name, as it
/// does in any other step, instead of quietly not taking the branch.
#[test]
fn a_condition_naming_an_unset_variable_fails_the_recording() {
    std::env::remove_var("FP_RECORDER_WHEN_UNSET");
    let spec = FlowSpec::parse(
        "name: x\napp: calc\nsteps:\n  \
             - when: page shows ${FP_RECORDER_WHEN_UNSET}\n    steps:\n      - Press plus\n",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&CALC_ELEMENTS);
    surface_reads(&mut driver, &["anything"]);
    let out = std::env::temp_dir().join("flowproof-recorder-when-unset.trace.jsonl");
    let err = record(&spec, &mut driver, &out).expect_err("an unset variable fails");
    assert!(err.to_string().contains("FP_RECORDER_WHEN_UNSET"), "{err}");
    assert!(driver.invoked.is_empty());
    std::fs::remove_file(&out).ok();
}

/// A condition whose reference arrives blank fails the recording by
/// name: `page shows` blank text would always take the branch, and
/// `page does not show` it would never take it.
#[test]
fn a_condition_whose_reference_is_blank_fails_the_recording() {
    std::env::set_var("FP_RECORDER_WHEN_BLANK", "  ");
    for condition in [
        "page shows ${FP_RECORDER_WHEN_BLANK}",
        "page does not show ${FP_RECORDER_WHEN_BLANK}",
        "the \"id:CalculatorResults\" shows ${FP_RECORDER_WHEN_BLANK}",
    ] {
        let spec = FlowSpec::parse(&format!(
            "name: x\napp: calc\nsteps:\n  - when: {condition}\n    steps:\n      - Press plus\n"
        ))
        .expect("spec parses");
        let mut driver =
            MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
        surface_reads(&mut driver, &["anything"]);
        let out = std::env::temp_dir().join("flowproof-recorder-when-blank.trace.jsonl");
        let err = record(&spec, &mut driver, &out).expect_err("a blank reference fails");
        assert!(
            err.to_string()
                .contains("${FP_RECORDER_WHEN_BLANK} is empty"),
            "{condition}: {err}"
        );
        assert!(
            driver.invoked.is_empty(),
            "{condition}: the branch did not run"
        );
        std::fs::remove_file(&out).ok();
    }
    std::env::remove_var("FP_RECORDER_WHEN_BLANK");
}

/// Every recorded pass carries the loop: same id, its own pass number,
/// the bound, and the reading replay takes. The step after carries none.
#[test]
fn a_repeat_records_its_condition_on_every_pass() {
    let spec = FlowSpec::parse(LOOP_SPEC).expect("spec parses");
    let mut driver =
        MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
    surface_reads(&mut driver, &["counting", "counting", "Done", "calm"]);
    let out = std::env::temp_dir().join("flowproof-recorder-repeat-loop.trace.jsonl");
    record(&spec, &mut driver, &out).expect("recording succeeds");

    let contents = std::fs::read_to_string(&out).expect("trace written");
    let step = |n: usize| match TraceLine::parse(contents.lines().nth(n).expect("line")) {
        Ok(TraceLine::Step(step)) => step,
        other => panic!("expected a step, got {other:?}"),
    };
    let (first, second) = (
        step(1).repeat.expect("pass 1"),
        step(2).repeat.expect("pass 2"),
    );
    assert_eq!((first.id.as_str(), first.pass, first.max), ("l0001", 1, 5));
    assert_eq!((second.id.as_str(), second.pass), ("l0001", 2));
    assert_eq!(first.condition, "page shows Done");
    assert_eq!(first.expect["timeout_ms"], 0, "a condition never waits");
    assert!(step(3).repeat.is_none(), "the assert is outside the loop");
    std::fs::remove_file(&out).ok();
}

#[test]
fn a_repeat_that_never_settles_names_its_bound() {
    let spec = FlowSpec::parse(LOOP_SPEC).expect("spec parses");
    let driver = MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
    let mut driver = driver.with_text(MockAppDriver::SURFACE, "counting"); // forever
    let out = std::env::temp_dir().join("flowproof-recorder-unbounded.trace.jsonl");
    let err = record(&spec, &mut driver, &out).expect_err("must fail");

    let msg = err.to_string();
    assert!(msg.contains("within 5 passes"), "names the bound: {msg}");
    // It ran the bound and stopped there rather than pressing forever.
    assert_eq!(driver.invoked.len(), 5);
    std::fs::remove_file(&out).ok();
}

const COMPARE_SPEC: &str = "\
name: Swap only when out of order
app: calc
steps:
  - when: the \"id:left\" is greater than the \"id:right\"
    steps:
      - Press plus
  - assert: display shows 8
";

fn compare_driver(left: &str, right: &str) -> MockAppDriver {
    let mut ids = CALC_ELEMENTS.to_vec();
    ids.extend(["left", "right"]);
    MockAppDriver::new(&ids)
        .with_text("CalculatorResults", "Display is 8")
        .with_text("left", left)
        .with_text("right", right)
}

#[test]
fn a_comparison_reads_both_sides_as_numbers() {
    let spec = FlowSpec::parse(COMPARE_SPEC).expect("spec parses");
    // 9 sorts AFTER 10 as text and BEFORE it as a number. The numeric
    // reading is the one a person means by "greater".
    let mut driver = compare_driver("9", "10");
    let out = std::env::temp_dir().join("flowproof-recorder-cmp-lt.trace.jsonl");
    record(&spec, &mut driver, &out).expect("recording succeeds");
    assert!(driver.invoked.is_empty(), "9 is not greater than 10");

    let mut driver = compare_driver("10", "9");
    record(&spec, &mut driver, &out).expect("recording succeeds");
    assert_eq!(driver.invoked, vec!["plusButton"]);
    std::fs::remove_file(&out).ok();
}

#[test]
fn a_comparison_of_unreadable_text_says_which_side() {
    let spec = FlowSpec::parse(COMPARE_SPEC).expect("spec parses");
    let mut driver = compare_driver("nine", "10");
    let out = std::env::temp_dir().join("flowproof-recorder-cmp-bad.trace.jsonl");
    let err = record(&spec, &mut driver, &out).expect_err("must fail");

    let msg = err.to_string();
    assert!(msg.contains("\"nine\""), "quotes what it read: {msg}");
    assert!(msg.contains("id:left"), "names the side: {msg}");
    std::fs::remove_file(&out).ok();
}

#[test]
fn an_occluded_press_is_refused_rather_than_recorded() {
    let spec = FlowSpec::parse(CALC_SPEC).expect("spec parses");
    let mut driver =
        MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
    driver.obscured.push("plusButton".to_string());
    let out = std::env::temp_dir().join("flowproof-recorder-occluded.trace.jsonl");
    let err = record(&spec, &mut driver, &out).expect_err("must fail");

    let msg = err.to_string();
    assert!(msg.contains("another element would receive it"), "{msg}");
    // And the click really did not go out: recording a press whose
    // effect the page never saw is the failure being prevented.
    assert_eq!(driver.invoked, vec!["num5Button"]);
    std::fs::remove_file(&out).ok();
}

#[test]
fn a_drag_records_both_ends_and_dispatches_the_drop() {
    const SPEC: &str = "\
name: Move the row
app: calc
steps:
  - Drag the \"id:row\" onto the \"id:bin\"
  - assert: display shows 8
";
    let spec = FlowSpec::parse(SPEC).expect("spec parses");
    let mut ids = CALC_ELEMENTS.to_vec();
    ids.extend(["row", "bin"]);
    let mut driver = MockAppDriver::new(&ids).with_text("CalculatorResults", "Display is 8");
    let out = std::env::temp_dir().join("flowproof-recorder-drag.trace.jsonl");
    record(&spec, &mut driver, &out).expect("recording succeeds");

    // The drop really was dispatched, at both named ends.
    assert_eq!(driver.dragged, vec![("row".to_string(), "bin".to_string())]);
    // And the drop target survives into the trace as its own ladder, not
    // as a bare string - it has to resist the same drift the source does.
    let trace = std::fs::read_to_string(&out).expect("trace written");
    assert!(trace.contains("\"onto\""), "the drop target is recorded");
    assert!(trace.contains("bin"), "including how to find it again");
    std::fs::remove_file(&out).ok();
}

#[test]
fn missing_element_fails_recording() {
    let spec = FlowSpec::parse(CALC_SPEC).expect("spec parses");
    // No plusButton in the fake UI.
    let mut driver = MockAppDriver::new(&[
        "num5Button",
        "num3Button",
        "equalButton",
        "CalculatorResults",
    ]);
    let out = std::env::temp_dir().join("flowproof-recorder-missing.trace.jsonl");
    let err = record(&spec, &mut driver, &out).expect_err("must fail");
    assert!(matches!(err, RecordError::ElementNotFound { .. }));
}

#[test]
fn appears_zero_times_records_with_no_matching_elements() {
    // AssertCount does its own counting: the up-front element_exists
    // probe must not fire ElementNotFound when zero elements match and
    // zero is exactly what the flow asserts.
    let spec = FlowSpec::parse(
        "name: Nothing there
app: web
url: https://e.test/x
steps:
  - assert: the \"css:.gone\" appears 0 times
",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&[]);
    let dir = std::env::temp_dir().join("flowproof-recorder-count-zero");
    let out = dir.join("zero.trace.jsonl");
    let summary = record(&spec, &mut driver, &out).expect("zero-count assert records");
    assert_eq!(summary.steps, 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_checkbox_assert_names_the_selector_when_nothing_matched() {
    // Absent target: the message must name what failed to resolve, the
    // way ElementNotFound did before this assertion started waiting.
    let spec = FlowSpec::parse(
        "name: Ghost checkbox
app: web
url: https://e.test/x
steps:
  - assert: the \"id:tos\" checkbox is checked within 1s
",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&[]);
    let dir = std::env::temp_dir().join("flowproof-recorder-checkbox-absent");
    let err = record(&spec, &mut driver, &dir.join("t.trace.jsonl"))
        .expect_err("an absent checkbox must fail");
    match err {
        RecordError::AssertMismatch { actual, .. } => {
            assert!(
                actual.contains("no element matched") && actual.contains("tos"),
                "absent target must name the selector, got: {actual}"
            );
        }
        other => panic!("expected AssertMismatch, got {other:?}"),
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_checkbox_assert_says_so_when_the_target_is_not_a_checkbox() {
    // Present but not a checkbox is a DIFFERENT diagnosis from absent:
    // the anchor resolved, it is the wrong kind of element.
    let spec = FlowSpec::parse(
        "name: Not a checkbox
app: web
url: https://e.test/x
steps:
  - assert: the \"id:tos\" checkbox is checked within 1s
",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["tos"]);
    let dir = std::env::temp_dir().join("flowproof-recorder-checkbox-wrongkind");
    let err = record(&spec, &mut driver, &dir.join("t.trace.jsonl"))
        .expect_err("a non-checkbox must fail");
    match err {
        RecordError::AssertMismatch { actual, .. } => {
            assert!(
                actual.contains("is not a checkbox"),
                "a resolved non-checkbox must say so, got: {actual}"
            );
            assert!(
                !actual.contains("no element matched"),
                "must not also claim nothing matched, got: {actual}"
            );
        }
        other => panic!("expected AssertMismatch, got {other:?}"),
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn nonzero_count_assert_still_records_against_matching_elements() {
    let spec = FlowSpec::parse(
        "name: Two rows
app: web
url: https://e.test/x
steps:
  - assert: the \"css:.row\" appears 2 times
",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&[".row"]).with_occurrences(".row", 2);
    let dir = std::env::temp_dir().join("flowproof-recorder-count-two");
    let out = dir.join("two.trace.jsonl");
    let summary = record(&spec, &mut driver, &out).expect("two-count assert records");
    assert_eq!(summary.steps, 1);
    std::fs::remove_dir_all(&dir).ok();
}

/// Records a web flow of `steps`, each one a line of the `steps:` list.
fn record_web_steps(
    steps: &[&str],
    driver: &mut MockAppDriver,
    dir: &str,
) -> Result<RecordSummary, RecordError> {
    let steps: String = steps.iter().map(|step| format!("  - {step}\n")).collect();
    let spec = FlowSpec::parse(&format!(
        "name: Checks\napp: web\nurl: https://e.test/x\nsteps:\n{steps}"
    ))
    .expect("spec parses");
    let dir = std::env::temp_dir().join(dir);
    let result = record(&spec, driver, &dir.join("t.trace.jsonl"));
    std::fs::remove_dir_all(&dir).ok();
    result
}

/// Records a one-step web flow whose only step is `assertion`.
fn record_one_check(
    assertion: &str,
    driver: &mut MockAppDriver,
    dir: &str,
) -> Result<RecordSummary, RecordError> {
    record_web_steps(&[&format!("assert: {assertion}")], driver, dir)
}

/// What a failed check says it wanted and what it says it found.
fn mismatch(result: Result<RecordSummary, RecordError>) -> (String, String) {
    match result.expect_err("the check must fail") {
        RecordError::AssertMismatch {
            expected, actual, ..
        } => (expected, actual),
        other => panic!("expected AssertMismatch, got {other:?}"),
    }
}

#[test]
fn an_enabled_check_records_when_the_control_is_enabled() {
    let mut driver = MockAppDriver::new(&["save"]);
    let summary = record_one_check(
        r#"the "id:save" is enabled"#,
        &mut driver,
        "flowproof-recorder-enabled-pass",
    )
    .expect("an enabled control passes");
    assert_eq!(summary.steps, 1);
}

#[test]
fn a_disabled_check_records_when_the_control_is_disabled() {
    let mut driver = MockAppDriver::new(&["save"]);
    driver.disabled.push("save".into());
    let summary = record_one_check(
        r#"the "id:save" is disabled"#,
        &mut driver,
        "flowproof-recorder-disabled-pass",
    )
    .expect("a disabled control passes");
    assert_eq!(summary.steps, 1);
}

#[test]
fn an_enabled_check_fails_on_a_control_that_stays_disabled() {
    // Nothing is recorded for a state the app never reached: the check
    // waits its `within`, then names both states.
    let mut driver = MockAppDriver::new(&["save"]);
    driver.disabled.push("save".into());
    let (expected, actual) = mismatch(record_one_check(
        r#"the "id:save" is enabled within 1s"#,
        &mut driver,
        "flowproof-recorder-enabled-fail",
    ));
    assert_eq!(expected, "element enabled");
    assert_eq!(actual, "element disabled");
}

#[test]
fn a_disabled_check_fails_on_a_control_that_stays_enabled() {
    let mut driver = MockAppDriver::new(&["save"]);
    let (expected, actual) = mismatch(record_one_check(
        r#"the "id:save" is disabled within 1s"#,
        &mut driver,
        "flowproof-recorder-disabled-fail",
    ));
    assert_eq!(expected, "element disabled");
    assert_eq!(actual, "element enabled");
}

#[test]
fn a_visible_check_records_when_the_element_is_there() {
    let mut driver = MockAppDriver::new(&["banner"]);
    let summary = record_one_check(
        r#"the "id:banner" is visible"#,
        &mut driver,
        "flowproof-recorder-visible-pass",
    )
    .expect("a present element passes");
    assert_eq!(summary.steps, 1);
}

#[test]
fn a_not_visible_check_records_when_the_element_is_absent() {
    // Like `appears 0 times`: the element not resolving is the answer the
    // step asks for, not a failure to find its target.
    let mut driver = MockAppDriver::new(&[]);
    let summary = record_one_check(
        r#"the "id:banner" is not visible"#,
        &mut driver,
        "flowproof-recorder-not-visible-pass",
    )
    .expect("an absent element passes");
    assert_eq!(summary.steps, 1);
}

#[test]
fn a_visible_check_fails_on_an_element_that_never_appears() {
    let mut driver = MockAppDriver::new(&[]);
    let (expected, actual) = mismatch(record_one_check(
        r#"the "id:banner" is visible within 1s"#,
        &mut driver,
        "flowproof-recorder-visible-fail",
    ));
    assert_eq!(expected, "element visible");
    assert_eq!(actual, "element never appeared");
}

#[test]
fn a_not_visible_check_fails_on_an_element_that_stays() {
    let mut driver = MockAppDriver::new(&["banner"]);
    let (expected, actual) = mismatch(record_one_check(
        r#"the "id:banner" is not visible within 1s"#,
        &mut driver,
        "flowproof-recorder-not-visible-fail",
    ));
    assert_eq!(expected, "element not visible");
    assert_eq!(actual, "element still on screen");
}

#[test]
fn a_count_check_fails_with_the_number_that_was_there() {
    // "Not 2" would leave the reader to count the page themselves.
    let mut driver = MockAppDriver::new(&[".row"]).with_occurrences(".row", 3);
    let (expected, actual) = mismatch(record_one_check(
        r#"the "css:.row" appears 2 times within 1s"#,
        &mut driver,
        "flowproof-recorder-count-three",
    ));
    assert_eq!(expected, "2 matching elements");
    assert_eq!(actual, "3");
}

#[test]
fn a_count_check_fails_with_zero_when_nothing_matched() {
    let mut driver = MockAppDriver::new(&[]);
    let (expected, actual) = mismatch(record_one_check(
        r#"the "css:.row" appears 2 times within 1s"#,
        &mut driver,
        "flowproof-recorder-count-none",
    ));
    assert_eq!(expected, "2 matching elements");
    assert_eq!(actual, "0");
}

#[test]
fn a_count_check_stops_counting_at_the_diagnostic_cap() {
    // The failure message counts further than the check needs, but not
    // without end: past the cap it says "or more".
    let cap = flowproof_driver::COUNT_DIAGNOSTIC_CAP;
    let mut driver = MockAppDriver::new(&[".row"]).with_occurrences(".row", cap + 5);
    let (expected, actual) = mismatch(record_one_check(
        r#"the "css:.row" appears 2 times within 1s"#,
        &mut driver,
        "flowproof-recorder-count-cap",
    ));
    assert_eq!(expected, "2 matching elements");
    assert_eq!(actual, format!("{cap} or more"));
}

#[test]
fn an_attribute_value_check_records_when_the_value_matches() {
    let mut driver = MockAppDriver::new(&["menu"]).with_attribute("menu", "data-state", "open");
    let summary = record_one_check(
        r#"the "id:menu" attribute data-state is open"#,
        &mut driver,
        "flowproof-recorder-attr-value-pass",
    )
    .expect("a matching value passes");
    assert_eq!(summary.steps, 1);
}

#[test]
fn an_attribute_value_check_fails_with_the_value_it_found() {
    let mut driver = MockAppDriver::new(&["menu"]).with_attribute("menu", "data-state", "closed");
    let (expected, actual) = mismatch(record_one_check(
        r#"the "id:menu" attribute data-state is open within 1s"#,
        &mut driver,
        "flowproof-recorder-attr-value-fail",
    ));
    assert_eq!(expected, "attribute `data-state` = 'open'");
    assert_eq!(actual, "attribute `data-state` = 'closed'");
}

#[test]
fn an_attribute_value_check_says_when_the_attribute_is_missing() {
    // Missing is not the same answer as a different value.
    let mut driver = MockAppDriver::new(&["menu"]);
    let (expected, actual) = mismatch(record_one_check(
        r#"the "id:menu" attribute data-state is open within 1s"#,
        &mut driver,
        "flowproof-recorder-attr-value-missing",
    ));
    assert_eq!(expected, "attribute `data-state` = 'open'");
    assert_eq!(actual, "the element has no `data-state` attribute");
}

#[test]
fn an_attribute_is_not_check_passes_when_the_attribute_is_missing() {
    // An absent attribute never equals a value, so `is not` holds.
    let mut driver = MockAppDriver::new(&["menu"]);
    let summary = record_one_check(
        r#"the "id:menu" attribute data-state is not open"#,
        &mut driver,
        "flowproof-recorder-attr-not-pass",
    )
    .expect("an absent attribute is not 'open'");
    assert_eq!(summary.steps, 1);
}

#[test]
fn an_attribute_presence_check_fails_naming_both_states() {
    let mut driver = MockAppDriver::new(&["export"]);
    let (expected, actual) = mismatch(record_one_check(
        r#"the "id:export" has attribute download within 1s"#,
        &mut driver,
        "flowproof-recorder-attr-present-fail",
    ));
    assert_eq!(expected, "attribute `download` present");
    assert_eq!(actual, "attribute `download` absent");
}

#[test]
fn an_attribute_absence_check_records_when_the_attribute_is_missing() {
    let mut driver = MockAppDriver::new(&["export"]);
    let summary = record_one_check(
        r#"the "id:export" does not have attribute download"#,
        &mut driver,
        "flowproof-recorder-attr-absent-pass",
    )
    .expect("a missing attribute is absent");
    assert_eq!(summary.steps, 1);
}

#[test]
fn an_attribute_check_says_when_the_element_is_not_there() {
    // No element is a different diagnosis from no attribute.
    let mut driver = MockAppDriver::new(&[]);
    let (expected, actual) = mismatch(record_one_check(
        r#"the "id:export" has attribute download within 1s"#,
        &mut driver,
        "flowproof-recorder-attr-no-element",
    ));
    assert_eq!(expected, "attribute `download` to be checked");
    assert_eq!(actual, "element not found");
}

#[test]
fn a_style_check_fails_with_the_computed_value() {
    let mut driver =
        MockAppDriver::new(&["amount"]).with_style("amount", "color", "rgb(0, 0, 255)");
    let (expected, actual) = mismatch(record_one_check(
        r#"the "id:amount" style color is red within 1s"#,
        &mut driver,
        "flowproof-recorder-style-fail",
    ));
    assert_eq!(expected, "style color is 'red'");
    assert_eq!(actual, "computed color is 'rgb(0, 0, 255)'");
}

#[test]
fn a_style_check_says_when_the_element_is_not_there() {
    let mut driver = MockAppDriver::new(&[]);
    let (expected, actual) = mismatch(record_one_check(
        r#"the "id:amount" style color is red within 1s"#,
        &mut driver,
        "flowproof-recorder-style-no-element",
    ));
    assert_eq!(expected, "style color is 'red'");
    assert_eq!(actual, "element not found");
}

#[test]
fn a_style_check_does_not_wait_on_a_value_that_is_not_a_color() {
    // Waiting cannot turn a non-color into a color, so this fails at
    // once: the step allows a minute and the test would time out on it.
    let mut driver = MockAppDriver::new(&["amount"]).with_style("amount", "color", "banana");
    let started = std::time::Instant::now();
    let (expected, actual) = mismatch(record_one_check(
        r#"the "id:amount" style color is red within 60s"#,
        &mut driver,
        "flowproof-recorder-style-not-a-color",
    ));
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!(expected, "style color is 'red'");
    assert!(
        actual.contains("'banana'") && actual.contains("not a color"),
        "names the value that could not be read as a color, got: {actual}"
    );
}

#[test]
fn a_remembered_value_check_records_when_the_text_matches() {
    let mut driver = MockAppDriver::new(&["total", "receipt"])
        .with_text("total", "42")
        .with_text("receipt", "42");
    let summary = record_web_steps(
        &[
            r#"Remember the "id:total" as total"#,
            r#"assert: the "id:receipt" shows ${captured.total}"#,
        ],
        &mut driver,
        "flowproof-recorder-captured-pass",
    )
    .expect("the receipt shows the remembered total");
    assert_eq!(summary.steps, 2);
}

#[test]
fn a_remembered_value_check_fails_with_what_the_element_shows() {
    let mut driver = MockAppDriver::new(&["total", "receipt"])
        .with_text("total", "42")
        .with_text("receipt", "17");
    let (expected, actual) = mismatch(record_web_steps(
        &[
            r#"Remember the "id:total" as total"#,
            r#"assert: the "id:receipt" shows ${captured.total} within 1s"#,
        ],
        &mut driver,
        "flowproof-recorder-captured-fail",
    ));
    assert_eq!(expected, "text matching capture 'total' ('42')");
    assert_eq!(actual, "element shows '17'");
}

#[test]
fn a_remembered_value_check_says_when_the_element_never_appears() {
    let mut driver = MockAppDriver::new(&["total"]).with_text("total", "42");
    let (expected, actual) = mismatch(record_web_steps(
        &[
            r#"Remember the "id:total" as total"#,
            r#"assert: the "id:receipt" shows ${captured.total} within 1s"#,
        ],
        &mut driver,
        "flowproof-recorder-captured-no-element",
    ));
    assert_eq!(expected, "text matching capture 'total' ('42')");
    assert!(
        actual.starts_with("no element matched [") && actual.contains("receipt"),
        "names the selector that matched nothing, got: {actual}"
    );
}

#[test]
fn a_remembered_number_check_does_not_wait_on_text_that_is_not_a_number() {
    // An offset needs a number on both sides. Text that is not one will
    // not become one, so this fails at once and says which side it was.
    let mut driver = MockAppDriver::new(&["balance", "after"])
        .with_text("balance", "100")
        .with_text("after", "pending");
    let started = std::time::Instant::now();
    let (expected, actual) = mismatch(record_web_steps(
        &[
            r#"Remember the "id:balance" as balance"#,
            r#"assert: the "id:after" shows ${captured.balance} - 10 within 60s"#,
        ],
        &mut driver,
        "flowproof-recorder-captured-not-numeric",
    ));
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!(expected, "capture 'balance' ('100') - 10");
    assert_eq!(actual, "the live text 'pending' is not numeric");
}

#[test]
fn a_text_check_says_when_its_element_never_appears() {
    let mut driver = MockAppDriver::new(&[]);
    let (expected, actual) = mismatch(record_one_check(
        r#"the "id:toast" shows Saved within 1s"#,
        &mut driver,
        "flowproof-recorder-text-no-element",
    ));
    assert_eq!(expected, "'Saved'");
    assert_eq!(actual, "element not found");
}

#[test]
fn a_page_title_check_records_when_the_title_matches() {
    let mut driver = MockAppDriver::new(&[]).with_title("Orders");
    let summary = record_one_check(
        "page title is Orders",
        &mut driver,
        "flowproof-recorder-title-pass",
    )
    .expect("the title matches");
    assert_eq!(summary.steps, 1);
}

#[test]
fn a_page_title_check_fails_with_the_title_it_read() {
    let mut driver = MockAppDriver::new(&[]).with_title("Home");
    let (expected, actual) = mismatch(record_one_check(
        "page title is Orders within 1s",
        &mut driver,
        "flowproof-recorder-title-fail",
    ));
    assert_eq!(expected, "'Orders'");
    assert_eq!(actual, "page shows 'Home'");
}

/// A session cookie as a server that cares would set it.
fn session_cookie() -> flowproof_driver::CookieFacts {
    flowproof_driver::CookieFacts {
        http_only: true,
        secure: true,
        persistent: false,
    }
}

#[test]
fn a_cookie_check_records_each_fact_the_cookie_has() {
    for fact in ["exists", "is httpOnly", "is secure"] {
        let mut driver = MockAppDriver::new(&[]).with_cookie("session", session_cookie());
        let summary = record_one_check(
            &format!(r#"cookie "session" {fact}"#),
            &mut driver,
            "flowproof-recorder-cookie-pass",
        )
        .unwrap_or_else(|e| panic!("`{fact}` holds for this cookie: {e:?}"));
        assert_eq!(summary.steps, 1);
    }
}

#[test]
fn a_cookie_check_fails_naming_the_fact_the_cookie_lacks() {
    let mut driver = MockAppDriver::new(&[]).with_cookie("session", session_cookie());
    let (expected, actual) = mismatch(record_one_check(
        r#"cookie "session" is persistent within 1s"#,
        &mut driver,
        "flowproof-recorder-cookie-fact-fail",
    ));
    assert_eq!(expected, "cookie 'session'");
    assert_eq!(actual, "cookie 'session' is set, but not persistent");
}

#[test]
fn a_cookie_check_lists_the_cookies_that_are_set_when_its_own_is_not() {
    // Names only: enough to spot a misspelt cookie, and no value to leak.
    let mut driver = MockAppDriver::new(&[]).with_cookie("sid", session_cookie());
    let (expected, actual) = mismatch(record_one_check(
        r#"cookie "session" exists within 1s"#,
        &mut driver,
        "flowproof-recorder-cookie-absent",
    ));
    assert_eq!(expected, "cookie 'session'");
    assert_eq!(
        actual,
        "cookie 'session' was never set (cookies present: sid)"
    );
}

#[test]
fn a_spreadsheet_check_fails_on_a_path_that_names_no_remembered_value() {
    let mut driver = MockAppDriver::new(&[]);
    let (expected, _actual) = mismatch(record_web_steps(
        &[r#"assert_spreadsheet: {path: "${captured.export}", at: A1, equals: "1"}"#],
        &mut driver,
        "flowproof-recorder-sheet-no-capture",
    ));
    assert_eq!(expected, "a remembered capture in the spreadsheet path");
}

#[test]
fn a_spreadsheet_check_fails_when_the_file_never_arrives() {
    // A missing file is waited for, like a download still landing, and
    // is a failed check once the step's time is up: not a driver error.
    let missing = std::env::temp_dir().join("flowproof-recorder-no-such-export.xlsx");
    // Single quotes: YAML reads a backslash in double quotes as an escape,
    // and a Windows path is full of them.
    let step = format!(
        r#"assert_spreadsheet: {{path: '{}', at: A1, equals: "1", timeout_seconds: 1}}"#,
        missing.display()
    );
    let mut driver = MockAppDriver::new(&[]);
    let started = std::time::Instant::now();
    let (_expected, actual) = mismatch(record_web_steps(
        &[&step],
        &mut driver,
        "flowproof-recorder-sheet-missing",
    ));
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "waited the step's second for the file"
    );
    assert!(!actual.is_empty(), "says why the cell could not be read");
}

/// What a recording that must be refused as a secret-leak failure says.
fn secret_leak_refusal(result: Result<RecordSummary, RecordError>) -> String {
    match result.expect_err("the recording must be refused") {
        RecordError::SecretLeak(reason) => reason,
        other => panic!("expected SecretLeak, got {other:?}"),
    }
}

/// A desktop app has no output the scan can read. A flow that asks for the
/// scan there is refused before the app is launched and before any trace
/// is written: a control that cannot be checked must not pass.
#[test]
fn a_secret_leak_check_is_refused_on_an_app_with_no_readable_output() {
    let spec = FlowSpec::parse(
        "name: Leak\napp: calc\nsteps:\n  - assert_no_secret_leak: ${FP_TEST_NO_SUCH_SECRET}\n",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&[]);
    let dir = std::env::temp_dir().join("fp-leak-no-corpus");
    let out = dir.join("t.trace.jsonl");
    let result = record(&spec, &mut driver, &out);
    let written = out.exists();
    std::fs::remove_dir_all(&dir).ok();

    let reason = secret_leak_refusal(result);
    assert!(
        reason.contains("`app: calc`"),
        "names the app kind: {reason}"
    );
    assert!(
        driver.launched.is_none(),
        "refused before the app is launched"
    );
    assert!(!written, "no trace is written");
}

/// The same refusal for a flow that drives several apps, where which
/// app's output the scan would read is not defined. The parser keeps such
/// a step out of a multi-surface flow's top level, so this builds the flow
/// by hand: the recorder must refuse on its own account too.
#[test]
fn a_secret_leak_check_is_refused_on_a_multi_surface_flow() {
    let mut spec = FlowSpec::parse(
        "name: Two surfaces\napps:\n  gui: {app: sap, connection: TS3}\n  \
             portal: {app: web, url: 'http://x'}\nsteps:\n  - in: gui\n    \
             steps: [Go to /nVA01]\n  - in: portal\n    steps: [Click \"Search\"]\n",
    )
    .expect("spec parses");
    spec.steps.push(crate::spec::SpecStep::AssertNoSecretLeak {
        assert_no_secret_leak: vec!["${FP_TEST_NO_SUCH_SECRET}".to_string()],
    });
    let mut driver = MockAppDriver::new(&[]);
    let dir = std::env::temp_dir().join("fp-leak-multi");
    let out = dir.join("t.trace.jsonl");
    let result = record(&spec, &mut driver, &out);
    let written = out.exists();
    std::fs::remove_dir_all(&dir).ok();

    let reason = secret_leak_refusal(result);
    assert!(reason.contains("multi-surface"), "says why: {reason}");
    assert!(
        driver.launched.is_none(),
        "refused before anything is launched"
    );
    assert!(!written, "no trace is written");
}

#[test]
fn failing_assert_aborts_recording() {
    let spec = FlowSpec::parse(CALC_SPEC).expect("spec parses");
    let mut driver =
        MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 9");
    let out = std::env::temp_dir().join("flowproof-recorder-mismatch.trace.jsonl");
    let err = record(&spec, &mut driver, &out).expect_err("must fail");
    assert!(matches!(err, RecordError::AssertMismatch { .. }));
}

const NOTEPAD_SPEC: &str = "\
name: Write a note
app: notepad
steps:
  - Type hello from flowproof
  - assert: document contains hello
";

#[test]
fn records_the_notepad_flow_against_a_mock() {
    let spec = FlowSpec::parse(NOTEPAD_SPEC).expect("spec parses");
    let mut driver = MockAppDriver::new(&["15"]);
    let dir = std::env::temp_dir().join("flowproof-recorder-notepad");
    let out = dir.join("notepad.trace.jsonl");
    let summary = record(&spec, &mut driver, &out).expect("recording succeeds");

    assert_eq!(summary.steps, 2); // one type + one assert
    assert_eq!(
        driver.typed,
        vec![("15".to_string(), "hello from flowproof".to_string())]
    );

    // The editor step carries the two-rung selector ladder.
    let contents = std::fs::read_to_string(&out).expect("trace written");
    let step_line = contents.lines().nth(1).expect("first step");
    let step: serde_json::Value = serde_json::from_str(step_line).expect("step is JSON");
    let selectors = step["selectors"].as_array().expect("selectors array");
    assert_eq!(selectors.len(), 2);
    assert_eq!(selectors[0]["payload"]["automation_id"], "15");
    assert_eq!(selectors[1]["payload"]["control_type"], "Edit");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn records_keyboard_clear_and_focused_typing() {
    let spec = FlowSpec::parse(
        "name: Keyboard flow
app: web
url: https://e.test/x
steps:
  - Type old into the \"Template name\" field
  - Clear the \"Template name\" field
  - Type new
  - Press Enter
  - Press Control+V
",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["Template name"]);
    let dir = std::env::temp_dir().join("flowproof-recorder-keyboard");
    let out = dir.join("keyboard.trace.jsonl");
    let summary = record(&spec, &mut driver, &out).expect("recording succeeds");
    assert_eq!(summary.steps, 5);
    assert_eq!(driver.cleared, vec!["Template name"]);
    assert_eq!(driver.typed_focused, vec!["new"]);
    assert_eq!(driver.keys_pressed, vec!["Enter", "Ctrl+v"]);

    let contents = std::fs::read_to_string(&out).expect("trace written");
    // Clear is a replace-with-nothing TypeText.
    assert!(contents.contains("\"replace\":true"), "clear encoded");
    // The key press travels as a first-class press_key action.
    assert!(contents.contains("\"press_key\""), "press_key encoded");
    assert!(
        contents.contains("\"modifiers\":[\"ctrl\"]"),
        "modifiers encoded"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn upload_right_click_and_portable_modifier_record_and_encode() {
    let spec = FlowSpec::parse(
        "name: Import
app: web
url: https://e.test/x
steps:
  - Upload fixtures/data.qif into the \"Import file\" field
  - Right-click \"Accounts\"
  - Double-click \"Accounts\"
  - Hover over \"Accounts\"
  - Press Mod+K
",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["Import file", "Accounts"]);
    let dir = std::env::temp_dir().join("flowproof-recorder-upload");
    let out = dir.join("upload.trace.jsonl");
    let summary = record(&spec, &mut driver, &out).expect("recording succeeds");
    assert_eq!(summary.steps, 5);
    assert_eq!(
        driver.uploads,
        vec![("Import file".to_string(), "fixtures/data.qif".to_string())]
    );
    assert_eq!(driver.context_clicked, vec!["Accounts"]);
    assert_eq!(driver.double_clicked, vec!["Accounts"]);
    assert_eq!(driver.hovered, vec!["Accounts"]);
    // Mod resolves per-OS at execution (Ctrl here on CI), but the
    // TRACE stays neutral: the same file replays on any OS.
    let expected_chord = if cfg!(target_os = "macos") {
        "Meta+k"
    } else {
        "Ctrl+k"
    };
    assert_eq!(driver.keys_pressed, vec![expected_chord]);

    let contents = std::fs::read_to_string(&out).expect("trace written");
    assert!(contents.contains("\"upload\""), "upload action encoded");
    assert!(
        contents.contains("\"path\":\"fixtures/data.qif\""),
        "upload path encoded"
    );
    assert!(
        contents.contains("\"right_click\""),
        "right_click action encoded"
    );
    assert!(
        contents.contains("\"double_click\""),
        "double_click action encoded"
    );
    assert!(contents.contains("\"hover\""), "hover action encoded");
    assert!(
        contents.contains("\"modifiers\":[\"mod\"]"),
        "portable modifier stored neutrally, not resolved into the trace"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// #907: a target the rules resolved by its label also records the
/// element's own id, LAST, so the trace exports to tools that address
/// controls technically while replay and reuse decide as before. A
/// target that already names its CSS gets no second native rung.
#[test]
fn a_rules_resolved_web_target_records_its_native_id_last() {
    let spec = FlowSpec::parse(
        "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - Click \"Log On\"\n  \
             - Click \"css:#help\"\n",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["Log On", "#help"]);
    driver.a11y.insert(
        "Log On".into(),
        flowproof_driver::A11yHints {
            role: "button".into(),
            name: "Log On".into(),
            ancestor_role: None,
            ancestor_name: None,
        },
    );
    driver.native.insert("Log On".into(), "#LOGIN_LINK".into());
    driver.native.insert("#help".into(), "#help-link".into());
    let out = std::env::temp_dir().join("flowproof-native-hint.trace.jsonl");
    record_with_client(
        &spec,
        &mut driver,
        &out,
        Author::Rules,
        None::<&mut CountingClient>,
    )
    .expect("records");
    let trace = std::fs::read_to_string(&out).expect("trace written");
    std::fs::remove_file(&out).ok();
    let steps: Vec<Step> = trace
        .lines()
        .filter(|l| l.contains("\"action\""))
        .map(|l| serde_json::from_str(l).expect("a step"))
        .collect();
    assert_eq!(steps.len(), 2, "{trace}");

    let tiers: Vec<SelectorTier> = steps[0].selectors.iter().map(|s| s.tier).collect();
    assert_eq!(
        tiers,
        vec![
            SelectorTier::A11y,
            SelectorTier::TextAnchor,
            SelectorTier::NativeId
        ]
    );
    let native = steps[0].selectors.last().expect("a rung");
    assert_eq!(native.payload["css"], "#LOGIN_LINK");
    assert_eq!(native.provenance, flowproof_trace::format::Adapter::Web);
    assert!(
        matches!(
            target_from_selector(&steps[0].selectors),
            Some(Target::Text(t)) if t == "Log On"
        ),
        "reuse still reads the label"
    );

    let css: Vec<&str> = steps[1]
        .selectors
        .iter()
        .filter(|s| s.tier == SelectorTier::NativeId)
        .filter_map(|s| s.payload["css"].as_str())
        .collect();
    assert_eq!(
        css,
        vec!["#help"],
        "one native rung, the one the step named"
    );
}

/// An id that carries a value the flow resolved from `${VAR}` stays out
/// of the trace, like any other record-time evidence.
#[test]
fn a_native_hint_carrying_a_secret_is_not_recorded() {
    let click = ResolvedAction::Press {
        target: Target::text("Account"),
        label: "Click Account".into(),
        dialog: None,
    };
    let mut step = step_for(1, "Click Account", "web", &click);
    let before = step.selectors.len();
    enrich_native_hint(
        &mut step,
        "#row-alice@example.test",
        &["alice@example.test".into()],
    );
    assert_eq!(step.selectors.len(), before);
    enrich_native_hint(&mut step, "#account", &["alice@example.test".into()]);
    assert_eq!(step.selectors.len(), before + 1);
}

/// On SAP GUI the native hint is the control's scripting id, recorded
/// as the `sap-com` rung a step given by id has (desktop#579).
#[test]
fn an_sap_native_hint_is_recorded_as_the_scripting_id() {
    let click = ResolvedAction::Press {
        target: Target::text("Sales"),
        label: "Click the Sales tab".into(),
        dialog: None,
    };
    let mut step = step_for(1, "Click the \"Sales\" tab", "sap", &click);
    assert!(step
        .selectors
        .iter()
        .all(|s| s.provenance == flowproof_trace::format::Adapter::SapCom));
    let tab = "wnd[0]/usr/tabsTAXI_TABSTRIP_OVERVIEW/tabpT\\01";
    enrich_native_hint(&mut step, tab, &[]);
    let native = step
        .selectors
        .iter()
        .find(|s| s.tier == SelectorTier::NativeId)
        .expect("a native rung");
    assert_eq!(native.provenance, flowproof_trace::format::Adapter::SapCom);
    assert_eq!(native.payload.get("id").and_then(|v| v.as_str()), Some(tab));
    assert!(!native.payload.contains_key("css"));
    // The text the step named stays its first rung.
    assert_eq!(step.selectors[0].tier, SelectorTier::TextAnchor);
}

#[test]
fn a_step_with_an_a11y_hint_still_decodes_for_reuse() {
    let click = ResolvedAction::Press {
        target: Target::css("#greet"),
        label: "Press the greet button".into(),
        dialog: None,
    };
    let mut step = step_for(1, "Press the greet button", "web", &click);
    enrich_a11y_hint(
        &mut step,
        &flowproof_driver::A11yHints {
            role: "button".into(),
            name: "Greet".into(),
            ancestor_role: Some("RootWebArea".into()),
            ancestor_name: Some("Greeter".into()),
        },
    );
    assert_eq!(step.selectors[0].tier, SelectorTier::A11y, "the hint leads");
    assert_eq!(decode_step(&step), Some(click));

    let only_a_hint = Step {
        selectors: step.selectors[..1].to_vec(),
        ..step
    };
    assert_eq!(
        decode_step(&only_a_hint),
        None,
        "a role and name alone are not a target to reuse"
    );
}

#[test]
fn upload_and_right_click_decode_back_for_reuse() {
    // decode_step must be a strict inverse of step_for so `record
    // --reuse` re-executes these without rules or model involvement.
    let upload = ResolvedAction::Upload {
        target: Target::text("Import file"),
        path: "fixtures/data.qif".into(),
    };
    let step = step_for(1, "Upload data", "web", &upload);
    assert_eq!(decode_step(&step), Some(upload));

    let context_click = ResolvedAction::ContextClick {
        target: Target::text("Accounts"),
        label: "Right-click Accounts".into(),
        dialog: None,
    };
    let step = step_for(2, "Right-click Accounts", "web", &context_click);
    match decode_step(&step) {
        Some(ResolvedAction::ContextClick { target, .. }) => {
            assert_eq!(target, Target::text("Accounts"));
        }
        other => panic!("right_click must decode to ContextClick, got {other:?}"),
    }

    let double_click = ResolvedAction::DoubleClick {
        target: Target::text("Accounts"),
        label: "Double-click Accounts".into(),
        dialog: None,
    };
    let step = step_for(3, "Double-click Accounts", "web", &double_click);
    match decode_step(&step) {
        Some(ResolvedAction::DoubleClick { target, .. }) => {
            assert_eq!(target, Target::text("Accounts"));
        }
        other => panic!("double_click must decode to DoubleClick, got {other:?}"),
    }

    let hover = ResolvedAction::Hover {
        target: Target::text("Accounts"),
        label: "Hover over Accounts".into(),
        dialog: None,
    };
    let step = step_for(4, "Hover over Accounts", "web", &hover);
    match decode_step(&step) {
        Some(ResolvedAction::Hover { target, .. }) => {
            assert_eq!(target, Target::text("Accounts"));
        }
        other => panic!("hover must decode to Hover, got {other:?}"),
    }
}

/// A folded-in dialog round-trips through the trace `params` bag as a
/// `dialog` object and decodes back byte-for-byte, so `record --reuse`
/// re-arms it. The reply travels as the raw `${VAR}` reference.
#[test]
fn dialog_round_trips_through_the_trace() {
    use flowproof_trace::format::{Dialog, DialogDisposition};
    let dialog = Dialog {
        disposition: DialogDisposition::Accept,
        message: Some("Are you sure?".into()),
        match_mode: "contains".into(),
        reply: Some("${NEW_NAME}".into()),
    };
    let press = ResolvedAction::Press {
        target: Target::text("Delete"),
        label: "Delete".into(),
        dialog: Some(dialog.clone()),
    };
    let step = step_for(1, "Delete", "web", &press);
    // The dialog is serialized under params.dialog with match=contains.
    let Action::Click(params) = &step.action else {
        panic!("expected click");
    };
    let encoded = params.get("dialog").expect("dialog param present");
    assert_eq!(encoded["disposition"], "accept");
    assert_eq!(encoded["match"], "contains");
    assert_eq!(encoded["message"], "Are you sure?");
    // Value-free: only the reference travels, never a resolved value.
    assert_eq!(encoded["reply"], "${NEW_NAME}");
    // And it decodes back identically.
    assert_eq!(decode_step(&step), Some(press));
}

/// STRICTLY ADDITIVE: a trigger with no dialog serializes with an EMPTY
/// params bag, byte-identical to before the field existed (no `dialog`
/// key ever appears).
#[test]
fn no_dialog_is_byte_identical() {
    let press = ResolvedAction::Press {
        target: Target::text("Save"),
        label: "Save".into(),
        dialog: None,
    };
    let step = step_for(1, "Save", "web", &press);
    let Action::Click(params) = &step.action else {
        panic!("expected click");
    };
    assert!(
        params.is_empty(),
        "no-dialog params must be empty: {params:?}"
    );
    let line = serde_json::to_string(&step.action).expect("serializes");
    assert_eq!(line, r#"{"type":"click","params":{}}"#);
}

/// SCOPE: a native (UIA) driver rejects arming a dialog with the
/// web-only message - a desktop message box is a real window, driven by
/// ordinary steps.
#[test]
fn non_web_driver_rejects_dialog() {
    use flowproof_driver::{AppDriver, DialogArm, DialogDisposition};
    let mut driver = flowproof_driver::mock::MockAppDriver::default();
    let err = driver
        .arm_dialog(DialogArm {
            disposition: DialogDisposition::Accept,
            message: None,
            reply: None,
        })
        .expect_err("native driver has no dialogs");
    assert!(err.to_string().contains("web-only"), "{err}");
}

#[test]
fn records_attribute_style_and_scroll_against_the_mock() {
    // The full record pass verifies each new form against the live
    // (mock) app: a present-empty attribute, a canonical color, and a
    // page scroll that the driver records.
    let spec = FlowSpec::parse(
        "\
name: web checks
app: web
url: https://example.test
steps:
  - Scroll to the bottom
  - assert: the \"css:#export\" has attribute download
  - assert: the \"css:#amount\" style color is rgb(255, 0, 0)
  - assert: the \"css:#amount\" style color is not green
",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["#export", "#amount"])
        .with_attribute("#export", "download", "")
        .with_style("#amount", "color", "rgb(255, 0, 0)");
    let out = std::env::temp_dir().join("flowproof-web-checks.trace.jsonl");
    let summary = record_with_client(
        &spec,
        &mut driver,
        &out,
        Author::Rules,
        None::<&mut CountingClient>,
    )
    .expect("records the flow");
    assert_eq!(summary.steps, 4);
    // The page scroll reached the driver with no target.
    assert_eq!(driver.scrolls, vec![(None, "bottom".to_string())]);
    std::fs::remove_file(&out).ok();
}

#[test]
fn attribute_style_and_scroll_round_trip_for_reuse() {
    // Every new action must decode back identically, or `record --reuse`
    // would re-author a step it could have reused verbatim.
    let cases = vec![
        ResolvedAction::AssertAttribute {
            target: Target::text("Link"),
            name: "href".into(),
            check: AttrCheck::Value {
                value: "/new".into(),
                negate: false,
            },
            timeout_ms: 10_000,
        },
        ResolvedAction::AssertAttribute {
            target: Target::text("Docs"),
            name: "target".into(),
            check: AttrCheck::Value {
                value: "_self".into(),
                negate: true,
            },
            timeout_ms: 10_000,
        },
        ResolvedAction::AssertAttribute {
            target: Target::text("Export"),
            name: "download".into(),
            check: AttrCheck::Present(true),
            timeout_ms: 10_000,
        },
        ResolvedAction::AssertStyle {
            target: Target::css(".amount"),
            prop: "color".into(),
            value: "rgb(255, 0, 0)".into(),
            negate: false,
            timeout_ms: 10_000,
        },
        ResolvedAction::AssertStyle {
            target: Target::text("Amount"),
            prop: "color".into(),
            value: "green".into(),
            negate: true,
            timeout_ms: 10_000,
        },
        ResolvedAction::Scroll {
            target: Some(Target::text("Transactions")),
            to: ScrollTo::Bottom,
        },
        ResolvedAction::Scroll {
            target: Some(Target::text("Grace Hopper")),
            to: ScrollTo::IntoView,
        },
        ResolvedAction::Scroll {
            target: None,
            to: ScrollTo::Top,
        },
    ];
    for action in cases {
        let step = step_for(1, "step", "web", &action);
        assert_eq!(
            decode_step(&step),
            Some(action.clone()),
            "must round-trip: {action:?}"
        );
    }
}

struct CountingClient {
    reply: String,
    calls: usize,
}

struct RefusingClient {
    calls: usize,
}

impl crate::ModelClient for RefusingClient {
    fn complete(&mut self, _system: &str, _user: &str) -> Result<String, crate::AgentError> {
        self.calls += 1;
        Err(crate::AgentError::ModelRefusedKey {
            provider: "Anthropic".into(),
            status: 401,
            detail: ": invalid x-api-key".into(),
        })
    }

    fn identity(&self) -> (String, String) {
        ("anthropic".into(), "test-model".into())
    }
}

/// An expired key used to surface as an `authoring` failure whose hint
/// asked for the step to be reworded, after repair and a fresh retry had
/// each spent another call on the same refusal. It is a setup failure:
/// one call, nothing done to the app, and a kind that names the key.
#[test]
fn a_refused_key_stops_the_recording_as_a_setup_failure() {
    let spec = FlowSpec::parse(
        "name: Key\napp: web\nurl: https://example.test\nsteps:\n  \
             - Open the link that leads to more information\n",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["#more"]);
    driver.scene = Some(r##"[{"target":"css:#more","tag":"a","text":"More"}]"##.into());
    let mut client = RefusingClient { calls: 0 };
    let out = std::env::temp_dir().join("flowproof-refused-key.trace.jsonl");
    let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect_err("a refused key cannot record");
    assert_eq!(err.kind(), "model_auth");
    assert!(err.is_setup_error(), "repair must not spend a run on it");
    assert_eq!(client.calls, 1, "a refused key is not asked twice");
    assert!(driver.invoked.is_empty());
    std::fs::remove_file(&out).ok();
}

impl crate::ModelClient for CountingClient {
    fn complete(&mut self, _system: &str, _user: &str) -> Result<String, crate::AgentError> {
        self.calls += 1;
        Ok(self.reply.clone())
    }

    fn identity(&self) -> (String, String) {
        ("openai-compatible".into(), "test-model".into())
    }
}

struct PromptClient {
    reply: String,
    prompts: Vec<String>,
}

impl crate::ModelClient for PromptClient {
    fn complete(&mut self, _system: &str, user: &str) -> Result<String, crate::AgentError> {
        self.prompts.push(user.to_string());
        Ok(self.reply.clone())
    }

    fn identity(&self) -> (String, String) {
        ("openai-compatible".into(), "test-model".into())
    }
}

#[test]
fn failing_natural_check_does_not_replan_or_change_the_page() {
    let spec = FlowSpec::parse("name: False check\napp: web\nurl: https://example.test\nsteps:\n  - assert: The customer should see Success within 1s\n").expect("spec parses");
    let mut driver = MockAppDriver::default().with_surface_text("Failure");
    driver.scene = Some("[]".into());
    let mut client = CountingClient {
        reply: r##"{"action":"assert_text","target":"surface","expected":"Success"}"##.into(),
        calls: 0,
    };
    let out = std::env::temp_dir().join("flowproof-false-natural-check.trace.jsonl");
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect_err("false assertion fails");
    assert_eq!(
        client.calls, 1,
        "never ask the model to make a false check pass"
    );
    assert!(driver.invoked.is_empty());
}

#[test]
fn existing_assertions_stay_deterministic_with_a_model() {
    for author in [Author::Auto, Author::Llm, Author::Rules] {
        let spec = FlowSpec::parse("name: Explicit check\napp: web\nurl: https://example.test\nsteps:\n  - assert: page shows Expected\n").expect("spec parses");
        let mut driver = MockAppDriver::default().with_surface_text("Expected");
        let mut client = CountingClient {
            reply: "invalid model output".into(),
            calls: 0,
        };
        let out = std::env::temp_dir().join("flowproof-existing-assertion.trace.jsonl");
        let summary = record_with_client(&spec, &mut driver, &out, author, Some(&mut client))
            .expect("existing check records");
        assert_eq!(client.calls, 0);
        assert_eq!(summary.routing[0].route, StepAuthoringRoute::Rules);
        std::fs::remove_file(out).ok();
    }
}

#[test]
fn natural_language_check_records_a_deterministic_assertion() {
    let spec = FlowSpec::parse("name: Human check\napp: web\nurl: https://example.test\nsteps:\n  - assert: The task Prepare customer demo is visible.\n").expect("spec parses");
    let mut driver = MockAppDriver::new(&["#task"]).with_surface_text("Prepare customer demo");
    driver.scene = Some(r##"[{"target":"css:#task","tag":"label","text":"Prepare customer demo","actionable":false}]"##.into());
    let mut client = CountingClient {
        reply:
            r##"{"action":"assert_text","target":"surface","expected":"Prepare customer demo"}"##
                .into(),
        calls: 0,
    };
    let out = std::env::temp_dir().join("flowproof-natural-check.trace.jsonl");
    let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("natural check records");
    assert_eq!(client.calls, 1);
    assert_eq!(summary.steps, 1);
    assert_eq!(summary.routing[0].route, StepAuthoringRoute::Llm);
    assert!(driver.invoked.is_empty(), "a check must not click");
    std::fs::remove_file(out).ok();
}

#[test]
fn auto_plain_steps_prefer_the_model_even_when_rules_can_resolve_them() {
    let spec = FlowSpec::parse(
        "name: Model first\napp: web\nurl: https://example.test\nsteps:\n  \
             - Press the greet button\n",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["greet", "#shiny"]);
    driver.scene = Some(r##"[{"target":"css:#shiny","tag":"button","text":"Shiny"}]"##.into());
    let mut client = CountingClient {
        reply: r##"{"action":"click","target":"css:#shiny"}"##.into(),
        calls: 0,
    };
    let out = std::env::temp_dir().join("flowproof-model-first.trace.jsonl");
    let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("model authors the plain step");
    assert_eq!(client.calls, 1);
    assert_eq!(driver.invoked, vec!["#shiny"]);
    assert_eq!(summary.routing.len(), 1);
    assert_eq!(summary.routing[0].route, StepAuthoringRoute::Llm);
    assert_eq!(summary.routing[0].step, 1);
    assert!(summary.routing[0].warning.is_none());
    std::fs::remove_file(&out).ok();
}

#[test]
fn plain_step_uses_the_model_and_stamps_agent() {
    let spec = FlowSpec::parse(
        "name: Freeform
app: web
url: https://example.test/x
steps:
  - Smash that shiny button
",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["#shiny", "body"]);
    driver.scene = Some(r##"[{"target":"css:#shiny","tag":"button","text":"Shiny"}]"##.into());
    let mut client = CountingClient {
        reply: r##"{"action":"click","target":"css:#shiny"}"##.into(),
        calls: 0,
    };
    let dir = std::env::temp_dir().join("flowproof-llm-fallback");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let out = dir.join("freeform.trace.jsonl");
    let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("model authors the step");
    assert_eq!(client.calls, 1);
    assert_eq!(summary.routing[0].route, StepAuthoringRoute::Llm);
    assert_eq!(driver.invoked, vec!["#shiny"]);
    let header = std::fs::read_to_string(&out)
        .expect("trace written")
        .lines()
        .next()
        .map(str::to_string)
        .expect("header line");
    assert!(header.contains("\"agent\""), "agent stamped: {header}");
    assert!(header.contains("openai-compatible"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn model_authored_uia_click_records_the_scene_name_not_the_full_intent() {
    let spec =
        FlowSpec::parse("name: Save\napp: notepad\nsteps:\n  - Please save the document now\n")
            .expect("parses");
    let mut driver = MockAppDriver::new(&["save"]);
    driver.scene = Some(r##"[{"target":"id:save","control_type":"Button","text":"Save"}]"##.into());
    let mut client = CountingClient {
        reply: r##"{"action":"click","target":"id:save"}"##.into(),
        calls: 0,
    };
    let out = std::env::temp_dir().join("flowproof-model-uia-label.trace.jsonl");
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client)).expect("records");
    let (_, steps) = load_steps(&out);
    assert_eq!(steps[0].selectors[0].payload["automation_id"], "save");
    assert_eq!(steps[0].selectors[0].payload["name"], "Save");
    assert_ne!(
        steps[0].selectors[0].payload["name"],
        "Please save the document now"
    );
    std::fs::remove_file(&out).ok();
}

/// plans/014: the target's fingerprint lands in `observed`, a field
/// holding a resolved `${VAR}` value is refused rather than stored, and
/// a target the driver describes nothing of adds no `observed` at all.
#[test]
fn fingerprints_are_recorded_without_resolved_values() {
    std::env::set_var("FP_RECORDER_USER", "jdoe-fingerprint");
    let spec = FlowSpec::parse(
        "name: Fingerprint\napp: web\nurl: https://example.test\nsteps:\n  \
             - rules: Type ${FP_RECORDER_USER} into the \"css:#user\" field\n  \
             - rules: Press the \"css:#go\" button\n  \
             - rules: Press the \"css:#plain\" button\n",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["#user", "#go", "#plain"]);
    let fingerprint = |kind: &str, label: &str, title: &str| flowproof_trace::format::Fingerprint {
        kind: Some(kind.into()),
        label: Some(label.into()),
        title: Some(title.into()),
        ..Default::default()
    };
    let long_label = "Go ".repeat(40);
    driver.fingerprints.insert(
        "#user".into(),
        fingerprint("input[text]", "User", "Hello jdoe-fingerprint"),
    );
    driver
        .fingerprints
        .insert("#go".into(), fingerprint("button", &long_label, "Sign in"));
    let out = std::env::temp_dir().join("flowproof-fingerprint.trace.jsonl");
    record(&spec, &mut driver, &out).expect("records");
    let trace = std::fs::read_to_string(&out).expect("trace written");
    assert!(
        !trace.contains("jdoe-fingerprint"),
        "a resolved value never reaches the trace"
    );

    let steps: Vec<Step> = trace
        .lines()
        .skip(1)
        .map(|l| match TraceLine::parse(l).expect("line parses") {
            TraceLine::Step(step) => step,
            TraceLine::Header(_) => panic!("one header"),
        })
        .collect();
    let seen = |i: usize| steps[i].observed.clone().and_then(|o| o.fingerprint);
    let user = seen(0).expect("typed target observed");
    assert_eq!(user.kind.as_deref(), Some("input[text]"));
    assert_eq!(user.label.as_deref(), Some("User"));
    assert_eq!(
        user.title, None,
        "the title held the resolved value and was refused"
    );
    let go = seen(1).expect("pressed target observed");
    assert_eq!(
        go.label.map(|l| l.chars().count()),
        Some(FINGERPRINT_MAX_CHARS)
    );
    assert_eq!(go.title.as_deref(), Some("Sign in"));
    assert!(
        steps[2].observed.is_none(),
        "nothing observed, nothing stored"
    );
    assert!(!trace
        .lines()
        .nth(3)
        .expect("third step")
        .contains("observed"));
    std::fs::remove_file(&out).ok();
}

/// A dropdown step notes what its chosen option reads as, because the
/// flow may have named it by value ("3000000" for "3.000.000,00") and a
/// tool that matches the shown text needs the latter. A text box, whose
/// fingerprint says it is not a dropdown, is never asked.
#[test]
fn a_dropdown_step_records_what_its_option_reads_as() {
    let spec = FlowSpec::parse(
        "name: Options\napp: web\nurl: https://example.test\nsteps:\n  \
             - rules: Select 3000000 from the \"css:#sum\" field\n  \
             - rules: Select Full from the \"css:#cover\" field\n  \
             - rules: Type Vienna into the \"css:#city\" field\n  \
             - rules: Type Graz into the \"css:#plain\" field\n",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["#sum", "#cover", "#city", "#plain"]);
    let kind = |kind: &str| flowproof_trace::format::Fingerprint {
        kind: Some(kind.into()),
        ..Default::default()
    };
    driver.fingerprints.insert("#sum".into(), kind("select"));
    driver
        .fingerprints
        .insert("#city".into(), kind("input[text]"));
    let selected = |text: &str| vec![text.to_string()];
    driver
        .selected
        .insert("#sum".into(), selected("3.000.000,00"));
    // No fingerprint at all: the read itself decides.
    driver
        .selected
        .insert("#cover".into(), selected("Full Coverage"));
    // A driver that would answer for a text box is not asked.
    driver.selected.insert("#city".into(), selected("Vienna"));
    let out = std::env::temp_dir().join("flowproof-selected-options.trace.jsonl");
    record(&spec, &mut driver, &out).expect("records");
    let trace = std::fs::read_to_string(&out).expect("trace written");
    let steps: Vec<Step> = trace
        .lines()
        .skip(1)
        .map(|line| serde_json::from_str(line).expect("step"))
        .collect();
    let seen = |i: usize| {
        steps[i]
            .observed
            .as_ref()
            .map(|o| o.selected_options.clone())
            .unwrap_or_default()
    };
    assert_eq!(seen(0), ["3.000.000,00"], "named by value");
    assert_eq!(seen(1), ["Full Coverage"], "named by the start of its text");
    assert!(
        seen(2).is_empty(),
        "a text box has no option: {:?}",
        seen(2)
    );
    assert!(seen(3).is_empty(), "nothing read, nothing recorded");
    // What the step wrote is untouched: replay still matches by it.
    assert!(trace.contains(r#""params":{"text":"3000000"}"#), "{trace}");
    assert!(
        !trace.contains(r#""selected_options":[]"#),
        "absent, never empty: {trace}"
    );
}

/// The option's text is the step's value under another name, so it is
/// kept only for a value the flow writes out. A `${VAR}`, a text that
/// holds a resolved value, an option that reads as nothing and one too
/// long to keep whole all record nothing.
#[test]
fn a_dropdown_step_never_records_a_referenced_or_unusable_option() {
    std::env::set_var("FP_RECORDER_PLAN", "platinum-plan-4711");
    let spec = FlowSpec::parse(
        "name: Options\napp: web\nurl: https://example.test\nsteps:\n  \
             - rules: Select ${FP_RECORDER_PLAN} from the \"css:#plan\" field\n  \
             - rules: Select 2 from the \"css:#leak\" field\n  \
             - rules: Select 3 from the \"css:#blank\" field\n  \
             - rules: Select 4 from the \"css:#long\" field\n  \
             - rules: Select 5 from the \"css:#fine\" field\n",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["#plan", "#leak", "#blank", "#long", "#fine"]);
    let selected = |text: &str| vec![text.to_string()];
    driver
        .selected
        .insert("#plan".into(), selected("Platinum plan"));
    driver.selected.insert(
        "#leak".into(),
        selected("Upgrade to platinum-plan-4711 today"),
    );
    driver.selected.insert("#blank".into(), selected(""));
    driver
        .selected
        .insert("#long".into(), selected(&"x".repeat(201)));
    driver.selected.insert("#fine".into(), selected("Five"));
    let out = std::env::temp_dir().join("flowproof-selected-options-refs.trace.jsonl");
    record(&spec, &mut driver, &out).expect("records");
    std::env::remove_var("FP_RECORDER_PLAN");
    let trace = std::fs::read_to_string(&out).expect("trace written");
    assert!(
        !trace.contains("platinum-plan-4711") && !trace.contains("Platinum plan"),
        "neither a resolved value nor its option text reaches the trace: {trace}"
    );
    assert_eq!(
        trace.matches("selected_options").count(),
        1,
        "only the option the flow wrote out is kept: {trace}"
    );
    assert!(trace.contains(r#""selected_options":["Five"]"#), "{trace}");
}

/// #910: a click that submits or navigates takes its own target off the
/// page. The fingerprint, the a11y hint and the native id are all read
/// before the click, so the step still says what was clicked - the
/// herokuapp `<button>Login</button>` was recording no a11y / native
/// rung when they were only read after a navigating click, and the
/// Tosca export the exporter builds from those rungs then had nothing
/// to identify the button with.
#[test]
fn a_click_that_removes_its_target_still_records_what_it_clicked() {
    let spec = FlowSpec::parse(
        "name: Leaves\napp: web\nurl: https://example.test\nsteps:\n  \
             - rules: Press the \"css:#login\" button\n",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["#login"]).hiding("#login", &["#login"]);
    driver.fingerprints.insert(
        "#login".into(),
        flowproof_trace::format::Fingerprint {
            kind: Some("button".into()),
            label: Some("Log On".into()),
            ..Default::default()
        },
    );
    driver.a11y.insert(
        "#login".into(),
        flowproof_driver::A11yHints {
            role: "button".into(),
            name: "Log On".into(),
            ancestor_role: None,
            ancestor_name: None,
        },
    );
    driver.native.insert("#login".into(), "#login".into());
    let out = std::env::temp_dir().join("flowproof-fingerprint-leaves.trace.jsonl");
    record(&spec, &mut driver, &out).expect("records");
    assert_eq!(driver.invoked, ["#login"], "the click ran");
    assert!(
        !driver.elements.contains(&"#login".to_string()),
        "and took its target off the screen"
    );
    let trace = std::fs::read_to_string(&out).expect("trace written");
    let step = match TraceLine::parse(trace.lines().nth(1).expect("one step")).expect("line parses")
    {
        TraceLine::Step(step) => step,
        TraceLine::Header(_) => panic!("a step"),
    };
    let seen = step
        .observed
        .clone()
        .and_then(|o| o.fingerprint)
        .expect("the clicked target is observed");
    assert_eq!(seen.kind.as_deref(), Some("button"));
    assert_eq!(seen.label.as_deref(), Some("Log On"));
    // #910's a11y half: the ladder has an a11y rung for the clicked
    // button even though it's gone post-click. Checked with the
    // `a11y` tier string an exporter actually reads.
    let has_a11y_rung = step.selectors.iter().any(|s| {
        matches!(&s.tier, flowproof_trace::SelectorTier::A11y)
            && s.payload.get("role").and_then(|v| v.as_str()) == Some("button")
            && s.payload.get("name").and_then(|v| v.as_str()) == Some("Log On")
    });
    assert!(
        has_a11y_rung,
        "navigating click must still carry its a11y rung; got {:?}",
        step.selectors,
    );
    // #907's native-id half: the ladder has the clicked element's own
    // id even though it's gone post-click.
    let has_native_rung = step.selectors.iter().any(|s| {
        matches!(&s.tier, flowproof_trace::SelectorTier::NativeId)
            && s.payload.get("css").and_then(|v| v.as_str()) == Some("#login")
    });
    assert!(
        has_native_rung,
        "navigating click must still carry its native_id rung; got {:?}",
        step.selectors,
    );
    std::fs::remove_file(&out).ok();
}

/// #906: a page check records the one control that held its text, so
/// an exporter can verify that control - and nothing when the text is
/// in more than one control, or the driver cannot say.
#[test]
fn a_page_check_records_the_one_control_that_held_its_text() {
    let spec = FlowSpec::parse(
        "name: Found in\napp: web\nurl: https://example.test\nsteps:\n  \
             - assert: page shows has been saved\n  \
             - assert: page shows Standard Order\n  \
             - assert: page shows Overview\n",
    )
    .expect("spec parses");
    let part = |id: &str, kind: &str, text: &str| flowproof_driver::SurfacePart {
        id: id.into(),
        kind: kind.into(),
        text: text.into(),
    };
    let mut driver = MockAppDriver::new(&[]);
    driver.surface_parts = vec![
        part("wnd[0]", "GuiMainWindow", "Create Standard Order: Overview"),
        part(
            "wnd[0]/sbar",
            "GuiStatusbar",
            "Standard Order 4711 has been saved",
        ),
    ];
    driver.texts.insert(
        MockAppDriver::SURFACE.into(),
        "Create Standard Order: Overview\nStandard Order 4711 has been saved".into(),
    );
    let out = std::env::temp_dir().join("flowproof-found-in.trace.jsonl");
    record(&spec, &mut driver, &out).expect("records");
    let trace = std::fs::read_to_string(&out).expect("trace written");
    let steps: Vec<Step> = trace
        .lines()
        .skip(1)
        .map(|l| match TraceLine::parse(l).expect("line parses") {
            TraceLine::Step(step) => step,
            TraceLine::Header(_) => panic!("one header"),
        })
        .collect();
    let found = |i: usize| {
        steps[i]
            .observed
            .clone()
            .and_then(|o| o.found_in)
            .map(|f| (f.id, f.kind))
    };
    assert_eq!(
        found(0),
        Some(("wnd[0]/sbar".to_string(), "GuiStatusbar".to_string())),
        "only the status bar holds it"
    );
    assert_eq!(found(1), None, "the title and the status bar both hold it");
    assert_eq!(
        found(2),
        Some(("wnd[0]".to_string(), "GuiMainWindow".to_string())),
        "the window title"
    );
    assert!(
        steps.iter().all(|s| s
            .observed
            .as_ref()
            .and_then(|o| o.fingerprint.as_ref())
            .is_none()),
        "a page check has no target to fingerprint"
    );
    assert!(!trace.contains("4711"), "a place, never what it showed");
    std::fs::remove_file(&out).ok();
}

/// #578: a page check also records what its control is, as a target's
/// fingerprint would: an exporter types the control from this (Tosca
/// finds an SAP output field that is a hotspot as a Link) and places it
/// on its screen by `title`.
#[test]
fn a_page_check_describes_the_control_that_held_its_text() {
    let spec = FlowSpec::parse(
        "name: Found in\napp: web\nurl: https://example.test\nsteps:\n  \
             - assert: page shows Company Bike World\n",
    )
    .expect("spec parses");
    let id = "wnd[0]/usr/txtKUAGV-TXTPA";
    let mut driver = MockAppDriver::new(&[id]);
    driver.surface_parts = vec![flowproof_driver::SurfacePart {
        id: id.into(),
        kind: "GuiTextField".into(),
        text: "Company Bike World, ATLANTA GA 30303, USA".into(),
    }];
    driver.texts.insert(
        MockAppDriver::SURFACE.into(),
        "Company Bike World, ATLANTA GA 30303, USA".into(),
    );
    driver.fingerprints.insert(
        id.into(),
        flowproof_trace::format::Fingerprint {
            kind: Some("GuiTextField".into()),
            name: Some("KUAGV-TXTPA".into()),
            title: Some("Display Standard Order 314: Overview".into()),
            hotspot: true,
            output_field: true,
            ..Default::default()
        },
    );
    let out = std::env::temp_dir().join("flowproof-found-in-described.trace.jsonl");
    record(&spec, &mut driver, &out).expect("records");
    let trace = std::fs::read_to_string(&out).expect("trace written");
    let step = trace
        .lines()
        .skip(1)
        .find_map(|l| match TraceLine::parse(l).expect("line parses") {
            TraceLine::Step(step) => Some(step),
            TraceLine::Header(_) => None,
        })
        .expect("one step");
    let observed = step.observed.expect("observed");
    assert_eq!(observed.found_in.map(|f| f.id), Some(id.to_string()));
    let fingerprint = observed.fingerprint.expect("the control is described");
    assert_eq!(fingerprint.name.as_deref(), Some("KUAGV-TXTPA"));
    assert_eq!(
        fingerprint.title.as_deref(),
        Some("Display Standard Order 314: Overview")
    );
    assert!(fingerprint.hotspot && fingerprint.output_field);
    assert!(
        trace.contains(r#""hotspot":true,"output_field":true"#),
        "both are written: {trace}"
    );
    assert!(!trace.contains("ATLANTA"), "a place, never what it showed");
    std::fs::remove_file(&out).ok();
}

#[test]
fn explicit_rules_step_stays_deterministic_with_a_model_configured() {
    let spec = FlowSpec::parse(
        "name: Explicit rules\napp: web\nurl: https://example.test\nsteps:\n  \
             - rules: Press the greet button\n",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["greet", "#wrong"]);
    driver.scene = Some(r##"[{"target":"css:#wrong","tag":"button"}]"##.into());
    let mut client = CountingClient {
        reply: r##"{"action":"click","target":"css:#wrong"}"##.into(),
        calls: 0,
    };
    let out = std::env::temp_dir().join("flowproof-explicit-rules.trace.jsonl");
    let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("explicit rules author the step");
    assert_eq!(client.calls, 0);
    assert_eq!(driver.invoked, vec!["greet"]);
    assert_eq!(summary.routing[0].route, StepAuthoringRoute::Rules);
    assert!(summary.routing[0].warning.is_none());
    std::fs::remove_file(&out).ok();
}

#[test]
fn auto_without_a_model_warns_and_falls_back_to_rules() {
    let spec = FlowSpec::parse(
        "name: Visible fallback\napp: web\nurl: https://example.test\nsteps:\n  \
             - Press the greet button\n",
    )
    .expect("spec parses");
    let mut driver = MockAppDriver::new(&["greet"]);
    let out = std::env::temp_dir().join("flowproof-visible-fallback.trace.jsonl");
    let summary = record_with_client(
        &spec,
        &mut driver,
        &out,
        Author::Auto,
        Option::<&mut CountingClient>::None,
    )
    .expect("rules fallback authors the step");
    assert_eq!(driver.invoked, vec!["greet"]);
    assert_eq!(summary.routing[0].route, StepAuthoringRoute::Fallback);
    assert!(summary.routing[0]
        .warning
        .as_deref()
        .is_some_and(|warning| warning.contains("no model backend is configured")));
    std::fs::remove_file(&out).ok();
}

#[test]
fn rules_only_mode_refuses_unresolvable_steps() {
    let spec = FlowSpec::parse(
        "name: x
app: web
url: https://e.test/x
steps:
  - Smash that shiny button
",
    )
    .expect("parses");
    let mut driver = MockAppDriver::new(&["#shiny"]);
    driver.scene = Some(r##"[{"target":"css:#shiny"}]"##.into());
    let mut client = CountingClient {
        reply: r##"{"action":"click","target":"css:#shiny"}"##.into(),
        calls: 0,
    };
    let out = std::env::temp_dir().join("flowproof-rules-only.trace.jsonl");
    let err = record_with_client(&spec, &mut driver, &out, Author::Rules, Some(&mut client))
        .expect_err("rules-only must fail");
    assert!(matches!(err, RecordError::Rules(_)));
    assert_eq!(client.calls, 0);
}

#[test]
fn rules_only_mode_authors_plain_steps_without_calling_a_configured_model() {
    let spec = FlowSpec::parse(
        "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  - Press the greet button\n",
    )
    .expect("parses");
    let mut driver = MockAppDriver::new(&["greet", "#wrong"]);
    let mut client = CountingClient {
        reply: r##"{"action":"click","target":"css:#wrong"}"##.into(),
        calls: 0,
    };
    let out = std::env::temp_dir().join("flowproof-rules-only-success.trace.jsonl");
    let summary = record_with_client(&spec, &mut driver, &out, Author::Rules, Some(&mut client))
        .expect("rules-only authors the plain step");
    assert_eq!(client.calls, 0);
    assert_eq!(driver.invoked, vec!["greet"]);
    assert_eq!(summary.routing[0].route, StepAuthoringRoute::Rules);
    std::fs::remove_file(&out).ok();
}

#[test]
fn live_progress_names_each_step_and_the_one_that_failed() {
    let spec = FlowSpec::parse(
            "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  - Press the greet button\n  - Press the missing button\n",
        )
        .expect("parses");
    let mut driver = MockAppDriver::new(&["greet"]);
    let out = std::env::temp_dir().join("flowproof-live-steps.trace.jsonl");
    let mut live = LiveSteps::default();
    let err = record_steps(
        &spec,
        &mut driver,
        &out,
        Author::Rules,
        None::<&mut CountingClient>,
        None,
        flowproof_driver::RecordingOptions::default(),
        &mut live,
        None,
    )
    .expect_err("the second button is not on the page");
    assert!(matches!(err, RecordError::ElementNotFound { .. }));
    live.finish("FAIL");
    let marks: Vec<&str> = live
        .lines
        .iter()
        .map(|line| line.split(" (").next().expect("a line"))
        .collect();
    assert_eq!(
        marks,
        vec![
            "  [PASS] s0001 Press the greet button",
            "  [FAIL] s0002 Press the missing button",
        ]
    );
    live.finish("FAIL");
    assert_eq!(live.lines.len(), 2, "no step in progress, nothing to close");
}

#[test]
fn llm_only_mode_without_a_model_does_not_fall_back_to_rules() {
    let spec = FlowSpec::parse(
        "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  - Press the greet button\n",
    )
    .expect("parses");
    let mut driver = MockAppDriver::new(&["greet"]);
    let out = std::env::temp_dir().join("flowproof-llm-only-no-model.trace.jsonl");
    let err = record_with_client(
        &spec,
        &mut driver,
        &out,
        Author::Llm,
        Option::<&mut CountingClient>::None,
    )
    .expect_err("forced model authoring must not silently change meaning");
    let RecordError::NeedsClarification(clarification) = err else {
        panic!("expected model configuration clarification, got {err:?}");
    };
    assert_eq!(clarification.stage, crate::ClarifyStage::NoModel);
    assert!(clarification.reason.contains("--author llm was requested"));
    assert!(driver.invoked.is_empty());
    std::fs::remove_file(&out).ok();
}

#[test]
fn explicit_rules_step_stays_deterministic_under_global_llm_mode() {
    let spec = FlowSpec::parse(
        "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  - rules: Press the greet button\n",
    )
    .expect("parses");
    let mut driver = MockAppDriver::new(&["greet", "#wrong"]);
    let mut client = CountingClient {
        reply: r##"{"action":"click","target":"css:#wrong"}"##.into(),
        calls: 0,
    };
    let out = std::env::temp_dir().join("flowproof-explicit-rules-under-llm.trace.jsonl");
    let summary = record_with_client(&spec, &mut driver, &out, Author::Llm, Some(&mut client))
        .expect("per-step rules marker wins");
    assert_eq!(client.calls, 0);
    assert_eq!(driver.invoked, vec!["greet"]);
    assert_eq!(summary.routing[0].route, StepAuthoringRoute::Rules);
    std::fs::remove_file(&out).ok();
}

#[test]
fn model_context_receives_sorted_capture_names_from_prior_steps() {
    let spec = FlowSpec::parse(
        "name: Captures\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - rules: Remember the \"Zulu\" as zulu\n  \
             - rules: Remember the \"Alpha\" as alpha\n  \
             - Type alpha into the \"Destination\" field\n",
    )
    .expect("parses");
    let mut driver = MockAppDriver::new(&["Zulu", "Alpha", "Destination"])
        .with_text("Zulu", "Z")
        .with_text("Alpha", "A");
    driver.scene = Some(r##"[{"target":"text:Destination","tag":"input"}]"##.into());
    let mut client = PromptClient {
        reply: r##"{"action":"type_captured","target":"text:Destination","capture":"alpha"}"##
            .into(),
        prompts: Vec::new(),
    };
    let out = std::env::temp_dir().join("flowproof-model-captures.trace.jsonl");
    let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("model reuses a remembered capture");
    assert_eq!(client.prompts.len(), 1);
    assert!(client.prompts[0].contains(r#"Remembered captures in scope: ["alpha","zulu"]"#));
    assert!(driver.typed.iter().any(|(_, text)| text == "A"));
    assert_eq!(
        summary
            .routing
            .iter()
            .map(|diagnostic| diagnostic.route)
            .collect::<Vec<_>>(),
        vec![
            StepAuthoringRoute::Rules,
            StepAuthoringRoute::Rules,
            StepAuthoringRoute::Llm,
        ]
    );
    std::fs::remove_file(&out).ok();
}

/// The model authoring a later step is told what the earlier ones DID,
/// not only what they said - the actions a computer-use model keeps in
/// its context. A remembered value is named, never shown.
#[test]
fn model_context_tells_what_earlier_steps_did() {
    let spec = FlowSpec::parse(
        "name: History\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - rules: Type 12 into the \"Amount\" field\n  \
             - rules: Remember the \"Total\" as total\n  \
             - Type it into the destination field\n",
    )
    .expect("parses");
    let mut driver =
        MockAppDriver::new(&["Amount", "Total", "Destination"]).with_text("Total", "4711");
    driver.scene = Some(r##"[{"target":"text:Destination","tag":"input"}]"##.into());
    let mut client = PromptClient {
        reply: r##"{"action":"type_captured","target":"text:Destination","capture":"total"}"##
            .into(),
        prompts: Vec::new(),
    };
    let out = std::env::temp_dir().join("flowproof-model-history.trace.jsonl");
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client)).expect("records");
    assert_eq!(client.prompts.len(), 1);
    let prompt = &client.prompts[0];
    assert!(
        prompt.contains("Type 12 into the \"Amount\" field (did: typed \"12\" into"),
        "{prompt}"
    );
    assert!(
        prompt.contains("Remember the \"Total\" as total (did: remembered"),
        "{prompt}"
    );
    assert!(
        !prompt.contains("4711"),
        "a remembered value stays out: {prompt}"
    );
    std::fs::remove_file(&out).ok();
}

#[test]
fn step_history_bounds_a_long_step_and_leaves_a_check_as_worded() {
    let done: Vec<String> = (1..=15).map(|n| format!("clicked {n}")).collect();
    let line = step_history("Fill the form", &done, false);
    assert!(
        line.starts_with("Fill the form (did: clicked 1, clicked 2"),
        "{line}"
    );
    assert!(line.ends_with("clicked 12, and 3 more)"), "{line}");
    assert_eq!(
        step_history("page shows 36", &["performed AssertText".into()], true),
        "page shows 36"
    );
    assert_eq!(step_history("Wait", &[], false), "Wait");
}

#[test]
fn ambiguous_pronoun_surfaces_structured_capture_candidates() {
    let spec = FlowSpec::parse(
        "name: Captures\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - rules: Remember the \"Order\" as order_number\n  \
             - rules: Remember the \"Customer\" as customer_id\n  \
             - Enter it in the destination field\n",
    )
    .expect("parses");
    let mut driver = MockAppDriver::new(&["Order", "Customer", "Destination"])
        .with_text("Order", "O-1")
        .with_text("Customer", "C-1");
    driver.scene = Some(r##"[{"target":"text:Destination","tag":"input"}]"##.into());
    let mut client = PromptClient {
        reply:
            r##"{"action":"type_captured","target":"text:Destination","capture":"order_number"}"##
                .into(),
        prompts: Vec::new(),
    };
    let out = std::env::temp_dir().join("flowproof-ambiguous-capture.trace.jsonl");
    let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect_err("an ambiguous pronoun must stop");
    let RecordError::NeedsClarification(clarification) = err else {
        panic!("expected clarification, got {err:?}");
    };
    assert_eq!(
        clarification.capture_reference.as_deref(),
        Some("Enter it in the destination field")
    );
    assert_eq!(
        clarification.capture_candidates,
        vec!["customer_id", "order_number"]
    );
    assert!(clarification.reason.contains("ambiguous"));
    assert!(!out.exists(), "a failed recording must not mint a trace");
}

/// A count is a READING, like any capture: taken at execution time on
/// record and on every replay, so a page that grew a row does not need
/// the trace rewritten. The number therefore never enters the trace -
/// only the reference does, exactly as a text capture works.
#[test]
fn a_counted_capture_records_the_reference_and_not_the_number() {
    let spec = FlowSpec::parse(
        "name: Rows\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - Remember how many \"css:.row\" appear as rows\n  \
             - Type ${captured.rows} into the \"Count\" field\n",
    )
    .expect("parses");
    let mut driver = MockAppDriver::new(&[".row", "Count"]).with_occurrences(".row", 7);
    let out = std::env::temp_dir().join("flowproof-count-capture.trace.jsonl");
    record(&spec, &mut driver, &out).expect("records");

    // The app was handed the count, not the reference.
    assert!(
        driver.typed.iter().any(|(_, text)| text == "7"),
        "the resolved count must be typed: {:?}",
        driver.typed
    );
    let trace = std::fs::read_to_string(&out).expect("trace readable");
    assert!(trace.contains("\"count\":true"), "the reading is recorded");
    assert!(
        trace.contains("${captured.rows}"),
        "the typed step stores the REFERENCE"
    );
    assert!(
        !trace.contains("\"text\":\"7\""),
        "the number itself must never enter the trace: {trace}"
    );
    std::fs::remove_file(&out).ok();
}

/// The red path, and the reason this capture is not allowed to answer
/// `0`. A selector typo matches nothing and so does an empty table -
/// and `0` is a confident, plausible number to type into an app. The
/// step that MEANS zero is an assertion, and the error says so.
#[test]
fn a_count_of_zero_fails_instead_of_remembering_zero() {
    let spec = FlowSpec::parse(
        "name: Rows\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - Remember how many \"css:.typo\" appear as rows\n",
    )
    .expect("parses");
    // `.typo` is not on the page - the shape of a selector mistake.
    let mut driver = MockAppDriver::new(&[".row"]);
    let out = std::env::temp_dir().join("flowproof-count-zero.trace.jsonl");
    let err =
        record(&spec, &mut driver, &out).expect_err("a count of zero must fail the recording");
    let message = err.to_string();
    assert!(
        message.contains("appears 0 times"),
        "the failure must point at the step that MEANS zero: {message}"
    );
    std::fs::remove_file(&out).ok();
}

#[test]
fn a_declined_shape_never_reaches_the_model_author() {
    for step in [
        r#"Click "Next" until the "Status" shows Done"#,
        r#"If the "Banner" is visible, click "Dismiss""#,
        r#"Remember the "Total" matching /[0-9.]+/ as amount"#,
        r#"Type ${date:tomorrow} into the "Due" field"#,
    ] {
        let spec = FlowSpec::parse(&format!(
            "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  - {step}\n"
        ))
        .expect("parses");
        let mut driver = MockAppDriver::new(&["#shiny"]);
        driver.scene = Some(r##"[{"target":"css:#shiny"}]"##.into());
        let mut client = CountingClient {
            reply: r##"{"action":"click","target":"css:#shiny"}"##.into(),
            calls: 0,
        };
        let out = std::env::temp_dir().join("flowproof-declined.trace.jsonl");
        // A deterministic authoring request must preserve the rules
        // refusal exactly and never reinterpret it through a model.
        let err = record_with_client(&spec, &mut driver, &out, Author::Rules, Some(&mut client))
            .expect_err("a declined shape must fail the recording");
        assert!(
            matches!(
                err,
                RecordError::Rules(crate::rules::RulesError::Refused { .. })
            ),
            "{step}: expected a Refused, got {err:?}"
        );
        assert_eq!(
            client.calls, 0,
            "{step}: the model was asked to author a shape that was deliberately declined"
        );
        assert!(
            !out.exists(),
            "{step}: a declined shape must not mint a trace"
        );
    }
}

#[test]
fn incremental_reuses_stable_steps_with_zero_model_calls() {
    let spec = FlowSpec::parse(
            "name: Mixed\napp: web\nurl: https://e.test/x\nsteps:\n  - rules: Type hello into the \"Name\" field\n  - Smash that shiny button\n",
        )
        .expect("parses");
    let dir = std::env::temp_dir().join("flowproof-incremental-stable");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let out = dir.join("mixed.trace.jsonl");

    // Original recording: the freeform step needs the model.
    let mut driver = MockAppDriver::new(&["Name", "#shiny"]);
    driver.scene = Some(r##"[{"target":"css:#shiny","tag":"button"}]"##.into());
    let mut client = CountingClient {
        reply: r##"{"action":"click","target":"css:#shiny"}"##.into(),
        calls: 0,
    };
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("original records");
    assert_eq!(client.calls, 1);
    let (_, old_steps) = load_steps(&out);
    let old_selectors: Vec<_> = old_steps.iter().map(|s| s.selectors.clone()).collect();

    // Unchanged app: the explicit rules step re-authors deterministically
    // so a newly-added marker can never reuse an old model decision. The
    // natural step reuses and the model is NEVER consulted.
    let mut driver = MockAppDriver::new(&["Name", "#shiny"]);
    driver.scene = Some(r##"[{"target":"css:#shiny","tag":"button"}]"##.into());
    let mut client = CountingClient {
        reply: r##"{"action":"click","target":"css:#WRONG-IF-CALLED"}"##.into(),
        calls: 0,
    };
    let summary = record_with_reuse(
        &spec,
        &mut driver,
        &out,
        Author::Auto,
        Some(&mut client),
        Some(&old_steps),
    )
    .expect("incremental records");
    assert_eq!(client.calls, 0, "stable steps must not consult the model");
    assert_eq!(summary.reused_steps, 1);
    assert_eq!(
        summary
            .routing
            .iter()
            .map(|diagnostic| diagnostic.route)
            .collect::<Vec<_>>(),
        vec![StepAuthoringRoute::Rules, StepAuthoringRoute::Reused]
    );
    let (_, new_steps) = load_steps(&out);
    let new_selectors: Vec<_> = new_steps.iter().map(|s| s.selectors.clone()).collect();
    assert_eq!(new_selectors, old_selectors, "selectors identical");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn incremental_reauthors_only_the_drifted_step() {
    let spec = FlowSpec::parse(
            "name: Mixed\napp: web\nurl: https://e.test/x\nsteps:\n  - rules: Type hello into the \"Name\" field\n  - Smash that shiny button\n",
        )
        .expect("parses");
    let dir = std::env::temp_dir().join("flowproof-incremental-drift");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let out = dir.join("mixed.trace.jsonl");

    let mut driver = MockAppDriver::new(&["Name", "#shiny"]);
    driver.scene = Some(r##"[{"target":"css:#shiny","tag":"button"}]"##.into());
    let mut client = CountingClient {
        reply: r##"{"action":"click","target":"css:#shiny"}"##.into(),
        calls: 0,
    };
    record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect("original records");
    let (_, old_steps) = load_steps(&out);

    // The app drifted: #shiny became #polished. The explicit Type step
    // re-authors through rules; the drifted natural step re-grounds via
    // the model against the new scene.
    let mut driver = MockAppDriver::new(&["Name", "#polished"]);
    driver.scene = Some(r##"[{"target":"css:#polished","tag":"button"}]"##.into());
    let mut client = CountingClient {
        reply: r##"{"action":"click","target":"css:#polished"}"##.into(),
        calls: 0,
    };
    let summary = record_with_reuse(
        &spec,
        &mut driver,
        &out,
        Author::Auto,
        Some(&mut client),
        Some(&old_steps),
    )
    .expect("incremental records");
    assert_eq!(client.calls, 1, "only the drifted step consults the model");
    assert_eq!(summary.reused_steps, 0, "explicit rules do not reuse");
    assert_eq!(
        summary
            .routing
            .iter()
            .map(|diagnostic| diagnostic.route)
            .collect::<Vec<_>>(),
        vec![StepAuthoringRoute::Rules, StepAuthoringRoute::Llm]
    );
    let trace = std::fs::read_to_string(&out).expect("trace readable");
    assert!(trace.contains("#polished"), "drifted step re-grounded");
    assert!(!trace.contains("#shiny"), "stale selector gone");
    std::fs::remove_dir_all(&dir).ok();
}

fn load_steps(path: &Path) -> ((), Vec<Step>) {
    let contents = std::fs::read_to_string(path).expect("trace readable");
    let steps = contents
        .lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Step>(l).expect("step parses"))
        .collect();
    ((), steps)
}

#[test]
fn no_model_backend_yields_clarification_with_scene() {
    let spec = FlowSpec::parse(
        "name: Vague
app: web
url: https://e.test/x
steps:
  - Type acme into the \"Supplier\" field
  - make required field changes
",
    )
    .expect("parses");
    let mut driver = MockAppDriver::new(&["Supplier"]);
    driver.scene = Some(
        r##"[{"target":"css:#price","tag":"input","type":"text","label":"Net Price"}]"##.into(),
    );
    let out = std::env::temp_dir().join("flowproof-clarify-nomodel.trace.jsonl");
    let err = record_with_client(
        &spec,
        &mut driver,
        &out,
        Author::Auto,
        Option::<&mut CountingClient>::None,
    )
    .expect_err("vague step with no model must need clarification");
    let RecordError::NeedsClarification(c) = err else {
        panic!("expected NeedsClarification, got: {err}");
    };
    assert_eq!(c.step, "make required field changes");
    assert_eq!(c.step_index, 1);
    assert_eq!(c.stage, crate::ClarifyStage::NoModel);
    assert!(c.reason.contains("visible deterministic fallback"));
    assert_eq!(
        c.completed_steps,
        vec!["Type acme into the \"Supplier\" field"]
    );
    // The live inventory reached the payload — the driving agent can
    // see the "Net Price" field exists and rewrite the step.
    assert_eq!(c.scene.len(), 1);
    assert_eq!(c.scene[0].label.as_deref(), Some("Net Price"));
    assert!(c.rules_error.is_some());
    std::fs::remove_file(&out).ok();
}

#[test]
fn ungrounded_model_yields_clarification() {
    let spec = FlowSpec::parse(
        "name: Vague
app: web
url: https://e.test/x
steps:
  - make required field changes
",
    )
    .expect("parses");
    let mut driver = MockAppDriver::new(&["#price"]);
    driver.scene = Some(r##"[{"target":"css:#price","tag":"input"}]"##.into());
    // The model invents a selector on both attempts — grounding fails.
    let mut client = CountingClient {
        reply: r##"{"action":"click","target":"css:#invented"}"##.into(),
        calls: 0,
    };
    let out = std::env::temp_dir().join("flowproof-clarify-model.trace.jsonl");
    let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
        .expect_err("ungroundable step must need clarification");
    let RecordError::NeedsClarification(c) = err else {
        panic!("expected NeedsClarification, got: {err}");
    };
    assert_eq!(c.stage, crate::ClarifyStage::Model);
    assert_eq!(client.calls, 2, "one attempt + one self-correcting retry");
    assert!(
        c.rules_error.is_none(),
        "model-first authoring has no speculative rules diagnostic"
    );
    assert_eq!(c.scene[0].target, "css:#price");
    std::fs::remove_file(&out).ok();
}

#[test]
fn unknown_app_is_rejected() {
    let spec = FlowSpec::parse("name: x\napp: oracle-forms\nsteps:\n  - Type 1\n").expect("parses");
    let mut driver = MockAppDriver::new(&[]);
    let out = std::env::temp_dir().join("unused.trace.jsonl");
    assert!(matches!(
        record(&spec, &mut driver, &out).expect_err("must fail"),
        RecordError::UnknownApp(_)
    ));
}

fn scoped(inner: Target) -> Target {
    Target::Scoped {
        container: "item".into(),
        anchor: "Invoice 4711".into(),
        also: Vec::new(),
        inner: Box::new(inner),
    }
}

/// The inner keys are PREFIXED, and that is load-bearing rather than
/// cosmetic: an engine that predates this rung reads bare `css`/`text`
/// off any structural payload, so a bare key here would make it resolve
/// the inner target PAGE-WIDE and pass on the wrong element.
#[test]
fn a_scoped_rung_prefixes_every_inner_key() {
    for (inner, key, value) in [
        (Target::text("Amount"), "inner_text", "Amount"),
        (Target::css(".amount"), "inner_css", ".amount"),
        (Target::id("amount"), "inner_id", "amount"),
    ] {
        let ladder = selectors_for("web", &scoped(inner), None);
        assert_eq!(ladder.len(), 1, "a scoped target has no fallback rung");
        let payload = &ladder[0].payload;
        assert_eq!(ladder[0].tier, SelectorTier::Structural);
        assert_eq!(ladder[0].confidence, Some(0.9));
        assert_eq!(payload.get("kind").and_then(|v| v.as_str()), Some("scoped"));
        assert_eq!(
            payload.get("container").and_then(|v| v.as_str()),
            Some("item")
        );
        assert_eq!(
            payload.get("container_anchor").and_then(|v| v.as_str()),
            Some("Invoice 4711")
        );
        assert_eq!(payload.get(key).and_then(|v| v.as_str()), Some(value));
        for bare in ["css", "text", "automation_id", "name", "id"] {
            assert!(
                !payload.contains_key(bare),
                "a bare '{bare}' key would resolve unscoped on an older engine"
            );
        }
    }
}

/// No text-anchor fallback: an unscoped "Amount" would match any
/// "Amount" on the page and pass green-degraded on a lie.
#[test]
fn a_scoped_target_records_no_fallback_rung() {
    let ladder = selectors_for("web", &scoped(Target::text("Amount")), Some("Amount"));
    assert_eq!(ladder.len(), 1);
    assert!(ladder
        .iter()
        .all(|s| s.tier != SelectorTier::TextAnchor && s.tier != SelectorTier::NativeId));
}

/// The container id rides in as a HINT, exactly like a cell's row_id.
#[test]
fn the_container_id_hint_is_merged_into_the_scoped_payload() {
    let mut step = step_for(
        1,
        "Click",
        "web",
        &ResolvedAction::Press {
            target: scoped(Target::text("Amount")),
            label: "Amount".into(),
            dialog: None,
        },
    );
    enrich_scope_hints(
        &mut step,
        &flowproof_driver::ScopeHints {
            container_id: Some("transaction-183".into()),
            anchor_without_container: false,
        },
    );
    assert_eq!(
        step.selectors[0]
            .payload
            .get("container_id")
            .and_then(|v| v.as_str()),
        Some("transaction-183")
    );
    // Existing cell payloads are untouched by the scoped pass.
    let mut cell_step = step_for(
        2,
        "Click",
        "web",
        &ResolvedAction::Press {
            target: Target::Cell {
                column: "Actions".into(),
                anchor: "Grace Hopper".into(),
                also: Vec::new(),
            },
            label: "Actions".into(),
            dialog: None,
        },
    );
    enrich_scope_hints(
        &mut cell_step,
        &flowproof_driver::ScopeHints {
            container_id: Some("row-102".into()),
            anchor_without_container: false,
        },
    );
    assert!(!cell_step.selectors[0].payload.contains_key("container_id"));
    assert_eq!(
        cell_step.selectors[0]
            .payload
            .get("kind")
            .and_then(|v| v.as_str()),
        Some("cell")
    );
}

#[test]
fn surface_login_targets_and_header_keep_identity_without_password() {
    let spec = FlowSpec::parse("name: users\napps:\n  clerk: {app: sap, connection: TS3, login: {user: clerk, password: secret}}\nsteps:\n  - in: clerk\n    steps: [Go to /nVA01]\n").expect("valid login test fixture");
    assert_eq!(
        surface_targets(&spec).expect("valid login test fixture")[0]
            .1
            .command,
        "TS3"
    );
    let info = surface_app_info(&spec.apps["clerk"]);
    assert_eq!(info.login_user.as_deref(), Some("clerk"));
    assert!(!serde_json::to_string(&info)
        .expect("valid login test fixture")
        .contains("secret"));
}

/// The counterpart: surfaces without `login:` still launch, so the
/// refusal is scoped to the one shape that cannot be driven.
#[test]
fn surfaces_without_a_login_still_launch() {
    let spec = FlowSpec::parse(
        "name: Two surfaces\napps:\n  gui: {app: sap, connection: TS3}\n  \
             portal: {app: web, url: 'http://x'}\nsteps:\n  - in: gui\n    \
             steps: [Go to /nVA01]\n  - in: portal\n    steps: [Click \"Search\"]\n",
    )
    .expect("spec parses");
    let targets = surface_targets(&spec).expect("targets resolve");
    assert_eq!(targets.len(), 2);
}

/// The live-driver selector carries the container query, so the web
/// adapter resolves the container first and the inner target inside it.
#[test]
fn a_scoped_target_becomes_a_scope_query_for_the_driver() {
    let uia = target_selector(&scoped(Target::text("Amount"))).expect("has a selector");
    let scope = uia.scope.clone().expect("carries a scope query");
    assert_eq!(scope.container, "item");
    assert_eq!(scope.anchor, "Invoice 4711");
    assert_eq!(scope.inner_text.as_deref(), Some("Amount"));
    assert!(scope.inner_css.is_none() && scope.inner_id.is_none());
    assert!(!uia.is_empty());
}
