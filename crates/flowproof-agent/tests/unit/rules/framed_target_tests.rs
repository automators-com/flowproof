//! Unit tests for `src/rules.rs`. Compiled as that file's `framed_target_tests` module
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

#[test]
fn an_iframe_scope_parses_by_name_and_by_selector() {
    for text in [
        r#"the "Total" in the iframe "checkout" shows 42.00"#,
        r#"the "Total" inside the iframe "checkout" shows 42.00"#,
    ] {
        assert!(
            matches!(
                assert_step(text).as_deref(),
                Ok([ResolvedAction::AssertText {
                    target: Target::Framed { frame, .. },
                    ..
                }]) if frame == "checkout"
            ),
            "{text} must parse as a framed target"
        );
    }
    // A `css:` frame travels exactly as written, like a css container.
    assert!(matches!(
        assert_step(r#"the "Total" in the iframe "css:#pay" shows 42.00"#).as_deref(),
        Ok([ResolvedAction::AssertText {
            target: Target::Framed { frame, .. },
            ..
        }]) if frame == "css:#pay"
    ));
}

#[test]
fn the_frame_scope_composes_with_the_ordinary_predicates() {
    // The phrase is CUT OUT of the tail, so the predicate after it
    // parses exactly as it would unscoped - no per-predicate wiring.
    assert!(matches!(
        assert_step(r#"the "Status" in the iframe "checkout" is visible"#).as_deref(),
        Ok([ResolvedAction::AssertPresence {
            target: Target::Framed { .. },
            ..
        }])
    ));
    assert!(matches!(
        assert_step(r#"the "Coupon" field in the iframe "checkout" contains SAVE20"#).as_deref(),
        Ok([ResolvedAction::AssertText {
            target: Target::Framed { .. },
            ..
        }])
    ));
}

#[test]
fn an_unnamed_or_ordinal_frame_is_a_parse_error() {
    let err = assert_step(r#"the "Total" in the iframe shows 42.00"#)
        .expect_err("an unnamed frame cannot be guessed at");
    assert!(err.to_string().contains("an iframe must be named"), "{err}");
    let err = assert_step(r#"the 2nd "Total" in the iframe "checkout" shows 42.00"#)
        .expect_err("position does not identify a frame");
    assert!(err.to_string().contains("ordinal cannot address"), "{err}");
}

/// The declined shapes must be REFUSED, not merely unparsed. The
/// distinction is the whole point: an unparsed step falls through to
/// the model author, which grounds it into some recording; a refused
/// one stops. Each message must also say what to write instead, or the
/// refusal is a dead end rather than a redirection.
/// The quoting is the whole design, not decoration. Option text is
/// arbitrary app text: "Rock, Paper and Scissors" is ONE option on some
/// page, and an unquoted list could not tell it from three - silently,
/// by selecting the wrong set.
/// A row named by two columns, because one is not unique. The
/// alternative today is `tr:nth-child(2)` - the positional selector
/// this target exists to remove.
#[test]
fn a_row_can_be_named_by_more_than_one_anchor() {
    assert_eq!(
        assert_step(r#"the "Email" column of the row containing "John" and "Doe" shows x"#)
            .expect("parses"),
        vec![ResolvedAction::AssertText {
            target: Target::Cell {
                column: "Email".into(),
                anchor: "John".into(),
                also: vec!["Doe".into()],
            },
            expected: "x".into(),
            matcher: TextMatch::Contains,
            timeout_ms: ASSERT_TIMEOUT_MS,
        }]
    );
    // The container form takes the same conjunction.
    assert_eq!(
        plain(r#"Press the "Edit" button in the item containing "John" and "Doe""#)
            .expect("parses"),
        vec![ResolvedAction::Press {
            target: Target::Scoped {
                container: "item".into(),
                anchor: "John".into(),
                also: vec!["Doe".into()],
                inner: Box::new(Target::Text("Edit".into())),
            },
            label: "Edit".into(),
            dialog: None,
        }]
    );
    // Three is no different from two.
    let three = plain(r#"Click the "Pay" in the item containing "John" and "Doe" and "Overdue""#)
        .expect("parses");
    assert!(matches!(
        &three[0],
        ResolvedAction::Press { target: Target::Scoped { also, .. }, .. }
            if also.len() == 2
    ));
    // And a single anchor is completely unchanged.
    assert_eq!(
        plain(r#"Press the "Pay" button in the item containing "Invoice 4711""#).expect("parses"),
        vec![ResolvedAction::Press {
            target: Target::Scoped {
                container: "item".into(),
                anchor: "Invoice 4711".into(),
                also: Vec::new(),
                inner: Box::new(Target::Text("Pay".into())),
            },
            label: "Pay".into(),
            dialog: None,
        }]
    );
}

/// A dropdown inside a table row had no spelling at all: `Select` was
/// the one action never wired to the scope suffix, so several
/// dropdowns differing only by their row could not be told apart
/// except by ordinal - the positional addressing scopes exist to
/// remove.
#[test]
fn select_takes_the_scope_suffix_every_other_action_takes() {
    // The cell form: the role noun is optional, because a column and a
    // row anchor already say which control is meant.
    assert_eq!(
        plain(r#"Select Approved from the "Value" column of the row containing "Invoice 4711""#)
            .expect("parses"),
        vec![ResolvedAction::TypeText {
            target: Target::Cell {
                column: "Value".into(),
                anchor: "Invoice 4711".into(),
                also: Vec::new(),
            },
            text: "Approved".into(),
        }]
    );
    // The container form, with the role noun kept.
    assert_eq!(
        plain(r#"Select Approved from the "Status" field in the item containing "Invoice 4711""#)
            .expect("parses"),
        vec![ResolvedAction::TypeText {
            target: Target::Scoped {
                container: "item".into(),
                anchor: "Invoice 4711".into(),
                also: Vec::new(),
                inner: Box::new(Target::Text("Status".into())),
            },
            text: "Approved".into(),
        }]
    );
    // The multi form composes with a scope too.
    assert!(matches!(
        plain(r#"Select "A", "B" from the "Tags" field in the item containing "Invoice 4711""#)
            .expect("parses")
            .first(),
        Some(ResolvedAction::SelectOptions {
            target: Target::Scoped { .. },
            ..
        })
    ));
    // Conjunctive anchors ride along, since the scope parse is shared.
    assert!(matches!(
        plain(r#"Select Edit from the "Value" column of the row containing "John" and "Doe""#)
            .expect("parses")
            .first(),
        Some(ResolvedAction::TypeText {
            target: Target::Cell { also, .. },
            ..
        }) if also.len() == 1
    ));
}

/// The unscoped forms must be untouched, and a quoted label with
/// NEITHER a scope nor a role noun stays a parse error rather than
/// becoming a page-wide guess.
#[test]
fn select_without_a_scope_still_needs_its_role_noun() {
    assert_eq!(
        plain(r#"Select Admin from the "Role" field"#).expect("parses"),
        vec![ResolvedAction::TypeText {
            target: Target::Text("Role".into()),
            text: "Admin".into(),
        }]
    );
    plain(r#"Select Admin in the "Role" dropdown"#).expect("the dropdown noun still works");
    plain("Select Admin from the roleSelect field").expect("the bare-id form still works");
    // No scope, no noun: refused, as before.
    assert!(plain(r#"Select Admin from the "Role""#).is_err());
}

/// A control that reads `offsetX` acts on WHERE it was hit, and the
/// midpoint is one answer among many. Percentages, not pixels: an
/// element's size depends on the viewport and the font, so a pixel
/// offset recorded here would address a different part of the control
/// on another machine.
#[test]
fn a_click_can_name_a_point_inside_the_element() {
    assert_eq!(
        plain(r#"Click "Save" at 75%,50%"#).expect("parses"),
        vec![ResolvedAction::ClickAt {
            target: Target::Text("Save".into()),
            x_pct: 75.0,
            y_pct: 50.0,
        }]
    );
    // `the` and an ordinal both compose, like any other target.
    assert_eq!(
        plain(r#"Click the 2nd "Save" at 10%,90%"#).expect("parses"),
        vec![ResolvedAction::ClickAt {
            target: Target::Nth(2, Box::new(Target::Text("Save".into()))),
            x_pct: 10.0,
            y_pct: 90.0,
        }]
    );
    // Fractions are allowed - a split control's boundary is rarely a
    // whole percent.
    assert!(matches!(
        plain(r#"Click "Save" at 50.5%,50%"#).expect("parses").first(),
        Some(ResolvedAction::ClickAt { x_pct, .. }) if (*x_pct - 50.5).abs() < 1e-9
    ));
}

/// `Click the "5" button` is how a person writes a Calculator step. It
/// was refused for its trailing noun, so on `app: vision` it went to
/// the model, which answered with a `click_at` the vision driver could
/// not perform - the first step of the simplest calculator flow failed.
#[test]
fn a_click_may_name_its_role_noun() {
    for step in [
        r#"Click the "5" button"#,
        r#"Click the "5" key"#,
        r#"Click "5" button"#,
    ] {
        assert_eq!(
            resolve_step("vision", &SpecStep::Plain(step.into())).expect(step),
            vec![ResolvedAction::Press {
                target: Target::Text("5".into()),
                label: "5".into(),
                dialog: None,
            }],
            "{step}"
        );
    }
    assert!(matches!(
        plain(r#"Click the 2nd "Reports" tab"#)
            .expect("parses")
            .first(),
        Some(ResolvedAction::Press {
            target: Target::Nth(2, _),
            ..
        })
    ));
    // Anything else after the label is still not a click.
    assert!(plain(r#"Click the "5" banana"#).is_err());
}

/// Out-of-range is refused rather than clamped. A clamp would turn
/// `120%` into an edge click that looks deliberate and is not what the
/// author wrote.
/// The offset must carry its unit, and be a whole number of pixels.
/// `to 147` is refused rather than assumed, so a second unit can never
/// change what an old flow meant.
#[test]
fn a_scroll_offset_needs_its_unit_and_a_whole_number() {
    assert_eq!(
        plain(r#"Scroll "css:.list" to 147px"#).expect("parses"),
        vec![ResolvedAction::Scroll {
            target: Some(Target::Css(".list".into())),
            to: ScrollTo::Offset(147),
        }]
    );
    for bad in [
        r#"Scroll "css:.list" to 147"#,
        r#"Scroll "css:.list" to 12.5px"#,
        r#"Scroll "css:.list" to -3px"#,
    ] {
        assert!(plain(bad).is_err(), "{bad} must be refused");
    }
    // The edge forms are untouched.
    assert!(matches!(
        plain(r#"Scroll "css:.list" to the bottom"#)
            .expect("parses")
            .first(),
        Some(ResolvedAction::Scroll {
            to: ScrollTo::Bottom,
            ..
        })
    ));
    assert!(matches!(
        plain("Scroll to the top").expect("parses").first(),
        Some(ResolvedAction::Scroll {
            target: None,
            to: ScrollTo::Top
        })
    ));
}

#[test]
fn a_click_offset_outside_the_box_is_a_parse_error() {
    for bad in [
        r#"Click "Save" at 120%,50%"#,
        r#"Click "Save" at 50%,-10%"#,
        r#"Click "Save" at 101%,101%"#,
    ] {
        let err = plain(bad).expect_err("an offset outside the box must be refused");
        assert!(
            err.to_string().contains("between 0% and 100%"),
            "{bad}: {err}"
        );
    }
    // A plain click is untouched, and so is a label that merely
    // contains the word `at`.
    assert!(matches!(
        plain(r#"Click "Save""#).expect("parses").first(),
        Some(ResolvedAction::Press { .. })
    ));
    assert!(matches!(
        plain(r#"Click "Look at this""#).expect("parses").first(),
        Some(ResolvedAction::Press { .. })
    ));
}

#[test]
fn a_multi_select_list_is_delimited_by_quotes_and_nothing_else() {
    let three = plain(
            r#"Select "Functional testing", "GUI testing" and "End2End testing" from the "Methods" field"#,
        )
        .expect("parses");
    assert_eq!(
        three,
        vec![ResolvedAction::SelectOptions {
            target: Target::Text("Methods".into()),
            values: vec![
                "Functional testing".into(),
                "GUI testing".into(),
                "End2End testing".into(),
            ],
        }]
    );

    // One quoted option whose TEXT contains both separators stays one
    // option. This is the case that a split on `,`/` and ` gets wrong.
    let one = plain(r#"Select "Rock, Paper and Scissors", "Chess" from the "Game" field"#)
        .expect("parses");
    assert_eq!(
        one,
        vec![ResolvedAction::SelectOptions {
            target: Target::Text("Game".into()),
            values: vec!["Rock, Paper and Scissors".into(), "Chess".into()],
        }]
    );

    // A comma-separated list is accepted without the trailing `and`.
    assert!(plain(r#"Select "A", "B" from the "L" field"#).is_ok());
    // And the single form is untouched: no quotes, one value, TypeText.
    assert_eq!(
        plain(r#"Select Admin from the "Role" field"#).expect("parses"),
        vec![ResolvedAction::TypeText {
            target: Target::Text("Role".into()),
            text: "Admin".into(),
        }]
    );
}

/// Half-quoted is a mistake worth naming, because the alternative is
/// selecting an option called `B" and "C`.
#[test]
fn a_partly_quoted_list_is_a_parse_error_that_says_why() {
    let err = plain(r#"Select "A", B and "C" from the "L" field"#)
        .expect_err("a bare item in a quoted list must be refused");
    let message = err.to_string();
    assert!(message.contains("must be quoted"), "{message}");
    // A one-item quoted list points at the unquoted single form rather
    // than silently meaning the same thing.
    let err = plain(r#"Select "A" from the "L" field"#).expect_err("one item is not a list");
    assert!(err.to_string().contains("at least two options"), "{err}");
}

/// Every step the DOCS show must not be a shape the grammar refuses.
///
/// `documented_grammar_examples_all_resolve` is a hand-kept list of
/// strings, so nothing read the prose pages themselves — which is how
/// `Remember the "…" matching /\\d+/ as order` survived in the `exports:`
/// walkthrough and the multi-surface Phase 2 example while nine pages
/// earlier the same document listed that exact form as refused. A reader
/// following it got a refusal from the tool that had just taught them the
/// step.
///
/// This reads the pages. It deliberately asserts only that a documented
/// step is not a DECLINED shape, not that it resolves: a plain step in a
/// yaml block is natural-language intent for the model author by design,
/// so demanding it parse under the rules grammar would fail on examples
/// that are perfectly correct. `declined_shape` fires only on the six
/// forms the grammar recognises in order to reject, which is exactly the
/// contradiction worth catching.
#[test]
fn no_documented_example_shows_a_shape_the_grammar_refuses() {
    const PAGES: &[(&str, &str)] = &[
        (
            "docs/authoring/actions.md",
            include_str!("../../../../../docs/authoring/actions.md"),
        ),
        (
            "docs/authoring/agent-steps.md",
            include_str!("../../../../../docs/authoring/agent-steps.md"),
        ),
        (
            "docs/authoring/assertions.md",
            include_str!("../../../../../docs/authoring/assertions.md"),
        ),
        (
            "docs/authoring/desktop-apps.md",
            include_str!("../../../../../docs/authoring/desktop-apps.md"),
        ),
        (
            "docs/authoring/iframes-and-cookies.md",
            include_str!("../../../../../docs/authoring/iframes-and-cookies.md"),
        ),
        (
            "docs/authoring/index.md",
            include_str!("../../../../../docs/authoring/index.md"),
        ),
        (
            "docs/authoring/multi-surface-flows.md",
            include_str!("../../../../../docs/authoring/multi-surface-flows.md"),
        ),
        (
            "docs/authoring/out-of-band-assertions.md",
            include_str!("../../../../../docs/authoring/out-of-band-assertions.md"),
        ),
        (
            "docs/authoring/repeating.md",
            include_str!("../../../../../docs/authoring/repeating.md"),
        ),
        (
            "docs/authoring/security-controls.md",
            include_str!("../../../../../docs/authoring/security-controls.md"),
        ),
        (
            "docs/authoring/troubleshooting.md",
            include_str!("../../../../../docs/authoring/troubleshooting.md"),
        ),
        (
            "docs/authoring/variables-and-exports.md",
            include_str!("../../../../../docs/authoring/variables-and-exports.md"),
        ),
        (
            "docs/authoring/visual-and-network.md",
            include_str!("../../../../../docs/authoring/visual-and-network.md"),
        ),
        (
            "docs/multi-surface.md",
            include_str!("../../../../../docs/multi-surface.md"),
        ),
        (
            "docs/getting-started/agent-flows.md",
            include_str!("../../../../../docs/getting-started/agent-flows.md"),
        ),
        (
            "docs/getting-started/api-flows.md",
            include_str!("../../../../../docs/getting-started/api-flows.md"),
        ),
        (
            "docs/getting-started/index.md",
            include_str!("../../../../../docs/getting-started/index.md"),
        ),
        (
            "docs/getting-started/live-app-tests.md",
            include_str!("../../../../../docs/getting-started/live-app-tests.md"),
        ),
        (
            "docs/getting-started/python-api.md",
            include_str!("../../../../../docs/getting-started/python-api.md"),
        ),
        (
            "docs/getting-started/record-and-replay.md",
            include_str!("../../../../../docs/getting-started/record-and-replay.md"),
        ),
        (
            "docs/getting-started/resilience.md",
            include_str!("../../../../../docs/getting-started/resilience.md"),
        ),
        (
            "docs/getting-started/sap-flows.md",
            include_str!("../../../../../docs/getting-started/sap-flows.md"),
        ),
        (
            "docs/getting-started/secrets-and-config.md",
            include_str!("../../../../../docs/getting-started/secrets-and-config.md"),
        ),
        (
            "docs/getting-started/test-context-seeding.md",
            include_str!("../../../../../docs/getting-started/test-context-seeding.md"),
        ),
        (
            "docs/getting-started/vision-flows.md",
            include_str!("../../../../../docs/getting-started/vision-flows.md"),
        ),
        (
            "docs/getting-started/web-flows.md",
            include_str!("../../../../../docs/getting-started/web-flows.md"),
        ),
    ];
    let mut checked = 0usize;
    let mut offenders = Vec::new();
    for (page, text) in PAGES {
        let mut in_yaml = false;
        for (line_no, raw) in text.lines().enumerate() {
            let trimmed = raw.trim_start();
            if trimmed.starts_with("```") {
                // Opening fence carries the language; closing one does not.
                in_yaml = trimmed.starts_with("```yaml") || trimmed.starts_with("```yml");
                continue;
            }
            if !in_yaml {
                continue;
            }
            let Some(step) = trimmed.strip_prefix("- ") else {
                continue;
            };
            // `rules:` marks the deterministic route; the step is what
            // follows it. A trailing `#` comment is prose about the
            // example, not part of it — split on two-or-more spaces
            // before the `#` so a `css:#id` selector survives.
            let step = step.strip_prefix("rules: ").unwrap_or(step);
            let step = match step.find("  #") {
                Some(at) => &step[..at],
                None => step,
            };
            let step = step.trim();
            if step.is_empty() {
                continue;
            }
            checked += 1;
            if let Some(reason) = declined_shape(step) {
                offenders.push(format!("{page}:{}: `{step}` — {reason}", line_no + 1));
            }
        }
    }
    assert!(
        checked > 50,
        "extraction found only {checked} documented steps, so it has stopped reading the \
             pages and would pass no matter what they say"
    );
    assert!(
        offenders.is_empty(),
        "documented steps the grammar refuses:\n  {}",
        offenders.join("\n  ")
    );
}

#[test]
fn declined_shapes_are_refused_and_name_the_alternative() {
    let cases: &[(&str, &str, &str)] = &[
        // Repetition and branching EXIST, as blocks. The step forms stay
        // refused, and now name the block that does the job - a refusal
        // whose alternative is real is the one worth keeping.
        (
            r#"Click "Next" until the "Status" shows Done"#,
            "repetition is a block",
            "`repeat:`",
        ),
        (
            r#"While the "Spinner" is visible, press the "Retry" button"#,
            "repetition is a block",
            "`repeat:`",
        ),
        (
            r#"If the "Banner" is visible, click "Dismiss""#,
            "a branch is a block",
            "`when: <condition>`",
        ),
        (
            r#"Remember the "Total" matching /[0-9.]+/ as amount"#,
            "pattern extraction",
            "whole text",
        ),
        (
            r#"Remember the text between "total of" and "to your" as amount"#,
            "pattern matching",
            "whole element",
        ),
        (
            r#"Type ${date:tomorrow} into the "Due" field"#,
            "date expression",
            "pin the clock",
        ),
        (
            r#"Click the "Move" without hovering"#,
            "no user could produce",
            "Click",
        ),
    ];
    for (text, why, alternative) in cases {
        let err = plain(text).expect_err("a declined shape must be refused");
        assert!(
            matches!(err, RulesError::Refused { .. }),
            "{text} must be Refused, not Unresolvable - an Unresolvable \
                 falls through to the model author: {err}"
        );
        let message = err.to_string();
        assert!(message.contains(why), "{text}: missing reason: {message}");
        assert!(
            message.contains(alternative),
            "{text}: missing alternative: {message}"
        );
    }
}

/// The refusal must not eat the grammar next to it. `Wait until page
/// shows` is the nearest neighbour of the refused `until` form and is
/// real, documented grammar - a decline that swallowed it would break
/// every flow that waits for anything.
#[test]
fn the_refusal_does_not_swallow_its_nearest_neighbour() {
    plain("Wait until page shows Saved").expect("wait-until is real grammar");
    plain("Wait until page shows Saved within 30s").expect("with a bound too");
    // Nor the ordinary steps whose text happens to contain a keyword.
    plain(r#"Type Ada into the "Elsewhere" field"#).expect("'else' inside a word");
    plain(r#"Press the "Verify" button"#).expect("plain press");
    plain(r#"Click "Update between runs""#).expect("'between' inside a label");
}

#[test]
fn a_pointer_action_inside_a_frame_is_rejected_rather_than_silently_missing() {
    // These pointer actions have no trusted-click mechanism wired up
    // yet (unlike plain Click/Press, see the next test), so each can
    // only reach the frame as an UNTRUSTED event - an app checking
    // `isTrusted` does nothing and the step still passes,
    // release-without-effect. That must be a loud parse error, never a
    // green step.
    for text in [
        r#"Hover over the "Pay" in the iframe "checkout""#,
        r#"Double-click the "Pay" in the iframe "checkout""#,
        r#"Right-click the "Pay" in the iframe "checkout""#,
    ] {
        let err = plain(text).expect_err("a framed pointer action must be rejected");
        let message = err.to_string();
        assert!(message.contains("isTrusted"), "{text}: {message}");
        // The refusal must point at what DOES work, or it is a dead end.
        assert!(message.contains("Type"), "{text}: {message}");
    }
}

/// The other half of the same rule: an action that SETS AND VERIFIES a
/// value is allowed inside a frame, because it is performed through the
/// frame's own DOM and reads its own effect back. A step that did
/// nothing fails at the readback, so the false green the pointer
/// refusal exists to prevent cannot occur here.
#[test]
fn a_value_driving_action_inside_a_frame_is_allowed() {
    for text in [
        r#"Type Ada into the "Coupon" in the iframe "checkout""#,
        r#"Clear the "Coupon" field in the iframe "checkout""#,
        r#"Remember the "Total" in the iframe "checkout" as total"#,
        r#"Scroll the "css:body" in the iframe "checkout" to 147px"#,
    ] {
        plain(text).unwrap_or_else(|e| panic!("{text} must parse: {e}"));
    }
}

/// A framed plain Click / `Press … button` is allowed too, unlike the
/// pointer actions above: both dispatch a REAL trusted click at a
/// page-absolute point the driver computes for the frame's own
/// element, so `isTrusted` is true and an app checking it sees a
/// genuine click - not the release-without-effect the other pointer
/// actions are still refused over.
#[test]
fn a_framed_click_or_button_press_is_allowed() {
    for text in [
        r#"Click the "Pay" in the iframe "checkout""#,
        r#"Press the "Pay" button in the iframe "checkout""#,
    ] {
        plain(text).unwrap_or_else(|e| panic!("{text} must parse: {e}"));
    }
}

#[test]
fn a_frame_cannot_be_combined_with_another_scope_yet() {
    // One context per target: the nesting rule that already rejects
    // scope-in-scope covers frame-in-scope too, with the same message.
    let err = assert_step(
        r#"the "Amount" in the item containing "Invoice 4711" in the iframe "checkout" shows 50"#,
    )
    .expect_err("two scopes on one target");
    assert!(err.to_string().contains("cannot be nested"), "{err}");
}
