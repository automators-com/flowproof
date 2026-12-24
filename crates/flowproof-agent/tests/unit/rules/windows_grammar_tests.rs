//! Unit tests for `src/rules.rs`. Compiled as that file's `windows_grammar_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

fn plain(text: &str) -> Result<Vec<ResolvedAction>, RulesError> {
    resolve_step("windows", &SpecStep::Plain(text.into()))
}

/// #67: not new vocabulary. The SAME documented forms resolve for an
/// arbitrary Windows app - that is the whole point, because a suite
/// should not need a second grammar per platform.
#[test]
fn the_shared_forms_resolve_for_a_windows_app() {
    assert!(matches!(
        plain("Type hello into the \"Name\" field").as_deref(),
        Ok([ResolvedAction::TypeText { .. }])
    ));
    assert!(matches!(
        plain("Press the \"Save\" button").as_deref(),
        Ok([ResolvedAction::Press { .. }])
    ));
    assert!(matches!(
        plain("Click \"File\"").as_deref(),
        Ok([ResolvedAction::Press { .. }])
    ));
    assert!(matches!(
        plain("Press Control+S").as_deref(),
        Ok([ResolvedAction::PressKey { .. }])
    ));
    assert!(matches!(
        plain("Clear the \"Name\" field").as_deref(),
        Ok([ResolvedAction::Clear { .. }])
    ));
    // Untargeted `Type ...` types into whatever holds focus. A spec that
    // has never named a control in an arbitrary app has nothing else to
    // address, and a freshly launched app focuses its primary input.
    assert!(matches!(
        plain("Type flowproof drove this").as_deref(),
        Ok([ResolvedAction::TypeFocused { .. }])
    ));
    // An AutomationId addressed directly, and an ordinal.
    assert!(plain("Type 5 into the id:15 field").is_ok());
    assert!(plain("Click the 2nd \"Edit\"").is_ok() || plain("Click \"Edit\"").is_ok());
}

/// A `css:` selector is a web-ism: a UIA tree has no CSS. Catching it at
/// parse time beats failing to resolve it against a live app, and the
/// message names both working spellings.
#[test]
fn css_targets_are_rejected_as_web_only() {
    let err = plain("Click \"css:#save\"").expect_err("css is web-only");
    let m = err.to_string();
    assert!(m.contains("web-only"), "{m}");
    assert!(
        m.contains("id:<AutomationId>"),
        "the error names the alternative: {m}"
    );
}

/// Out of v1 scope. Each says so by name rather than silently doing
/// something else - the same honesty the adapter errors use.
#[test]
fn out_of_scope_forms_say_so_by_name() {
    for (step, want) in [
        ("Right-click \"File\"", "right-click"),
        ("Double-click \"File\"", "double-click"),
        ("Hover over \"File\"", "hover"),
        ("Go to /settings", "`Go to`"),
        ("Reload the page", "`Reload the page`"),
        ("Upload /tmp/a.txt into the \"File\" field", "upload"),
    ] {
        let err = plain(step).expect_err("out of v1 scope");
        let m = err.to_string();
        assert!(m.contains(want), "step '{step}' should name {want}: {m}");
        assert!(m.contains("not implemented for windows apps yet"), "{m}");
    }
}

/// Assertions are shared too, including the ones added this round.
#[test]
fn shared_assertions_resolve_for_windows() {
    let assert_step = |t: &str| {
        resolve_step(
            "windows",
            &SpecStep::Assert {
                assert: t.to_string(),
            },
        )
    };
    assert!(assert_step("page shows Untitled").is_ok());
    assert!(assert_step("the \"Save\" is disabled").is_ok());
    assert!(assert_step("the \"Wrap\" checkbox is checked").is_ok());
}

/// #67 proper: the registry apps get the same grammar as ACTIONS. Sugar
/// stays an alias on top; the shared forms open up everything the sugar
/// never named (sqrt, percent, memory keys, menus, dialogs).
#[test]
fn calc_falls_back_to_the_shared_action_grammar() {
    let calc = |t: &str| resolve_step("calc", &SpecStep::Plain(t.into()));

    // Sugar still means what it always meant.
    let typed = calc("Type 12.5").expect("digit sugar resolves");
    assert_eq!(typed.len(), 4);
    assert!(matches!(
        calc("Press equals").as_deref(),
        Ok([ResolvedAction::Press { target: Target::AutomationId(id), .. }])
            if id == "equalButton"
    ));

    // The shared forms now resolve as actions, not just asserts.
    assert!(matches!(
        calc("Press the \"Square root\" button").as_deref(),
        Ok([ResolvedAction::Press { target: Target::Text(t), .. }]) if t == "Square root"
    ));
    assert!(matches!(
        calc("Click \"History\"").as_deref(),
        Ok([ResolvedAction::Press { .. }])
    ));
    assert!(matches!(
        calc("Press Ctrl+H").as_deref(),
        Ok([ResolvedAction::PressKey { .. }])
    ));
    assert!(matches!(
        calc("Press the \"id:percentButton\" button").as_deref(),
        Ok([ResolvedAction::Press { target: Target::AutomationId(id), .. }])
            if id == "percentButton"
    ));
    assert!(matches!(
        calc("Click the 2nd \"Memory\"").as_deref(),
        Ok([ResolvedAction::Press {
            target: Target::Nth(2, _),
            ..
        }])
    ));

    // The windows scope rules apply to the fallback too.
    assert!(calc("Click \"css:#save\"")
        .expect_err("css is web-only")
        .to_string()
        .contains("web-only"));
    assert!(calc("Go to /settings")
        .expect_err("navigation is web/sap")
        .to_string()
        .contains("not implemented for windows apps yet"));

    // When neither grammar parses a sugar-prefixed step, the error
    // names the calculator vocabulary — the likelier intent under
    // `app: calc`.
    assert!(calc("Press bogus")
        .expect_err("not a key, chord, or button form")
        .to_string()
        .contains("unknown calculator key"));
}

/// Notepad keeps `Type <text>` = the document, gains the rest of the
/// grammar, and cedes the TARGETED type form to the shared grammar so
/// dialogs (Find, Replace, Save As) become addressable.
#[test]
fn notepad_falls_back_to_the_shared_action_grammar() {
    let notepad = |t: &str| resolve_step("notepad", &SpecStep::Plain(t.into()));

    assert!(matches!(
        notepad("Type see you into the future").as_deref(),
        Ok([ResolvedAction::TypeText { target: Target::AutomationId(_), text }])
            if text == "see you into the future"
    ));
    assert!(matches!(
        notepad("Type flowproof into the \"Find what\" field").as_deref(),
        Ok([ResolvedAction::TypeText { target: Target::Text(t), .. }]) if t == "Find what"
    ));
    assert!(matches!(
        notepad("Press Ctrl+S").as_deref(),
        Ok([ResolvedAction::PressKey { .. }])
    ));
    assert!(matches!(
        notepad("Click \"File\"").as_deref(),
        Ok([ResolvedAction::Press { .. }])
    ));
    assert!(matches!(
        notepad("Press the \"Save\" button").as_deref(),
        Ok([ResolvedAction::Press { .. }])
    ));
    // Out-of-scope forms get the honest windows error now, not
    // "expected 'Type <text>'".
    assert!(notepad("Reload the page")
        .expect_err("reload is web-only")
        .to_string()
        .contains("not implemented for windows apps yet"));
}
