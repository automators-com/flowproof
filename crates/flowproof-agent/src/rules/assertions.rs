//! The check grammar every app shares: what an `assert` step means.

use super::*;

/// Parse a trailing occurrence count (`… 2 times`) off an expectation.
fn split_count(text: &str) -> (&str, Option<u64>) {
    let stripped = strip_suffix_ci(text, " times").or_else(|| strip_suffix_ci(text, " time"));
    let Some(stripped) = stripped else {
        return (text, None);
    };
    match stripped.rsplit_once(' ') {
        Some((rest, digits)) => match digits.parse::<u64>() {
            Ok(n) => (rest.trim_end(), Some(n)),
            Err(_) => (text, None),
        },
        None => (text, None),
    }
}

/// All forms auto-wait and accept a trailing `within <N>s`. Every form
/// starts with a plain word — a YAML scalar cannot START with a double
/// quote, so quoted targets always follow `the `:
///   page shows <text>                       (the whole surface)
///   page shows <text> <N> times             (occurrences of the TEXT)
///   page does not show <text>
///   the "<label>"|<id> field contains <text>
///   the "<text-or-css:sel>" shows <text>
///   the "<text-or-css:sel>" is visible | is not visible
pub(super) fn resolve(text: &str) -> Result<Vec<ResolvedAction>, RulesError> {
    let trimmed = text.trim();
    let (trimmed, timeout) = split_within(trimmed);
    let timeout_ms = timeout.unwrap_or(ASSERT_TIMEOUT_MS);

    // `the page shows X` reads as naturally as `page shows X` — accept
    // the article rather than teaching people the one true spelling.
    let trimmed = strip_prefix_ci(trimmed, "the page ")
        .map(|rest| format!("page {rest}"))
        .map(std::borrow::Cow::Owned)
        .unwrap_or(std::borrow::Cow::Borrowed(trimmed));
    let trimmed = trimmed.as_ref();

    // `page url is <expected>` / `page url contains <text>`. Checked
    // BEFORE `page shows`, and both auto-wait like every other
    // assertion: an SPA redirect lands asynchronously, so a
    // non-waiting URL assert would be the grammar's only racy form.
    if let Some(rest) = strip_prefix_ci(trimmed, "page url is ") {
        let expected = rest.trim();
        if expected.is_empty() {
            return Err(unresolvable(trimmed, "no expected url"));
        }
        return Ok(vec![ResolvedAction::AssertText {
            target: Target::Surface,
            expected: expected.to_string(),
            matcher: TextMatch::UrlEquals,
            timeout_ms,
        }]);
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "page url contains ") {
        let expected = rest.trim();
        if expected.is_empty() {
            return Err(unresolvable(trimmed, "no expected url"));
        }
        return Ok(vec![ResolvedAction::AssertText {
            target: Target::Surface,
            expected: expected.to_string(),
            matcher: TextMatch::UrlContains,
            timeout_ms,
        }]);
    }

    // `cookie "<name>" exists|is httpOnly|is secure|is persistent`.
    // Surface-scoped like the url pair, and auto-waiting for the same
    // reason: a cookie lands with a login RESPONSE, which races the
    // navigation the step just made.
    if let Some(rest) = strip_prefix_ci(trimmed, "cookie ") {
        let quoted = rest.trim_start().strip_prefix('"').ok_or_else(|| {
            unresolvable(
                trimmed,
                "a cookie must be named: `cookie \"<name>\" is httpOnly`",
            )
        })?;
        let (name, tail) = quoted_label(quoted)
            .ok_or_else(|| unresolvable(trimmed, "unterminated cookie name"))?;
        let tail = tail.trim();
        let fact = if tail.eq_ignore_ascii_case("exists") {
            CookieFact::Exists
        } else if tail.eq_ignore_ascii_case("is httponly") {
            CookieFact::HttpOnly
        } else if tail.eq_ignore_ascii_case("is secure") {
            CookieFact::Secure
        } else if tail.eq_ignore_ascii_case("is persistent") {
            CookieFact::Persistent
        } else {
            // Naming the forms matters more than usual here: the one
            // people reach for first is a VALUE comparison, which this
            // grammar refuses on purpose.
            return Err(unresolvable(
                trimmed,
                "expected `cookie \"<name>\" exists`, `is httpOnly`, `is secure`, or \
                     `is persistent`. A cookie's VALUE cannot be asserted: it is a \
                     credential, and flowproof never puts one in a trace or a failure",
            ));
        };
        if name.trim().is_empty() {
            return Err(unresolvable(trimmed, "no cookie name"));
        }
        return Ok(vec![ResolvedAction::AssertText {
            target: Target::Surface,
            expected: name.to_string(),
            matcher: TextMatch::Cookie(fact),
            timeout_ms,
        }]);
    }

    // `page title is <expected>` / `page title contains <text>`, the
    // document-title siblings of the url pair. They auto-wait for the
    // same reason: an SPA sets `document.title` after the route
    // commits, so a single read would be racy by construction.
    if let Some(rest) = strip_prefix_ci(trimmed, "page title is ") {
        let expected = rest.trim();
        if expected.is_empty() {
            return Err(unresolvable(trimmed, "no expected title"));
        }
        return Ok(vec![ResolvedAction::AssertText {
            target: Target::Surface,
            expected: expected.to_string(),
            matcher: TextMatch::TitleEquals,
            timeout_ms,
        }]);
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "page title contains ") {
        let expected = rest.trim();
        if expected.is_empty() {
            return Err(unresolvable(trimmed, "no expected title"));
        }
        return Ok(vec![ResolvedAction::AssertText {
            target: Target::Surface,
            expected: expected.to_string(),
            matcher: TextMatch::TitleContains,
            timeout_ms,
        }]);
    }

    if let Some(rest) = strip_prefix_ci(trimmed, "page shows ") {
        let (expected, count) = split_count(rest.trim());
        if expected.is_empty() {
            return Err(unresolvable(trimmed, "no expected text"));
        }
        let matcher = match count {
            Some(n) => TextMatch::CountEquals(n),
            None => TextMatch::Contains,
        };
        return Ok(vec![ResolvedAction::AssertText {
            target: Target::Surface,
            expected: expected.to_string(),
            matcher,
            timeout_ms,
        }]);
    }

    if let Some(rest) = strip_prefix_ci(trimmed, "page does not show ") {
        let expected = rest.trim();
        if expected.is_empty() {
            return Err(unresolvable(trimmed, "no expected text"));
        }
        return Ok(vec![ResolvedAction::AssertText {
            target: Target::Surface,
            expected: expected.to_string(),
            matcher: TextMatch::NotContains,
            timeout_ms,
        }]);
    }

    // `the …` forms. After the optional ordinal and quoted target the
    // tail dispatches:
    //   the "<label>" field contains <text>    (input VALUE)
    //   the <id> field contains <text>         (native id: DOM id / UIA)
    //   the "<target>" shows <text>            (element-scoped contains)
    //   the "<target>" is visible | is not visible
    if let Some(rest) = strip_prefix_ci(trimmed, "the ") {
        let (nth, rest) = split_ordinal(rest.trim());
        if let Some(quoted) = rest.strip_prefix('"') {
            if let Some((label, tail)) = quoted_label(quoted) {
                // Scope target: the cell form (`"<column>" column
                // of|in the row containing "<anchor>"`) or the
                // container form (`"<inner>" in|inside the item
                // containing "<anchor>"`). Rebinding target and tail
                // here means every predicate below composes with a
                // scope for free.
                let (scope, tail) = split_scope(trimmed, tail)?;
                let in_container = matches!(scope, Some(Scope::Container { .. }));
                let target = scoped_target(trimmed, nth, label, scope)?;
                let tail = tail.as_ref();
                if let Some(expected) = strip_prefix_ci(tail, "field contains ")
                    .or_else(|| strip_prefix_ci(tail, "shows "))
                {
                    let expected = expected.trim();
                    if expected.is_empty() {
                        return Err(unresolvable(trimmed, "no expected text"));
                    }
                    // `${captured.<name>}` with an optional offset is a
                    // COMPUTED assertion, not literal text.
                    if let Some((name, offset)) = parse_capture_ref(expected) {
                        return Ok(vec![ResolvedAction::AssertCaptured {
                            target,
                            name,
                            offset,
                            timeout_ms,
                        }]);
                    }
                    return Ok(vec![ResolvedAction::AssertText {
                        target,
                        expected: expected.to_string(),
                        matcher: TextMatch::Contains,
                        timeout_ms,
                    }]);
                }
                // `appears <N> times` counts ELEMENTS matching the
                // anchor. An ordinal cannot be combined with it: `the
                // 2nd "Row" appears 3 times` asks how many of one
                // specific row there are, which has no answer.
                if let Some(rest) = strip_prefix_ci(tail, "appears ") {
                    let number = strip_suffix_ci(rest.trim(), " times")
                        .or_else(|| strip_suffix_ci(rest.trim(), " time"))
                        .ok_or_else(|| unresolvable(trimmed, "expected 'appears <N> times'"))?;
                    let count: u64 = number.trim().parse().map_err(|_| {
                        unresolvable(
                            trimmed,
                            format!("'{}' is not a whole number of times", number.trim()),
                        )
                    })?;
                    if nth.is_some() {
                        return Err(unresolvable(
                            trimmed,
                            "an ordinal cannot be counted: drop the `Nth` and count the \
                                 anchor itself",
                        ));
                    }
                    // Counting INSIDE a container is a second question
                    // (how many per item?) that this slice does not
                    // answer; saying so beats counting page-wide and
                    // calling it scoped.
                    if in_container {
                        return Err(unresolvable(
                            trimmed,
                            "`appears <N> times` cannot be scoped to a container yet: \
                                 count the anchor itself, or assert on one container",
                        ));
                    }
                    return Ok(vec![ResolvedAction::AssertCount {
                        target,
                        count,
                        timeout_ms,
                    }]);
                }
                // Role nouns compose with the state tails: `the
                // "Username" field is visible` resolves exactly like
                // `the "Username" is visible` (see strip_role_noun).
                let tail = strip_role_noun(tail);
                if tail.eq_ignore_ascii_case("is empty")
                    || tail.eq_ignore_ascii_case("is not empty")
                {
                    let want_empty = tail.eq_ignore_ascii_case("is empty");
                    return Ok(vec![ResolvedAction::AssertText {
                        target,
                        expected: String::new(),
                        matcher: TextMatch::Empty(want_empty),
                        timeout_ms,
                    }]);
                }
                if tail.eq_ignore_ascii_case("is visible") {
                    return Ok(vec![ResolvedAction::AssertPresence {
                        target,
                        present: true,
                        timeout_ms,
                    }]);
                }
                if tail.eq_ignore_ascii_case("is not visible") {
                    return Ok(vec![ResolvedAction::AssertPresence {
                        target,
                        present: false,
                        timeout_ms,
                    }]);
                }
                if tail.eq_ignore_ascii_case("is disabled") {
                    return Ok(vec![ResolvedAction::AssertEnabled {
                        target,
                        enabled: false,
                        timeout_ms,
                    }]);
                }
                if tail.eq_ignore_ascii_case("is enabled") {
                    return Ok(vec![ResolvedAction::AssertEnabled {
                        target,
                        enabled: true,
                        timeout_ms,
                    }]);
                }
                // Checkbox state. The noun is required so the form
                // cannot be confused with visibility or enabledness:
                // `the "Remember me" checkbox is checked`.
                if tail.eq_ignore_ascii_case("checkbox is checked") {
                    return Ok(vec![ResolvedAction::AssertChecked {
                        target,
                        checked: true,
                        timeout_ms,
                    }]);
                }
                if tail.eq_ignore_ascii_case("checkbox is not checked") {
                    return Ok(vec![ResolvedAction::AssertChecked {
                        target,
                        checked: false,
                        timeout_ms,
                    }]);
                }
                // `has attribute <name>` / `does not have attribute
                // <name>` - presence only. `download=""` counts as
                // PRESENT (the web adapter reads null vs "").
                if let Some(name) = strip_prefix_ci(tail, "does not have attribute ") {
                    let name = name.trim();
                    if name.is_empty() {
                        return Err(unresolvable(trimmed, "no attribute name"));
                    }
                    return Ok(vec![ResolvedAction::AssertAttribute {
                        target,
                        name: name.to_string(),
                        check: AttrCheck::Present(false),
                        timeout_ms,
                    }]);
                }
                if let Some(name) = strip_prefix_ci(tail, "has attribute ") {
                    let name = name.trim();
                    if name.is_empty() {
                        return Err(unresolvable(trimmed, "no attribute name"));
                    }
                    return Ok(vec![ResolvedAction::AssertAttribute {
                        target,
                        name: name.to_string(),
                        check: AttrCheck::Present(true),
                        timeout_ms,
                    }]);
                }
                // `attribute <name> is [not] <value>` - EXACT,
                // case-sensitive value. `<name>` is the first whitespace
                // token, so a value containing ` is ` cannot mis-split.
                if let Some(rest) = strip_prefix_ci(tail, "attribute ") {
                    let rest = rest.trim_start();
                    let (name, after) = rest.split_once(char::is_whitespace).ok_or_else(|| {
                        unresolvable(trimmed, "expected 'attribute <name> is [not] <value>'")
                    })?;
                    let after = after.trim_start();
                    let (negate, value) = if let Some(v) = strip_prefix_ci(after, "is not ") {
                        (true, v)
                    } else if let Some(v) = strip_prefix_ci(after, "is ") {
                        (false, v)
                    } else {
                        return Err(unresolvable(
                            trimmed,
                            "expected 'attribute <name> is <value>' or \
                                 'attribute <name> is not <value>'",
                        ));
                    };
                    let value = value.trim();
                    if name.is_empty() || value.is_empty() {
                        return Err(unresolvable(
                            trimmed,
                            "an attribute value assertion needs a name and a value",
                        ));
                    }
                    // A capture compares against VISIBLE TEXT via `shows`;
                    // an attribute is a machine string, so a capture ref
                    // here is a mistake, not a comparison.
                    if value.contains("${captured.") {
                        return Err(unresolvable(
                            trimmed,
                            "captures compare against visible text with `shows`, \
                                 not against an attribute value",
                        ));
                    }
                    return Ok(vec![ResolvedAction::AssertAttribute {
                        target,
                        name: name.to_string(),
                        check: AttrCheck::Value {
                            value: value.to_string(),
                            negate,
                        },
                        timeout_ms,
                    }]);
                }
                // `style <prop> is [not] <value>` - a CLOSED allowlist of
                // properties; anything else is a parse error. `style`, not
                // `css`: `css:` is the selector escape hatch, not an
                // assertion.
                if let Some(rest) = strip_prefix_ci(tail, "style ") {
                    let rest = rest.trim_start();
                    let (prop, after) = rest.split_once(char::is_whitespace).ok_or_else(|| {
                        unresolvable(trimmed, "expected 'style <prop> is [not] <value>'")
                    })?;
                    let after = after.trim_start();
                    let (negate, value) = if let Some(v) = strip_prefix_ci(after, "is not ") {
                        (true, v)
                    } else if let Some(v) = strip_prefix_ci(after, "is ") {
                        (false, v)
                    } else {
                        return Err(unresolvable(
                            trimmed,
                            "expected 'style <prop> is <value>' or \
                                 'style <prop> is not <value>'",
                        ));
                    };
                    let value = value.trim();
                    let prop_lc = prop.to_ascii_lowercase();
                    if !matches!(
                        prop_lc.as_str(),
                        "color" | "background-color" | "text-transform"
                    ) {
                        return Err(unresolvable(
                            trimmed,
                            format!(
                                "'{prop}' is not an asserted style property: only color, \
                                     background-color, and text-transform are supported \
                                     (geometry belongs in assert_screenshot, visibility in \
                                     'is visible')"
                            ),
                        ));
                    }
                    if value.is_empty() {
                        return Err(unresolvable(trimmed, "no expected style value"));
                    }
                    return Ok(vec![ResolvedAction::AssertStyle {
                        target,
                        prop: prop_lc,
                        value: value.to_string(),
                        negate,
                        timeout_ms,
                    }]);
                }
            }
        } else if nth.is_none() {
            if let Some(pos) = rest.find(" field contains ") {
                let id = rest[..pos].trim();
                let expected = rest[pos + " field contains ".len()..].trim();
                if !id.is_empty() && !expected.is_empty() {
                    // A NATIVE id, not a web-ism: DOM id on web (the
                    // adapter derives `#id`), AutomationId on UIA, a
                    // scripting id on SAP.
                    return Ok(vec![ResolvedAction::AssertText {
                        target: Target::id(id),
                        expected: expected.to_string(),
                        matcher: TextMatch::Contains,
                        timeout_ms,
                    }]);
                }
            }
        }
        return Err(unresolvable(
            trimmed,
            "expected 'the \"<label>\" field contains <text>', 'the <id> field \
                 contains <text>', 'the \"<target>\" shows <text>', \
                 'the \"<target>\" is [not] visible', 'the \"<target>\" is \
                 enabled|disabled', 'the \"<target>\" attribute <name> is [not] \
                 <value>', 'the \"<target>\" has|does not have attribute <name>', \
                 or 'the \"<target>\" style <prop> is [not] <value>' (an optional \
                 role noun field|button|link|dropdown|checkbox may precede \
                 'is [not] visible', 'is enabled|disabled', and 'is [not] empty')",
        ));
    }

    Err(unresolvable(
        trimmed,
        "expected '[the ]page shows <text>[ N times]', '[the ]page url is|contains \
             <url>', '[the ]page title is|contains <title>', \
             'the \"<target>\" checkbox is [not] checked', \
             '[the ]page does not show \
             <text>', 'the \"<label>\" field contains <text>', 'the \"<target>\" shows \
             <text>', 'the \"<target>\" is [not] visible', 'the \"<target>\" is \
             enabled|disabled', 'the \"<target>\" attribute <name> is [not] <value>', \
             'the \"<target>\" has|does not have attribute <name>', or 'the \
             \"<target>\" style <prop> is [not] <value>' (an optional role noun \
             field|button|link|dropdown|checkbox may precede 'is [not] visible', \
             'is enabled|disabled', and 'is [not] empty'; see docs/authoring.md for \
             the full grammar)",
    ))
}
