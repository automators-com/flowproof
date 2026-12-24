//! How recording and replay compare what was expected with what was read.

/// `scheme://host[:port]` of `url`, if it has a scheme.
pub fn url_origin(url: &str) -> Option<String> {
    let scheme_end = url.find("://")?;
    let rest = &url[scheme_end + 3..];
    let host_end = rest.find('/').unwrap_or(rest.len());
    Some(format!("{}{}", &url[..scheme_end + 3], &rest[..host_end]))
}

/// Absolutize `path` against `base`'s origin: `/settings` on
/// `http://host:3000/templates` → `http://host:3000/settings`. Full URLs
/// pass through unchanged.
pub fn absolute_url(path: &str, base: &str) -> String {
    if path.contains("://") {
        return path.to_string();
    }
    match url_origin(base) {
        Some(origin) if path.starts_with('/') => format!("{origin}{path}"),
        Some(origin) => format!("{origin}/{path}"),
        None => path.to_string(),
    }
}

/// Compare a live reading against a CAPTURED value, optionally offset by a
/// literal (`${captured.balance} - 100`).
///
/// Lives here beside [`numeric_value`] and [`url_matches`] so record and
/// replay share ONE implementation: two copies of a matcher drift, and a
/// drifted matcher is how a trace gets minted that cannot replay.
///
/// With no offset this is a text comparison with the same exact-then-ASCII
/// -case-insensitive ladder every `shows` assertion uses. With an offset
/// both sides are read as numbers, because "the balance dropped by 100" is
/// arithmetic and nothing else. `Err` names which side failed to parse, so
/// the failure says what to fix rather than just "no match".
pub fn capture_matches(captured: &str, offset: Option<f64>, actual: &str) -> Result<bool, String> {
    let Some(offset) = offset else {
        return Ok(text_contains(actual, captured));
    };
    let Some(base) = numeric_value(captured) else {
        return Err(format!(
            "the captured value '{captured}' is not numeric, so it cannot be offset"
        ));
    };
    let Some(seen) = numeric_value(actual) else {
        return Err(format!("the live text '{actual}' is not numeric"));
    };
    let expected = base + offset;
    // Decimal subtraction on f64 leaves representation noise (0.1 + 0.2),
    // and money is the whole point of this feature, so compare with a
    // relative epsilon rather than demanding bit equality.
    Ok((seen - expected).abs() <= 1e-6 * expected.abs().max(1.0))
}

/// Text as a user reads it, after removing browser/layout hint characters
/// that are not part of the visible label.
pub fn normalize_visible_text(text: &str) -> String {
    text.replace('\u{00ad}', "")
}

/// Substring match with the Unicode case-insensitive fallback rung: exact
/// first, lowercased only if that misses. Soft hyphens are layout hints, not
/// visible text, so both sides are compared after removing them. Widening-only,
/// so it can never turn a passing trace into a failing one.
pub fn text_contains(actual: &str, expected: &str) -> bool {
    let actual = normalize_visible_text(actual);
    let expected = normalize_visible_text(expected);
    actual.contains(&expected) || actual.to_lowercase().contains(&expected.to_lowercase())
}

/// [`text_contains`] for text that came from OCR: both sides lowercased,
/// whitespace collapsed, and punctuation stripped from the EDGES of each
/// word only. OCR drops a trailing comma and turns `!` into `l`, so
/// `Hello, Ada` must be found in `Hello Adal`; but punctuation INSIDE a
/// word is kept, so `$10.00` never matches `$1000` and `1,000` never
/// matches `1000`.
///
/// Then, for three characters or more, the same with spacing ignored and
/// glyphs OCR reads as one another folded on both sides (see [`ocr_fold`]):
/// OCR breaks text at its punctuation and reads a plain zero as `O`, and a
/// terminal's `1250,00` read `1250, OO`. Punctuation is still kept, so the
/// guarantees above hold. Widening-only, and only for the positive form -
/// the callers never consult it for `does not show`, an equality or a count.
pub fn ocr_text_contains(actual: &str, expected: &str) -> bool {
    fn loose(text: &str) -> String {
        ocr_fold(&normalize_visible_text(text))
            .split_whitespace()
            .map(|word| word.trim_matches(|c: char| c.is_ascii_punctuation()))
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    }
    fn squeezed(text: &str) -> String {
        let folded = ocr_fold(&normalize_visible_text(text));
        folded.split_whitespace().collect::<String>().to_lowercase()
    }
    let wanted = loose(expected);
    if wanted.is_empty() {
        return false;
    }
    if loose(actual).contains(&wanted) {
        return true;
    }
    let wanted = squeezed(expected);
    wanted.chars().count() >= 3 && squeezed(actual).contains(&wanted)
}

/// Glyphs OCR reads as one another, folded to one for comparing what OCR
/// read with what was meant, on both sides. Round shapes are one: a zero is
/// read as `O`, `o`, an `ö` - or `Ø` when slashed, as terminal fonts draw
/// it. Thin strokes are one: `1`, `I`, `l`, `i`, `|` (`Rolle` read
/// `Roiie`). Accents are dropped, as OCR drops them (`Kürzung` read
/// `Kurzung`), and `§` reads as `S`. Only for comparing: a reading is never
/// rewritten, and what is clicked is matched by vision's own, narrower
/// rules.
pub fn ocr_fold(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'Ø' | 'O' | 'o' | 'Ö' | 'ö' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'ò' | 'ó' | 'ô' | 'õ' => {
                '0'
            }
            'I' | 'l' | 'i' | '|' | 'Ì' | 'Í' | 'Î' | 'Ï' | 'ì' | 'í' | 'î' | 'ï' => '1',
            'Ä' | 'À' | 'Á' | 'Â' | 'Ã' | 'Å' => 'A',
            'ä' | 'à' | 'á' | 'â' | 'ã' | 'å' => 'a',
            'Ü' | 'Ù' | 'Ú' | 'Û' => 'U',
            'ü' | 'ù' | 'ú' | 'û' => 'u',
            'É' | 'È' | 'Ê' | 'Ë' => 'E',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'Ç' => 'C',
            'ç' => 'c',
            'Ñ' => 'N',
            'ñ' => 'n',
            '§' => 'S',
            other => other,
        })
        .collect()
}

/// Does `actual` (a full URL) satisfy a `page url` expectation?
///
/// Shared by record and replay - like [`numeric_value`] - because a URL
/// assertion that holds while recording must hold when replayed, and two
/// copies of a matcher drift (that is exactly how the round-3 field
/// migration produced traces that could not replay).
///
/// `exact = false` is `page url contains <text>`: a plain substring test
/// over the whole href.
///
/// `exact = true` is `page url is <expected>`, which is deliberately
/// path-shaped, because `cy.location("pathname").should("equal", "/signin")`
/// is the assertion people actually write:
///
/// - `expected` containing `://` compares against the WHOLE url, exactly;
/// - `expected` starting with `/` compares against the pathname, and
///   includes the query only when `expected` carries a `?`, the fragment
///   only when it carries a `#`. So `/orders` ignores `?page=2`, while
///   `/orders?page=2` does not;
/// - anything else compares against the whole url, exactly. There is no
///   guessing: an expectation that is neither a path nor a full URL is
///   most likely a mistake, and an exact comparison says so loudly.
pub fn url_matches(expected: &str, exact: bool, actual: &str) -> bool {
    if !exact {
        return actual.contains(expected);
    }
    if expected.contains("://") || !expected.starts_with('/') {
        return actual == expected;
    }
    let (want_query, want_hash) = (expected.contains('?'), expected.contains('#'));
    // Split the live URL into path / query / fragment without pulling in a
    // URL crate: after the scheme's `://`, the path starts at the first
    // `/`, and `?` / `#` bound it from the right.
    let after_scheme = match actual.find("://") {
        Some(i) => &actual[i + 3..],
        None => actual,
    };
    let from_path = match after_scheme.find('/') {
        Some(i) => &after_scheme[i..],
        // No path at all ("https://example.test") means the root.
        None => "/",
    };
    let hash_at = from_path.find('#');
    let without_hash = match hash_at {
        Some(i) => &from_path[..i],
        None => from_path,
    };
    let hash = hash_at.map(|i| &from_path[i..]).unwrap_or("");
    let query_at = without_hash.find('?');
    let path = match query_at {
        Some(i) => &without_hash[..i],
        None => without_hash,
    };
    let query = query_at.map(|i| &without_hash[i..]).unwrap_or("");
    let mut candidate = String::from(path);
    if want_query {
        candidate.push_str(query);
    }
    if want_hash {
        candidate.push_str(hash);
    }
    candidate == expected
}

pub fn numeric_value(text: &str) -> Option<f64> {
    text.split_whitespace().rev().find_map(|token| {
        // Grouping separators and a currency symbol are formatting, not
        // value: "$1,000.00" and "1000.00" are the same number, and the
        // motivating case for computed assertions is an account balance.
        // Widening only - a token that parsed before still parses to the
        // same number, so no passing assertion can start failing.
        let cleaned: String = token
            .chars()
            .filter(|c| !matches!(c, ',' | '$' | '€' | '£' | '¥' | '\u{a0}'))
            .collect();
        cleaned.parse::<f64>().ok()
    })
}

/// `attribute <name> is [not] <value>`: EXACT, case-SENSITIVE (attributes are
/// machine strings - no text ladder, no substring). An absent attribute never
/// equals a value, so the negative form passes when the attribute is missing
/// OR present with a different value. Shared by record and replay.
pub fn attribute_value_matches(expected: &str, negate: bool, actual: Option<&str>) -> bool {
    let eq = actual == Some(expected);
    if negate {
        !eq
    } else {
        eq
    }
}

/// How many times `expected` occurs in `text`, under the same widening the
/// count matcher applies: a nonzero case-sensitive count IS the count, and
/// the lowercased count is consulted only when the case-sensitive one found
/// nothing.
///
/// Shared so a count failure REPORTS the number the matcher COMPARED.
/// Record and replay both format their message from this, for the same
/// reason they already share `numeric_value` and `url_matches`: a diagnostic
/// that disagreed with the predicate would send a caller healing a trace
/// that is not broken.
pub fn text_occurrences(expected: &str, text: &str) -> usize {
    let expected = normalize_visible_text(expected);
    let text = normalize_visible_text(text);
    let sensitive = text.matches(&expected).count();
    if sensitive > 0 {
        sensitive
    } else {
        text.to_lowercase()
            .matches(&expected.to_lowercase())
            .count()
    }
}

// These tests live in `tests/unit/app/matching.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/app/matching.rs"]
mod tests;
