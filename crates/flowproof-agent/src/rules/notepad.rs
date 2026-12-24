//! Notepad shorthand: bare typing goes to the document.

use super::*;

pub(super) fn resolve(step: &SpecStep) -> Result<Vec<ResolvedAction>, RulesError> {
    match step {
        SpecStep::Plain(text) => {
            let trimmed = text.trim();
            if let Some(rest) = strip_prefix_ci(trimmed, "type ") {
                let value = rest.trim();
                if value.is_empty() {
                    return Err(unresolvable(trimmed, "nothing to type"));
                }
                // The targeted form (`Type … into the "<label>" field`)
                // is the shared grammar's: a Find dialog's field is not
                // the document. Prose that merely CONTAINS "into the"
                // won't parse as that form and stays literal.
                if rfind_ci(rest, " into the ").is_some() {
                    if let Ok(actions) = windows::resolve_plain(text) {
                        return Ok(actions);
                    }
                }
                // Bare `Type <text>` addresses the document, as always.
                return Ok(vec![ResolvedAction::TypeText {
                    target: Target::id(NOTEPAD_EDITOR_ID),
                    text: value.to_string(),
                }]);
            }
            // Everything else is the shared action grammar through UIA
            // (#67): `Press the "Save" button`, `Click "File"`,
            // `Press Ctrl+S`, ordinals, `id:` targets.
            windows::resolve_plain(text)
        }
        SpecStep::Assert { assert } => {
            let trimmed = assert.trim();
            if let Some(rest) = strip_prefix_ci(trimmed, "document contains ") {
                let expected = rest.trim();
                if expected.is_empty() {
                    return Err(unresolvable(trimmed, "no expected text"));
                }
                return Ok(vec![ResolvedAction::AssertText {
                    target: Target::id(NOTEPAD_EDITOR_ID),
                    expected: expected.to_string(),
                    matcher: TextMatch::Contains,
                    timeout_ms: ASSERT_TIMEOUT_MS,
                }]);
            }
            // Shared grammar: negatives, counts, field values, presence
            // — the engine evaluates them on UIA like anywhere else.
            assertions::resolve(trimmed)
        }
        // Out-of-band steps are dispatched before app resolution.
        other => Err(unresolvable(&other.intent(), "handled before app dispatch")),
    }
}
