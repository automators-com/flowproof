//! Unit tests for `src/rules.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn assert_api_threads_body_and_headers_through() {
    let spec: crate::spec::ApiAssertSpec = serde_yaml::from_str(
        "request: POST ${API}/connections/test\n\
             headers:\n  Authorization: Bearer ${TOKEN}\n\
             body:\n  provider: postgres\n  connectionString: ${CONN}\n\
             status: 200\nbody_contains: not yet supported\n",
    )
    .expect("spec parses");
    let step = SpecStep::AssertApi { assert_api: spec };
    let actions = resolve_step("web", &step).expect("resolves");
    let ResolvedAction::AssertApi {
        method,
        url,
        headers,
        body,
        ..
    } = &actions[0]
    else {
        panic!("expected AssertApi");
    };
    assert_eq!(method, "POST");
    assert_eq!(url, "${API}/connections/test");
    // Raw refs pass through untouched — resolution is probe-time only.
    assert_eq!(
        headers.get("Authorization").map(String::as_str),
        Some("Bearer ${TOKEN}")
    );
    assert_eq!(
        body.as_ref().expect("body present")["connectionString"],
        "${CONN}"
    );
}

#[test]
fn assert_api_body_on_get_is_a_spec_error() {
    let spec: crate::spec::ApiAssertSpec =
        serde_yaml::from_str("request: GET ${API}/x\nbody:\n  a: 1\n").expect("parses");
    let err = resolve_step("web", &SpecStep::AssertApi { assert_api: spec })
        .expect_err("body on GET must fail early");
    assert!(
        err.to_string().contains("POST/PUT/PATCH"),
        "names the allowed methods: {err}"
    );
}

#[test]
fn assert_api_equals_without_body_json_is_a_spec_error() {
    let spec: crate::spec::ApiAssertSpec =
        serde_yaml::from_str("request: GET ${API}/x\nequals: 5\n").expect("parses");
    let err = resolve_step("web", &SpecStep::AssertApi { assert_api: spec })
        .expect_err("equals without body_json must fail early");
    assert!(
        err.to_string().contains("body_json"),
        "names the missing field: {err}"
    );
}

#[test]
fn assert_api_non_scalar_equals_is_a_spec_error() {
    let spec: crate::spec::ApiAssertSpec =
        serde_yaml::from_str("request: GET ${API}/x\nbody_json: a.b\nequals:\n  nested: 1\n")
            .expect("parses");
    let err = resolve_step("web", &SpecStep::AssertApi { assert_api: spec })
        .expect_err("object equals must fail early");
    assert!(
        err.to_string().contains("string, number, or boolean"),
        "names the allowed types: {err}"
    );
}

#[test]
fn assert_api_body_json_and_equals_thread_through() {
    let spec: crate::spec::ApiAssertSpec = serde_yaml::from_str(
        "request: GET ${API}/users\nbody_json: results.0.balance\nequals: 150953\n",
    )
    .expect("parses");
    let actions = resolve_step("web", &SpecStep::AssertApi { assert_api: spec }).expect("resolves");
    let ResolvedAction::AssertApi {
        body_json, equals, ..
    } = &actions[0]
    else {
        panic!("expected AssertApi");
    };
    assert_eq!(body_json.as_deref(), Some("results.0.balance"));
    assert_eq!(*equals, Some(serde_json::json!(150953)));
}

#[test]
fn assert_api_header_equals_without_header_is_a_spec_error() {
    let spec: crate::spec::ApiAssertSpec =
        serde_yaml::from_str("request: GET ${API}/x\nheader_equals: application/json\n")
            .expect("parses");
    let err = resolve_step("web", &SpecStep::AssertApi { assert_api: spec })
        .expect_err("header_equals without header must fail early");
    assert!(
        err.to_string().contains("header"),
        "names the missing field: {err}"
    );
}

#[test]
fn count_without_body_json_is_a_spec_error() {
    let spec: crate::spec::ApiAssertSpec =
        serde_yaml::from_str("request: GET ${API}/x\ncount: 3\n").expect("parses");
    let err = resolve_step("web", &SpecStep::AssertApi { assert_api: spec })
        .expect_err("count without body_json must fail early");
    assert!(
        err.to_string()
            .contains("count/count_at_least requires body_json"),
        "got: {err:?}"
    );
}

#[test]
fn count_and_count_at_least_together_are_a_spec_error() {
    let spec: crate::spec::ApiAssertSpec = serde_yaml::from_str(
        "request: GET ${API}/x\nbody_json: results\ncount: 3\ncount_at_least: 1\n",
    )
    .expect("parses");
    let err = resolve_step("web", &SpecStep::AssertApi { assert_api: spec })
        .expect_err("one question, two spellings");
    assert!(
        err.to_string()
            .contains("at most one of count/count_at_least"),
        "got: {err:?}"
    );
}

#[test]
fn count_with_equals_is_a_spec_error() {
    let spec: crate::spec::ApiAssertSpec = serde_yaml::from_str(
        "request: GET ${API}/x\nbody_json: results\ncount: 3\nequals: \"x\"\n",
    )
    .expect("parses");
    let err = resolve_step("web", &SpecStep::AssertApi { assert_api: spec })
        .expect_err("a count needs an array, equals a scalar");
    assert!(
        err.to_string().contains("cannot pair with equals"),
        "got: {err:?}"
    );
}

#[test]
fn assert_api_header_contains_without_header_is_a_spec_error() {
    let spec: crate::spec::ApiAssertSpec =
        serde_yaml::from_str("request: GET ${API}/x\nheader_contains: json\n").expect("parses");
    let err = resolve_step("web", &SpecStep::AssertApi { assert_api: spec })
        .expect_err("header_contains without header must fail early");
    assert!(
        err.to_string().contains("header"),
        "names the missing field: {err}"
    );
}

#[test]
fn assert_api_both_header_predicates_is_a_spec_error() {
    let spec: crate::spec::ApiAssertSpec = serde_yaml::from_str(
        "request: GET ${API}/x\nheader: Content-Type\n\
             header_equals: application/json\nheader_contains: json\n",
    )
    .expect("parses");
    let err = resolve_step("web", &SpecStep::AssertApi { assert_api: spec })
        .expect_err("both predicates must fail early");
    assert!(
        err.to_string().contains("at most one"),
        "names the conflict: {err}"
    );
}

#[test]
fn assert_api_header_fields_thread_through() {
    let spec: crate::spec::ApiAssertSpec = serde_yaml::from_str(
        "request: GET ${API}/users\nheader: Content-Type\nheader_contains: json\n",
    )
    .expect("parses");
    let actions = resolve_step("web", &SpecStep::AssertApi { assert_api: spec }).expect("resolves");
    let ResolvedAction::AssertApi {
        header,
        header_equals,
        header_contains,
        ..
    } = &actions[0]
    else {
        panic!("expected AssertApi");
    };
    assert_eq!(header.as_deref(), Some("Content-Type"));
    assert_eq!(*header_equals, None);
    assert_eq!(header_contains.as_deref(), Some("json"));
}

#[test]
fn calc_type_expands_per_digit() {
    let actions = resolve_step("calc", &SpecStep::Plain("Type 53".into())).expect("digits resolve");
    assert_eq!(
        actions,
        vec![
            ResolvedAction::Press {
                target: Target::id("num5Button"),
                label: "Five".into(),
                dialog: None,
            },
            ResolvedAction::Press {
                target: Target::id("num3Button"),
                label: "Three".into(),
                dialog: None,
            },
        ]
    );
}

#[test]
fn calc_press_maps_operators() {
    let actions =
        resolve_step("calc", &SpecStep::Plain("Press plus".into())).expect("plus resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::Press {
            target: Target::id("plusButton"),
            label: "Plus".into(),
            dialog: None,
        }]
    );
}

#[test]
fn calc_assert_is_numeric_equals() {
    let actions = resolve_step(
        "calc",
        &SpecStep::Assert {
            assert: "display shows 8".into(),
        },
    )
    .expect("assert resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::AssertText {
            target: Target::id(CALC_DISPLAY_ID),
            expected: "8".into(),
            matcher: TextMatch::NumericEquals,
            timeout_ms: ASSERT_TIMEOUT_MS,
        }]
    );
}

#[test]
fn notepad_type_preserves_case() {
    let actions = resolve_step(
        "notepad",
        &SpecStep::Plain("Type Hello from FlowProof".into()),
    )
    .expect("type resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::TypeText {
            target: Target::id(NOTEPAD_EDITOR_ID),
            text: "Hello from FlowProof".into(),
        }]
    );
}

#[test]
fn notepad_assert_is_contains() {
    let actions = resolve_step(
        "notepad",
        &SpecStep::Assert {
            assert: "document contains Hello".into(),
        },
    )
    .expect("assert resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::AssertText {
            target: Target::id(NOTEPAD_EDITOR_ID),
            expected: "Hello".into(),
            matcher: TextMatch::Contains,
            timeout_ms: ASSERT_TIMEOUT_MS,
        }]
    );
}

#[test]
fn web_type_and_press_map_to_native_ids() {
    let actions = resolve_step(
        "web",
        &SpecStep::Plain("Type Ada into the name field".into()),
    )
    .expect("type resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::TypeText {
            target: Target::id("name"),
            text: "Ada".into(),
        }]
    );

    let actions = resolve_step("web", &SpecStep::Plain("Press the greet button".into()))
        .expect("press resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::Press {
            target: Target::id("greet"),
            label: "greet".into(),
            dialog: None,
        }]
    );
}

#[test]
fn public_resolver_accepts_the_explicit_rules_wrapper() {
    let actions = resolve_step(
        "web",
        &SpecStep::Rules {
            rules: "Press the greet button".into(),
        },
    )
    .expect("rules wrapper resolves through the public API");
    assert!(matches!(
        &actions[..],
        [ResolvedAction::Press {
            target: Target::AutomationId(id),
            ..
        }] if id == "greet"
    ));
}

#[test]
fn web_assert_targets_the_surface() {
    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "page shows Hello, Ada".into(),
        },
    )
    .expect("assert resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::AssertText {
            target: Target::Surface,
            expected: "Hello, Ada".into(),
            matcher: TextMatch::Contains,
            timeout_ms: ASSERT_TIMEOUT_MS,
        }]
    );
}

#[test]
fn wait_until_maps_to_a_long_auto_waiting_assert() {
    let actions = resolve_step(
        "web",
        &SpecStep::Plain("Wait until page shows Generation complete".into()),
    )
    .expect("wait resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::AssertText {
            target: Target::Surface,
            expected: "Generation complete".into(),
            matcher: TextMatch::Contains,
            timeout_ms: WAIT_STEP_TIMEOUT_MS,
        }]
    );
}

#[test]
fn within_qualifier_overrides_the_timeout() {
    let actions = resolve_step(
        "web",
        &SpecStep::Plain("Wait until page shows Done within 90s".into()),
    )
    .expect("wait resolves");
    assert!(matches!(
        &actions[0],
        ResolvedAction::AssertText { expected, timeout_ms: 90_000, .. } if expected == "Done"
    ));

    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "page shows Ready within 3 seconds".into(),
        },
    )
    .expect("assert resolves");
    assert!(matches!(
        &actions[0],
        ResolvedAction::AssertText { expected, timeout_ms: 3000, .. } if expected == "Ready"
    ));
}

#[test]
fn within_only_strips_a_valid_qualifier() {
    // "within" followed by a non-number stays part of the expectation.
    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "page shows delivered within budget".into(),
        },
    )
    .expect("assert resolves");
    assert!(matches!(
        &actions[0],
        ResolvedAction::AssertText { expected, timeout_ms: ASSERT_TIMEOUT_MS, .. }
            if expected == "delivered within budget"
    ));
}

#[test]
fn quoted_labels_map_to_text_anchors() {
    let actions = resolve_step(
        "web",
        &SpecStep::Plain("Type CI Pipeline Key into the \"Enter key name\" field".into()),
    )
    .expect("quoted type resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::TypeText {
            target: Target::text("Enter key name"),
            text: "CI Pipeline Key".into(),
        }]
    );

    let actions = resolve_step("web", &SpecStep::Plain("Press the \"Save\" button".into()))
        .expect("quoted press resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::Press {
            target: Target::text("Save"),
            label: "Save".into(),
            dialog: None,
        }]
    );

    let actions = resolve_step("web", &SpecStep::Plain("Click \"Templates\"".into()))
        .expect("click resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::Press {
            target: Target::text("Templates"),
            label: "Templates".into(),
            dialog: None,
        }]
    );

    // Unquoted id forms are untouched.
    let actions = resolve_step("web", &SpecStep::Plain("Press the greet button".into()))
        .expect("id press resolves");
    assert!(matches!(
        &actions[0],
        ResolvedAction::Press { target: Target::AutomationId(id), .. } if id == "greet"
    ));
}

#[test]
fn css_prefix_in_quoted_labels_targets_by_selector() {
    let actions = resolve_step(
        "web",
        &SpecStep::Plain("Click \"css:svg.h-7[name='form_options']\"".into()),
    )
    .expect("css click resolves");
    assert!(matches!(
        &actions[0],
        ResolvedAction::Press { target: Target::Css(css), .. }
            if css == "svg.h-7[name='form_options']"
    ));

    let actions = resolve_step(
        "web",
        &SpecStep::Plain("Type name into the \"css:[name='params.0.name']\" field".into()),
    )
    .expect("css type resolves");
    assert!(matches!(
        &actions[0],
        ResolvedAction::TypeText { target: Target::Css(css), text }
            if css == "[name='params.0.name']" && text == "name"
    ));
}

/// A capture may supply TYPED TEXT, which is the whole point: a value the
/// app generates per run has no literal a trace could record, so entering
/// one was impossible. The reference is what the trace stores; it
/// resolves at execution on record and on every replay.
#[test]
fn a_capture_may_be_typed_into_a_field() {
    let actions = resolve_step(
        "web",
        &SpecStep::Plain(r#"Type ${captured.oid} into the "Order id" field"#.into()),
    )
    .expect("a capture may be typed");
    assert_eq!(
        actions,
        vec![ResolvedAction::TypeText {
            target: Target::text("Order id"),
            // The REFERENCE, not a value — nothing to record, nothing
            // to leak, and a fresh read on every replay.
            text: "${captured.oid}".into(),
        }]
    );

    // The bare-id form too, and mixed with surrounding literal text.
    resolve_step(
        "web",
        &SpecStep::Plain("Type ${captured.oid} into the entry field".into()),
    )
    .expect("bare id target");
    resolve_step(
        "web",
        &SpecStep::Plain(r#"Type order-${captured.oid} into the "Ref" field"#.into()),
    )
    .expect("a capture may be embedded in literal text");
}

/// Typing is where it stops. A capture choosing an ELEMENT or a
/// DESTINATION would hand the app under test control of what the flow
/// does next, which is control flow decided by the system being tested.
///
/// `Go to` is the regression that motivated moving this check to the top
/// of `resolve_plain`: it parses early, so it returned before the old
/// check could ever run.
#[test]
fn a_capture_may_not_choose_an_element_or_a_destination() {
    for step in [
        r#"Click "${captured.oid}""#,
        "Go to ${captured.oid}",
        "Navigate to /orders/${captured.oid}",
        r#"Press the "${captured.oid}" button"#,
        r#"Type 5 into the "${captured.oid}" field"#,
        r#"Clear the "${captured.oid}" field"#,
    ] {
        let err = resolve_step("web", &SpecStep::Plain(step.into()))
            .expect_err("a capture must not steer execution");
        assert!(
            err.to_string().contains("app under test"),
            "the reason must be stated for '{step}': {err}"
        );
    }
}

#[test]
fn windows_key_aliases_resolve_to_meta() {
    for key in ["Meta", "Win", "Windows"] {
        let actions =
            resolve_step("vision", &SpecStep::Plain(format!("Press {key}"))).expect("key");
        assert!(
            matches!(&actions[..], [ResolvedAction::PressKey { key, modifiers }]
                if key == "Meta" && modifiers.is_empty())
        );
    }
}

/// SAP is driven by function keys — F3 back, F4 value help, F8 execute —
/// and they are frequently the only way to trigger an action with no
/// clickable equivalent. `Alt+F4` is the reliable way to close a desktop
/// window, which matters because a title-bar caption button is not
/// dependably in the UIA tree: a field flow closing Calculator recorded
/// fine and then failed every replay on exactly that. The driver has
/// always mapped `F<n>` to a virtual-key code; only the grammar refused
/// to author it (#289).
#[test]
fn function_keys_resolve_on_every_uia_driven_app() {
    for app in ["windows", "sap", "vision", "calc", "notepad"] {
        let actions = resolve_step(app, &SpecStep::Plain("Press F8".into()))
            .unwrap_or_else(|e| panic!("`Press F8` must resolve on {app}: {e}"));
        assert_eq!(
            actions,
            vec![ResolvedAction::PressKey {
                key: "F8".into(),
                modifiers: vec![],
            }],
            "on {app}"
        );
    }

    // The chord that closes a window.
    assert_eq!(
        resolve_step("windows", &SpecStep::Plain("Press Alt+F4".into())).expect("chord resolves"),
        vec![ResolvedAction::PressKey {
            key: "F4".into(),
            modifiers: vec![KeyModifier::Alt],
        }]
    );
    // Spelling is case-insensitive; the stored key is canonical, so a
    // trace recorded from `f12` replays through the same lookup as `F12`.
    assert_eq!(
        resolve_step("windows", &SpecStep::Plain("Press f12".into())).expect("lowercase resolves"),
        vec![ResolvedAction::PressKey {
            key: "F12".into(),
            modifiers: vec![],
        }]
    );

    // The range is closed at both ends, matching the driver's table.
    resolve_step("windows", &SpecStep::Plain("Press F13".into())).expect_err("F13 is not a key");
    resolve_step("windows", &SpecStep::Plain("Press F0".into())).expect_err("F0 is not a key");
}

/// Web must author nothing it cannot execute. The CDP key-definition
/// table has no `F1`–`F12`, so a step that recorded happily would die at
/// replay — a run later, far from the spec line that caused it. Refusing
/// at authoring time is the whole point.
#[test]
fn function_keys_are_refused_on_web_at_authoring_time() {
    let err = resolve_step("web", &SpecStep::Plain("Press F5".into()))
        .expect_err("web must refuse a function key");
    let text = err.to_string();
    assert!(text.contains("F5"), "the key is named: {text}");
    assert!(text.contains("desktop-only"), "the reason is named: {text}");
    assert!(
        text.contains("Click"),
        "and a form that DOES work on web is offered: {text}"
    );

    resolve_step("web", &SpecStep::Plain("Press Alt+F4".into()))
        .expect_err("a chord is refused too, not just a bare key");

    // The ordinary keys are untouched by the refusal.
    resolve_step("web", &SpecStep::Plain("Press Enter".into())).expect("Enter still resolves");
    resolve_step("web", &SpecStep::Plain("Press Control+V".into())).expect("chords still resolve");
}

#[test]
fn key_presses_and_chords_resolve() {
    let actions =
        resolve_step("web", &SpecStep::Plain("Press Enter".into())).expect("named key resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::PressKey {
            key: "Enter".into(),
            modifiers: vec![],
        }]
    );

    let actions =
        resolve_step("web", &SpecStep::Plain("Press Control+V".into())).expect("chord resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::PressKey {
            key: "v".into(),
            modifiers: vec![KeyModifier::Ctrl],
        }]
    );

    let actions = resolve_step("web", &SpecStep::Plain("Press Alt+Shift+Backspace".into()))
        .expect("multi-modifier chord resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::PressKey {
            key: "Backspace".into(),
            modifiers: vec![KeyModifier::Alt, KeyModifier::Shift],
        }]
    );

    // A sentence after `Press ` is NOT a key chord.
    resolve_step("web", &SpecStep::Plain("Press hard on the app".into()))
        .expect_err("non-key press must fail");

    // A bare character is not a key name either, and the error must name
    // the form that DOES send one. Found in the field: an app with no
    // keyboard handling needed a spec proving keystrokes do nothing, and
    // `Press 7` sent the author to the grammar table to find `Type`.
    let err = resolve_step("web", &SpecStep::Plain("Press 7".into()))
        .expect_err("a bare character is not a key");
    let message = err.to_string();
    assert!(
        message.contains("Type <text>"),
        "the error must name the form that sends a character: {message}"
    );
}

#[test]
fn clear_forms_resolve() {
    let actions = resolve_step(
        "web",
        &SpecStep::Plain("Clear the \"Field Name\" field".into()),
    )
    .expect("quoted clear resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::Clear {
            target: Target::text("Field Name"),
        }]
    );

    let actions = resolve_step(
        "web",
        &SpecStep::Plain("Clear the templateName field".into()),
    )
    .expect("id clear resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::Clear {
            target: Target::id("templateName"),
        }]
    );
}

#[test]
fn bare_type_targets_the_focused_element() {
    let actions = resolve_step("web", &SpecStep::Plain("Type First Name".into()))
        .expect("focused type resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::TypeFocused {
            text: "First Name".into(),
        }]
    );

    // A malformed into-the form errors instead of silently typing the
    // whole sentence into whatever has focus.
    resolve_step(
        "web",
        &SpecStep::Plain("Type x into the \"Field Name\" box".into()),
    )
    .expect_err("bad tail must fail");
}

/// A pixels-only scene names the 2nd of two `Home`s on screen
/// `nth:2:text:Home`; copied into quotes or used as a JSON target, it is
/// the 2nd "Home", not the first.
#[test]
fn an_nth_scene_token_is_that_ordinal_of_its_inner_target() {
    let actions = resolve_step(
        "vision",
        &SpecStep::Plain("Click \"nth:2:text:Home\"".into()),
    )
    .expect("resolves");
    assert!(matches!(
        &actions[0],
        ResolvedAction::Press { target: Target::Nth(2, inner), .. }
            if matches!(&**inner, Target::Text(text) if text == "Home")
    ));
    assert_eq!(
        target_from_token("nth:3:text:Search Home"),
        Some(Target::nth(3, Target::text("Search Home")))
    );
    // Not an ordinal token: a label that only starts like one.
    assert_eq!(target_from_token("nth:two:text:Home"), None);
    assert_eq!(target_from_token("nth:2:"), None);
}

#[test]
fn ordinals_narrow_targets() {
    let actions = resolve_step(
        "web",
        &SpecStep::Plain("Type email into the 2nd \"Field Name\" field".into()),
    )
    .expect("ordinal type resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::TypeText {
            target: Target::nth(2, Target::text("Field Name")),
            text: "email".into(),
        }]
    );

    let actions = resolve_step(
        "web",
        &SpecStep::Plain("Click the 2nd \"css:[data-test='data-type']\"".into()),
    )
    .expect("ordinal css click resolves");
    assert!(matches!(
        &actions[0],
        ResolvedAction::Press { target: Target::Nth(2, inner), .. }
            if matches!(&**inner, Target::Css(css) if css == "[data-test='data-type']")
    ));

    // Unquoted id forms preserve their case (#templateName).
    let actions = resolve_step(
        "web",
        &SpecStep::Plain("Type Customers into the templateName field".into()),
    )
    .expect("camelCase id resolves");
    assert!(matches!(
        &actions[0],
        ResolvedAction::TypeText { target: Target::AutomationId(id), .. } if id == "templateName"
    ));
}

#[test]
fn negative_and_count_asserts_resolve() {
    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "page does not show TestConnection within 15s".into(),
        },
    )
    .expect("negative assert resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::AssertText {
            target: Target::Surface,
            expected: "TestConnection".into(),
            matcher: TextMatch::NotContains,
            timeout_ms: 15_000,
        }]
    );

    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "page shows playwrightTemplateRoot 2 times".into(),
        },
    )
    .expect("count assert resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::AssertText {
            target: Target::Surface,
            expected: "playwrightTemplateRoot".into(),
            matcher: TextMatch::CountEquals(2),
            timeout_ms: ASSERT_TIMEOUT_MS,
        }]
    );

    // Text that merely ENDS in "times" without a number stays intact.
    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "page shows good times".into(),
        },
    )
    .expect("plain assert resolves");
    assert!(matches!(
        &actions[0],
        ResolvedAction::AssertText { expected, matcher: TextMatch::Contains, .. }
            if expected == "good times"
    ));
}

#[test]
fn element_scoped_and_field_value_asserts_resolve() {
    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "the \"css:#live_preview\" shows Street".into(),
        },
    )
    .expect("element-scoped assert resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::AssertText {
            target: Target::css("#live_preview"),
            expected: "Street".into(),
            matcher: TextMatch::Contains,
            timeout_ms: ASSERT_TIMEOUT_MS,
        }]
    );

    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "the templateName field contains playwrightTemplateRoot within 10s".into(),
        },
    )
    .expect("id field-value assert resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::AssertText {
            target: Target::id("templateName"),
            expected: "playwrightTemplateRoot".into(),
            matcher: TextMatch::Contains,
            timeout_ms: 10_000,
        }]
    );

    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "the \"Field Name\" field contains Street".into(),
        },
    )
    .expect("labelled field-value assert resolves");
    assert!(matches!(
        &actions[0],
        ResolvedAction::AssertText { target: Target::Text(t), expected, .. }
            if t == "Field Name" && expected == "Street"
    ));
}

#[test]
fn visibility_asserts_resolve() {
    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "the \"css:#live_preview\" is visible".into(),
        },
    )
    .expect("visible assert resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::AssertPresence {
            target: Target::css("#live_preview"),
            present: true,
            timeout_ms: ASSERT_TIMEOUT_MS,
        }]
    );

    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "the \"css:#live_preview\" is not visible within 10s".into(),
        },
    )
    .expect("not-visible assert resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::AssertPresence {
            target: Target::css("#live_preview"),
            present: false,
            timeout_ms: 10_000,
        }]
    );
}

#[test]
fn unknown_steps_and_apps_error_clearly() {
    let err = resolve_step("calc", &SpecStep::Plain("Wave at the screen".into()))
        .expect_err("unknown step must fail");
    assert!(err.to_string().contains("Wave at the screen"));

    let err = resolve_step("oracle-forms", &SpecStep::Plain("Type 5".into()))
        .expect_err("unknown app must fail");
    assert!(matches!(err, RulesError::UnsupportedApp(_)));
}

#[test]
fn sap_shares_the_generic_grammar() {
    let actions = resolve_step(
        "sap",
        &SpecStep::Plain(r#"Type ZOR into the "Order Type" field"#.into()),
    )
    .expect("labelled field resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::TypeText {
            target: Target::text("Order Type"),
            text: "ZOR".into()
        }]
    );

    let actions =
        resolve_step("sap", &SpecStep::Plain("Go to /nVA01".into())).expect("tcode resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::Navigate {
            path: "/nVA01".into()
        }]
    );

    let actions = resolve_step(
        "sap",
        &SpecStep::Assert {
            assert: "page shows Order 4711 saved".into(),
        },
    )
    .expect("shared assertion grammar");
    assert!(
        matches!(&actions[0], ResolvedAction::AssertText { target, .. } if *target == Target::Surface)
    );
}

/// Every example in docs/authoring.md must actually parse — the doc
/// and the grammar are not allowed to drift (the evaluation that
/// prompted the doc had to recover the grammar from this source file).
#[test]
fn documented_grammar_examples_all_resolve() {
    let plain: &[(&str, &str)] = &[
        ("web", r#"Type Ada into the "Full name" field"#),
        ("web", r#"Type email into the 2nd "Field Name" field"#),
        ("web", "Type Ada into the name field"),
        ("web", "Type Berlin"),
        ("web", r#"Replace the "Search" field with Berlin"#),
        ("web", "Replace the taskName field with Weekly report"),
        ("web", r#"Clear the "Search" field"#),
        ("web", "Clear the taskName field"),
        ("web", r#"Select Admin from the "Role" field"#),
        ("web", r#"Select Admin in the "Role" dropdown"#),
        ("web", r#"Click "Save" at 75%,50%"#),
        ("web", r#"Scroll "css:.list" to 147px"#),
        (
            "web",
            r#"Type Ada into the "Coupon" in the iframe "checkout""#,
        ),
        (
            "web",
            r#"Scroll the "css:body" in the iframe "checkout" to 147px"#,
        ),
        (
            "web",
            r#"Select "Functional testing", "GUI testing" and "End2End testing" from the "Methods" field"#,
        ),
        ("web", r#"Press the "Save" button"#),
        ("web", "Press the submitButton button"),
        ("web", r#"Click "Templates""#),
        ("web", r#"Click the 2nd "Templates""#),
        ("web", r#"Right-click "Accounts""#),
        ("web", r#"Right click the 2nd "Row actions""#),
        ("web", r#"Double-click "Accounts""#),
        ("web", r#"Double click the 2nd "Row actions""#),
        ("web", r#"Hover over "Accounts""#),
        ("web", r#"Hover over the 2nd "Row actions""#),
        ("web", r#"Upload logo.png into the "Avatar" field"#),
        ("web", r#"Upload data/import.qif into the importFile field"#),
        ("web", "Press Enter"),
        ("web", "Press Control+V"),
        ("web", "Press Alt+Shift+Backspace"),
        ("web", "Press Mod+K"),
        ("web", "Press CtrlOrMeta+Shift+P"),
        ("web", "Go to /settings"),
        ("web", "Navigate to /settings"),
        ("web", "Reload the page"),
        ("web", "Wait until page shows templates found within 30s"),
        ("web", r#"Scroll the "Transactions" to the bottom"#),
        ("web", r#"Scroll the "css:.transactions-list" to the top"#),
        ("web", r#"Scroll "Grace Hopper" into view"#),
        ("web", "Scroll to the bottom"),
        // Scoped targets - cells and containers - as ACTIONS. These
        // were documented and untested: the cell examples below never
        // parsed at all until the scope suffix became shared.
        (
            "web",
            r#"Click the "Actions" column of the row containing "Grace Hopper""#,
        ),
        (
            "web",
            r#"Type Paid into the "Status" column of the row containing "Grace Hopper""#,
        ),
        (
            "web",
            r#"Clear the "Balance" column of the row containing "Grace Hopper""#,
        ),
        (
            "web",
            r#"Check the "Select" column of the row containing "Grace Hopper""#,
        ),
        (
            "web",
            r#"Click the "Pay" in the item containing "Invoice 4711""#,
        ),
        (
            "web",
            r#"Click the "Pay" inside the item containing "Invoice 4711""#,
        ),
        (
            "web",
            r#"Type 50 into the "Amount" field in the item containing "Invoice 4711""#,
        ),
        (
            "web",
            r#"Clear the "Amount" field in the item containing "Invoice 4711""#,
        ),
        (
            "web",
            r#"Check the "Select" checkbox in the item containing "Invoice 4711""#,
        ),
        (
            "web",
            r#"Press the "Pay" button in the item containing "Invoice 4711""#,
        ),
        (
            "web",
            r#"Remember the "Amount" in the item containing "Invoice 4711" as amount"#,
        ),
        (
            "web",
            r#"Press the "Edit" button in the item containing "John" and "Doe""#,
        ),
        // Interpolation: several references in one step, and literal
        // text around them. Documented under "A typed value is
        // interpolated, not evaluated".
        (
            "web",
            r#"Remember how many "css:.order-row" appear as rows"#,
        ),
        ("web", r#"Type order-${captured.oid} into the "Ref" field"#),
        (
            "web",
            r#"Type ${captured.first} ${captured.last} into the "Name" field"#,
        ),
        (
            "web",
            r#"Type ${captured.a} + ${captured.b} into the "Sum" field"#,
        ),
        (
            "web",
            r#"Right-click the "Pay" in the item containing "Invoice 4711""#,
        ),
        (
            "web",
            r#"Double-click the "Pay" in the item containing "Invoice 4711""#,
        ),
        (
            "web",
            r#"Hover over the "Pay" in the item containing "Invoice 4711""#,
        ),
        (
            "web",
            r#"Click the "Pay" in the "css:[data-test=transaction]" containing "Invoice 4711""#,
        ),
        ("sap", "Go to /nVA01"),
        ("sap", r#"Type ZOR into the "Order Type" field"#),
        // The `exports:` example in authoring.md and the Phase 2 example
        // in multi-surface.md. Both once showed the REFUSED regex form
        // of `Remember` — documented grammar that could not be recorded,
        // because nothing here read those two pages.
        (
            "sap",
            r#"Remember the "id:wnd[0]/usr/ctxtVBAK-VBELN" as order"#,
        ),
        ("vision", r#"Press the "Submit" button"#),
        ("calc", "Type 53"),
        ("calc", "Press plus"),
        ("notepad", "Type hello"),
    ];
    for (app, step) in plain {
        resolve_step(app, &SpecStep::Plain((*step).to_string()))
            .unwrap_or_else(|e| panic!("documented step '{step}' ({app}) must parse: {e}"));
    }
    let asserts: &[(&str, &str)] = &[
        ("web", "page shows Welcome"),
        ("web", "the page shows Welcome"),
        ("web", "page shows templates found 2 times"),
        ("web", "page does not show Error"),
        ("web", "the page does not show Error"),
        ("web", r#"the "Field Name" field contains Street"#),
        ("web", "the templateName field contains Draft"),
        ("web", r#"the 2nd "Amount" field contains 10"#),
        ("web", r#"the "css:#live_preview" shows Street"#),
        ("web", r#"the "css:#modal" is visible"#),
        ("web", r#"the "css:#modal" is not visible within 15s"#),
        ("web", r#"the "Save" is enabled"#),
        ("web", r#"the "Save" is disabled"#),
        (
            "web",
            r#"the "New Transaction" attribute href is /transaction/new"#,
        ),
        ("web", r#"the "Docs" attribute target is not _self"#),
        ("web", r#"the "Export" has attribute download"#),
        ("web", r#"the "Banner" does not have attribute hidden"#),
        (
            "web",
            r#"the "css:.charge .amount" style color is rgb(255, 0, 0)"#,
        ),
        ("web", r#"the "Amount" style color is not green"#),
        (
            "web",
            r#"the "Amount" column of the row containing "Deposit" style color is green"#,
        ),
        ("web", r#"the "Row" appears 3 times"#),
        ("web", r#"the "Remember me" checkbox is checked"#),
        ("web", r#"the "Balance" is empty"#),
        // Scoped targets as ASSERTIONS: the cell examples the doc has
        // always shown, plus the container forms.
        (
            "web",
            r#"the "Status" column of the row containing "Grace Hopper" shows Suspended"#,
        ),
        (
            "web",
            r#"the "Balance" column of the row containing "Grace Hopper" is empty"#,
        ),
        (
            "web",
            r#"the "Status" column in the row containing "Grace Hopper" shows Suspended"#,
        ),
        (
            "web",
            r#"the "Amount" in the item containing "Invoice 4711" shows 50"#,
        ),
        (
            "web",
            r#"the "Amount" inside the item containing "Invoice 4711" shows 50"#,
        ),
        (
            "web",
            r#"the "Amount" field in the item containing "Invoice 4711" contains 50"#,
        ),
        (
            "web",
            r#"the "Amount" in the item containing "Invoice 4711" is not empty"#,
        ),
        (
            "web",
            r#"the "Pay" in the item containing "Invoice 4711" is visible"#,
        ),
        (
            "web",
            r#"the "Pay" in the item containing "Invoice 4711" is enabled"#,
        ),
        (
            "web",
            r#"the "Select" checkbox in the item containing "Invoice 4711" is checked"#,
        ),
        (
            "web",
            r#"the "Amount" in the "css:[data-test=transaction]" containing "Invoice 4711" shows 50"#,
        ),
        ("web", r#"the "Total" shows ${captured.rows} + 1"#),
        (
            "web",
            r#"the "Email" column of the row containing "John" and "Doe" shows john@example.com"#,
        ),
        ("calc", "display shows 8"),
        ("notepad", "document contains hello"),
    ];
    for (app, assert) in asserts {
        resolve_step(
            app,
            &SpecStep::Assert {
                assert: (*assert).to_string(),
            },
        )
        .unwrap_or_else(|e| panic!("documented assert '{assert}' ({app}) must parse: {e}"));
    }

    // The NEGATIVE half. authoring.md documents these as refused, and a
    // doc that says "refused" against a grammar that quietly accepts is
    // the drift this test exists to catch - in the direction that
    // matters more, because the accepting side fails loudly and the
    // refusing side fails green.
    let refused: &[(&str, &str)] = &[
        ("web", r#"Click "Next" until the "Status" shows Done"#),
        (
            "web",
            r#"While the "Spinner" is visible, press the "Retry" button"#,
        ),
        ("web", r#"If the "Banner" is visible, click "Dismiss""#),
        (
            "web",
            r#"Remember the "Total" matching /[0-9.]+/ as amount"#,
        ),
        (
            "web",
            r#"Remember the text between "total of" and "to your" as amount"#,
        ),
        ("web", r#"Type ${date:tomorrow} into the "Due" field"#),
        ("web", r#"Click the "Move" without hovering"#),
    ];
    for (app, step) in refused {
        let err = resolve_step(app, &SpecStep::Plain((*step).to_string()))
            .expect_err("a documented refusal must be refused");
        assert!(
            matches!(err, RulesError::Refused { .. }),
            "documented refusal '{step}' ({app}) must be Refused, not Unresolvable \
                 - an Unresolvable falls through to the model author: {err}"
        );
    }
}

fn assert_action(app: &str, step: &str) -> ResolvedAction {
    resolve_step(
        app,
        &SpecStep::Assert {
            assert: step.to_string(),
        },
    )
    .unwrap_or_else(|e| panic!("'{step}' must parse: {e}"))
    .remove(0)
}

fn plain_action(app: &str, step: &str) -> ResolvedAction {
    resolve_step(app, &SpecStep::Plain(step.to_string()))
        .unwrap_or_else(|e| panic!("'{step}' must parse: {e}"))
        .remove(0)
}

#[test]
fn attribute_value_forms_parse() {
    assert_eq!(
        assert_action("web", r#"the "Link" attribute href is /new"#),
        ResolvedAction::AssertAttribute {
            target: Target::text("Link"),
            name: "href".into(),
            check: AttrCheck::Value {
                value: "/new".into(),
                negate: false,
            },
            timeout_ms: ASSERT_TIMEOUT_MS,
        }
    );
    // `is not` negates; a value carrying ` is ` cannot mis-split because
    // the name is the first whitespace token.
    assert_eq!(
        assert_action("web", r#"the "Link" attribute title is not this is fine"#),
        ResolvedAction::AssertAttribute {
            target: Target::text("Link"),
            name: "title".into(),
            check: AttrCheck::Value {
                value: "this is fine".into(),
                negate: true,
            },
            timeout_ms: ASSERT_TIMEOUT_MS,
        }
    );
}

#[test]
fn attribute_presence_forms_parse() {
    assert_eq!(
        assert_action("web", r#"the "Export" has attribute download"#),
        ResolvedAction::AssertAttribute {
            target: Target::text("Export"),
            name: "download".into(),
            check: AttrCheck::Present(true),
            timeout_ms: ASSERT_TIMEOUT_MS,
        }
    );
    assert_eq!(
        assert_action("web", r#"the "Banner" does not have attribute hidden"#),
        ResolvedAction::AssertAttribute {
            target: Target::text("Banner"),
            name: "hidden".into(),
            check: AttrCheck::Present(false),
            timeout_ms: ASSERT_TIMEOUT_MS,
        }
    );
}

#[test]
fn attribute_value_rejects_a_capture_reference() {
    // A capture compares against VISIBLE text via `shows`, never against
    // an attribute's machine string.
    let err = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: r#"the "Link" attribute data-id is ${captured.orderid}"#.into(),
        },
    )
    .expect_err("a capture in an attribute value is a parse error");
    assert!(
        err.to_string().contains("shows"),
        "the error should point at `shows`: {err}"
    );
}

#[test]
fn attribute_composes_with_the_cell_target_without_special_casing() {
    // The cell rebinds `target` before predicate dispatch, so the
    // attribute predicate composes for free.
    assert_eq!(
        assert_action(
            "web",
            r#"the "Actions" column of the row containing "Ada" attribute href is /edit/1"#,
        ),
        ResolvedAction::AssertAttribute {
            target: Target::Cell {
                column: "Actions".into(),
                anchor: "Ada".into(),
                also: Vec::new(),
            },
            name: "href".into(),
            check: AttrCheck::Value {
                value: "/edit/1".into(),
                negate: false,
            },
            timeout_ms: ASSERT_TIMEOUT_MS,
        }
    );
}

#[test]
fn style_forms_parse_and_reject_off_allowlist_props() {
    assert_eq!(
        assert_action("web", r#"the "Amount" style color is rgb(255, 0, 0)"#),
        ResolvedAction::AssertStyle {
            target: Target::text("Amount"),
            prop: "color".into(),
            value: "rgb(255, 0, 0)".into(),
            negate: false,
            timeout_ms: ASSERT_TIMEOUT_MS,
        }
    );
    assert_eq!(
        assert_action("web", r#"the "Amount" style color is not green"#),
        ResolvedAction::AssertStyle {
            target: Target::text("Amount"),
            prop: "color".into(),
            value: "green".into(),
            negate: true,
            timeout_ms: ASSERT_TIMEOUT_MS,
        }
    );
    // `text-transform` is on the allowlist; `Color` normalises to
    // lowercase.
    assert_eq!(
        assert_action("web", r#"the "Header" style TEXT-TRANSFORM is uppercase"#),
        ResolvedAction::AssertStyle {
            target: Target::text("Header"),
            prop: "text-transform".into(),
            value: "uppercase".into(),
            negate: false,
            timeout_ms: ASSERT_TIMEOUT_MS,
        }
    );
    // A generic property is rejected, naming the allowed set.
    let err = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: r#"the "Box" style width is 100px"#.into(),
        },
    )
    .expect_err("a non-allowlisted style property is a parse error");
    let msg = err.to_string();
    assert!(msg.contains("color") && msg.contains("text-transform"));
    assert!(msg.contains("assert_screenshot"));
}

#[test]
fn scroll_forms_parse() {
    assert_eq!(
        plain_action("web", r#"Scroll the "Transactions" to the bottom"#),
        ResolvedAction::Scroll {
            target: Some(Target::text("Transactions")),
            to: ScrollTo::Bottom,
        }
    );
    // The article before top/bottom is optional.
    assert_eq!(
        plain_action("web", r#"Scroll the "List" to top"#),
        ResolvedAction::Scroll {
            target: Some(Target::text("List")),
            to: ScrollTo::Top,
        }
    );
    assert_eq!(
        plain_action("web", r#"Scroll "Grace Hopper" into view"#),
        ResolvedAction::Scroll {
            target: Some(Target::text("Grace Hopper")),
            to: ScrollTo::IntoView,
        }
    );
    // `the [2nd ]` and `css:` compose for free on the container form.
    assert_eq!(
        plain_action("web", r#"Scroll the 2nd "css:.list" to the top"#),
        ResolvedAction::Scroll {
            target: Some(Target::nth(2, Target::css(".list"))),
            to: ScrollTo::Top,
        }
    );
    // Page forms have no target (empty selectors, like `Press <Key>`).
    assert_eq!(
        plain_action("web", "Scroll to the bottom"),
        ResolvedAction::Scroll {
            target: None,
            to: ScrollTo::Bottom,
        }
    );
    assert_eq!(
        plain_action("web", "Scroll to the top"),
        ResolvedAction::Scroll {
            target: None,
            to: ScrollTo::Top,
        }
    );
}

#[test]
fn navigate_synonym_and_page_article_are_accepted() {
    let actions = resolve_step("web", &SpecStep::Plain("Navigate to /settings".into()))
        .expect("synonym resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::Navigate {
            path: "/settings".into()
        }]
    );

    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "the page shows Welcome".into(),
        },
    )
    .expect("article form resolves");
    assert!(
        matches!(&actions[0], ResolvedAction::AssertText { target, matcher, .. }
                if *target == Target::Surface && *matcher == TextMatch::Contains)
    );

    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: "the page does not show Error".into(),
        },
    )
    .expect("negated article form resolves");
    assert!(
        matches!(&actions[0], ResolvedAction::AssertText { matcher, .. }
                if *matcher == TextMatch::NotContains)
    );
}

#[test]
fn enabled_and_disabled_are_first_class_assertions() {
    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: r#"the "Save" is disabled"#.into(),
        },
    )
    .expect("disabled resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::AssertEnabled {
            target: Target::text("Save"),
            enabled: false,
            timeout_ms: ASSERT_TIMEOUT_MS,
        }]
    );

    let actions = resolve_step(
        "web",
        &SpecStep::Assert {
            assert: r#"the "Save" is enabled within 5s"#.into(),
        },
    )
    .expect("enabled with timeout resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::AssertEnabled {
            target: Target::text("Save"),
            enabled: true,
            timeout_ms: 5000,
        }]
    );
}

#[test]
fn replace_is_one_step_clear_plus_type() {
    let actions = resolve_step(
        "web",
        &SpecStep::Plain(r#"Replace the "Search" field with Berlin"#.into()),
    )
    .expect("replace resolves");
    assert_eq!(
        actions,
        vec![
            ResolvedAction::Clear {
                target: Target::text("Search")
            },
            ResolvedAction::TypeText {
                target: Target::text("Search"),
                text: "Berlin".into()
            },
        ]
    );

    let actions = resolve_step(
        "web",
        &SpecStep::Plain("Replace the taskName field with Weekly report".into()),
    )
    .expect("id form resolves");
    assert_eq!(
        actions,
        vec![
            ResolvedAction::Clear {
                target: Target::id("taskName")
            },
            ResolvedAction::TypeText {
                target: Target::id("taskName"),
                text: "Weekly report".into()
            },
        ]
    );
}

#[test]
fn select_resolves_to_type_text_on_the_dropdown() {
    let actions = resolve_step(
        "web",
        &SpecStep::Plain(r#"Select Admin from the "Role" dropdown"#.into()),
    )
    .expect("select resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::TypeText {
            target: Target::text("Role"),
            text: "Admin".into()
        }]
    );

    let actions = resolve_step(
        "web",
        &SpecStep::Plain(r#"Select Admin in the "css:#role" field"#.into()),
    )
    .expect("css escape hatch works");
    assert_eq!(
        actions,
        vec![ResolvedAction::TypeText {
            target: Target::css("#role"),
            text: "Admin".into()
        }]
    );
}

#[test]
fn id_labels_address_native_ids_directly() {
    let actions = resolve_step(
        "sap",
        &SpecStep::Plain(r#"Type 4711 into the "id:wnd[0]/usr/txtVBAK-KUNNR" field"#.into()),
    )
    .expect("id: label resolves");
    assert_eq!(
        actions,
        vec![ResolvedAction::TypeText {
            target: Target::id("wnd[0]/usr/txtVBAK-KUNNR"),
            text: "4711".into()
        }]
    );
}
