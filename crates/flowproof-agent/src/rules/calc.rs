//! Calculator shorthand: digits and operator words.

use super::*;

fn digit_button(c: char) -> Option<(String, String)> {
    if let Some(d) = c.to_digit(10) {
        const NAMES: [&str; 10] = [
            "Zero", "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine",
        ];
        Some((format!("num{d}Button"), NAMES[d as usize].to_string()))
    } else if c == '.' {
        Some(("decimalSeparatorButton".into(), "Decimal separator".into()))
    } else {
        None
    }
}

fn operator_button(word: &str) -> Option<(&'static str, &'static str)> {
    match word {
        "plus" | "add" => Some(("plusButton", "Plus")),
        "minus" | "subtract" => Some(("minusButton", "Minus")),
        "times" | "multiply" => Some(("multiplyButton", "Multiply by")),
        "divide" => Some(("divideButton", "Divide by")),
        "equals" | "equal" => Some(("equalButton", "Equals")),
        "clear" => Some(("clearButton", "Clear")),
        _ => None,
    }
}

pub(super) fn resolve(step: &SpecStep) -> Result<Vec<ResolvedAction>, RulesError> {
    match step {
        SpecStep::Plain(text) => resolve_plain(text),
        // App sugar first, then the shared provenance-agnostic grammar
        // (surface / field-value / element-scoped / visibility forms).
        SpecStep::Assert { assert } => resolve_assert(assert)
            .map(|a| vec![a])
            .or_else(|sugar_err| assertions::resolve(assert).map_err(|_| sugar_err)),
        // Out-of-band steps are dispatched before app resolution.
        other => Err(unresolvable(&other.intent(), "handled before app dispatch")),
    }
}

/// Sugar first (`Type <digits>`, `Press <key word>`), then the shared
/// action grammar through UIA — the same fallback order the assertions
/// use. `Press the "Square root" button`, `Click "History"` and
/// `Press Ctrl+H` were inexpressible while the sugar was the whole
/// vocabulary (#67).
fn resolve_plain(text: &str) -> Result<Vec<ResolvedAction>, RulesError> {
    let trimmed = text.trim();
    match resolve_sugar(trimmed) {
        Some(result) => result.or_else(|sugar_err| {
            // A sugar prefix matched but didn't parse as calculator
            // sugar. When the generic grammar can't make sense of it
            // either, the sugar error names the likelier intent here.
            windows::resolve_plain(text).map_err(|_| sugar_err)
        }),
        None => windows::resolve_plain(text),
    }
}

/// The calculator's own vocabulary. `None` = no sugar prefix matched;
/// `Some(Err)` = a prefix matched but the rest wasn't valid sugar (the
/// caller gives the generic grammar its chance before reporting).
fn resolve_sugar(trimmed: &str) -> Option<Result<Vec<ResolvedAction>, RulesError>> {
    if let Some(rest) = strip_prefix_ci(trimmed, "type ") {
        let value = rest.trim();
        if value.is_empty() {
            return Some(Err(unresolvable(trimmed, "nothing to type")));
        }
        let mut actions = Vec::new();
        for c in value.chars() {
            let Some((automation_id, label)) = digit_button(c) else {
                return Some(Err(unresolvable(
                    trimmed,
                    format!("'{c}' is not a digit or decimal point"),
                )));
            };
            actions.push(ResolvedAction::Press {
                target: Target::AutomationId(automation_id),
                label,
                dialog: None,
            });
        }
        return Some(Ok(actions));
    }

    if let Some(rest) = strip_prefix_ci(trimmed, "press ") {
        let word = rest.trim().to_lowercase();
        return Some(match operator_button(&word) {
            Some((automation_id, label)) => Ok(vec![ResolvedAction::Press {
                target: Target::id(automation_id),
                label: label.into(),
                dialog: None,
            }]),
            None => Err(unresolvable(
                trimmed,
                format!("unknown calculator key '{word}'"),
            )),
        });
    }

    None
}

fn resolve_assert(text: &str) -> Result<ResolvedAction, RulesError> {
    let trimmed = text.trim();
    if let Some(rest) = strip_prefix_ci(trimmed, "display shows ") {
        let expected = rest.trim();
        if expected.is_empty() {
            return Err(unresolvable(trimmed, "no expected value"));
        }
        return Ok(ResolvedAction::AssertText {
            target: Target::id(CALC_DISPLAY_ID),
            expected: expected.to_string(),
            matcher: TextMatch::NumericEquals,
            timeout_ms: ASSERT_TIMEOUT_MS,
        });
    }
    Err(unresolvable(trimmed, "expected 'display shows <value>'"))
}
