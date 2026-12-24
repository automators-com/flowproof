//! Unit tests for `src/rules.rs`. Compiled as that file's `scoped_target_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

fn plain(text: &str) -> Result<Vec<ResolvedAction>, RulesError> {
    resolve_step("web", &SpecStep::Plain(text.to_string()))
}

fn assert_step(text: &str) -> Result<Vec<ResolvedAction>, RulesError> {
    resolve_step(
        "web",
        &SpecStep::Assert {
            assert: text.to_string(),
        },
    )
}

fn item(anchor: &str, inner: Target) -> Target {
    Target::Scoped {
        container: "item".into(),
        anchor: anchor.into(),
        also: Vec::new(),
        inner: Box::new(inner),
    }
}

/// The point of rebinding the TARGET rather than teaching each
/// predicate about containers: every predicate composes with a scope
/// for free, and none of them knows it happened.
#[test]
fn the_scoped_target_composes_with_every_predicate_without_special_casing() {
    let wanted = item("Invoice 4711", Target::text("Amount"));
    type Shape = fn(&ResolvedAction) -> bool;
    let cases: &[(&str, Shape)] = &[
        (
            r#"the "Amount" in the item containing "Invoice 4711" shows 50"#,
            |a| {
                matches!(
                    a,
                    ResolvedAction::AssertText {
                        matcher: TextMatch::Contains,
                        ..
                    }
                )
            },
        ),
        (
            r#"the "Amount" field in the item containing "Invoice 4711" contains 50"#,
            |a| {
                matches!(
                    a,
                    ResolvedAction::AssertText {
                        matcher: TextMatch::Contains,
                        ..
                    }
                )
            },
        ),
        (
            r#"the "Amount" in the item containing "Invoice 4711" shows ${captured.total} - 5"#,
            |a| {
                matches!(
                    a,
                    ResolvedAction::AssertCaptured {
                        offset: Some(_),
                        ..
                    }
                )
            },
        ),
        (
            r#"the "Amount" in the item containing "Invoice 4711" is empty"#,
            |a| {
                matches!(
                    a,
                    ResolvedAction::AssertText {
                        matcher: TextMatch::Empty(true),
                        ..
                    }
                )
            },
        ),
        (
            r#"the "Amount" in the item containing "Invoice 4711" is not empty"#,
            |a| {
                matches!(
                    a,
                    ResolvedAction::AssertText {
                        matcher: TextMatch::Empty(false),
                        ..
                    }
                )
            },
        ),
        (
            r#"the "Amount" in the item containing "Invoice 4711" is visible"#,
            |a| matches!(a, ResolvedAction::AssertPresence { present: true, .. }),
        ),
        (
            r#"the "Amount" in the item containing "Invoice 4711" is not visible"#,
            |a| matches!(a, ResolvedAction::AssertPresence { present: false, .. }),
        ),
        (
            r#"the "Amount" in the item containing "Invoice 4711" is enabled"#,
            |a| matches!(a, ResolvedAction::AssertEnabled { enabled: true, .. }),
        ),
        (
            r#"the "Amount" in the item containing "Invoice 4711" is disabled"#,
            |a| matches!(a, ResolvedAction::AssertEnabled { enabled: false, .. }),
        ),
        (
            r#"the "Amount" checkbox in the item containing "Invoice 4711" is checked"#,
            |a| matches!(a, ResolvedAction::AssertChecked { checked: true, .. }),
        ),
        (
            r#"the "Amount" checkbox in the item containing "Invoice 4711" is not checked"#,
            |a| matches!(a, ResolvedAction::AssertChecked { checked: false, .. }),
        ),
    ];
    for (step, shape) in cases {
        let actions = assert_step(step).unwrap_or_else(|e| panic!("'{step}' must parse: {e}"));
        assert!(shape(&actions[0]), "'{step}' resolved to {:?}", actions[0]);
        let target = match &actions[0] {
            ResolvedAction::AssertText { target, .. }
            | ResolvedAction::AssertCaptured { target, .. }
            | ResolvedAction::AssertPresence { target, .. }
            | ResolvedAction::AssertEnabled { target, .. }
            | ResolvedAction::AssertChecked { target, .. } => target,
            other => panic!("'{step}' has no target: {other:?}"),
        };
        assert_eq!(*target, wanted, "'{step}' lost the scope");
    }
}

/// The same for actions - the half that never worked for the CELL
/// target, because the suffix parse lived only in the assertions.
#[test]
fn the_scoped_target_composes_with_the_documented_actions() {
    let wanted = item("Invoice 4711", Target::text("Amount"));
    assert_eq!(
        plain(r#"Click the "Amount" in the item containing "Invoice 4711""#).expect("parses"),
        vec![ResolvedAction::Press {
            target: wanted.clone(),
            label: "Amount".into(),
            dialog: None,
        }]
    );
    assert_eq!(
        plain(r#"Type 50 into the "Amount" field in the item containing "Invoice 4711""#)
            .expect("parses"),
        vec![ResolvedAction::TypeText {
            target: wanted.clone(),
            text: "50".into()
        }]
    );
    assert_eq!(
        plain(r#"Clear the "Amount" field in the item containing "Invoice 4711""#).expect("parses"),
        vec![ResolvedAction::Clear {
            target: wanted.clone()
        }]
    );
    assert_eq!(
        plain(r#"Check the "Amount" checkbox in the item containing "Invoice 4711""#)
            .expect("parses"),
        vec![ResolvedAction::SetChecked {
            target: wanted.clone(),
            checked: true
        }]
    );
    assert_eq!(
        plain(r#"Press the "Amount" button in the item containing "Invoice 4711""#)
            .expect("parses"),
        vec![ResolvedAction::Press {
            target: wanted.clone(),
            label: "Amount".into(),
            dialog: None,
        }]
    );
    assert_eq!(
        plain(r#"Remember the "Amount" in the item containing "Invoice 4711" as total"#)
            .expect("parses"),
        vec![ResolvedAction::Capture {
            target: wanted.clone(),
            name: "total".into(),
            count: false
        }]
    );
    assert_eq!(
        plain(r#"Right-click the "Amount" in the item containing "Invoice 4711""#).expect("parses"),
        vec![ResolvedAction::ContextClick {
            target: wanted.clone(),
            label: "Amount".into(),
            dialog: None,
        }]
    );
    assert_eq!(
        plain(r#"Double-click the "Amount" in the item containing "Invoice 4711""#)
            .expect("parses"),
        vec![ResolvedAction::DoubleClick {
            target: wanted.clone(),
            label: "Amount".into(),
            dialog: None,
        }]
    );
    assert_eq!(
        plain(r#"Hover over the "Amount" in the item containing "Invoice 4711""#).expect("parses"),
        vec![ResolvedAction::Hover {
            target: wanted,
            label: "Amount".into(),
            dialog: None,
        }]
    );
}

/// Double-click mirrors right-click: bare, `the`, `2nd`, and `Double
/// click` (no hyphen) all parse to the same DoubleClick action.
#[test]
fn double_click_parses_every_documented_form() {
    assert_eq!(
        plain(r#"Double-click "Accounts""#).expect("parses"),
        vec![ResolvedAction::DoubleClick {
            target: Target::text("Accounts"),
            label: "Accounts".into(),
            dialog: None,
        }]
    );
    assert_eq!(
        plain(r#"double click "Accounts""#).expect("case-insensitive, no hyphen"),
        vec![ResolvedAction::DoubleClick {
            target: Target::text("Accounts"),
            label: "Accounts".into(),
            dialog: None,
        }]
    );
    assert!(matches!(
        plain(r#"Double-click the 2nd "Row actions""#).as_deref(),
        Ok([ResolvedAction::DoubleClick {
            target: Target::Nth(2, _),
            ..
        }])
    ));
    let err = plain("Double-click Accounts").expect_err("bare word is a near miss");
    assert!(err.to_string().contains("Double-click"), "{err}");
}

/// Hover mirrors right-click's shape with one canonical form,
/// `Hover over [the [2nd ]]"<text>"`. The `over` is mandatory: there is
/// NO `Hover "<text>"` shorthand. `the`, `2nd`, and case-insensitivity
/// ride along, and every near miss (missing `over`, unquoted text) names
/// the canonical `Hover over` form.
#[test]
fn hover_parses_every_documented_form() {
    assert_eq!(
        plain(r#"Hover over "Accounts""#).expect("parses"),
        vec![ResolvedAction::Hover {
            target: Target::text("Accounts"),
            label: "Accounts".into(),
            dialog: None,
        }]
    );
    assert_eq!(
        plain(r#"hover over "Accounts""#).expect("case-insensitive"),
        vec![ResolvedAction::Hover {
            target: Target::text("Accounts"),
            label: "Accounts".into(),
            dialog: None,
        }]
    );
    assert_eq!(
        plain(r#"Hover over the "Accounts""#).expect("`the` accepted"),
        vec![ResolvedAction::Hover {
            target: Target::text("Accounts"),
            label: "Accounts".into(),
            dialog: None,
        }]
    );
    assert!(matches!(
        plain(r#"Hover over the 2nd "Row actions""#).as_deref(),
        Ok([ResolvedAction::Hover {
            target: Target::Nth(2, _),
            ..
        }])
    ));
    // No shorthand: `Hover "<text>"` without `over` is a near miss.
    let err = plain(r#"Hover "Accounts""#).expect_err("no shorthand");
    assert!(err.to_string().contains("Hover over \"<text>\""), "{err}");
    let err = plain("Hover over Accounts").expect_err("unquoted is a near miss");
    assert!(err.to_string().contains("Hover over \"<text>\""), "{err}");
    let err = plain("Hover Accounts").expect_err("bare word is a near miss");
    assert!(err.to_string().contains("Hover over \"<text>\""), "{err}");
}

/// PART A, pinned: the CELL target composes with every action too. The
/// docs said so for two releases while `Click the "Actions" column of
/// the row containing "Grace Hopper"` did not parse at all.
#[test]
fn the_cell_target_composes_with_the_documented_actions() {
    let cell = Target::Cell {
        column: "Actions".into(),
        anchor: "Grace Hopper".into(),
        also: Vec::new(),
    };
    assert_eq!(
        plain(r#"Click the "Actions" column of the row containing "Grace Hopper""#)
            .expect("the documented cell click must parse"),
        vec![ResolvedAction::Press {
            target: cell,
            label: "Actions".into(),
            dialog: None,
        }]
    );
    assert!(matches!(
        plain(r#"Type Paid into the "Status" column of the row containing "Grace Hopper""#)
            .as_deref(),
        Ok([ResolvedAction::TypeText {
            target: Target::Cell { .. },
            ..
        }])
    ));
    assert!(matches!(
        plain(r#"Clear the "Balance" column of the row containing "Grace Hopper""#).as_deref(),
        Ok([ResolvedAction::Clear {
            target: Target::Cell { .. }
        }])
    ));
    assert!(matches!(
        plain(r#"Check the "Select" column of the row containing "Grace Hopper""#).as_deref(),
        Ok([ResolvedAction::SetChecked {
            target: Target::Cell { .. },
            checked: true
        }])
    ));
    assert!(matches!(
        plain(r#"Right-click the "Actions" column in the row containing "Grace Hopper""#)
            .as_deref(),
        Ok([ResolvedAction::ContextClick {
            target: Target::Cell { .. },
            ..
        }])
    ));
    assert!(matches!(
        plain(r#"Double-click the "Actions" column in the row containing "Grace Hopper""#)
            .as_deref(),
        Ok([ResolvedAction::DoubleClick {
            target: Target::Cell { .. },
            ..
        }])
    ));
    assert!(matches!(
        plain(r#"Hover over the "Actions" column in the row containing "Grace Hopper""#).as_deref(),
        Ok([ResolvedAction::Hover {
            target: Target::Cell { .. },
            ..
        }])
    ));
    // And the assertion half is untouched.
    assert!(matches!(
        assert_step(r#"the "Status" column of the row containing "Grace Hopper" shows Suspended"#)
            .as_deref(),
        Ok([ResolvedAction::AssertText {
            target: Target::Cell { .. },
            ..
        }])
    ));
}

#[test]
fn inside_means_in() {
    assert_eq!(
        assert_step(r#"the "Amount" inside the item containing "Invoice 4711" shows 50"#)
            .expect("parses"),
        assert_step(r#"the "Amount" in the item containing "Invoice 4711" shows 50"#)
            .expect("parses"),
    );
}

#[test]
fn an_explicit_container_selector_is_kept_verbatim() {
    let actions = assert_step(
        r#"the "Amount" in the "css:[data-test=transaction]" containing "Invoice 4711" shows 50"#,
    )
    .expect("parses");
    assert!(matches!(
        &actions[0],
        ResolvedAction::AssertText { target: Target::Scoped { container, .. }, .. }
            if container == "css:[data-test=transaction]"
    ));
    let actions =
        assert_step(r#"the "Amount" in the "id:txn-183" containing "Invoice 4711" shows 50"#)
            .expect("parses");
    assert!(matches!(
        &actions[0],
        ResolvedAction::AssertText { target: Target::Scoped { container, .. }, .. }
            if container == "id:txn-183"
    ));
    // The inner target keeps its own escape hatches.
    let actions =
        assert_step(r#"the "css:.amount" in the item containing "Invoice 4711" shows 50"#)
            .expect("parses");
    assert!(matches!(
        &actions[0],
        ResolvedAction::AssertText { target: Target::Scoped { inner, .. }, .. }
            if matches!(&**inner, Target::Css(css) if css == ".amount")
    ));
}

/// Both halves: position is exactly what a scoped target replaces, so
/// an ordinal on either side is a parse error, not a narrowing.
#[test]
fn ordinals_are_rejected_on_both_halves() {
    for step in [
        r#"the 2nd "Amount" in the item containing "Invoice 4711" shows 50"#,
        r#"the "Amount" in the 2nd item containing "Invoice 4711" shows 50"#,
    ] {
        let err = assert_step(step).expect_err("an ordinal cannot address a scoped target");
        assert!(err.to_string().contains("ordinal"), "step '{step}': {err}");
    }
    // Actions reject it identically - the same helper, the same error.
    let err = plain(r#"Click the 2nd "Amount" in the item containing "Invoice 4711""#)
        .expect_err("an ordinal cannot address a scoped target");
    assert!(err.to_string().contains("ordinal"), "{err}");
    // And the cell's own rejection is unchanged.
    let err = assert_step(r#"the 2nd "Status" column of the row containing "X" shows Y"#)
        .expect_err("an ordinal cannot address a cell");
    assert!(err.to_string().contains("ordinal"), "{err}");
}

/// One container, or one cell, and no stacking: nesting would need a
/// resolution order nobody has specified.
#[test]
fn nesting_is_rejected_in_every_direction() {
    for step in [
        // scope in scope
        r#"the "Amount" in the item containing "A" in the item containing "B" shows 50"#,
        // cell in scope
        r#"the "Amount" in the item containing "A" column of the row containing "B" shows 50"#,
        // scope in cell
        r#"the "Status" column of the row containing "A" in the item containing "B" shows 50"#,
    ] {
        let err = assert_step(step).expect_err("nesting must not parse");
        assert!(err.to_string().contains("nested"), "step '{step}': {err}");
    }
}

/// A quoted noun is not a container: the DOM has no "Transaction". The
/// error points at the two spellings that ARE containers.
#[test]
fn a_plain_text_container_is_a_parse_error_naming_item_and_css() {
    for step in [
        r#"the "Amount" in the "Transaction" containing "Invoice 4711" shows 50"#,
        r#"the "Amount" in the transaction containing "Invoice 4711" shows 50"#,
    ] {
        let err = assert_step(step).expect_err("a plain container must not parse");
        let message = err.to_string();
        assert!(message.contains("item"), "step '{step}': {message}");
        assert!(message.contains("css:"), "step '{step}': {message}");
    }
}

/// Counting inside a container is a different question (how many per
/// item?) and says so rather than counting page-wide.
#[test]
fn counting_inside_a_container_is_rejected_for_now() {
    let err = assert_step(r#"the "Row" in the item containing "A" appears 3 times"#)
        .expect_err("scoped counting is not in this slice");
    assert!(err.to_string().contains("appears <N> times"), "{err}");
}

/// Prose that merely says "in the" is not a scope phrase and must not
/// become one - the grammar only claims the `… containing "<anchor>"`
/// shape.
#[test]
fn ordinary_prose_is_not_hijacked() {
    let actions = assert_step(r#"the "Total" shows 5 items in the basket"#).expect("parses");
    assert!(matches!(
        &actions[0],
        ResolvedAction::AssertText { target: Target::Text(t), expected, .. }
            if t == "Total" && expected == "5 items in the basket"
    ));
}

/// The `within` bound is parsed off the whole step first, so it works
/// on a scoped assertion exactly like on any other.
#[test]
fn a_scoped_assertion_still_takes_a_within_bound() {
    let actions =
        assert_step(r#"the "Amount" in the item containing "Invoice 4711" shows 50 within 5s"#)
            .expect("parses");
    assert!(matches!(
        &actions[0],
        ResolvedAction::AssertText {
            timeout_ms: 5000,
            ..
        }
    ));
}

/// A `css:` selector is a web-ism on either half, and the windows
/// profile rejects it at parse time like any other.
#[test]
fn css_halves_stay_web_only_on_windows() {
    for step in [
        r#"Click the "css:.pay" in the item containing "Invoice 4711""#,
        r#"Click the "Pay" in the "css:.card" containing "Invoice 4711""#,
    ] {
        let err = resolve_step("windows", &SpecStep::Plain(step.to_string()))
            .expect_err("css is web-only");
        assert!(err.to_string().contains("web-only"), "step '{step}': {err}");
    }
}
