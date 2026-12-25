//! How a quoted label becomes a target, alone or inside a row, a container or an iframe.

use super::*;

/// `css:` targets by CSS selector, `id:` by native id (UIA automation id,
/// SAP scripting id) — adapter-specific escape hatches inside a quoted
/// label. `text:` is the scene token for a text anchor, and is unwrapped
/// for the same reason: the authoring model is told to copy listed tokens
/// into quotes, and on `app: vision` every listed token is a `text:` one.
/// Left wrapped, the quoted label became `Text("text:Email")`, which no
/// scene entry ever grounds to. Everything else is a text anchor,
/// meaningful on every provenance.
pub(super) fn target_from_label(label: &str) -> Target {
    if let Some((n, inner)) = split_nth_token(label) {
        return Target::nth(n, target_from_label(inner));
    }
    if let Some(css) = label.strip_prefix("css:") {
        if !css.trim().is_empty() {
            return Target::css(css.trim());
        }
    }
    if let Some(id) = label.strip_prefix("id:") {
        if !id.trim().is_empty() {
            return Target::id(id.trim());
        }
    }
    if let Some(text) = label.strip_prefix("text:") {
        if !text.trim().is_empty() {
            return Target::text(text.trim());
        }
    }
    Target::text(label)
}

/// Scene TARGET TOKENS, as emitted by each driver's `scene()` and echoed
/// verbatim by the authoring model: `css:<sel>` (web), `id:<automation
/// id>` (UIA / SAP), `text:<name>` (text anchor, any provenance), and the
/// literal `surface` (the whole readable surface, assert-only). Returns
/// None for anything that isn't a well-formed token.
pub(crate) fn target_from_token(token: &str) -> Option<Target> {
    if let Some((n, inner)) = split_nth_token(token) {
        return target_from_token(inner).map(|t| Target::nth(n, t));
    }
    if token == "surface" {
        return Some(Target::Surface);
    }
    if let Some(css) = token.strip_prefix("css:") {
        return (!css.trim().is_empty()).then(|| Target::css(css.trim()));
    }
    if let Some(id) = token.strip_prefix("id:") {
        return (!id.trim().is_empty()).then(|| Target::id(id.trim()));
    }
    if let Some(text) = token.strip_prefix("text:") {
        return (!text.trim().is_empty()).then(|| Target::text(text.trim()));
    }
    None
}

/// `nth:<n>:<token>` - the nth of several scene elements showing the same
/// text, in reading order. A pixels-only scene lists every `Home` on the
/// screen; offered alike as `text:Home`, whichever one the model picked was
/// recorded as the first.
pub(super) fn split_nth_token(token: &str) -> Option<(u32, &str)> {
    let (n, inner) = token.strip_prefix("nth:")?.split_once(':')?;
    let n = n.parse::<u32>().ok().filter(|n| *n >= 1)?;
    (!inner.trim().is_empty()).then_some((n, inner))
}

pub(super) fn with_nth(nth: Option<u32>, target: Target) -> Target {
    match nth {
        Some(n) => Target::nth(n, target),
        None => target,
    }
}

/// A scope phrase found in a target's tail - the two ways a spec narrows a
/// target to one region of the screen by IDENTITY:
///
/// ```text
/// the "<column>" column of|in the row containing "<anchor>"
/// the "<inner>" in|inside the item containing "<anchor>"
/// the "<inner>" in|inside the "css:<sel>" containing "<anchor>"
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Scope {
    Cell {
        anchor: String,
        /// Additional anchors that must ALSO be in the same row.
        also: Vec<String>,
    },
    Container {
        container: String,
        anchor: String,
        /// Additional anchors that must ALSO be in the same container.
        also: Vec<String>,
    },
    /// `in|inside the iframe "<frame>"` - a whole separate document, not a
    /// narrower root in this one. It is a Scope because it occupies the
    /// same target-tail slot and obeys the same one-per-target rule.
    Frame { frame: String },
}

/// A container must name itself: the bare word `item` (the closed list of
/// list-ish roles) or an explicit selector. A plain quoted noun cannot -
/// "the Transaction" is not a thing the DOM knows.
pub(super) const CONTAINER_FORM: &str = "a container must be the word `item` or a quoted \
                              \"css:<selector>\" / \"id:<id>\" - a plain quoted \
                              name does not identify a container";

/// Parse `"<anchor>"` and whatever follows it, off the text after
/// `containing`.
/// `"<A>"` or `"<A>" and "<B>" and …` — the anchors that must ALL be found
/// in the same row or container.
///
/// One column is often not unique (two people called John, two called Doe),
/// and the only way to say the true thing today is `tr:nth-child(2)` — the
/// positional selector this whole target exists to remove. Conjunction is
/// the same identity-not-position idea reaching a table that needs two
/// columns to name a row.
///
/// `and` between quoted anchors is a separator, never part of an anchor:
/// the quotes delimit, exactly as they do in a multi-option `Select`.
pub(super) fn quoted_anchors(
    after: &str,
    noun: &str,
) -> Result<(String, Vec<String>, String), String> {
    let quoted = after
        .trim_start()
        .strip_prefix('"')
        .ok_or_else(|| format!("expected a quoted {noun} after 'containing'"))?;
    let (anchor, rest) = quoted_label(quoted).ok_or_else(|| format!("unterminated {noun}"))?;
    let mut also = Vec::new();
    let mut rest = rest.trim();
    while let Some(next) = strip_prefix_ci(rest, "and ") {
        let Some(quoted) = next.trim_start().strip_prefix('"') else {
            break;
        };
        let (extra, tail) = quoted_label(quoted).ok_or_else(|| format!("unterminated {noun}"))?;
        if extra.is_empty() {
            return Err(format!("a {noun} may not be empty"));
        }
        also.push(extra.to_string());
        rest = tail.trim();
    }
    Ok((anchor.to_string(), also, rest.to_string()))
}

/// `column of|in the row containing "<anchor>"` - the cell form, which
/// always sits directly after the column's quoted label.
pub(super) fn strip_cell_suffix(tail: &str) -> Option<Result<(Scope, String), String>> {
    let after = strip_prefix_ci(tail, "column of the row containing ")
        .or_else(|| strip_prefix_ci(tail, "column in the row containing "))?;
    Some(
        quoted_anchors(after, "row anchor")
            .map(|(anchor, also, rest)| (Scope::Cell { anchor, also }, rest)),
    )
}

/// Where a container phrase could START: `in the …` / `inside the …`,
/// either right after the quoted label or after a role noun (`field`,
/// `checkbox`, `button`).
pub(super) fn container_keyword_positions(tail: &str) -> Vec<(usize, &'static str)> {
    let mut found = Vec::new();
    for keyword in ["in the ", "inside the "] {
        if strip_prefix_ci(tail, keyword).is_some() {
            found.push((0usize, keyword));
        }
    }
    for keyword in [" in the ", " inside the "] {
        found.extend(ci_positions(tail, keyword).map(|pos| (pos, keyword)));
    }
    found.sort_by_key(|(pos, _)| *pos);
    found
}

/// The container word itself: `item`, or a quoted `css:`/`id:` selector.
pub(super) fn parse_container_word(text: &str) -> Result<String, String> {
    let (ordinal, text) = split_ordinal(text);
    if ordinal.is_some() {
        return Err(ORDINAL_SCOPE.into());
    }
    if text.eq_ignore_ascii_case("item") {
        return Ok("item".into());
    }
    let Some(quoted) = text.strip_prefix('"') else {
        return Err(CONTAINER_FORM.into());
    };
    match quoted_label(quoted) {
        Some((label, rest))
            if rest.is_empty() && (label.starts_with("css:") || label.starts_with("id:")) =>
        {
            Ok(label.to_string())
        }
        _ => Err(CONTAINER_FORM.into()),
    }
}

/// `<container> containing "<anchor>"`, given the text after `in the `.
/// `None` means this was not a scope phrase at all (ordinary prose that
/// happened to say "in the"), which is not an error.
pub(super) fn parse_container_phrase(after: &str) -> Option<Result<(Scope, String), String>> {
    let after = after.trim_start();
    let mut first_error: Option<String> = None;
    // A quoted container may itself contain the word, so try every
    // occurrence and keep the first that parses.
    let positions: Vec<usize> = ci_positions(after, " containing ").collect();
    for pos in positions {
        let container_text = after[..pos].trim();
        let anchor_part = after[pos + " containing ".len()..].trim_start();
        if container_text.is_empty() || !anchor_part.starts_with('"') {
            continue;
        }
        match parse_container_word(container_text) {
            Ok(container) => {
                return Some(quoted_anchors(anchor_part, "container anchor").map(
                    |(anchor, also, rest)| {
                        (
                            Scope::Container {
                                container,
                                anchor,
                                also,
                            },
                            rest,
                        )
                    },
                ));
            }
            Err(reason) => {
                if first_error.is_none() {
                    first_error = Some(reason);
                }
            }
        }
    }
    first_error.map(Err)
}

/// `iframe "<frame>"` given the text after `in the `/`inside the `. The frame
/// names itself the way any target does: a quoted human anchor matched
/// against the iframe's own title/name/id/aria-label, or an explicit
/// `"css:<selector>"`. `None` means this was not an iframe phrase at all
/// (ordinary prose that happened to say "in the"), which is not an error.
pub(super) fn parse_frame_phrase(after: &str) -> Option<Result<(Scope, String), String>> {
    let after = strip_prefix_ci(after.trim_start(), "iframe ")?;
    let Some(quoted) = after.trim_start().strip_prefix('"') else {
        return Some(Err(FRAME_FORM.into()));
    };
    let Some((frame, rest)) = quoted_label(quoted) else {
        return Some(Err("unterminated iframe name".into()));
    };
    if frame.trim().is_empty() {
        return Some(Err(FRAME_FORM.into()));
    }
    Some(Ok((
        Scope::Frame {
            frame: frame.to_string(),
        },
        rest.trim().to_string(),
    )))
}

/// An iframe must be NAMED: a quoted human anchor (its title/name/id/
/// aria-label) or a quoted `css:` selector. An unnamed `in the iframe` is a
/// parse error rather than a guess at which frame was meant.
pub(super) const FRAME_FORM: &str = "an iframe must be named: `in the iframe \"<title>\"` or \
                          `in the iframe \"css:<selector>\"`";

/// Find an iframe phrase anywhere in `tail` and cut it OUT, exactly as
/// `strip_container_suffix` does for containers - so a role noun before the
/// phrase and a predicate after it end up adjacent.
pub(super) fn strip_frame_suffix(tail: &str) -> Option<Result<(Scope, String), String>> {
    for (pos, keyword) in container_keyword_positions(tail) {
        let after = &tail[pos + keyword.len()..];
        match parse_frame_phrase(after) {
            None => continue,
            Some(Err(reason)) => return Some(Err(reason)),
            Some(Ok((scope, rest))) => {
                let head = tail[..pos].trim();
                let rest = rest.trim();
                let spliced = match (head.is_empty(), rest.is_empty()) {
                    (true, _) => rest.to_string(),
                    (false, true) => head.to_string(),
                    (false, false) => format!("{head} {rest}"),
                };
                return Some(Ok((scope, spliced)));
            }
        }
    }
    None
}

/// Find a container phrase anywhere in `tail` and cut it OUT, returning the
/// scope plus the tail without it - so a role noun before the phrase and a
/// predicate after it end up adjacent, and the caller's own dispatch is
/// unchanged (`"Amount" field in the item containing "X" contains 50` leaves
/// `field contains 50`).
pub(super) fn strip_container_suffix(tail: &str) -> Option<Result<(Scope, String), String>> {
    for (pos, keyword) in container_keyword_positions(tail) {
        let after = &tail[pos + keyword.len()..];
        match parse_container_phrase(after) {
            None => continue,
            Some(Err(reason)) => return Some(Err(reason)),
            Some(Ok((scope, rest))) => {
                let head = tail[..pos].trim();
                let rest = rest.trim();
                let spliced = match (head.is_empty(), rest.is_empty()) {
                    (true, _) => rest.to_string(),
                    (false, true) => head.to_string(),
                    (false, false) => format!("{head} {rest}"),
                };
                return Some(Ok((scope, spliced)));
            }
        }
    }
    None
}

/// THE scope-suffix parse, used by every target slot: the assertion
/// resolver and each action's target. It lived only in the assertion
/// resolver before, which is why `Click the "Actions" column of the row
/// containing "Grace Hopper"` was documented but never parsed.
///
/// `None` = no scope phrase; `Some(Err)` = a phrase that cannot mean
/// anything else and is malformed, which is a parse error rather than a
/// silent page-wide target.
pub(super) fn strip_scope_suffix(tail: &str) -> Option<Result<(Scope, String), String>> {
    let found = strip_cell_suffix(tail)
        .or_else(|| strip_frame_suffix(tail))
        .or_else(|| strip_container_suffix(tail))?;
    let (scope, rest) = match found {
        Ok(parsed) => parsed,
        Err(reason) => return Some(Err(reason)),
    };
    // Nesting is rejected in ONE place: scope-in-scope, scope-in-cell and
    // cell-in-scope all leave a second phrase behind.
    if strip_scope_suffix(&rest).is_some() {
        return Some(Err("a scoped target cannot be nested: name ONE container \
                         (or one cell) and address the element inside it"
            .into()));
    }
    Some(Ok((scope, rest)))
}

pub(super) const ORDINAL_SCOPE: &str = "an ordinal cannot address a scoped target: the target is \
                             identified by its container and anchor, not by position";

pub(super) const ORDINAL_FRAME: &str =
    "an ordinal cannot address an iframe: name the frame by its \
                             title, name, or id, not by position";

pub(super) const ORDINAL_CELL: &str =
    "an ordinal cannot address a cell: a cell is identified by its \
                            column and row anchor, not by position";

/// Split an optional scope phrase off a target's tail. A malformed phrase
/// is a parse error for the whole step.
pub(super) fn split_scope<'a>(
    step: &str,
    tail: &'a str,
) -> Result<(Option<Scope>, std::borrow::Cow<'a, str>), RulesError> {
    match strip_scope_suffix(tail) {
        None => Ok((None, std::borrow::Cow::Borrowed(tail))),
        Some(Err(reason)) => Err(unresolvable(step, reason)),
        Some(Ok((scope, rest))) => Ok((Some(scope), std::borrow::Cow::Owned(rest))),
    }
}

/// The final target for a quoted label with an optional ordinal and an
/// optional scope. Ordinals are rejected on BOTH halves here, so every slot
/// rejects them identically.
pub(super) fn scoped_target(
    step: &str,
    nth: Option<u32>,
    label: &str,
    scope: Option<Scope>,
) -> Result<Target, RulesError> {
    let Some(scope) = scope else {
        return Ok(with_nth(nth, target_from_label(label)));
    };
    if nth.is_some() {
        return Err(unresolvable(
            step,
            match scope {
                Scope::Cell { .. } => ORDINAL_CELL,
                Scope::Container { .. } => ORDINAL_SCOPE,
                Scope::Frame { .. } => ORDINAL_FRAME,
            },
        ));
    }
    Ok(match scope {
        Scope::Cell { anchor, also } => Target::Cell {
            column: label.to_string(),
            anchor,
            also,
        },
        Scope::Container {
            container,
            anchor,
            also,
        } => Target::Scoped {
            container,
            anchor,
            also,
            inner: Box::new(target_from_label(label)),
        },
        Scope::Frame { frame } => Target::Framed {
            frame,
            inner: Box::new(target_from_label(label)),
        },
    })
}

// These tests live in `tests/unit/rules/scope.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/rules/scope.rs"]
mod tests;
