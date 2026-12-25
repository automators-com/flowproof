//! How a JavaScript dialog is answered, and the check that it was.

/// How a declared JavaScript dialog (`alert`/`confirm`/`prompt`/
/// `beforeunload`) is answered, folded into the action that triggers it. A
/// JS dialog blocks JS synchronously, so it cannot be a step AFTER the
/// trigger: the disposition is armed BEFORE the trigger dispatches, and a
/// one-shot listener responds the instant the dialog opens. Web-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogArm {
    pub disposition: DialogDisposition,
    /// Recorded message text, matched `contains`. `None` = match any
    /// message (the bare `dismissing the dialog` / `accepting the dialog`
    /// forms).
    pub message: Option<String>,
    /// Prompt reply supplied on accept. Authored input like `TypeText.text`:
    /// a `${VAR}` reference resolves at execution, so only the reference ever
    /// travels in the trace. `None` for a plain accept/dismiss.
    pub reply: Option<String>,
}

/// Accept (press OK, supplying any prompt reply) or dismiss (press Cancel /
/// close) a JavaScript dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogDisposition {
    Accept,
    Dismiss,
}

/// What a dialog listener observed and did - the material a post-condition
/// reads. Captured on the event-listener thread the instant the dialog
/// opens (the message IS the assertion), so a declared dialog that never
/// opens leaves `None` and fails its step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiredDialog {
    /// `alert` | `confirm` | `prompt` | `beforeunload`.
    pub dialog_type: String,
    pub message: String,
    /// `true` = accepted (OK), `false` = dismissed (Cancel).
    pub accepted: bool,
    /// The reply actually supplied to a prompt, if any.
    pub reply: Option<String>,
}

/// Verify a DECLARED dialog fired exactly as the step recorded: it opened,
/// its message contains the recorded text, and it was handled with the
/// recorded disposition. `Err(reason)` fails the step (parallel to
/// `set_checked` verifying its state took). A no-fire is a failure, not a
/// pass: a declared dialog that does not open is a broken flow.
pub fn verify_dialog(expected: &DialogArm, fired: Option<&FiredDialog>) -> Result<(), String> {
    let Some(fired) = fired else {
        return Err("the declared dialog did not open".to_string());
    };
    if let Some(message) = &expected.message {
        if !fired.message.contains(message.as_str()) {
            return Err(format!(
                "the dialog said '{}', which does not contain the declared '{}'",
                fired.message, message
            ));
        }
    }
    let want_accept = matches!(expected.disposition, DialogDisposition::Accept);
    if fired.accepted != want_accept {
        return Err(format!(
            "the dialog was {} but the step declared {}",
            if fired.accepted {
                "accepted"
            } else {
                "dismissed"
            },
            if want_accept { "accept" } else { "dismiss" },
        ));
    }
    Ok(())
}

// These tests live in `tests/unit/app/dialog.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/app/dialog.rs"]
mod tests;
