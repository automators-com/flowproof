//! Unit tests for `src/app/dialog.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::{verify_dialog, DialogArm, DialogDisposition, FiredDialog};

fn arm(disposition: DialogDisposition, message: Option<&str>) -> DialogArm {
    DialogArm {
        disposition,
        message: message.map(str::to_string),
        reply: None,
    }
}

fn fired(message: &str, accepted: bool) -> FiredDialog {
    FiredDialog {
        dialog_type: "confirm".into(),
        message: message.into(),
        accepted,
        reply: None,
    }
}

#[test]
fn a_dialog_with_the_wrong_message_quotes_both_messages() {
    let reason = verify_dialog(
        &arm(DialogDisposition::Accept, Some("Delete the order?")),
        Some(&fired("Leave this page?", true)),
    )
    .expect_err("the message differs");
    assert_eq!(
        reason,
        "the dialog said 'Leave this page?', which does not contain the declared \
         'Delete the order?'"
    );
}

#[test]
fn a_dialog_answered_the_other_way_says_which_way() {
    let dismissed = verify_dialog(
        &arm(DialogDisposition::Accept, None),
        Some(&fired("Delete?", false)),
    )
    .expect_err("it was dismissed");
    assert_eq!(
        dismissed,
        "the dialog was dismissed but the step declared accept"
    );
    let accepted = verify_dialog(
        &arm(DialogDisposition::Dismiss, None),
        Some(&fired("Delete?", true)),
    )
    .expect_err("it was accepted");
    assert_eq!(
        accepted,
        "the dialog was accepted but the step declared dismiss"
    );
}

#[test]
fn a_dialog_that_fired_as_declared_passes() {
    assert_eq!(
        verify_dialog(
            &arm(DialogDisposition::Dismiss, Some("Delete")),
            Some(&fired("Delete the order?", false)),
        ),
        Ok(())
    );
    assert_eq!(
        verify_dialog(&arm(DialogDisposition::Accept, None), None),
        Err("the declared dialog did not open".to_string())
    );
}
