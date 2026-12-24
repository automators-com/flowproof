//! Step shapes the rules recognise and refuse on purpose.

use super::*;

pub(super) fn refused(step: &str, reason: impl Into<String>) -> RulesError {
    RulesError::Refused {
        step: step.to_string(),
        reason: reason.into(),
    }
}

/// The shapes the grammar recognises in order to REFUSE them, each with the
/// reason and the thing to write instead.
///
/// Every one of these is a decision that already exists — in `CHARTER.md`,
/// in `internal/design.md`, or in this file's own comments. What did not exist
/// was anything that made the decision hold: an unparseable step falls
/// through to the model author, which grounds it into *some* recording, and
/// a recording is exactly what a decline is supposed to prevent. Silence is
/// the one response a refusal cannot afford.
///
/// Matched on the step's own text before any parsing, so a declined shape
/// cannot be reached by a spelling the parser happens to accept.
pub(super) const DECLINED_SHAPES: &[(&str, &str)] = &[
    (
        "loop",
        "repetition is a block, not a step: write `repeat:` with an `until:` condition \
         and a `max:` bound, whose passes are expanded while recording so the trace \
         still holds what happened rather than a program that decides what to do - a \
         loop written inside a step could not be expanded, because by the time the \
         step's own text is parsed there is nothing left to expand it into",
    ),
    (
        "conditional",
        "a branch is a block, not a step: write `when: <condition>` with `steps:` under \
         it, and the condition is read once while recording so the trace holds the \
         branch that was actually taken - if the two branches are two different things \
         to prove, they are still two flows",
    ),
    (
        "regex",
        "a capture reads an element's whole text; there is no pattern extraction, \
         because a regex in the grammar is a second language inside the first - give \
         the value its own element, or assert against the text you can see",
    ),
    (
        "between",
        "extracting the text between two markers is pattern matching by another name \
         (see the regex refusal) - 'Remember the \"<target>\" as <name>' reads a whole \
         element, which is the unit a page actually renders",
    ),
    (
        "date",
        "there is no date expression: computed against the wall clock a flow means \
         something different every day, and computed against a pinned 'browser.clock' \
         it is a constant you can write by hand - pin the clock and type the literal",
    ),
    (
        "nohover",
        "an action that skips the pointer dispatches an event no user could produce, so \
         a flow that passes with it does not describe anything a person can do - \
         'Click' already moves the pointer and is what a user does",
    ),
];

/// Recognise a declined shape from the step text alone.
///
/// Deliberately narrow: each pattern needs a keyword that only appears in
/// the declined form, because a false positive here refuses a step someone
/// legitimately wrote. `until` is the exception worth naming - it is real
/// grammar in `Wait until page shows`, so that form is excluded first
/// rather than matched loosely.
pub(super) fn declined_shape(step: &str) -> Option<&'static str> {
    let lower = step.trim().to_ascii_lowercase();
    let key = if lower.starts_with("wait until") || lower.starts_with("wait  until") {
        // Real grammar, and the nearest neighbour of the refused form.
        return None;
    } else if lower.contains(" until ") || lower.starts_with("while ") || lower.contains(" while ")
    {
        "loop"
    } else if lower.starts_with("if ") || lower.contains(" otherwise ") || lower.contains(" else ")
    {
        "conditional"
    } else if lower.contains("matching /")
        || lower.contains(" matching regex")
        || lower.contains("regex")
    {
        "regex"
    } else if lower.contains("the text between ") || lower.contains(" between \"") {
        "between"
    } else if lower.contains("${date:") || lower.contains("{date[") {
        "date"
    } else if lower.contains("without hovering") || lower.contains("without the pointer") {
        "nohover"
    } else {
        return None;
    };
    DECLINED_SHAPES
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, reason)| *reason)
}
