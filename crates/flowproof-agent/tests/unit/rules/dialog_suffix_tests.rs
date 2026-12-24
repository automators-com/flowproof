//! Unit tests for `src/rules.rs`. Compiled as that file's `dialog_suffix_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;
use flowproof_trace::format::DialogDisposition;

fn plain(text: &str) -> Result<Vec<ResolvedAction>, RulesError> {
    resolve_step("web", &SpecStep::Plain(text.to_string()))
}

fn dialog_of(text: &str) -> flowproof_trace::format::Dialog {
    let actions = plain(text).expect("parses");
    action_dialog(&actions[0])
        .expect("carries a dialog")
        .clone()
}

/// `accepting the "<msg>" dialog` on a Click: accept, message matched
/// `contains`, no reply.
#[test]
fn click_accepting_with_message() {
    let dialog = dialog_of(r#"Click "Delete", accepting the "Are you sure?" dialog"#);
    assert_eq!(dialog.disposition, DialogDisposition::Accept);
    assert_eq!(dialog.message.as_deref(), Some("Are you sure?"));
    assert_eq!(dialog.match_mode, "contains");
    assert_eq!(dialog.reply, None);
    // The target half still parses to the plain click.
    assert!(matches!(
        plain(r#"Click "Delete", accepting the "Are you sure?" dialog"#).as_deref(),
        Ok([ResolvedAction::Press { target: Target::Text(t), .. }]) if t == "Delete"
    ));
}

/// `dismissing the dialog`: dismiss, no message (match any), no reply.
#[test]
fn click_dismissing_bare() {
    let dialog = dialog_of(r#"Click "Cancel", dismissing the dialog"#);
    assert_eq!(dialog.disposition, DialogDisposition::Dismiss);
    assert_eq!(dialog.message, None);
    assert_eq!(dialog.reply, None);
}

/// `dismissing the "<msg>" dialog`: dismiss WITH a matched message.
#[test]
fn click_dismissing_with_message() {
    let dialog = dialog_of(r#"Click "Cancel", dismissing the "Discard changes?" dialog"#);
    assert_eq!(dialog.disposition, DialogDisposition::Dismiss);
    assert_eq!(dialog.message.as_deref(), Some("Discard changes?"));
}

/// `answering the prompt with "<text>"` implies accept + reply, no
/// message. The reply is stored verbatim (a `${VAR}` ref travels, not a
/// value).
#[test]
fn press_button_answering_prompt() {
    let dialog = dialog_of(r#"Press the "Rename" button, answering the prompt with "New name""#);
    assert_eq!(dialog.disposition, DialogDisposition::Accept);
    assert_eq!(dialog.message, None);
    assert_eq!(dialog.reply.as_deref(), Some("New name"));
    let ref_dialog =
        dialog_of(r#"Press the "Rename" button, answering the prompt with "${NEW_NAME}""#);
    assert_eq!(ref_dialog.reply.as_deref(), Some("${NEW_NAME}"));
}

/// The suffix rides on every trigger, and composes with the scope suffix.
#[test]
fn suffix_on_every_trigger_and_scoped() {
    for step in [
        r#"Right-click "Row", dismissing the dialog"#,
        r#"Double-click "Row", accepting the dialog"#,
        r#"Hover over "Row", accepting the dialog"#,
    ] {
        assert!(
            action_dialog(&plain(step).expect("parses")[0]).is_some(),
            "no dialog on: {step}"
        );
    }
    // Scope suffix + dialog suffix together: the scoped target survives.
    let actions =
        plain(r#"Click the "Pay" in the item containing "Invoice 4711", accepting the dialog"#)
            .expect("parses");
    assert!(matches!(
        actions[0],
        ResolvedAction::Press {
            target: Target::Scoped { .. },
            ..
        }
    ));
    assert!(action_dialog(&actions[0]).is_some());
}

/// A malformed dialog clause is a parse error naming the forms, not a
/// silently dropped suffix.
#[test]
fn malformed_dialog_clause_is_an_error() {
    let err = plain(r#"Click "Delete", accepting the box"#).expect_err("not 'dialog'");
    assert!(err.to_string().contains("dialog"), "{err}");
}

/// A trigger with no suffix carries no dialog: the common case stays
/// exactly as before.
#[test]
fn no_suffix_no_dialog() {
    assert_eq!(
        action_dialog(&plain(r#"Click "Delete""#).expect("parses")[0]),
        None
    );
}
