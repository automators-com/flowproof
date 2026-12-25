//! What a step points at, and what reading the surface returns.

/// A native element selector. UIA drivers match the UIA properties (all set
/// fields must match); browser drivers match `css` (falling back to
/// `#automation_id`). A rename to `ElementSelector` is planned once the
/// surface settles.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiaSelector {
    pub automation_id: Option<String>,
    pub name: Option<String>,
    pub control_type: Option<String>,
    pub css: Option<String>,
    /// 1-based ordinal when several elements match (`the 2nd "Field Name"`).
    pub nth: Option<u32>,
    /// Spatial hint for pixels-only drivers: where the ACTION POINT sits
    /// relative to the matched text anchor (`inside`, `right_of`, …).
    /// Tree-backed drivers (UIA, web, SAP) ignore it — their match IS the
    /// element.
    pub relation: Option<String>,
    /// A table cell addressed by identity (#58). Web-only; resolved against
    /// the live DOM by column header text and row anchor, never position.
    pub cell: Option<CellQuery>,
    /// An element addressed INSIDE a container identified by an anchor
    /// (`the "Amount" in the item containing "Invoice 4711"`). Web-only,
    /// like `cell`: the container is found first, then the ordinary
    /// resolution ladder runs rooted at it.
    pub scope: Option<ScopeQuery>,
    /// An element addressed inside a SAME-ORIGIN iframe (`the "Total" in the
    /// iframe "checkout"`). Web-only. The frame is resolved first and the
    /// inner target is looked up in THAT document; a frame scope is a hard
    /// fence, never a hint that falls back to the main document.
    pub frame: Option<FrameQuery>,
    /// The `a11y` tier's accessible role (e.g. `"button"`), read from the
    /// browser's own accessibility tree. Deliberately NOT `control_type`:
    /// the structural tier already sets `control_type`+`name` together for
    /// web steps too (UIA-style names like `"Button"`), and conflating the
    /// two would make a structural selector's payload look like an a11y one
    /// to the web adapter's locator dispatch. Paired with `name` (the
    /// accessible name, the same field every other tier already uses for
    /// "what it's called"). Web-only; `None` on every other tier and every
    /// non-web adapter.
    pub role: Option<String>,
    /// The `a11y` tier's disambiguator: the nearest named ancestor's
    /// accessible name, when `role`+`name` alone might not be unique on the
    /// page. Web-only; `None` on every other tier.
    pub ancestor_name: Option<String>,
    /// Accessible role of the same ancestor, when recorded.
    pub ancestor_role: Option<String>,
}

/// A table cell to resolve by IDENTITY, not position (#58). `column` is the
/// header's visible text and `anchor` is text identifying the row; the
/// optional hints (`column_field` = a `data-field`/`col-id`/`column-{field}`
/// value, `row_id` = a row's `id`/`data-id`/`row-id`) are harvested at
/// record time and used as fallbacks so a renamed header or a text-edited
/// anchor still resolves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CellQuery {
    pub column: String,
    pub anchor: String,
    /// Additional anchors that must ALSO be present in the same row. Empty
    /// for the single-anchor form, which is every trace written before
    /// conjunction existed.
    pub also: Vec<String>,
    pub column_field: Option<String>,
    pub row_id: Option<String>,
}

/// Record-time hints harvested from a resolved cell (#58): the column's
/// field attribute and the row's id, recorded into the trace so replay can
/// fall back to them when the header text or the row anchor has since
/// changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CellHints {
    pub column_field: Option<String>,
    pub row_id: Option<String>,
}

/// Record-time accessibility identity for a resolved element: role and
/// accessible name from the browser's own computed accessibility tree, plus
/// the nearest named ancestor when that pair alone might not be unique.
/// Web-only (docs/fiori-reliability/FINDINGS.md's design note for the
/// `a11y` selector tier) - `role`/`name` are required because a selector
/// with neither identifies nothing; the ancestor pair is optional because
/// most elements don't need it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct A11yHints {
    pub role: String,
    pub name: String,
    pub ancestor_role: Option<String>,
    pub ancestor_name: Option<String>,
}

/// What the app was showing when a recording failed: the evidence a person
/// needs to act on the failure (`record --json`'s `failure.screen`). Every
/// field is best-effort and omitted when the driver cannot read it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct FailureScreen {
    /// The window title of the screen the flow was on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// SAP: the transaction code (`VA01`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transaction: Option<String>,
    /// SAP: the ABAP program and dynpro number (`SAPMV45A`, `0101`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen_number: Option<String>,
    /// The app's own message line - SAP's status bar.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<StatusMessage>,
    /// A modal window open over the screen, which is often where the app
    /// says what is wrong.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub popup: Option<PopupText>,
}

/// One message from the app's message line. `severity` is `error`,
/// `abort`, `warning`, `success` or `info`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StatusMessage {
    pub severity: String,
    pub text: String,
}

/// The title and visible text of a modal window.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PopupText {
    pub title: String,
    pub text: String,
}

/// An element addressed inside a CONTAINER identified by an anchor. The
/// container is either the bare word `item` (a closed list of list-ish
/// roles) or an explicit `css:`/`id:` selector, written exactly as the spec
/// wrote it; `anchor` is text identifying WHICH container. The inner target
/// is the ordinary one - css, native id, or text anchor - resolved rooted
/// at the container, never page-wide.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeQuery {
    pub container: String,
    pub anchor: String,
    /// Additional anchors that must ALSO be present in the same container.
    pub also: Vec<String>,
    pub inner_css: Option<String>,
    pub inner_id: Option<String>,
    pub inner_text: Option<String>,
    /// Record-time hint: the container's own id, used as a fallback when
    /// the anchor text has since changed (the `row_id` analog).
    pub container_id: Option<String>,
}

/// One text a surface reading includes, with the control it came from
/// (see [`AppDriver::surface_parts`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SurfacePart {
    /// The control's id on its surface (SAP: `wnd[0]/sbar`).
    pub id: String,
    /// The control's type (SAP: `GuiStatusbar`).
    pub kind: String,
    /// One text the surface reading includes from it: its text or tooltip.
    pub text: String,
}

/// An element inside a SAME-ORIGIN iframe. `frame` names the frame the way
/// any target names itself: a human anchor matched against the iframe's
/// title/name/id/aria-label, or an explicit `css:<selector>`. The inner
/// keys are the ordinary target, resolved inside the frame's own document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameQuery {
    pub frame: String,
    pub inner_css: Option<String>,
    pub inner_id: Option<String>,
    pub inner_text: Option<String>,
}

/// THE frame-miss wording, so a failure reads the same whether it surfaced
/// while recording or while replaying. Each state says what it actually is:
/// waiting cannot fix a cross-origin wall, and a frame that is simply absent
/// must name the frames that ARE there rather than leave a bare "not found".
pub fn frame_miss(frame: &str, probe: &FrameProbe) -> String {
    match probe {
        FrameProbe::CrossOrigin => format!(
            "iframe '{frame}' is cross-origin: flowproof reads same-origin frames only, so \
             this step cannot be checked (it was not silently passed)"
        ),
        FrameProbe::NoFrame { available } => {
            let seen = if available.is_empty() {
                "no iframes are on the page".to_string()
            } else {
                format!("iframes present: {}", available.join(", "))
            };
            format!("iframe '{frame}' was never found ({seen})")
        }
        FrameProbe::Ready { .. } => format!("the target was not found inside iframe '{frame}'"),
    }
}

/// What a frame probe learned. The three states are deliberately distinct so
/// nothing is ever conflated into a silent pass:
///
/// - `Ready` - the frame was reached and read.
/// - `NoFrame` - no iframe matched that name YET. A soft miss: the caller
///   keeps polling, because a frame can still be appearing.
/// - `CrossOrigin` - the frame exists but its document is walled off by the
///   same-origin policy. A hard stop with its own message: waiting cannot
///   fix it, and pretending the element is absent would be a lie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameProbe {
    Ready {
        /// Whether the inner target was found inside the frame.
        present: bool,
        /// Its text, when found (empty otherwise).
        text: String,
    },
    NoFrame {
        /// The iframes actually on the page, to name in the failure.
        available: Vec<String>,
    },
    CrossOrigin,
}

impl ScopeQuery {
    /// The CSS selector for the inner target, if it is addressed that way.
    pub fn inner_css_selector(&self) -> Option<String> {
        self.inner_css
            .clone()
            .or_else(|| self.inner_id.as_ref().map(|id| format!("#{id}")))
    }
}

/// Record-time hint and failure diagnostic for a scoped-container target:
/// the container's id (the `row_id` analog), plus whether the anchor is on
/// the surface without sitting in any container at all - the one miss whose
/// timeout message should name the fix rather than say "not found".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeHints {
    pub container_id: Option<String>,
    pub anchor_without_container: bool,
}

impl UiaSelector {
    pub fn automation_id(id: impl Into<String>) -> Self {
        Self {
            automation_id: Some(id.into()),
            ..Self::default()
        }
    }

    pub fn css(selector: impl Into<String>) -> Self {
        Self {
            css: Some(selector.into()),
            ..Self::default()
        }
    }

    /// The CSS selector a browser driver should use, if any.
    pub fn css_selector(&self) -> Option<String> {
        self.css
            .clone()
            .or_else(|| self.automation_id.as_ref().map(|id| format!("#{id}")))
    }

    pub fn is_empty(&self) -> bool {
        self.automation_id.is_none()
            && self.name.is_none()
            && self.control_type.is_none()
            && self.css.is_none()
            && self.cell.is_none()
            && self.scope.is_none()
            && self.frame.is_none()
    }

    pub fn with_nth(mut self, nth: Option<u32>) -> Self {
        self.nth = nth;
        self
    }

    pub fn with_relation(mut self, relation: Option<String>) -> Self {
        self.relation = relation;
        self
    }
}

impl std::fmt::Display for UiaSelector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts = Vec::new();
        if let Some(id) = &self.automation_id {
            parts.push(format!("automation_id={id}"));
        }
        if let Some(name) = &self.name {
            parts.push(format!("name={name}"));
        }
        if let Some(ct) = &self.control_type {
            parts.push(format!("control_type={ct}"));
        }
        if let Some(css) = &self.css {
            parts.push(format!("css={css}"));
        }
        if let Some(nth) = self.nth {
            parts.push(format!("nth={nth}"));
        }
        if let Some(cell) = &self.cell {
            parts.push(format!(
                "\"{}\" column of the row containing \"{}\"",
                cell.column, cell.anchor
            ));
        }
        if let Some(scope) = &self.scope {
            let inner = scope
                .inner_css_selector()
                .or_else(|| scope.inner_text.clone())
                .unwrap_or_default();
            parts.push(format!(
                "\"{inner}\" in the {} containing \"{}\"",
                scope.container, scope.anchor
            ));
        }
        write!(f, "{}", parts.join(","))
    }
}

// These tests live in `tests/unit/app/selector.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/app/selector.rs"]
mod tests;
