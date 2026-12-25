//! What a step resolves to: its target and the action or check to perform.

use super::*;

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

/// The target an action addresses, when it addresses one.
pub(super) fn action_target(action: &ResolvedAction) -> Option<&Target> {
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
pub(super) fn target_uses_css(target: &Target) -> bool {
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

// These tests live in `tests/unit/rules/action.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/rules/action.rs"]
mod tests;
