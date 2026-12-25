//! Small string helpers the grammars share.

use super::*;

/// Parse a leading `"quoted label"` off `rest`, returning (label, tail).
pub(super) fn quoted_label(rest: &str) -> Option<(&str, &str)> {
    let end = rest.find('"')?;
    let label = &rest[..end];
    (!label.is_empty()).then_some((label, rest[end + 1..].trim()))
}

/// Parse a trailing `within <N>s` / `within <N> seconds` qualifier off a
/// step, returning (rest, timeout override).
pub(super) fn split_within(text: &str) -> (&str, Option<u64>) {
    // rfind_ci returns indices valid in `text` itself — never positions
    // from a lowercased copy, whose byte offsets can differ.
    let Some(pos) = rfind_ci(text, " within ") else {
        return (text, None);
    };
    let qualifier = text[pos + " within ".len()..].trim().to_lowercase();
    let qualifier = qualifier.as_str();
    let digits = qualifier
        .strip_suffix(" seconds")
        .or_else(|| qualifier.strip_suffix(" second"))
        .or_else(|| qualifier.strip_suffix("sec"))
        .or_else(|| qualifier.strip_suffix('s'))
        .map(str::trim)
        .unwrap_or(qualifier);
    match digits.parse::<u64>() {
        Ok(seconds) if seconds > 0 => (text[..pos].trim_end(), Some(seconds * 1000)),
        _ => (text, None),
    }
}

/// Parse `"A", "B" and "C"` into its items.
///
/// Only the QUOTES delimit. Splitting on `,` or ` and ` would break the
/// moment an option reads "Rock, Paper and Scissors", which is ordinary app
/// text, and the break would be silent - three options selected where one
/// was meant. Separators between quoted items are skipped, not parsed.
pub(super) fn quoted_list(step: &str, text: &str) -> Result<Vec<String>, RulesError> {
    let mut items = Vec::new();
    let mut rest = text.trim();
    while let Some(after_open) = rest.strip_prefix('"') {
        let Some((item, tail)) = quoted_label(after_open) else {
            return Err(unresolvable(step, "an option is missing its closing quote"));
        };
        if item.is_empty() {
            return Err(unresolvable(step, "an option name may not be empty"));
        }
        items.push(item.to_string());
        // Whatever sits between two quoted items is a separator - `,`,
        // `and`, or both - and none of it is part of an option name.
        rest = tail
            .trim_start()
            .trim_start_matches(',')
            .trim_start()
            .trim_start_matches("and")
            .trim_start();
    }
    if !rest.is_empty() {
        return Err(unresolvable(
            step,
            "every option in a list must be quoted, because option text can \
             itself contain a comma or the word 'and'",
        ));
    }
    if items.len() < 2 {
        return Err(unresolvable(
            step,
            "a quoted list needs at least two options; to select one, write it \
             unquoted - 'Select Admin from the \"Role\" field'",
        ));
    }
    Ok(items)
}

/// Case-insensitively strip an ASCII `prefix`, returning the rest of the
/// ORIGINAL string (case preserved). Boundary-safe: `get` returns None
/// when the cut would split a multibyte char, and an ASCII prefix cannot
/// match across one — so "no match" is the correct answer, never a panic.
pub(super) fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// Case-insensitively strip an ASCII `suffix`, returning the front of the
/// ORIGINAL string (case preserved). Boundary-safe like `strip_prefix_ci`:
/// `text.len() - suffix.len()` is a byte offset that can land inside a
/// multibyte char (`4 × 5=20` with suffix ` times`), which must mean "no
/// match", not a slice panic — the 0.2.3 escape.
pub(super) fn strip_suffix_ci<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let split = text.len().checked_sub(suffix.len())?;
    let tail = text.get(split..)?;
    tail.eq_ignore_ascii_case(suffix).then(|| &text[..split])
}

/// Drop ONE leading role noun (`field`, `button`, `link`, `dropdown`,
/// `checkbox`) from an assert tail when what follows is exactly a
/// visibility/enabled/empty state, so `the "Username" field is visible`
/// resolves like `the "Username" is visible`. The noun is dropped, not
/// enforced: it never changes which element resolves. `checkbox is
/// checked` is untouched (`is checked` is not in this tail set), so that
/// noun stays required and load-bearing.
/// The nouns a `Click` may name after its quoted label. Dropped, like
/// [`strip_role_noun`]'s: what resolves is the label.
pub(super) fn is_click_noun(tail: &str) -> bool {
    ["button", "link", "tab", "key", "icon"]
        .iter()
        .any(|noun| tail.eq_ignore_ascii_case(noun))
}

pub(super) fn strip_role_noun(tail: &str) -> &str {
    const NOUNS: [&str; 5] = ["field", "button", "link", "dropdown", "checkbox"];
    const STATE_TAILS: [&str; 6] = [
        "is visible",
        "is not visible",
        "is enabled",
        "is disabled",
        "is empty",
        "is not empty",
    ];
    for noun in NOUNS {
        if let Some(rest) = strip_prefix_ci(tail, &format!("{noun} ")) {
            let rest = rest.trim_start();
            if STATE_TAILS.iter().any(|t| rest.eq_ignore_ascii_case(t)) {
                return rest;
            }
        }
    }
    tail
}

/// Byte index of the last case-insensitive occurrence of ASCII `needle`
/// in `text`, ALWAYS valid for slicing `text` itself. The
/// `text.to_lowercase().find(…)` idiom is the sibling of the slice-panic
/// bug: lowercasing can change byte lengths (e.g. 'İ' grows), so an index
/// found in the copy is not an index into the original.
pub(super) fn rfind_ci(text: &str, needle: &str) -> Option<usize> {
    ci_positions(text, needle).last()
}

pub(super) fn ci_positions<'a>(text: &'a str, needle: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.char_indices().map(|(i, _)| i).filter(move |&i| {
        text.get(i..i + needle.len())
            .is_some_and(|window| window.eq_ignore_ascii_case(needle))
    })
}

/// Parse an optional leading 1-based ordinal (`2nd `, `3rd `, `10th `)
/// off `rest`, returning it with the remainder.
pub(super) fn split_ordinal(rest: &str) -> (Option<u32>, &str) {
    let Some((word, tail)) = rest.split_once(' ') else {
        return (None, rest);
    };
    let digits = word
        .strip_suffix("st")
        .or_else(|| word.strip_suffix("nd"))
        .or_else(|| word.strip_suffix("rd"))
        .or_else(|| word.strip_suffix("th"));
    match digits.map(str::parse::<u32>) {
        Some(Ok(n)) if n >= 1 => (Some(n), tail.trim_start()),
        _ => (None, rest),
    }
}

/// Whether `text` starts with `word` (ASCII case-insensitive) as a whole
/// word - the next char must be whitespace or the end, so `answering` never
/// matches a longer accidental prefix.
pub(super) fn starts_with_word_ci(text: &str, word: &str) -> bool {
    strip_prefix_ci(text, word)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

// These tests live in `tests/unit/rules/text.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/rules/text.rs"]
mod tests;
