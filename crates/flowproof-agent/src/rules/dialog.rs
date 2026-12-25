//! The dialog suffix folded onto the action that opens the dialog.

use super::*;

/// Split an optional dialog suffix off a trigger action's tail. The suffix
/// is a comma clause folded onto the action that triggers the dialog, since
/// a JS dialog blocks synchronously and cannot be a step AFTER the trigger:
///
/// ```text
/// , accepting the "<message>" dialog     (accept, message matched `contains`)
/// , accepting the dialog                 (accept, match any message)
/// , dismissing the "<message>" dialog    (dismiss, message matched `contains`)
/// , dismissing the dialog                (dismiss, match any message)
/// , answering the prompt with "<text>"   (accept a prompt + supply reply)
/// ```
///
/// The clause always begins at a comma, AFTER any scope phrase, so this runs
/// first and hands the target half (without the clause) to `split_scope`.
pub(super) fn split_dialog<'a>(
    step: &str,
    tail: &'a str,
) -> Result<
    (
        Option<flowproof_trace::format::Dialog>,
        std::borrow::Cow<'a, str>,
    ),
    RulesError,
> {
    // Find the first comma that introduces a dialog keyword; everything from
    // there is the clause, everything before is the target half.
    let markers = ["accepting", "dismissing", "answering"];
    let mut split_at = None;
    for (idx, _) in tail.match_indices(',') {
        let after = tail[idx + 1..].trim_start();
        if markers.iter().any(|m| starts_with_word_ci(after, m)) {
            split_at = Some(idx);
            break;
        }
    }
    let Some(idx) = split_at else {
        return Ok((None, std::borrow::Cow::Borrowed(tail)));
    };
    let clause = tail[idx + 1..].trim();
    let dialog = parse_dialog_clause(step, clause)?;
    Ok((
        Some(dialog),
        std::borrow::Cow::Owned(tail[..idx].trim().to_string()),
    ))
}

/// Parse the dialog clause (the text after the introducing comma).
pub(super) fn parse_dialog_clause(
    step: &str,
    clause: &str,
) -> Result<flowproof_trace::format::Dialog, RulesError> {
    use flowproof_trace::format::{Dialog, DialogDisposition};
    let dialog = |disposition, message, reply| Dialog {
        disposition,
        message,
        match_mode: "contains".to_string(),
        reply,
    };
    let near_miss = || {
        unresolvable(
            step,
            "expected a dialog suffix: 'accepting [the \"<message>\"] dialog', \
             'dismissing [the \"<message>\"] dialog', or 'answering the prompt with \"<text>\"'",
        )
    };
    if let Some(rest) = strip_prefix_ci(clause, "accepting") {
        let message = parse_dialog_message(step, rest)?;
        return Ok(dialog(DialogDisposition::Accept, message, None));
    }
    if let Some(rest) = strip_prefix_ci(clause, "dismissing") {
        let message = parse_dialog_message(step, rest)?;
        return Ok(dialog(DialogDisposition::Dismiss, message, None));
    }
    if let Some(rest) = strip_prefix_ci(clause, "answering") {
        // `answering the prompt with "<text>"` implies accept + reply.
        let rest = strip_prefix_ci(rest.trim_start(), "the prompt with ").ok_or_else(near_miss)?;
        let quoted = rest.trim_start().strip_prefix('"').ok_or_else(near_miss)?;
        let (text, tail) = quoted_label(quoted).ok_or_else(near_miss)?;
        if !tail.trim().is_empty() {
            return Err(near_miss());
        }
        return Ok(dialog(
            DialogDisposition::Accept,
            None,
            Some(text.to_string()),
        ));
    }
    Err(near_miss())
}

/// Parse the `the ["<message>" ]dialog` tail of an accept/dismiss clause.
/// `None` = the bare `the dialog` form (match any message).
pub(super) fn parse_dialog_message(step: &str, rest: &str) -> Result<Option<String>, RulesError> {
    let near_miss = || {
        unresolvable(
            step,
            "expected 'the \"<message>\" dialog' or 'the dialog' after \
             accepting/dismissing",
        )
    };
    let rest = strip_prefix_ci(rest.trim_start(), "the ").ok_or_else(near_miss)?;
    let rest = rest.trim();
    if rest.eq_ignore_ascii_case("dialog") {
        return Ok(None);
    }
    let quoted = rest.strip_prefix('"').ok_or_else(near_miss)?;
    let (message, tail) = quoted_label(quoted).ok_or_else(near_miss)?;
    if !tail.trim().eq_ignore_ascii_case("dialog") {
        return Err(near_miss());
    }
    Ok(Some(message.to_string()))
}

// These tests live in `tests/unit/rules/dialog.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/rules/dialog.rs"]
mod tests;
