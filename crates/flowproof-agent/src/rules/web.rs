//! The action grammar every app shares: what a plain step means.

use super::*;

pub(super) fn resolve(step: &SpecStep) -> Result<Vec<ResolvedAction>, RulesError> {
    match step {
        SpecStep::Plain(text) => {
            let actions = resolve_plain(text)?;
            reject_function_keys(text, &actions)?;
            Ok(actions)
        }
        SpecStep::Assert { assert } => assertions::resolve(assert),
        // Out-of-band steps are dispatched before app resolution.
        other => Err(unresolvable(&other.intent(), "handled before app dispatch")),
    }
}

/// Function keys author on every UIA-driven app but NOT on web, because
/// the browser cannot dispatch them: the CDP key-definition table has no
/// `F1`–`F12` entries, so the keystroke has nothing to resolve to.
///
/// Refusing here, at authoring time, is the whole point. A step that
/// records happily and then dies at replay is worse than one that never
/// records — the cassette would encode an action the executor cannot
/// perform, and the failure would surface a run later, far from the
/// spec line that caused it.
fn reject_function_keys(intent: &str, actions: &[ResolvedAction]) -> Result<(), RulesError> {
    for action in actions {
        if let ResolvedAction::PressKey { key, .. } = action {
            if function_key(key).is_some() {
                return Err(unresolvable(
                    intent,
                    format!(
                        "`{key}` cannot be dispatched by the browser adapter (no CDP key \
                             definition); function keys are desktop-only — on web, drive the \
                             control itself with `Press the \"<label>\" button` or `Click \
                             \"<text>\"`"
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Keys addressable by `Press <Key>`, in canonical (CDP) spelling.
const NAMED_KEYS: &[&str] = &[
    "Enter",
    "Escape",
    "Tab",
    "Backspace",
    "Delete",
    "Space",
    "Meta",
    "ArrowUp",
    "ArrowDown",
    "ArrowLeft",
    "ArrowRight",
    "Home",
    "End",
    "PageUp",
    "PageDown",
];

fn parse_modifier(word: &str) -> Option<KeyModifier> {
    match word.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(KeyModifier::Ctrl),
        "alt" | "option" => Some(KeyModifier::Alt),
        "shift" => Some(KeyModifier::Shift),
        "meta" | "win" | "cmd" | "command" => Some(KeyModifier::Win),
        // The portable primary modifier: stored neutrally, resolved to
        // Meta (macOS) or Ctrl (elsewhere) at execution — a trace
        // recorded on a Mac replays on Linux CI and vice versa.
        "mod" | "ctrlormeta" | "controlormeta" => Some(KeyModifier::Mod),
        _ => None,
    }
}

/// Parse `Enter`, `Escape`, `Control+V`, `Alt+Shift+Backspace` into a
/// canonical key plus modifiers. Returns None for anything that isn't a
/// key chord, so ordinary sentences never match.
pub(crate) fn parse_key_chord(text: &str) -> Option<(String, Vec<KeyModifier>)> {
    let parts: Vec<&str> = text.split('+').map(str::trim).collect();
    if parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let (key, mod_parts) = parts.split_last()?;
    let mut modifiers = Vec::with_capacity(mod_parts.len());
    for part in mod_parts {
        modifiers.push(parse_modifier(part)?);
    }
    let key = if key.eq_ignore_ascii_case("win") || key.eq_ignore_ascii_case("windows") {
        &"Meta"
    } else {
        key
    };
    if let Some(named) = NAMED_KEYS.iter().find(|k| k.eq_ignore_ascii_case(key)) {
        return Some(((*named).to_string(), modifiers));
    }
    // Function keys, alone or in a chord. SAP is driven by them — F3
    // back, F4 value help, F8 execute — and they are often the only way
    // to trigger an action with no clickable equivalent. `Alt+F4` is the
    // reliable way to close a desktop window, which matters because a
    // title-bar caption button is not dependably in the UIA tree.
    if let Some(f) = function_key(key) {
        return Some((f, modifiers));
    }
    // Single characters only make sense as part of a chord (Ctrl+V).
    if !modifiers.is_empty() && key.chars().count() == 1 {
        return Some((key.to_ascii_lowercase(), modifiers));
    }
    None
}

/// The generic plain-step grammar. Nothing here is web-specific — the
/// sap module reuses it verbatim; targets resolve per-provenance.
pub(super) fn resolve_plain(text: &str) -> Result<Vec<ResolvedAction>, RulesError> {
    let trimmed = text.trim();

    // Where a capture may be READ, checked before any branch can return.
    // It used to sit further down, which made it unreachable for the
    // forms that parse early: `Type ${captured.x} into …` recorded
    // happily and typed the LITERAL `${captured.x}` into the field,
    // because `${VAR}` resolution rejects the dot in the name and leaves
    // the text alone. Silently entering the wrong value is worse than
    // refusing the step.
    if trimmed.contains(CAPTURE_OPEN) && !capture_ref_is_typed(trimmed) {
        return Err(unresolvable(
            trimmed,
            "a capture may be typed (`Type ${captured.<name>} into the \"<field>\"`) or \
                 compared in an assertion, but not used to choose an element or a destination — \
                 that would let the app under test decide what the flow does next",
        ));
    }

    // `Scroll …` (web). Three forms:
    //   Scroll to the top|bottom                  (the page itself)
    //   Scroll the [2nd ]"<target>" to the top|bottom  (a container)
    //   Scroll [the [2nd ]]"<target>" into view   (bring into viewport)
    // The article before top/bottom is optional. Non-web adapters parse
    // this too and fail at execution with an Unsupported scroll.
    if let Some(rest) = strip_prefix_ci(trimmed, "scroll ") {
        let rest = rest.trim();
        // The page form has no quoted target: `Scroll to the bottom`.
        if let Some(to) = parse_scroll_edge(rest) {
            return Ok(vec![ResolvedAction::Scroll { target: None, to }]);
        }
        let (nth, after) = match strip_prefix_ci(rest, "the ") {
            Some(a) => split_ordinal(a.trim()),
            None => (None, rest),
        };
        if let Some(quoted) = after.strip_prefix('"') {
            if let Some((label, tail)) = quoted_label(quoted) {
                // An EXACT offset, optionally inside a frame. Parsed
                // before the scope is split off, because the offset is
                // the tail's last token either way.
                if let Some(px) = parse_scroll_offset(trimmed, tail)? {
                    let (scope, _) = split_scope(trimmed, tail)?;
                    return Ok(vec![ResolvedAction::Scroll {
                        target: Some(scoped_target(trimmed, nth, label, scope)?),
                        to: ScrollTo::Offset(px),
                    }]);
                }
                let target = with_nth(nth, target_from_label(label));
                if tail.eq_ignore_ascii_case("into view") {
                    return Ok(vec![ResolvedAction::Scroll {
                        target: Some(target),
                        to: ScrollTo::IntoView,
                    }]);
                }
                if let Some(to) = parse_scroll_edge(tail) {
                    return Ok(vec![ResolvedAction::Scroll {
                        target: Some(target),
                        to,
                    }]);
                }
            }
        }
        return Err(unresolvable(
            trimmed,
            "expected 'Scroll the [2nd ]\"<target>\" to the top|bottom', \
                 'Scroll \"<target>\" into view', or 'Scroll to the top|bottom'",
        ));
    }

    // `Go to /path` / `Navigate to /path` → navigate mid-flow.
    if let Some(rest) =
        strip_prefix_ci(trimmed, "go to ").or_else(|| strip_prefix_ci(trimmed, "navigate to "))
    {
        let path = rest.trim();
        if path.is_empty() {
            return Err(unresolvable(trimmed, "no path or URL to go to"));
        }
        return Ok(vec![ResolvedAction::Navigate {
            path: path.to_string(),
        }]);
    }

    // `Reload the page`.
    if trimmed.eq_ignore_ascii_case("reload the page") {
        return Ok(vec![ResolvedAction::Reload]);
    }

    // `Wait until the download completes as <name> [within <N>s]` →
    // no target (a download belongs to the surface, not an element),
    // parsed before the generic `wait until …` form below so it is
    // never mistaken for a page-text wait. Checked BEFORE the
    // space-terminated prefix below: the outer `trimmed` has already
    // lost its own trailing whitespace, so a bare "...as" with nothing
    // after it never matches a prefix ending in a literal space, and
    // would otherwise fall through to the unrelated generic error.
    if trimmed.eq_ignore_ascii_case("wait until the download completes as") {
        return Err(unresolvable(trimmed, "no name to capture the download as"));
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "wait until the download completes as ") {
        let (name, timeout) = split_within(rest.trim());
        let name = name.trim();
        if name.is_empty() {
            return Err(unresolvable(trimmed, "no name to capture the download as"));
        }
        return Ok(vec![ResolvedAction::CaptureDownload {
            name: name.to_string(),
            timeout_ms: timeout.unwrap_or(WAIT_STEP_TIMEOUT_MS),
        }]);
    }

    // `Wait until page shows <text> [within <N>s]` → an auto-waiting
    // assert with a long default, for slow backend operations.
    if let Some(rest) = strip_prefix_ci(trimmed, "wait until page shows ") {
        let (expected, timeout) = split_within(rest.trim());
        if expected.is_empty() {
            return Err(unresolvable(trimmed, "no expected text"));
        }
        return Ok(vec![ResolvedAction::AssertText {
            target: Target::Surface,
            expected: expected.trim().to_string(),
            matcher: TextMatch::Contains,
            timeout_ms: timeout.unwrap_or(WAIT_STEP_TIMEOUT_MS),
        }]);
    }

    // `Type <text> into the [Nth ]"<label>" field` → text anchor (or
    // `css:` selector) target; `Type <text> into the <id> field` →
    // `#<id>`; bare `Type <text>` → the focused element.
    if let Some(rest) = strip_prefix_ci(trimmed, "type ") {
        let Some(pos) = rfind_ci(rest, " into the ") else {
            let value = rest.trim();
            if value.is_empty() {
                return Err(unresolvable(trimmed, "nothing to type"));
            }
            return Ok(vec![ResolvedAction::TypeFocused {
                text: value.to_string(),
            }]);
        };
        let value = rest[..pos].trim();
        let field = rest[pos + " into the ".len()..].trim();
        if value.is_empty() {
            return Err(unresolvable(trimmed, "missing text to type"));
        }
        let (nth, field) = split_ordinal(field);
        if let Some(quoted) = field.strip_prefix('"') {
            if let Some((label, tail)) = quoted_label(quoted) {
                // The shared scope suffix: `… field in the item
                // containing "<anchor>"`, or a cell.
                let (scope, tail) = split_scope(trimmed, tail)?;
                if tail.eq_ignore_ascii_case("field") || (tail.is_empty() && scope.is_some()) {
                    return Ok(vec![ResolvedAction::TypeText {
                        target: scoped_target(trimmed, nth, label, scope)?,
                        text: value.to_string(),
                    }]);
                }
            }
        } else if nth.is_none() {
            if let Some(id) = strip_suffix_ci(field, " field").map(str::trim) {
                if !id.is_empty() {
                    return Ok(vec![ResolvedAction::TypeText {
                        target: Target::id(id),
                        text: value.to_string(),
                    }]);
                }
            }
        }
        return Err(unresolvable(
            trimmed,
            "expected 'Type <text> into the [2nd ]\"<label>\" field' or \
                 'Type <text> into the <id> field'",
        ));
    }

    // `Upload <path> into the [Nth ]"<label>" field` → set a file on a
    // file-chooser input. The path is stored as written; relative paths
    // resolve against the working directory at execution time.
    if let Some(rest) = strip_prefix_ci(trimmed, "upload ") {
        if let Some(pos) = rfind_ci(rest, " into the ") {
            let path = rest[..pos].trim().trim_matches('"');
            let field = rest[pos + " into the ".len()..].trim();
            if path.is_empty() {
                return Err(unresolvable(trimmed, "missing file path to upload"));
            }
            let (nth, field) = split_ordinal(field);
            if let Some(quoted) = field.strip_prefix('"') {
                if let Some((label, tail)) = quoted_label(quoted) {
                    if tail.eq_ignore_ascii_case("field") {
                        return Ok(vec![ResolvedAction::Upload {
                            target: with_nth(nth, target_from_label(label)),
                            path: path.to_string(),
                        }]);
                    }
                }
            } else if nth.is_none() {
                if let Some(id) = strip_suffix_ci(field, " field").map(str::trim) {
                    if !id.is_empty() {
                        return Ok(vec![ResolvedAction::Upload {
                            target: Target::id(id),
                            path: path.to_string(),
                        }]);
                    }
                }
            }
        }
        return Err(unresolvable(
            trimmed,
            "expected 'Upload <path> into the [2nd ]\"<label>\" field' or \
                 'Upload <path> into the <id> field'",
        ));
    }

    // `Click [the [2nd ]]"<text>" at <x>%,<y>%` - a point inside the
    // element rather than its midpoint. Percentages, because an
    // element's size depends on the viewport and the font, so a pixel
    // offset would address a different part of the control elsewhere.
    if let Some(rest) = strip_prefix_ci(trimmed, "click ") {
        let rest = strip_prefix_ci(rest, "the ").unwrap_or(rest);
        if let Some(pos) = rfind_ci(rest, " at ") {
            let coords = rest[pos + " at ".len()..].trim();
            if let Some((xs, ys)) = coords.split_once(',') {
                let pct = |t: &str| -> Option<f64> {
                    t.trim().strip_suffix('%')?.trim().parse::<f64>().ok()
                };
                if let (Some(x), Some(y)) = (pct(xs), pct(ys)) {
                    if !(0.0..=100.0).contains(&x) || !(0.0..=100.0).contains(&y) {
                        return Err(unresolvable(
                            trimmed,
                            "a click offset is a percentage of the element's own box, \
                                 so both parts must be between 0% and 100%",
                        ));
                    }
                    let (nth, label) = split_ordinal(rest[..pos].trim());
                    if let Some(q) = label.strip_prefix('"') {
                        if let Some((text, tail)) = quoted_label(q) {
                            if tail.trim().is_empty() {
                                return Ok(vec![ResolvedAction::ClickAt {
                                    target: with_nth(nth, target_from_label(text)),
                                    x_pct: x,
                                    y_pct: y,
                                }]);
                            }
                        }
                    }
                }
            }
        }
    }

    // `Select <option> from|in the [Nth ]"<label>" field|dropdown` —
    // native dropdowns. Encoded as TypeText: each adapter commits the
    // option its own way (the web driver goes through the select's
    // native value setter and fires input+change).
    if let Some(rest) = strip_prefix_ci(trimmed, "select ") {
        let split = rfind_ci(rest, " from the ")
            .map(|p| (p, " from the ".len()))
            .or_else(|| rfind_ci(rest, " in the ").map(|p| (p, " in the ".len())));
        if let Some((pos, sep_len)) = split {
            let value = rest[..pos].trim();
            let (nth, field) = split_ordinal(rest[pos + sep_len..].trim());
            let target = if let Some(quoted) = field.strip_prefix('"') {
                // The scope suffix every other action already takes.
                // `Select` was simply never wired to it, so a dropdown
                // inside a table row or a list item had no spelling at
                // all - the one place a page puts several dropdowns
                // that differ only by which row they sit in.
                let mut scoped = None;
                if let Some((label, tail)) = quoted_label(quoted) {
                    let (scope, after) = split_scope(trimmed, tail)?;
                    let after = after.trim();
                    // The role noun is optional once a scope named the
                    // control: `… "Value" column of the row containing
                    // "X"` is already unambiguous.
                    let noun_ok = after.is_empty()
                        || after.eq_ignore_ascii_case("field")
                        || after.eq_ignore_ascii_case("dropdown");
                    if noun_ok && !(scope.is_none() && after.is_empty()) {
                        scoped = Some(scoped_target(trimmed, nth, label, scope)?);
                    }
                }
                scoped
            } else if nth.is_none() {
                strip_suffix_ci(field, " field")
                    .or_else(|| strip_suffix_ci(field, " dropdown"))
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(Target::id)
            } else {
                None
            };
            if let (Some(target), false) = (target, value.is_empty()) {
                // A QUOTED list is the multi form. Quoted because option
                // text is arbitrary app text: "Rock, Paper and Scissors"
                // is one option on some page, and an unquoted list could
                // not tell it from three.
                if value.starts_with('"') {
                    let values = quoted_list(trimmed, value)?;
                    return Ok(vec![ResolvedAction::SelectOptions { target, values }]);
                }
                return Ok(vec![ResolvedAction::TypeText {
                    target,
                    text: value.to_string(),
                }]);
            }
        }
        return Err(unresolvable(
            trimmed,
            "expected 'Select <option> from the [2nd ]\"<label>\" field|dropdown' or \
                 'Select <option> from the <id> field|dropdown'",
        ));
    }

    // `Replace the [Nth ]"<label>" field with <text>` — clear + type as
    // ONE step, because "set this field to X" is one thought.
    if let Some(rest) = strip_prefix_ci(trimmed, "replace the ") {
        let (nth, rest) = split_ordinal(rest.trim());
        let parsed = if let Some(quoted) = rest.strip_prefix('"') {
            quoted_label(quoted).and_then(|(label, tail)| {
                strip_prefix_ci(tail, "field with ")
                    .map(|value| (with_nth(nth, target_from_label(label)), value))
            })
        } else if nth.is_none() {
            rest.find(" field with ").and_then(|pos| {
                let id = rest[..pos].trim();
                (!id.is_empty()).then(|| (Target::id(id), &rest[pos + " field with ".len()..]))
            })
        } else {
            None
        };
        if let Some((target, value)) = parsed {
            let value = value.trim();
            if value.is_empty() {
                return Err(unresolvable(trimmed, "missing replacement text"));
            }
            return Ok(vec![
                ResolvedAction::Clear {
                    target: target.clone(),
                },
                ResolvedAction::TypeText {
                    target,
                    text: value.to_string(),
                },
            ]);
        }
        return Err(unresolvable(
            trimmed,
            "expected 'Replace the [2nd ]\"<label>\" field with <text>' or \
                 'Replace the <id> field with <text>'",
        ));
    }

    // `Remember the [Nth ]"<target>" as <name>` - read a value now so a
    // later assertion can compare against it. The value is read at
    // execution time on record AND replay, so it never enters the trace.
    // `Remember how many "<target>" appear as <name>` - the COUNT, not
    // the text. Same family and the same indirection: the number is
    // taken at execution time on record and on every replay, so a page
    // that grew a row does not need the trace rewritten.
    //
    // Checked before `remember the` because "how many" is not a target.
    if let Some(rest) = strip_prefix_ci(trimmed, "remember how many ") {
        let tail = rest.trim();
        if let Some(quoted) = tail.strip_prefix('"') {
            if let Some((label, after)) = quoted_label(quoted) {
                let after = after.trim();
                // `appear` reads correctly for a plural count; `appears`
                // is accepted because the singular slips out when the
                // author is thinking of one row.
                let after = strip_prefix_ci(after, "appear as ")
                    .or_else(|| strip_prefix_ci(after, "appears as "));
                if let Some(name) = after.map(str::trim) {
                    if !valid_capture_name(name) {
                        return Err(unresolvable(
                            trimmed,
                            "a capture name must start with a lowercase letter and \
                                 contain only lowercase letters, digits, and underscores",
                        ));
                    }
                    return Ok(vec![ResolvedAction::Capture {
                        target: target_from_label(label),
                        name: name.to_string(),
                        count: true,
                    }]);
                }
            }
        }
        return Err(unresolvable(
            trimmed,
            "expected 'Remember how many \"<target>\" appear as <name>'",
        ));
    }

    if let Some(rest) = strip_prefix_ci(trimmed, "remember the ") {
        let (nth, tail) = split_ordinal(rest.trim());
        if let Some(quoted) = tail.strip_prefix('"') {
            if let Some((label, after)) = quoted_label(quoted) {
                let (scope, after) = split_scope(trimmed, after)?;
                if let Some(name) = strip_prefix_ci(after.as_ref(), "as ").map(str::trim) {
                    if !valid_capture_name(name) {
                        return Err(unresolvable(
                            trimmed,
                            "a capture name must start with a lowercase letter and \
                                 contain only lowercase letters, digits, and underscores",
                        ));
                    }
                    return Ok(vec![ResolvedAction::Capture {
                        target: scoped_target(trimmed, nth, label, scope)?,
                        name: name.to_string(),
                        count: false,
                    }]);
                }
            }
        }
        return Err(unresolvable(
            trimmed,
            "expected 'Remember the [2nd ]\"<target>\" as <name>'",
        ));
    }

    // `Check the [Nth ]"<label>" checkbox` / `Uncheck the …`.
    // SET-state, not toggle: `Check` on an already-checked box is a
    // no-op, so a reseeded environment cannot invert the step's meaning
    // the way a toggle would. Same reason Cypress's .check() works this
    // way.
    for (verb, checked) in [("check the ", true), ("uncheck the ", false)] {
        let Some(rest) = strip_prefix_ci(trimmed, verb) else {
            continue;
        };
        let (nth, field) = split_ordinal(rest.trim());
        if let Some(quoted) = field.strip_prefix('"') {
            if let Some((label, tail)) = quoted_label(quoted) {
                let (scope, tail) = split_scope(trimmed, tail)?;
                if tail.eq_ignore_ascii_case("checkbox") || (tail.is_empty() && scope.is_some()) {
                    return Ok(vec![ResolvedAction::SetChecked {
                        target: scoped_target(trimmed, nth, label, scope)?,
                        checked,
                    }]);
                }
            }
        } else if nth.is_none() {
            if let Some(id) = strip_suffix_ci(field, " checkbox").map(str::trim) {
                if !id.is_empty() {
                    return Ok(vec![ResolvedAction::SetChecked {
                        target: Target::id(id),
                        checked,
                    }]);
                }
            }
        }
    }

    // `Clear the [Nth ]"<label>" field` / `Clear the <id> field`.
    if let Some(rest) = strip_prefix_ci(trimmed, "clear the ") {
        let (nth, field) = split_ordinal(rest.trim());
        if let Some(quoted) = field.strip_prefix('"') {
            if let Some((label, tail)) = quoted_label(quoted) {
                let (scope, tail) = split_scope(trimmed, tail)?;
                if tail.eq_ignore_ascii_case("field") || (tail.is_empty() && scope.is_some()) {
                    return Ok(vec![ResolvedAction::Clear {
                        target: scoped_target(trimmed, nth, label, scope)?,
                    }]);
                }
            }
        } else if nth.is_none() {
            if let Some(id) = strip_suffix_ci(field, " field").map(str::trim) {
                if !id.is_empty() {
                    return Ok(vec![ResolvedAction::Clear {
                        target: Target::id(id),
                    }]);
                }
            }
        }
        return Err(unresolvable(
            trimmed,
            "expected 'Clear the [2nd ]\"<label>\" field' or 'Clear the <id> field'",
        ));
    }

    // `Press the [Nth ]"<label>" button` → the button showing <label>;
    // `Press the <id> button` → `#<id>`.
    if let Some(rest) = strip_prefix_ci(trimmed, "press the ") {
        let (nth, target_text) = split_ordinal(rest.trim());
        if let Some(quoted) = target_text.strip_prefix('"') {
            if let Some((label, tail)) = quoted_label(quoted) {
                let (dialog, tail) = split_dialog(trimmed, tail)?;
                let (scope, tail) = split_scope(trimmed, &tail)?;
                if tail.eq_ignore_ascii_case("button") || (tail.is_empty() && scope.is_some()) {
                    return Ok(vec![ResolvedAction::Press {
                        target: scoped_target(trimmed, nth, label, scope)?,
                        label: label.to_string(),
                        dialog,
                    }]);
                }
            }
        } else if nth.is_none() {
            let (dialog, target_text) = split_dialog(trimmed, target_text)?;
            if let Some(id) = strip_suffix_ci(&target_text, " button").map(str::trim) {
                if !id.is_empty() {
                    return Ok(vec![ResolvedAction::Press {
                        target: Target::id(id),
                        label: id.to_string(),
                        dialog,
                    }]);
                }
            }
        }
        return Err(unresolvable(
            trimmed,
            "expected 'Press the [2nd ]\"<label>\" button' or 'Press the <id> button'",
        ));
    }

    // `Press <Key>` / `Press <Mod>+<Key>` → a keyboard press on the
    // focused element (Enter, Escape, Control+V, Alt+Shift+Backspace).
    if let Some(rest) = strip_prefix_ci(trimmed, "press ") {
        if let Some((key, modifiers)) = parse_key_chord(rest.trim()) {
            return Ok(vec![ResolvedAction::PressKey { key, modifiers }]);
        }
        // `Press <char>` is the near miss worth naming: a character is
        // not a key name, and typing one is `Type <text>`. Listing only
        // the two forms that DO parse sends the author to the grammar
        // table to find a third that was there all along.
        return Err(unresolvable(
            trimmed,
            "expected 'Press the \"<label>\" button' or a key like \
                 'Press Enter' / 'Press Control+V' (to send a character, \
                 use 'Type <text>')",
        ));
    }

    // `Right-click [the [Nth ]]"<text>"` → open an element's context
    // menu. `Right click` (no hyphen) also accepted.
    let right_click_rest = strip_prefix_ci(trimmed, "right-click ")
        .or_else(|| strip_prefix_ci(trimmed, "right click "));
    if let Some(rest) = right_click_rest {
        let rest = rest.trim();
        let (nth, rest) = match strip_prefix_ci(rest, "the ") {
            Some(after_the) => split_ordinal(after_the.trim()),
            None => (None, rest),
        };
        if let Some(quoted) = rest.strip_prefix('"') {
            if let Some((label, tail)) = quoted_label(quoted) {
                let (dialog, tail) = split_dialog(trimmed, tail)?;
                let (scope, tail) = split_scope(trimmed, &tail)?;
                if tail.is_empty() {
                    return Ok(vec![ResolvedAction::ContextClick {
                        target: scoped_target(trimmed, nth, label, scope)?,
                        label: label.to_string(),
                        dialog,
                    }]);
                }
            }
        }
        return Err(unresolvable(
            trimmed,
            "expected 'Right-click \"<text>\"' or 'Right-click the [2nd ]\"<text>\"'",
        ));
    }

    // `Double-click [the [Nth ]]"<text>"` → fire a real `dblclick` on an
    // element. `Double click` (no hyphen) also accepted. Mirrors the
    // right-click form exactly, including the scope suffix.
    let double_click_rest = strip_prefix_ci(trimmed, "double-click ")
        .or_else(|| strip_prefix_ci(trimmed, "double click "));
    if let Some(rest) = double_click_rest {
        let rest = rest.trim();
        let (nth, rest) = match strip_prefix_ci(rest, "the ") {
            Some(after_the) => split_ordinal(after_the.trim()),
            None => (None, rest),
        };
        if let Some(quoted) = rest.strip_prefix('"') {
            if let Some((label, tail)) = quoted_label(quoted) {
                let (dialog, tail) = split_dialog(trimmed, tail)?;
                let (scope, tail) = split_scope(trimmed, &tail)?;
                if tail.is_empty() {
                    return Ok(vec![ResolvedAction::DoubleClick {
                        target: scoped_target(trimmed, nth, label, scope)?,
                        label: label.to_string(),
                        dialog,
                    }]);
                }
            }
        }
        return Err(unresolvable(
            trimmed,
            "expected 'Double-click \"<text>\"' or 'Double-click the [2nd ]\"<text>\"'",
        ));
    }

    // `Hover over [the [Nth ]]"<text>"` → move the pointer onto an
    // element, no press/release; hover state persists until the next
    // explicit pointer action. The `over` is mandatory: there is no
    // `Hover "<text>"` shorthand. The rest mirrors the right-click form
    // exactly, including the scope suffix.
    if let Some(after_hover) = strip_prefix_ci(trimmed, "hover ") {
        let near_miss = || {
            Err(unresolvable(
                trimmed,
                "expected 'Hover over \"<text>\"' or 'Hover over the [2nd ]\"<text>\"'",
            ))
        };
        let Some(rest) = strip_prefix_ci(after_hover.trim(), "over ") else {
            return near_miss();
        };
        let rest = rest.trim();
        let (nth, rest) = match strip_prefix_ci(rest, "the ") {
            Some(after_the) => split_ordinal(after_the.trim()),
            None => (None, rest),
        };
        if let Some(quoted) = rest.strip_prefix('"') {
            if let Some((label, tail)) = quoted_label(quoted) {
                let (dialog, tail) = split_dialog(trimmed, tail)?;
                let (scope, tail) = split_scope(trimmed, &tail)?;
                if tail.is_empty() {
                    return Ok(vec![ResolvedAction::Hover {
                        target: scoped_target(trimmed, nth, label, scope)?,
                        label: label.to_string(),
                        dialog,
                    }]);
                }
            }
        }
        return near_miss();
    }

    // `Drag [the [Nth ]]"<source>" onto [the [Nth ]]"<target>"` → press
    // at the source, move across with the button held, release on the
    // target. The `onto` is mandatory and there is no shorthand: a drag
    // with one named end could only be a guess about the other.
    if let Some(after_drag) = strip_prefix_ci(trimmed, "drag ") {
        let near_miss = || {
            Err(unresolvable(
                trimmed,
                "expected 'Drag \"<source>\" onto \"<target>\"' \
                     or 'Drag the [2nd ]\"<source>\" onto the [2nd ]\"<target>\"'",
            ))
        };
        let one_end = |rest: &str| -> Option<(Option<u32>, String, String)> {
            let rest = rest.trim();
            let (nth, rest) = match strip_prefix_ci(rest, "the ") {
                Some(after_the) => split_ordinal(after_the.trim()),
                None => (None, rest),
            };
            let quoted = rest.strip_prefix('"')?;
            let (label, tail) = quoted_label(quoted)?;
            Some((nth, label.to_string(), tail.to_string()))
        };
        let Some((nth, label, tail)) = one_end(after_drag) else {
            return near_miss();
        };
        let Some(after_onto) = strip_prefix_ci(tail.trim(), "onto ") else {
            return near_miss();
        };
        let Some((onto_nth, onto_label, tail)) = one_end(after_onto) else {
            return near_miss();
        };
        if !tail.trim().is_empty() {
            return near_miss();
        }
        return Ok(vec![ResolvedAction::Drag {
            target: with_nth(nth, target_from_label(&label)),
            label,
            onto: with_nth(onto_nth, target_from_label(&onto_label)),
            onto_label,
        }]);
    }

    // `Click [the [Nth ]]"<text>"` → any interactable element showing
    // <text> (tabs, links, menu options, list rows), or a `css:` target.
    if let Some(rest) = strip_prefix_ci(trimmed, "click ") {
        let rest = rest.trim();
        let (nth, rest) = match strip_prefix_ci(rest, "the ") {
            Some(after_the) => split_ordinal(after_the.trim()),
            None => (None, rest),
        };
        if let Some(quoted) = rest.strip_prefix('"') {
            if let Some((label, tail)) = quoted_label(quoted) {
                // The scope suffix again: `Click the "Actions" column of
                // the row containing "Grace Hopper"` was documented for
                // two releases and never parsed, because this slot
                // required an EMPTY tail and the cell parse lived only
                // in the assertion resolver.
                let (dialog, tail) = split_dialog(trimmed, tail)?;
                let (scope, tail) = split_scope(trimmed, &tail)?;
                // A role noun after the label is how people write it -
                // `Click the "5" button`, `Click the "Reports" tab` - and
                // it never changes which element resolves. Refused, the
                // step fell through to the model, which on `app: vision`
                // answered a Calculator keypad with a `click_at` the
                // vision driver could not perform.
                if tail.is_empty() || is_click_noun(&tail) {
                    return Ok(vec![ResolvedAction::Press {
                        target: scoped_target(trimmed, nth, label, scope)?,
                        label: label.to_string(),
                        dialog,
                    }]);
                }
            }
        }
        return Err(unresolvable(
                trimmed,
                "expected 'Click \"<text>\"' or 'Click the [2nd ]\"<text>\"[ button|link|tab|key|icon]'",
            ));
    }

    Err(unresolvable(
        trimmed,
        "expected 'Type <text> into the <id>|\"<label>\" field', 'Press the \
             <id>|\"<label>\" button', 'Click \"<text>\"', 'Clear the … field', \
             'Press <Key>', or 'Wait until page shows <text>'",
    ))
}

// These tests live in `tests/unit/rules/web.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/rules/web.rs"]
mod tests;
