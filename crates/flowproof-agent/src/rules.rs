//! Deterministic step resolution, per app.
//!
//! This is the first, rule-based "authoring backend": each supported app has
//! a small vocabulary of natural-language steps mapped to concrete UIA
//! targets. LLM-backed authoring for arbitrary apps slots in beside it later
//! — the recorder only consumes the resolved actions, not the rules.

use flowproof_trace::format::KeyModifier;

use crate::spec::SpecStep;

#[derive(Debug, thiserror::Error)]
pub enum RulesError {
    #[error("cannot resolve step '{step}': {reason}")]
    Unresolvable { step: String, reason: String },
    /// A shape the grammar RECOGNISES and deliberately declines — distinct
    /// from one it merely failed to parse, because the two must be handled
    /// differently.
    ///
    /// `Unresolvable` means "the rules did not understand this", and the
    /// honest response is to ask the model author. But a declined shape IS
    /// understood: someone decided it should not exist. Sending it to the
    /// model does not get it built, it gets it silently reinterpreted —
    /// `Click "Next" until the label changes` grounds as ONE click, records
    /// green, and then fails one replay in five. The decline has to outrank
    /// the fallback or it is not a decline at all.
    #[error("cannot resolve step '{step}': {reason}")]
    Refused { step: String, reason: String },
    #[error("no rules for app '{0}' (supported: calc, notepad, web, sap, vision, windows)")]
    UnsupportedApp(String),
}

/// What an action targets: a UIA automation id, a CSS selector, or a text
/// anchor (visible text / accessible label / placeholder — how elements
/// without ids are addressed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    AutomationId(String),
    Css(String),
    Text(String),
    /// The whole readable surface — the page for a browser, the foreground
    /// window's subtree for a desktop app, the OCR'd frame for a vision
    /// adapter. `page shows X` asserts against this, not against any
    /// provenance-specific selector.
    Surface,
    /// The nth (1-based) element matching the inner css/text target —
    /// `Type email into the 2nd "Field Name" field`.
    Nth(u32, Box<Target>),
    /// A table cell, addressed by IDENTITY: the column's header text and an
    /// anchor that identifies the row (`the "Status" column of the row
    /// containing "Grace Hopper"`). Resolved at replay by header text and
    /// row anchor, never by position, so it survives column reorder and row
    /// insertion - the whole point of #58.
    Cell {
        column: String,
        anchor: String,
        /// Additional anchors that must ALSO be in the same row - the way
        /// a row is named when one column is not unique.
        also: Vec<String>,
    },
    /// An element addressed INSIDE a container identified by an anchor:
    /// `the "Amount" in the item containing "Invoice 4711"`. The container
    /// is the bare word `item` (a closed list of list-ish roles) or an
    /// explicit `css:`/`id:` selector; the inner target resolves with the
    /// ORDINARY ladder, rooted at the container rather than page-wide.
    Scoped {
        container: String,
        anchor: String,
        /// Additional anchors that must ALSO be in the same container.
        also: Vec<String>,
        inner: Box<Target>,
    },
    /// An element addressed inside a SAME-ORIGIN iframe:
    /// `the "Total" in the iframe "checkout"`. The frame is found first by
    /// its own identity (title/name/id/aria-label, or an explicit
    /// `css:` selector), and the inner target resolves inside THAT
    /// document - never the main one. Web-only, assertions only in v1.
    Framed {
        frame: String,
        inner: Box<Target>,
    },
}

impl Target {
    pub fn id(id: impl Into<String>) -> Self {
        Target::AutomationId(id.into())
    }

    pub fn css(css: impl Into<String>) -> Self {
        Target::Css(css.into())
    }

    pub fn text(text: impl Into<String>) -> Self {
        Target::Text(text.into())
    }

    pub fn nth(n: u32, inner: Target) -> Self {
        Target::Nth(n, Box::new(inner))
    }
}

/// Build the execution-time dialog arm from a recorded trace dialog,
/// resolving any `${VAR}` in the prompt reply NOW - at record and every
/// replay alike, exactly like `TypeText.text`, so only the reference ever
/// lived in the trace. Shared by the record and replay execution loops.
pub fn dialog_arm(
    dialog: &flowproof_trace::format::Dialog,
) -> Result<flowproof_driver::DialogArm, flowproof_trace::secret::MissingSecret> {
    use flowproof_trace::format::DialogDisposition as D;
    let reply = match &dialog.reply {
        Some(reply) => Some(flowproof_trace::secret::resolve_refs(reply)?),
        None => None,
    };
    Ok(flowproof_driver::DialogArm {
        disposition: match dialog.disposition {
            D::Accept => flowproof_driver::DialogDisposition::Accept,
            D::Dismiss => flowproof_driver::DialogDisposition::Dismiss,
        },
        message: dialog.message.clone(),
        reply,
    })
}

/// The dialog folded into a resolved trigger action, if any. Only the four
/// trigger actions can carry one.
pub fn action_dialog(action: &ResolvedAction) -> Option<&flowproof_trace::format::Dialog> {
    match action {
        ResolvedAction::Press { dialog, .. }
        | ResolvedAction::ContextClick { dialog, .. }
        | ResolvedAction::DoubleClick { dialog, .. }
        | ResolvedAction::Hover { dialog, .. } => dialog.as_ref(),
        _ => None,
    }
}

/// Parse a leading `"quoted label"` off `rest`, returning (label, tail).
fn quoted_label(rest: &str) -> Option<(&str, &str)> {
    let end = rest.find('"')?;
    let label = &rest[..end];
    (!label.is_empty()).then_some((label, rest[end + 1..].trim()))
}

/// A concrete action planned from one natural-language step. One step may
/// expand to several actions (e.g. `Type 53` in calc → two button presses).
// PartialEq only: AssertScreenshot's threshold is an f64.
#[derive(Debug, Clone, PartialEq)]
pub enum ResolvedAction {
    /// Press (invoke/click) an element.
    Press {
        target: Target,
        /// Human-readable label (recorded as the selector name hint).
        label: String,
        /// A native dialog disposition folded into this trigger via the
        /// dialog suffix (`Click "Delete", accepting the "…" dialog`). The
        /// handler is armed BEFORE the click dispatches, since a JS dialog
        /// blocks synchronously. Web-only at execution.
        dialog: Option<flowproof_trace::format::Dialog>,
    },
    /// Type literal text into an element.
    TypeText { target: Target, text: String },
    /// Set a file on a file-chooser input (`Upload logo.png into the
    /// "Avatar" field`). The input may be hidden behind a styled button.
    Upload { target: Target, path: String },
    /// Right-click an element (open its context menu).
    ContextClick {
        target: Target,
        /// Human-readable label (recorded as the selector name hint).
        label: String,
        /// A native dialog disposition folded into this trigger via the
        /// dialog suffix. Web-only at execution.
        dialog: Option<flowproof_trace::format::Dialog>,
    },
    /// Double-click an element (fire a real `dblclick`). The post-condition
    /// is app-defined, exactly like a plain click's.
    DoubleClick {
        target: Target,
        /// Human-readable label (recorded as the selector name hint).
        label: String,
        /// A native dialog disposition folded into this trigger via the
        /// dialog suffix. Web-only at execution.
        dialog: Option<flowproof_trace::format::Dialog>,
    },
    /// Hover over an element: move the pointer onto it, no press/release.
    /// Hover state persists until the next explicit pointer action; the
    /// post-condition is app-defined, exactly like a plain click's.
    Hover {
        target: Target,
        /// Human-readable label (recorded as the selector name hint).
        label: String,
        /// A native dialog disposition folded into this trigger via the
        /// dialog suffix. Web-only at execution.
        dialog: Option<flowproof_trace::format::Dialog>,
    },
    /// Drag one element onto another with the pointer held down. Mouse
    /// family only; the outcome is app-defined, which is why the grammar
    /// requires the next step to assert it.
    Drag {
        target: Target,
        label: String,
        onto: Target,
        onto_label: String,
    },
    /// Screenshot comparison against a named baseline. Record mints the
    /// masked baseline; replay compares with the same masks.
    AssertScreenshot {
        name: String,
        masks: Vec<String>,
        threshold: Option<f64>,
    },
    /// Type into whatever currently has keyboard focus (dropdown search
    /// boxes, pre-focused rename inputs).
    TypeFocused { text: String },
    /// Clear an input's current value (Playwright's `clear()`).
    Clear { target: Target },
    /// Read a target's text into a flow-scoped name for later comparison
    /// (`Remember the "Balance" as balance`). The VALUE never enters the
    /// trace - only the name does, exactly like a `${VAR}` secret.
    /// Click a point inside the element, as a percentage of its own box.
    /// For controls that read `offsetX`/`offsetY` and act on WHERE they
    /// were hit, the midpoint is one answer among many.
    ClickAt {
        target: Target,
        x_pct: f64,
        y_pct: f64,
    },
    /// Drive a `<select multiple>` to EXACTLY these options. Not a sequence
    /// of single selections: committing one option replaces the selection,
    /// so a sequence would leave the last one standing and say nothing.
    SelectOptions { target: Target, values: Vec<String> },
    /// Remember something about the target under `name`, for a later
    /// assertion or a later `Type` to use. `count` picks WHICH reading:
    /// false is the element's text, true is how many elements match.
    ///
    /// Either way the value is taken at execution time on record and on
    /// every replay, so it never enters the trace - the same indirection
    /// `${VAR}` secrets use.
    Capture {
        target: Target,
        name: String,
        count: bool,
    },
    /// `Wait until the download completes as <name> [within Ns]` — no
    /// target, like `TypeFocused`: a download belongs to the surface, not
    /// to an element on screen. Captures the resolved file path under
    /// `name`, read at execution time on record and every replay exactly
    /// like `Capture`.
    CaptureDownload { name: String, timeout_ms: u64 },
    /// Drive a checkbox-like control to a STATE (`Check`/`Uncheck`).
    /// Set-state rather than toggle, so the step means the same thing
    /// however the environment arrives: idempotent by design.
    SetChecked { target: Target, checked: bool },
    /// Press a named key, optionally with modifiers (`Enter`, `Ctrl+V`).
    PressKey {
        key: String,
        modifiers: Vec<KeyModifier>,
    },
    /// Navigate to a path or URL mid-flow (`Go to /settings`). Relative
    /// paths resolve against the flow URL's origin at execution time.
    Navigate { path: String },
    /// Reload the current page.
    Reload,
    /// Assert on an element's visible text. Assertions AUTO-WAIT: the
    /// engine polls until the expectation holds or `timeout_ms` elapses —
    /// deterministic (bounded, recorded in the trace), and what makes slow
    /// async UIs testable without sleeps.
    AssertText {
        target: Target,
        expected: String,
        matcher: TextMatch,
        /// How long the expectation may take to become true.
        timeout_ms: u64,
    },
    /// Assert an element's enabled/disabled state ("the \"Save\" is
    /// disabled") — a first-class form, not a css attribute-selector trick.
    /// `the "<target>" shows ${captured.<name>} [+|- <number>]`.
    AssertCaptured {
        target: Target,
        name: String,
        /// `None` = compare the text; `Some(n)` = compare numerically
        /// against the captured number plus n.
        offset: Option<f64>,
        timeout_ms: u64,
    },
    /// `the "<target>" checkbox is [not] checked`.
    /// How many elements match an anchor - `the "Row" appears 3 times`.
    /// Distinct from the substring count in `page shows X 3 times`: this
    /// counts ELEMENTS, which is what a list assertion actually means.
    AssertCount {
        target: Target,
        count: u64,
        timeout_ms: u64,
    },
    AssertChecked {
        target: Target,
        checked: bool,
        timeout_ms: u64,
    },
    AssertEnabled {
        target: Target,
        enabled: bool,
        timeout_ms: u64,
    },
    /// `the "<target>" attribute <name> is [not] <value>` /
    /// `has|does not have attribute <name>`. Web-only at execution; other
    /// adapters fail naming that their elements have no DOM attributes.
    AssertAttribute {
        target: Target,
        name: String,
        check: AttrCheck,
        timeout_ms: u64,
    },
    /// `the "<target>" style <prop> is [not] <value>`. `prop` is one of the
    /// closed allowlist (`color`, `background-color`, `text-transform`);
    /// colors compare canonically. Web-only at execution.
    AssertStyle {
        target: Target,
        prop: String,
        value: String,
        negate: bool,
        timeout_ms: u64,
    },
    /// `Scroll …` - move a container/element/page instantly. `target: None`
    /// scrolls the page itself (empty selectors, like `Press <Key>`).
    Scroll {
        target: Option<Target>,
        to: ScrollTo,
    },
    /// Assert that an element is (or is not) present on screen — the
    /// deterministic reading of "is visible" / "is not visible".
    AssertPresence {
        target: Target,
        present: bool,
        timeout_ms: u64,
    },
    /// Out-of-band SQL assertion: the posted record, not the pixel.
    AssertSql {
        connection: String,
        query: String,
        equals: Option<String>,
        timeout_ms: u64,
    },
    /// Out-of-band HTTP assertion.
    AssertApi {
        method: String,
        url: String,
        /// Request headers; values may carry raw `${VAR}` refs.
        headers: std::collections::BTreeMap<String, String>,
        /// Request body (JSON), `${VAR}` refs in string leaves.
        body: Option<serde_json::Value>,
        status: Option<u16>,
        body_contains: Option<String>,
        /// A dotted path into the JSON response body; a scalar-leaf existence
        /// check on its own, an equality check paired with `equals`.
        body_json: Option<String>,
        /// Expected value at `body_json` (string/number/bool). A string leaf
        /// may carry a raw `${VAR}` ref, resolved only at probe time.
        equals: Option<serde_json::Value>,
        /// A response-header NAME (case-insensitive); a presence check on its
        /// own, a value check paired with `header_equals`/`header_contains`.
        header: Option<String>,
        /// Exact expected header value; may carry a raw `${VAR}` ref.
        header_equals: Option<String>,
        /// Expected header substring; may carry a raw `${VAR}` ref.
        header_contains: Option<String>,
        /// Exact element count for the array at `body_json`.
        count: Option<u64>,
        /// Minimum element count for the array at `body_json`.
        count_at_least: Option<u64>,
        /// Override the method-derived retry policy (see `oob::is_retryable`).
        retry: Option<bool>,
        /// Capture name -> dotted response path, kept once the step passes.
        capture: std::collections::BTreeMap<String, String>,
        timeout_ms: u64,
    },
    /// Out-of-band spreadsheet assertion: the exported file on disk.
    AssertSpreadsheet {
        path: String,
        sheet: Option<String>,
        at: Option<String>,
        column: Option<String>,
        row_contains: Option<String>,
        equals: Option<String>,
        contains: Option<String>,
        timeout_ms: u64,
    },
}

/// How an [`ResolvedAction::AssertText`] expectation compares against the
/// element's live text.
/// Which security fact about a cookie an assertion checks. Value is NOT a
/// member and never will be: see `TextMatch::Cookie`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieFact {
    /// The cookie is present at all.
    Exists,
    /// Not readable by page scripts - the control that stops an XSS from
    /// exfiltrating a session.
    HttpOnly,
    /// Only sent over TLS.
    Secure,
    /// Carries an explicit expiry, so it outlives the browser session.
    Persistent,
}

impl CookieFact {
    /// How the fact reads in a failure message.
    pub fn label(self) -> &'static str {
        match self {
            CookieFact::Exists => "present",
            CookieFact::HttpOnly => "httpOnly",
            CookieFact::Secure => "secure",
            CookieFact::Persistent => "persistent",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextMatch {
    /// Substring present.
    Contains,
    /// Substring absent — `page does not show X`.
    NotContains,
    /// Substring occurs exactly N times — `page shows X 2 times`.
    CountEquals(u64),
    /// Exact equality.
    Equals,
    /// Compare the trailing numeric value instead of raw text.
    NumericEquals,
    /// The surface's URL equals the expectation - `page url is /signin`.
    /// See `url_matches` in flowproof-replay for what "equals" means for a
    /// path, a path with a query, and a whole URL.
    UrlEquals,
    /// The surface's URL contains the expectation - `page url contains x`.
    UrlContains,
    /// A cookie FACT - `cookie "session" is httpOnly`. The expectation
    /// carries the cookie NAME; this carries which fact. There is
    /// deliberately no value form: a session cookie's value is a
    /// credential, and a fact that cannot be compared cannot leak into a
    /// trace or a failure message.
    Cookie(CookieFact),
    /// The surface's document title equals the expectation -
    /// `page title is Settings`. Web-only: a desktop window has a caption,
    /// which is a different property under a different (future) phrase.
    TitleEquals,
    /// The surface's document title contains the expectation.
    TitleContains,
    /// The target's trimmed visible text (or input value) is empty
    /// (`true`) or non-empty (`false`). A first-class predicate: `shows ""`
    /// cannot express it - empty expected text is rejected and
    /// `contains ""` is vacuously true.
    Empty(bool),
}

/// What an attribute assertion checks. Value comparison is EXACT and
/// case-SENSITIVE (attributes are machine strings, not visible text - no
/// matching ladder, no substring); presence distinguishes a missing attribute
/// from a present-but-empty one (`download=""` counts as present).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrCheck {
    /// `attribute <name> is <value>` (`negate=false`), `is not <value>`
    /// (`negate=true`, passes when the attribute is ABSENT or has a DIFFERENT
    /// value).
    Value { value: String, negate: bool },
    /// `has attribute <name>` (`true`) / `does not have attribute <name>`
    /// (`false`).
    Present(bool),
}

/// Where a `Scroll` step moves the surface (mirrors the driver's `ScrollTo`,
/// which the recorder maps onto - rules never depend on the driver crate).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollTo {
    Top,
    Bottom,
    IntoView,
    /// An exact offset in pixels from the top of the scroll container.
    Offset(u32),
}

/// A capture name: `[a-z][a-z0-9_]*`. Deliberately narrow so a name can
/// never be confused with an expression or a `${VAR}` reference.
fn valid_capture_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Parse the WHOLE expected text as a capture reference:
/// `${captured.<name>}`, optionally `+ <number>` or `- <number>`.
///
/// This is the entire expression grammar and it is non-extensible by
/// construction: one reference, one operator, one literal, nothing that
/// composes. That is the guard against it growing into a language.
pub(super) fn parse_capture_ref(text: &str) -> Option<(String, Option<f64>)> {
    let rest = text.trim().strip_prefix("${captured.")?;
    let (name, tail) = rest.split_once('}')?;
    if !valid_capture_name(name) {
        return None;
    }
    let tail = tail.trim();
    if tail.is_empty() {
        return Some((name.to_string(), None));
    }
    // Written with `?` rather than a trailing `else { return None }`:
    // clippy's question_mark lint rejects the latter, and this repo has
    // already been bitten by that exact lint once (see the 0.2.x history).
    let (sign, literal) = match tail.strip_prefix('+') {
        Some(v) => (1.0, v.trim()),
        None => (-1.0, tail.strip_prefix('-')?.trim()),
    };
    // Digits only: no separators, no second capture, no nesting.
    if literal.is_empty()
        || !literal.chars().all(|c| c.is_ascii_digit() || c == '.')
        || literal.matches('.').count() > 1
        || literal.starts_with('.')
        || literal.ends_with('.')
    {
        return None;
    }
    literal
        .parse::<f64>()
        .ok()
        .map(|n| (name.to_string(), Some(sign * n)))
}

/// Default auto-wait for assertions (Playwright's expect default).
pub const ASSERT_TIMEOUT_MS: u64 = 10_000;
/// Default for explicit `Wait until …` steps — sized for slow backend
/// operations (a data-generation job, a report build).
pub const WAIT_STEP_TIMEOUT_MS: u64 = 60_000;

/// Resolve the auto-wait timeout for a step from its own natural-language
/// intent text: an explicit trailing `within <N>s` always wins, and absent
/// one, an explicit `wait until …` step gets the same long default the
/// deterministic grammar gives its own `wait until` forms (sized for slow
/// backend operations), while every other assertion gets the short one.
///
/// Model-authored steps never carry their own timeout field (see
/// `author.rs`'s `AuthoredAction` — there is no such field, by design: a
/// number the model invented would be no more trustworthy than one it
/// forgot), so this is the one place that decides it, reused by both the
/// deterministic and model-authoring paths rather than each guessing on its
/// own.
pub(crate) fn timeout_ms_for_intent(intent: &str) -> u64 {
    let (_, explicit) = split_within(intent.trim());
    explicit.unwrap_or_else(|| {
        if intent
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("wait until")
        {
            WAIT_STEP_TIMEOUT_MS
        } else {
            ASSERT_TIMEOUT_MS
        }
    })
}

/// Parse a trailing `within <N>s` / `within <N> seconds` qualifier off a
/// step, returning (rest, timeout override).
fn split_within(text: &str) -> (&str, Option<u64>) {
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

/// AutomationId of the Windows Calculator result display.
pub const CALC_DISPLAY_ID: &str = "CalculatorResults";

/// AutomationId of classic Notepad's edit control (Win32 control id 15).
pub const NOTEPAD_EDITOR_ID: &str = "15";

fn unresolvable(step: &str, reason: impl Into<String>) -> RulesError {
    RulesError::Unresolvable {
        step: step.to_string(),
        reason: reason.into(),
    }
}

/// Parse `"A", "B" and "C"` into its items.
///
/// Only the QUOTES delimit. Splitting on `,` or ` and ` would break the
/// moment an option reads "Rock, Paper and Scissors", which is ordinary app
/// text, and the break would be silent - three options selected where one
/// was meant. Separators between quoted items are skipped, not parsed.
fn quoted_list(step: &str, text: &str) -> Result<Vec<String>, RulesError> {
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

/// `… to <n>px` - an exact scroll offset. `None` when the tail is not an
/// offset form at all; an error when it looks like one but is malformed,
/// so `to 147` (no unit) cannot quietly mean something else if a second
/// unit is ever added.
fn parse_scroll_offset(step: &str, tail: &str) -> Result<Option<u32>, RulesError> {
    let tail = tail.trim();
    // Take the LAST ` to ` so a frame scope can sit between the label and
    // the offset: `… in the iframe "x" to 147px`. The tail arrives trimmed,
    // so the bare leading `to ` is the same case with no room for a space.
    let value = match rfind_ci(tail, " to ") {
        Some(pos) => tail[pos + " to ".len()..].trim(),
        None => match strip_prefix_ci(tail, "to ") {
            Some(rest) => rest.trim(),
            None => return Ok(None),
        },
    };
    if value.eq_ignore_ascii_case("the top")
        || value.eq_ignore_ascii_case("the bottom")
        || value.eq_ignore_ascii_case("top")
        || value.eq_ignore_ascii_case("bottom")
    {
        return Ok(None);
    }
    let Some(number) = value.strip_suffix("px") else {
        return Err(unresolvable(
            step,
            "a scroll offset needs its unit: write 'to 147px', not 'to 147'",
        ));
    };
    match number.trim().parse::<u32>() {
        Ok(px) => Ok(Some(px)),
        // A negative or fractional offset is refused rather than rounded:
        // an offset the author did not write is not one they can review.
        Err(_) => Err(unresolvable(
            step,
            "a scroll offset is a whole number of pixels from the top, e.g. 'to 147px'",
        )),
    }
}

fn refused(step: &str, reason: impl Into<String>) -> RulesError {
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
const DECLINED_SHAPES: &[(&str, &str)] = &[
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
fn declined_shape(step: &str) -> Option<&'static str> {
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

/// Case-insensitively strip an ASCII `prefix`, returning the rest of the
/// ORIGINAL string (case preserved). Boundary-safe: `get` returns None
/// when the cut would split a multibyte char, and an ASCII prefix cannot
/// match across one — so "no match" is the correct answer, never a panic.
fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// Case-insensitively strip an ASCII `suffix`, returning the front of the
/// ORIGINAL string (case preserved). Boundary-safe like `strip_prefix_ci`:
/// `text.len() - suffix.len()` is a byte offset that can land inside a
/// multibyte char (`4 × 5=20` with suffix ` times`), which must mean "no
/// match", not a slice panic — the 0.2.3 escape.
fn strip_suffix_ci<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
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
fn is_click_noun(tail: &str) -> bool {
    ["button", "link", "tab", "key", "icon"]
        .iter()
        .any(|noun| tail.eq_ignore_ascii_case(noun))
}

fn strip_role_noun(tail: &str) -> &str {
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
fn rfind_ci(text: &str, needle: &str) -> Option<usize> {
    ci_positions(text, needle).last()
}

fn ci_positions<'a>(text: &'a str, needle: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.char_indices().map(|(i, _)| i).filter(move |&i| {
        text.get(i..i + needle.len())
            .is_some_and(|window| window.eq_ignore_ascii_case(needle))
    })
}

/// Resolve one spec step into concrete actions for `app`. Out-of-band
/// assertions are app-independent — they never touch the UI at all.
///
/// NEVER panics: a panic inside parsing (the 0.2.2/0.2.3 multibyte
/// slice bugs were this class) is caught and degraded to a clean
/// `Unresolvable` error naming the step — one bad step must fail one
/// step, not abort the whole suite. The specific known sites are fixed;
/// this is the backstop for the variant nobody has written yet.
pub fn resolve_step(app: &str, step: &SpecStep) -> Result<Vec<ResolvedAction>, RulesError> {
    let explicit;
    let step = match step {
        SpecStep::Rules { rules } => {
            explicit = SpecStep::Plain(rules.clone());
            &explicit
        }
        other => other,
    };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // Declines are checked FIRST, on the raw text. A declined shape does
        // not parse, so without this it would reach the model author and be
        // improvised into a recording - the refusal has to outrank both the
        // parser and the fallback to mean anything.
        let intent = step.intent();
        if let Some(reason) = declined_shape(&intent) {
            return Err(refused(&intent, reason));
        }
        resolve_step_inner(app, step).and_then(|actions| {
            reject_framed_actions(&intent, &actions)?;
            Ok(actions)
        })
    }))
    .unwrap_or_else(|panic| {
        let detail = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("unknown panic");
        Err(unresolvable(
            &step.intent(),
            format!("internal parser error ({detail}) — please report this step text"),
        ))
    })
}

/// v1 fences iframe scoping to ASSERTIONS and a single point-driven action
/// (`Press`/plain `Click`). Both are dispatched as a REAL trusted click at
/// a page-absolute point FRAME_ACT computes for the frame's own element -
/// `isTrusted` is true, the same as a top-level click, so an application
/// checking it sees a genuine click. The remaining pointer actions
/// (double-click, right-click, hover, an explicit percent offset, file
/// upload) have no such point-computation wired up yet and stay refused,
/// each for the same reason a framed click USED to be refused entirely:
/// no trusted path exists for them, so shipping one would let a step pass
/// without having done anything.
fn reject_framed_actions(step: &str, actions: &[ResolvedAction]) -> Result<(), RulesError> {
    fn is_framed(target: &Target) -> bool {
        match target {
            Target::Framed { .. } => true,
            Target::Nth(_, inner) | Target::Scoped { inner, .. } => is_framed(inner),
            _ => false,
        }
    }
    for action in actions {
        // VALUE-DRIVING actions (Type, Clear, Check, Remember, Scroll) and
        // `Press` (a real trusted click) are allowed inside a frame; the
        // remaining pointer actions below stay refused - see the function
        // doc for why.
        let acting = match action {
            ResolvedAction::ContextClick { target, .. }
            | ResolvedAction::DoubleClick { target, .. }
            | ResolvedAction::Hover { target, .. }
            | ResolvedAction::ClickAt { target, .. }
            | ResolvedAction::Upload { target, .. } => target,
            _ => continue,
        };
        if is_framed(acting) {
            return Err(unresolvable(
                step,
                "this action is not supported inside an iframe. It can only dispatch an \
                 untrusted event (`isTrusted` is false), so an application that checks it \
                 does nothing and the step still passes - the release-without-effect false \
                 green. A plain Click or `Press … button` now works inside a frame (a real \
                 trusted click); this specific action does not yet. Drive it from the page \
                 itself, or use an action that sets and verifies a value: Type, Replace, \
                 Clear, Check/Uncheck, Remember, Scroll",
            ));
        }
    }
    Ok(())
}

fn resolve_step_inner(app: &str, step: &SpecStep) -> Result<Vec<ResolvedAction>, RulesError> {
    match step {
        SpecStep::AssertSql { assert_sql } => {
            return Ok(vec![ResolvedAction::AssertSql {
                connection: assert_sql.connection.clone(),
                query: assert_sql.query.clone(),
                equals: assert_sql.equals.clone(),
                timeout_ms: assert_sql
                    .timeout_seconds
                    .map_or(ASSERT_TIMEOUT_MS, |s| s * 1000),
            }]);
        }
        SpecStep::AssertApi { assert_api } => {
            let (method, url) = assert_api
                .request
                .split_once(' ')
                .map(|(m, u)| (m.trim(), u.trim()))
                .filter(|(m, u)| !m.is_empty() && !u.is_empty())
                .ok_or_else(|| {
                    unresolvable(
                        &assert_api.request,
                        "assert_api request must be '<METHOD> <url>' (e.g. 'GET ${API}/x')",
                    )
                })?;
            let method = method.to_ascii_uppercase();
            // A body on a bodyless method is a spec mistake — fail here,
            // before anything records, not with an HTTP surprise later.
            if assert_api.body.is_some() && matches!(method.as_str(), "GET" | "HEAD" | "DELETE") {
                return Err(unresolvable(
                    &assert_api.request,
                    "assert_api body is only sent for POST/PUT/PATCH",
                ));
            }
            // `equals` is a response-side check against the leaf named by
            // `body_json`; without a path there is nothing to compare.
            if assert_api.equals.is_some() && assert_api.body_json.is_none() {
                return Err(unresolvable(
                    &assert_api.request,
                    "assert_api equals requires body_json (the response path to compare)",
                ));
            }
            // Only scalar leaves compare: object/array `equals` has no
            // meaning here (no deep equality). String/number/bool only.
            if let Some(value) = &assert_api.equals {
                if value.is_object() || value.is_array() {
                    return Err(unresolvable(
                        &assert_api.request,
                        "assert_api equals must be a string, number, or boolean",
                    ));
                }
            }
            // A count asks how many elements are at `body_json`; without a
            // path there is nothing to count (mirrors `equals`).
            if (assert_api.count.is_some() || assert_api.count_at_least.is_some())
                && assert_api.body_json.is_none()
            {
                return Err(unresolvable(
                    &assert_api.request,
                    "assert_api count/count_at_least requires body_json (the path to the array)",
                ));
            }
            // Exactly-N and at-least-N are one question asked two ways.
            if assert_api.count.is_some() && assert_api.count_at_least.is_some() {
                return Err(unresolvable(
                    &assert_api.request,
                    "assert_api sets at most one of count/count_at_least",
                ));
            }
            // `equals` wants a scalar leaf, a count wants an array: asking for
            // both at one path is a contradiction, not a refinement.
            if (assert_api.count.is_some() || assert_api.count_at_least.is_some())
                && assert_api.equals.is_some()
            {
                return Err(unresolvable(
                    &assert_api.request,
                    "assert_api count/count_at_least cannot pair with equals (a count needs an array, equals needs a scalar leaf)",
                ));
            }
            // `header_equals`/`header_contains` are response-side checks against
            // the header named by `header`; without a name there is nothing to
            // match (mirrors `equals` requiring `body_json`).
            if (assert_api.header_equals.is_some() || assert_api.header_contains.is_some())
                && assert_api.header.is_none()
            {
                return Err(unresolvable(
                    &assert_api.request,
                    "assert_api header_equals/header_contains requires header (the response header name)",
                ));
            }
            // At most one value predicate per header: equals OR contains.
            if assert_api.header_equals.is_some() && assert_api.header_contains.is_some() {
                return Err(unresolvable(
                    &assert_api.request,
                    "assert_api sets at most one of header_equals/header_contains",
                ));
            }
            // A capture is read back as `${captured.<name>}`, so it takes the
            // same names `Remember` does, and a path like `body_json`'s.
            if let Some((name, _)) = assert_api
                .capture
                .iter()
                .find(|(name, path)| !valid_capture_name(name) || path.trim().is_empty())
            {
                return Err(unresolvable(
                    &assert_api.request,
                    format!(
                        "assert_api capture '{name}' needs a name matching [a-z][a-z0-9_]* \
                         and a response path"
                    ),
                ));
            }
            return Ok(vec![ResolvedAction::AssertApi {
                method,
                url: url.to_string(),
                headers: assert_api.headers.clone(),
                body: assert_api.body.clone(),
                status: assert_api.status,
                body_contains: assert_api.body_contains.clone(),
                body_json: assert_api.body_json.clone(),
                equals: assert_api.equals.clone(),
                header: assert_api.header.clone(),
                header_equals: assert_api.header_equals.clone(),
                header_contains: assert_api.header_contains.clone(),
                count: assert_api.count,
                count_at_least: assert_api.count_at_least,
                retry: assert_api.retry,
                capture: assert_api.capture.clone(),
                timeout_ms: assert_api
                    .timeout_seconds
                    .map_or(ASSERT_TIMEOUT_MS, |s| s * 1000),
            }]);
        }
        SpecStep::AssertSpreadsheet { assert_spreadsheet } => {
            // Exactly one cell address: `at` alone, or `column` and
            // `row_contains` together — mirrors `assert_api`'s cross-field
            // rules (a config mistake fails here, before anything records,
            // not with a probe-time surprise).
            let has_at = assert_spreadsheet.at.is_some();
            let has_anchor =
                assert_spreadsheet.column.is_some() || assert_spreadsheet.row_contains.is_some();
            if has_at && has_anchor {
                return Err(unresolvable(
                    &assert_spreadsheet.path,
                    "assert_spreadsheet sets `at` OR `column`+`row_contains`, not both",
                ));
            }
            if !has_at && !has_anchor {
                return Err(unresolvable(
                    &assert_spreadsheet.path,
                    "assert_spreadsheet needs either `at` or both `column` and `row_contains`",
                ));
            }
            if has_anchor
                && (assert_spreadsheet.column.is_none()
                    || assert_spreadsheet.row_contains.is_none())
            {
                return Err(unresolvable(
                    &assert_spreadsheet.path,
                    "assert_spreadsheet's `column` and `row_contains` must be set together",
                ));
            }
            if assert_spreadsheet.equals.is_some() && assert_spreadsheet.contains.is_some() {
                return Err(unresolvable(
                    &assert_spreadsheet.path,
                    "assert_spreadsheet sets at most one of equals/contains",
                ));
            }
            return Ok(vec![ResolvedAction::AssertSpreadsheet {
                path: assert_spreadsheet.path.clone(),
                sheet: assert_spreadsheet.sheet.clone(),
                at: assert_spreadsheet.at.clone(),
                column: assert_spreadsheet.column.clone(),
                row_contains: assert_spreadsheet.row_contains.clone(),
                equals: assert_spreadsheet.equals.clone(),
                contains: assert_spreadsheet.contains.clone(),
                timeout_ms: assert_spreadsheet
                    .timeout_seconds
                    .map_or(ASSERT_TIMEOUT_MS, |s| s * 1000),
            }]);
        }
        // A whole-run control assertion, not a per-step driver action: the
        // record-time store-guard and the replay scan enforce it out of band
        // against the captured corpus. It performs nothing on the UI, so it
        // resolves to zero actions on every app kind.
        SpecStep::AssertNoSecretLeak { .. } => return Ok(Vec::new()),
        SpecStep::AssertScreenshot { assert_screenshot } => {
            if assert_screenshot.name.trim().is_empty()
                || assert_screenshot.name.contains(['/', '\\'])
            {
                return Err(unresolvable(
                    &assert_screenshot.name,
                    "assert_screenshot name must be a plain file name (no path separators)",
                ));
            }
            // `@` is the surface qualifier: a multi-surface flow's baseline
            // is stored as `<name>@<surface>.png`, so a user name carrying
            // one could collide with another surface's baseline.
            if assert_screenshot.name.contains('@') {
                return Err(unresolvable(
                    &assert_screenshot.name,
                    "assert_screenshot name must not contain `@` (reserved for the \
                     surface qualifier)",
                ));
            }
            return Ok(vec![ResolvedAction::AssertScreenshot {
                name: assert_screenshot.name.clone(),
                masks: assert_screenshot.mask.clone(),
                threshold: assert_screenshot.threshold,
            }]);
        }
        _ => {}
    }
    match app {
        "calc" => calc::resolve(step),
        "notepad" => notepad::resolve(step),
        "web" => web::resolve(step),
        "sap" => sap::resolve(step),
        // Pixels-only mode shares the generic grammar too: quoted labels
        // are OCR text anchors, asserts read the OCR'd surface.
        "vision" => sap::resolve(step),
        // Arbitrary Windows apps (#66/#67): the SAME documented forms, acting
        // through UI Automation. Not new vocabulary - the grammar is shared;
        // what differs is which forms an adapter can actually perform.
        "windows" => windows::resolve(step),
        other => Err(RulesError::UnsupportedApp(other.to_string())),
    }
}

/// `css:` targets by CSS selector, `id:` by native id (UIA automation id,
/// SAP scripting id) — adapter-specific escape hatches inside a quoted
/// label. `text:` is the scene token for a text anchor, and is unwrapped
/// for the same reason: the authoring model is told to copy listed tokens
/// into quotes, and on `app: vision` every listed token is a `text:` one.
/// Left wrapped, the quoted label became `Text("text:Email")`, which no
/// scene entry ever grounds to. Everything else is a text anchor,
/// meaningful on every provenance.
fn target_from_label(label: &str) -> Target {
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
fn split_nth_token(token: &str) -> Option<(u32, &str)> {
    let (n, inner) = token.strip_prefix("nth:")?.split_once(':')?;
    let n = n.parse::<u32>().ok().filter(|n| *n >= 1)?;
    (!inner.trim().is_empty()).then_some((n, inner))
}

/// Parse an optional leading 1-based ordinal (`2nd `, `3rd `, `10th `)
/// off `rest`, returning it with the remainder.
fn split_ordinal(rest: &str) -> (Option<u32>, &str) {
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

fn with_nth(nth: Option<u32>, target: Target) -> Target {
    match nth {
        Some(n) => Target::nth(n, target),
        None => target,
    }
}

/// `to the bottom` / `to bottom` / `to the top` / `to top` -> the edge (the
/// article is optional). Used for both the page form (`Scroll to the bottom`)
/// and the container form (`Scroll the "List" to the top`).
fn parse_scroll_edge(s: &str) -> Option<ScrollTo> {
    let rest = strip_prefix_ci(s.trim(), "to ")?.trim_start();
    let rest = strip_prefix_ci(rest, "the ")
        .map(str::trim_start)
        .unwrap_or(rest);
    let rest = rest.trim_end();
    if rest.eq_ignore_ascii_case("bottom") {
        Some(ScrollTo::Bottom)
    } else if rest.eq_ignore_ascii_case("top") {
        Some(ScrollTo::Top)
    } else {
        None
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
enum Scope {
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

/// The opening of a capture reference, from the crate that resolves them.
pub use flowproof_trace::captures::OPEN as CAPTURE_OPEN;

/// The `Press <Mod>+<Key>` chord grammar, shared with the model author so a
/// model's `press_key` resolves a chord exactly as a spec step does.
pub(crate) use web::parse_key_chord;

/// Is every capture reference in this step confined to the VALUE of a
/// `Type … into the …` step?
///
/// A capture may steer what gets *typed* and nothing else. Letting one pick
/// an element, a URL or a key would hand the app under test control over
/// what the flow does next; letting it supply text is data entry — what a
/// user does with a generated id they were just shown, and the only way a
/// per-run value can be entered at all, since there is no literal to record.
fn capture_ref_is_typed(trimmed: &str) -> bool {
    let Some(rest) = strip_prefix_ci(trimmed, "type ") else {
        return false;
    };
    let Some(pos) = rfind_ci(rest, " into the ") else {
        return false;
    };
    let (value, target) = rest.split_at(pos);
    value.contains(CAPTURE_OPEN) && !target.contains(CAPTURE_OPEN)
}

/// `F1`–`F12` in canonical spelling, or `None` for anything else.
///
/// Deliberately a parse rather than twelve more entries in `NAMED_KEYS`, so
/// it mirrors `flowproof_driver::virtual_key`, which already maps `F<n>` to
/// `0x6F + n`. The keystroke half has always worked; only the grammar
/// refused to author it.
fn function_key(key: &str) -> Option<String> {
    let n: u8 = key.strip_prefix(['F', 'f'])?.parse().ok()?;
    (1..=12).contains(&n).then(|| format!("F{n}"))
}

/// A container must name itself: the bare word `item` (the closed list of
/// list-ish roles) or an explicit selector. A plain quoted noun cannot -
/// "the Transaction" is not a thing the DOM knows.
const CONTAINER_FORM: &str = "a container must be the word `item` or a quoted \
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
fn quoted_anchors(after: &str, noun: &str) -> Result<(String, Vec<String>, String), String> {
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
fn strip_cell_suffix(tail: &str) -> Option<Result<(Scope, String), String>> {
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
fn container_keyword_positions(tail: &str) -> Vec<(usize, &'static str)> {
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
fn parse_container_word(text: &str) -> Result<String, String> {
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
fn parse_container_phrase(after: &str) -> Option<Result<(Scope, String), String>> {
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
fn parse_frame_phrase(after: &str) -> Option<Result<(Scope, String), String>> {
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
const FRAME_FORM: &str = "an iframe must be named: `in the iframe \"<title>\"` or \
                          `in the iframe \"css:<selector>\"`";

/// Find an iframe phrase anywhere in `tail` and cut it OUT, exactly as
/// `strip_container_suffix` does for containers - so a role noun before the
/// phrase and a predicate after it end up adjacent.
fn strip_frame_suffix(tail: &str) -> Option<Result<(Scope, String), String>> {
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
fn strip_container_suffix(tail: &str) -> Option<Result<(Scope, String), String>> {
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
fn strip_scope_suffix(tail: &str) -> Option<Result<(Scope, String), String>> {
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

const ORDINAL_SCOPE: &str = "an ordinal cannot address a scoped target: the target is \
                             identified by its container and anchor, not by position";
const ORDINAL_FRAME: &str = "an ordinal cannot address an iframe: name the frame by its \
                             title, name, or id, not by position";
const ORDINAL_CELL: &str = "an ordinal cannot address a cell: a cell is identified by its \
                            column and row anchor, not by position";

/// Split an optional scope phrase off a target's tail. A malformed phrase
/// is a parse error for the whole step.
fn split_scope<'a>(
    step: &str,
    tail: &'a str,
) -> Result<(Option<Scope>, std::borrow::Cow<'a, str>), RulesError> {
    match strip_scope_suffix(tail) {
        None => Ok((None, std::borrow::Cow::Borrowed(tail))),
        Some(Err(reason)) => Err(unresolvable(step, reason)),
        Some(Ok((scope, rest))) => Ok((Some(scope), std::borrow::Cow::Owned(rest))),
    }
}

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
fn split_dialog<'a>(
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

/// Whether `text` starts with `word` (ASCII case-insensitive) as a whole
/// word - the next char must be whitespace or the end, so `answering` never
/// matches a longer accidental prefix.
fn starts_with_word_ci(text: &str, word: &str) -> bool {
    strip_prefix_ci(text, word)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

/// Parse the dialog clause (the text after the introducing comma).
fn parse_dialog_clause(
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
fn parse_dialog_message(step: &str, rest: &str) -> Result<Option<String>, RulesError> {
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

/// The final target for a quoted label with an optional ordinal and an
/// optional scope. Ordinals are rejected on BOTH halves here, so every slot
/// rejects them identically.
fn scoped_target(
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

/// The PROVENANCE-AGNOSTIC assertion grammar, shared by every app profile.
/// Forms describe WHAT to check; how each target resolves is the adapter's
/// business (surface = page / window subtree / OCR frame; `<id>` = DOM id /
/// UIA AutomationId; quoted labels = text anchors). Apps layer their own
/// sugar on top (calc's `display shows`, notepad's `document contains`).
mod assertions {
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
                        let (name, after) =
                            rest.split_once(char::is_whitespace).ok_or_else(|| {
                                unresolvable(
                                    trimmed,
                                    "expected 'attribute <name> is [not] <value>'",
                                )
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
                        let (prop, after) =
                            rest.split_once(char::is_whitespace).ok_or_else(|| {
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
}

mod calc {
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
}

mod notepad {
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
}

/// The target an action addresses, when it addresses one.
fn action_target(action: &ResolvedAction) -> Option<&Target> {
    match action {
        ResolvedAction::Press { target, .. }
        | ResolvedAction::TypeText { target, .. }
        | ResolvedAction::Upload { target, .. }
        | ResolvedAction::ContextClick { target, .. }
        | ResolvedAction::DoubleClick { target, .. }
        | ResolvedAction::Hover { target, .. }
        | ResolvedAction::Clear { target }
        | ResolvedAction::SetChecked { target, .. }
        | ResolvedAction::Capture { target, .. }
        | ResolvedAction::AssertCaptured { target, .. }
        | ResolvedAction::AssertText { target, .. }
        | ResolvedAction::AssertPresence { target, .. }
        | ResolvedAction::AssertChecked { target, .. }
        | ResolvedAction::AssertEnabled { target, .. } => Some(target),
        _ => None,
    }
}

/// Does this target address an element by CSS? Looks through an ordinal.
fn target_uses_css(target: &Target) -> bool {
    match target {
        Target::Css(_) => true,
        Target::Nth(_, inner) => target_uses_css(inner),
        // Either half of a scoped target may be a `css:` selector, and a
        // UIA tree has no CSS on either.
        Target::Scoped {
            container, inner, ..
        } => container.starts_with("css:") || target_uses_css(inner),
        _ => false,
    }
}

/// Arbitrary Windows apps driven through UI Automation.
///
/// The grammar is the shared one - the same forms the docs already list -
/// so this module's job is not to invent syntax but to say honestly which
/// of those forms this adapter performs. A form that is merely unimplemented
/// gets an error naming it, rather than silently doing something else.
mod windows {
    use super::*;

    pub(super) fn resolve(step: &SpecStep) -> Result<Vec<ResolvedAction>, RulesError> {
        match step {
            SpecStep::Plain(text) => resolve_plain(text),
            other => {
                let actions = sap::resolve(other)?;
                for action in &actions {
                    reject_unsupported(&other.intent(), action)?;
                }
                Ok(actions)
            }
        }
    }

    /// The generic action grammar, performed through UI Automation. This is
    /// the whole vocabulary any UIA-driven app gets — `calc` and `notepad`
    /// fall back here too (#67), so their sugar is an alias layer, not a
    /// cage.
    pub(super) fn resolve_plain(text: &str) -> Result<Vec<ResolvedAction>, RulesError> {
        let actions = web::resolve_plain(text)?;
        for action in &actions {
            reject_unsupported(text.trim(), action)?;
        }
        Ok(actions)
    }

    /// v1 scope. Everything rejected here is additive later; saying "not
    /// implemented" is honest, quietly doing something else is not.
    fn reject_unsupported(intent: &str, action: &ResolvedAction) -> Result<(), RulesError> {
        let not_yet = |what: &str| {
            Err(unresolvable(
                intent,
                format!("{what} is not implemented for windows apps yet"),
            ))
        };
        match action {
            ResolvedAction::ContextClick { .. } => return not_yet("right-click"),
            ResolvedAction::DoubleClick { .. } => return not_yet("double-click"),
            ResolvedAction::Hover { .. } => return not_yet("hover"),
            ResolvedAction::Upload { .. } => return not_yet("upload"),
            ResolvedAction::Navigate { .. } => return not_yet("`Go to`"),
            ResolvedAction::Reload => return not_yet("`Reload the page`"),
            _ => {}
        }
        // A `css:` target is a web-ism: a UIA tree has no CSS. Catching it
        // at parse time beats failing to resolve it against a live app.
        if let Some(target) = action_target(action) {
            if target_uses_css(target) {
                return Err(unresolvable(
                    intent,
                    "`css:` selectors are web-only; address a windows control by its \
                     visible label, or `id:<AutomationId>`",
                ));
            }
        }
        Ok(())
    }
}

mod sap {
    use super::*;

    /// SAP GUI shares the generic plain-step grammar (quoted labels are
    /// text anchors; `"id:wnd[0]/…"` addresses a scripting id directly)
    /// and the shared assertion grammar. `Go to /nVA01` navigates by
    /// transaction code — the sap-com driver types it into the command
    /// field, exactly how a user navigates SAP.
    pub(super) fn resolve(step: &SpecStep) -> Result<Vec<ResolvedAction>, RulesError> {
        match step {
            SpecStep::Plain(text) => web::resolve_plain(text),
            SpecStep::Assert { assert } => assertions::resolve(assert),
            // Out-of-band steps are dispatched before app resolution.
            other => Err(unresolvable(&other.intent(), "handled before app dispatch")),
        }
    }
}

mod web {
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
                    if tail.eq_ignore_ascii_case("checkbox") || (tail.is_empty() && scope.is_some())
                    {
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
}

// These tests live in `tests/unit/rules/tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/tests.rs"]
mod tests;

// These tests live in `tests/unit/rules/multibyte_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/multibyte_tests.rs"]
mod multibyte_tests;

// These tests live in `tests/unit/rules/windows_grammar_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/windows_grammar_tests.rs"]
mod windows_grammar_tests;

// These tests live in `tests/unit/rules/element_count_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/element_count_tests.rs"]
mod element_count_tests;

// These tests live in `tests/unit/rules/role_noun_tail_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/role_noun_tail_tests.rs"]
mod role_noun_tail_tests;

// These tests live in `tests/unit/rules/framed_target_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/framed_target_tests.rs"]
mod framed_target_tests;

// These tests live in `tests/unit/rules/cookie_assertion_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/cookie_assertion_tests.rs"]
mod cookie_assertion_tests;

// These tests live in `tests/unit/rules/page_title_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/page_title_tests.rs"]
mod page_title_tests;

// These tests live in `tests/unit/rules/scoped_target_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/scoped_target_tests.rs"]
mod scoped_target_tests;

// These tests live in `tests/unit/rules/dialog_suffix_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/dialog_suffix_tests.rs"]
mod dialog_suffix_tests;

// These tests live in `tests/unit/rules/spreadsheet_assertion_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/spreadsheet_assertion_tests.rs"]
mod spreadsheet_assertion_tests;

// These tests live in `tests/unit/rules/capture_download_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/capture_download_tests.rs"]
mod capture_download_tests;

// These tests live in `tests/unit/rules/missing_piece_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/missing_piece_tests.rs"]
mod missing_piece_tests;

// These tests live in `tests/unit/rules/near_miss_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/near_miss_tests.rs"]
mod near_miss_tests;

// These tests live in `tests/unit/rules/accepted_phrasing_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/accepted_phrasing_tests.rs"]
mod accepted_phrasing_tests;

// These tests live in `tests/unit/rules/attribute_style_near_miss_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/attribute_style_near_miss_tests.rs"]
mod attribute_style_near_miss_tests;

// These tests live in `tests/unit/rules/phrase_parser_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/phrase_parser_tests.rs"]
mod phrase_parser_tests;

// These tests live in `tests/unit/rules/out_of_band_step_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/rules/out_of_band_step_tests.rs"]
mod out_of_band_step_tests;
