//! SAP GUI Scripting adapter (`sap-com`). The scripting API is the native
//! automation surface SAP ships with SAP GUI for Windows: every element has
//! a stable scripting id (`wnd[0]/usr/ctxtVBAK-AUART`), fields are set via
//! properties (not synthetic keystrokes), and buttons/menus are pressed
//! through the same interface the SAP test tools use. That id is this
//! provenance's NATIVE selector rung — deterministic replay needs nothing
//! else.
//!
//! Layering: [`SapAppDriver`] implements the platform-neutral `AppDriver`
//! on top of a small [`SapEngine`] trait. The Windows implementation talks
//! COM (late-bound `IDispatch`, the same calls a VBScript recording makes);
//! [`fake::FakeEngine`] is an in-memory SAP screen for tests, so the whole
//! record→trace→replay pipeline is exercised on every platform. Requires a
//! running SAP GUI with scripting enabled (`sapgui/user_scripting = TRUE`).

use std::time::Duration;

use flowproof_driver::{
    AppDriver, DriverError, FailureScreen, KeyMod, LoginCredentials, PixelRect, PopupText,
    StatusMessage, UiaSelector,
};

/// One element of the SAP screen, as the scripting API describes it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SapElement {
    /// Session-relative scripting id (`wnd[0]/usr/txtNAME`).
    pub id: String,
    /// Scripting type (`GuiTextField`, `GuiButton`, `GuiCTextField`, …).
    pub kind: String,
    /// Technical name (`VBAK-AUART`).
    pub name: String,
    /// Visible text: the field value, button caption, or label text.
    pub text: String,
    /// Human-readable tooltip / quick info.
    pub tooltip: String,
    /// SAP status-bar severity (`S`, `W`, `E`, `A`, or empty). Other
    /// component types normally leave this empty.
    pub message_type: String,
    /// Whether the element accepts input right now.
    pub changeable: bool,
    /// Checkbox / radio state, when the element has one.
    pub selected: Option<bool>,
    /// Screen rectangle, when known.
    pub rect: Option<PixelRect>,
    /// A hotspot: SAP shows it as a link a click follows (`IsHotspot`).
    /// Read only when the element is looked up by its id, never in a walk,
    /// so a screen-wide walk costs no extra round trips; false otherwise.
    pub hotspot: bool,
    /// An output field, which shows text and never takes input
    /// (`IsOField`). Read like `hotspot`.
    pub output_field: bool,
}

impl SapElement {
    /// Does this element answer to `needle` as a text anchor? The visible
    /// text, tooltip, and technical name all count — a spec says
    /// `the "Order Type" field`, the scripting API says `VBAK-AUART`.
    fn matches_text(&self, needle: &str) -> bool {
        let needle = needle.trim();
        !needle.is_empty()
            && (Self::without_required_marker(&self.text) == needle
                || Self::without_required_marker(&self.tooltip) == needle
                || self.name.trim() == needle)
    }

    /// SAP prefixes a mandatory field's label with `*` (e.g. `*Order Type`)
    /// — a screen-rendering convention, not part of the anchor a spec author
    /// would type or see when reading the field's label at a glance.
    fn without_required_marker(label: &str) -> &str {
        label
            .trim()
            .strip_prefix('*')
            .unwrap_or(label.trim())
            .trim()
    }
}

/// The scripting operations [`SapAppDriver`] needs from a live session.
/// Implemented by the COM bridge on Windows and by [`fake::FakeEngine`]
/// everywhere for tests.
pub trait SapEngine {
    /// Attach to a logged-in SAP GUI session. `connection` is the SAP Logon
    /// entry to select or open, starting SAP Logon when necessary (empty =
    /// attach-only). `credentials`, when given, name WHICH user this flow
    /// runs as: another user's session is not a candidate, and the login
    /// screen is completed from these rather than from the environment.
    fn connect(
        &mut self,
        connection: &str,
        credentials: Option<&LoginCredentials>,
        timeout: Duration,
    ) -> Result<(), DriverError>;
    /// Look an element up by scripting id. `Ok(None)` = not on screen.
    fn find_by_id(&mut self, id: &str) -> Result<Option<SapElement>, DriverError>;
    /// Flattened walk of the visible session tree, top-down.
    fn walk(&mut self) -> Result<Vec<SapElement>, DriverError>;
    fn set_text(&mut self, id: &str, text: &str) -> Result<(), DriverError>;
    fn press(&mut self, id: &str) -> Result<(), DriverError>;
    fn select(&mut self, id: &str) -> Result<(), DriverError>;
    fn set_selected(&mut self, id: &str, selected: bool) -> Result<(), DriverError>;
    fn set_focus(&mut self, id: &str) -> Result<(), DriverError>;
    /// Send a virtual key to the active window (Enter = 0, F1–F12 = 1–12…).
    fn send_vkey(&mut self, vkey: u16) -> Result<(), DriverError>;
    /// Close the active (topmost) window, as `Alt+F4` does for a user. The
    /// VKey table has no Alt chords, so this is the only way to send it.
    fn close_window(&mut self) -> Result<(), DriverError>;
    fn screen_size(&mut self) -> Result<(u32, u32), DriverError>;
    /// Maximize the connected session's main window and bring it to the
    /// foreground, as a headed browser is at launch, so a person watching
    /// the run sees the screen being driven. Scripting works on a window
    /// that is behind others, so this is for the watcher, not the driver.
    fn present_window(&mut self) -> Result<(), DriverError> {
        Ok(())
    }
    /// The session's `Info`: where the user is, for a failure report.
    /// `Ok(None)` when the engine cannot say.
    fn session_info(&mut self) -> Result<Option<SapSessionInfo>, DriverError> {
        Ok(None)
    }
}

/// The part of SAP's `session.Info` a failure report names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SapSessionInfo {
    pub transaction: String,
    pub program: String,
    pub screen_number: String,
}

/// Longest popup text a failure report carries; a popup listing a whole
/// table is evidence enough at this length.
const POPUP_TEXT_CAP: usize = 400;

/// The command field every SAP session has — `Go to /nVA01` types here.
const OKCODE_FIELD: &str = "wnd[0]/tbar[0]/okcd";

/// Which login to attempt: a staged one outranks the process-global
/// `SAP_USER`/`SAP_PASSWORD` pair; `Ok(None)` (neither configured) means
/// attach to a session somebody logged in by hand, as before. HALF an
/// environment is an error, not a silent wait at a login screen nobody is
/// watching. Outside the COM module so the precedence is tested everywhere.
fn login_for(staged: Option<&LoginCredentials>) -> Result<Option<LoginCredentials>, DriverError> {
    if let Some(credentials) = staged {
        return Ok(Some(credentials.clone()));
    }
    let non_empty = |name: &str| {
        std::env::var(name)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    match (non_empty("SAP_USER"), non_empty("SAP_PASSWORD")) {
        (None, None) => Ok(None),
        (Some(user), Some(password)) => Ok(Some(LoginCredentials {
            user,
            password,
            client: non_empty("SAP_CLIENT"),
            language: non_empty("SAP_LANGUAGE"),
        })),
        _ => Err(DriverError::Uia(
            "sap-com: auto-login requires both SAP_USER and SAP_PASSWORD (or a `login:` \
             block in the flow, which needs no environment at all)"
                .into(),
        )),
    }
}

/// Does this logged-in session belong to the user the flow asked for? With
/// nothing staged, always yes — a flow takes whatever session is open, as it
/// always has. With a user named, somebody else's session must NOT be a
/// candidate: driving it would run the flow as the wrong identity and pass.
/// SAP reports the user uppercased however it was typed.
fn session_user_matches(requested: Option<&LoginCredentials>, session_user: &str) -> bool {
    match requested {
        None => true,
        Some(credentials) => session_user
            .trim()
            .eq_ignore_ascii_case(credentials.user.trim()),
    }
}

/// SAP virtual key for a canonical key chord, per the scripting API's VKey
/// table: Enter=0, F1–F12=1–12, Shift+Fn=+12, Ctrl+Fn=+24, Ctrl+Shift+Fn=+36.
fn vkey_for(key: &str, modifiers: &[KeyMod]) -> Option<u16> {
    let shift = modifiers.contains(&KeyMod::Shift);
    let ctrl = modifiers.contains(&KeyMod::Ctrl);
    if modifiers
        .iter()
        .any(|m| matches!(m, KeyMod::Alt | KeyMod::Meta))
    {
        return None;
    }
    if key.eq_ignore_ascii_case("Enter") {
        return (!shift && !ctrl).then_some(0);
    }
    let f: u16 = key
        .strip_prefix(['F', 'f'])
        .and_then(|n| n.parse().ok())
        .filter(|n| (1..=12).contains(n))?;
    Some(match (shift, ctrl) {
        (false, false) => f,
        (true, false) => f + 12,
        (false, true) => f + 24,
        (true, true) => f + 36,
    })
}

/// Scripting types a model can act on — the grounding set for `scene()`.
const INTERACTABLE_KINDS: &[&str] = &[
    "GuiTextField",
    "GuiCTextField",
    "GuiPasswordField",
    "GuiComboBox",
    "GuiButton",
    "GuiCheckBox",
    "GuiRadioButton",
    "GuiTab",
    "GuiMenu",
    "GuiOkCodeField",
];

/// SAP keeps the main window in the session tree while a modal is open. Only
/// the highest numbered `wnd[n]` is the active surface; including background
/// windows lets assertions pass on text the user cannot currently act on.
fn window_index(id: &str) -> Option<u32> {
    let rest = id.strip_prefix("wnd[")?;
    rest.split_once(']')?.0.parse().ok()
}

fn active_window(elements: &[SapElement]) -> Option<u32> {
    elements
        .iter()
        .filter_map(|element| window_index(&element.id))
        .max()
}

/// `AppDriver` over a [`SapEngine`]. `E` is the COM bridge in production,
/// a fake in tests.
pub struct SapAppDriver<E: SapEngine> {
    engine: E,
    /// Staged before `launch`, like a web flow's session state. `None` =
    /// the historical behaviour: the environment pair, any open session.
    credentials: Option<LoginCredentials>,
    /// The scripting id `fingerprint` just found for a target named by its
    /// text, so `native_hint` asked straight after it for the same target
    /// doesn't walk the whole screen again (a walk takes many seconds).
    last_found: Option<(String, std::time::Instant, String)>,
}

/// How long a target found by its text is taken to still be the same
/// control. The recorder asks for its fingerprint and its id back to back,
/// before the action runs.
const LAST_FOUND_FOR: std::time::Duration = std::time::Duration::from_secs(5);

impl<E: SapEngine> SapAppDriver<E> {
    pub fn with_engine(engine: E) -> Self {
        Self {
            engine,
            credentials: None,
            last_found: None,
        }
    }

    /// The engine this driver drives — how a test outside this crate reads
    /// what the fake recorded (which user it connected as, what it typed).
    pub fn engine(&self) -> &E {
        &self.engine
    }

    /// Resolve a recorded selector to a live element: scripting id first
    /// (the native rung), then text anchor against the tree walk.
    fn resolve(&mut self, selector: &UiaSelector) -> Result<Option<SapElement>, DriverError> {
        if let Some(id) = &selector.automation_id {
            return self.engine.find_by_id(id);
        }
        let Some(needle) = selector.name.clone() else {
            return Ok(None);
        };
        let nth = selector.nth.unwrap_or(1).max(1) as usize;
        Ok(self
            .engine
            .walk()?
            .into_iter()
            .filter(|e| e.matches_text(&needle))
            .nth(nth - 1))
    }

    fn require(&mut self, selector: &UiaSelector) -> Result<SapElement, DriverError> {
        self.resolve(selector)?.ok_or_else(|| {
            DriverError::Uia(format!("sap: no element matches selector [{selector}]"))
        })
    }

    /// SAP GUI scripting calls can return successfully even when the
    /// application rejected the action. The actual failure is reported in
    /// `wnd[0]/sbar`, so promote error/abort messages to driver failures.
    fn reject_status_error(&mut self, action: &str) -> Result<(), DriverError> {
        let Some(status) = self.engine.find_by_id("wnd[0]/sbar")? else {
            return Ok(());
        };
        if matches!(status.message_type.trim(), "E" | "A") {
            let message = status.text.trim();
            return Err(DriverError::Uia(if message.is_empty() {
                format!(
                    "sap: {action} was rejected (status {})",
                    status.message_type
                )
            } else {
                format!("sap: {action} was rejected: {message}")
            }));
        }
        Ok(())
    }
}

#[cfg(windows)]
impl SapAppDriver<com::ComEngine> {
    /// The production driver: SAP GUI Scripting over COM.
    pub fn new() -> Result<Self, DriverError> {
        Ok(Self::with_engine(com::ComEngine::new()))
    }
}

impl<E: SapEngine> AppDriver for SapAppDriver<E> {
    fn launch(
        &mut self,
        command: &str,
        _window_name: &str,
        timeout: Duration,
    ) -> Result<(), DriverError> {
        // `command` carries the SAP Logon connection description (may be
        // empty: attach to whatever logged-in session exists).
        self.engine
            .connect(command, self.credentials.as_ref(), timeout)?;
        // Every launch presents, including a multi-surface return visit, so
        // coming back from the browser puts SAP in front again. A window
        // that will not come forward is no reason to fail a run that can
        // still drive it.
        if let Err(error) = self.engine.present_window() {
            eprintln!("sap: could not bring the SAP GUI window to the front: {error}");
        }
        Ok(())
    }

    fn stage_credentials(&mut self, credentials: LoginCredentials) -> Result<(), DriverError> {
        self.credentials = Some(credentials);
        Ok(())
    }

    /// The main window's title and transaction, SAP's status bar, and any
    /// popup open over it — where SAP says why it refused a step.
    fn failure_screen(&mut self) -> Option<FailureScreen> {
        let filled = |text: &str| Some(text.trim().to_string()).filter(|t| !t.is_empty());
        let mut screen = FailureScreen {
            title: self
                .engine
                .find_by_id("wnd[0]")
                .ok()
                .flatten()
                .and_then(|w| filled(&w.text)),
            ..FailureScreen::default()
        };
        if let Ok(Some(info)) = self.engine.session_info() {
            screen.transaction = filled(&info.transaction);
            screen.program = filled(&info.program);
            screen.screen_number = filled(&info.screen_number);
        }
        if let Ok(Some(bar)) = self.engine.find_by_id("wnd[0]/sbar") {
            if let Some(text) = filled(&bar.text) {
                let severity = match bar.message_type.trim() {
                    "E" => "error",
                    "A" => "abort",
                    "W" => "warning",
                    "S" => "success",
                    _ => "info",
                };
                screen.status = Some(StatusMessage {
                    severity: severity.into(),
                    text,
                });
            }
        }
        if let Ok(elements) = self.engine.walk() {
            if let Some(n) = active_window(&elements).filter(|&n| n > 0) {
                let window = format!("wnd[{n}]");
                let title = elements
                    .iter()
                    .find(|e| e.id == window)
                    .map(|e| e.text.trim().to_string())
                    .unwrap_or_default();
                let mut text = elements
                    .iter()
                    .filter(|e| e.id != window && window_index(&e.id) == Some(n))
                    .filter(|e| !matches!(e.kind.as_str(), "GuiButton" | "GuiMenu" | "GuiTitlebar"))
                    .filter_map(|e| filled(&e.text))
                    .collect::<Vec<_>>()
                    .join(" ");
                if let Some((cut, _)) = text.char_indices().nth(POPUP_TEXT_CAP) {
                    text.truncate(cut);
                    text.push('…');
                }
                screen.popup = Some(PopupText { title, text });
            }
        }
        (screen != FailureScreen::default()).then_some(screen)
    }

    fn element_exists(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        Ok(self.resolve(selector)?.is_some())
    }

    /// What `selector`'s target is and which screen it is on (plans/014):
    /// the control's type, its technical name, how the screen labels it,
    /// the caption of the window it sits in and the transaction. Labels,
    /// never values: a field's text is what somebody typed, so only a
    /// control whose text is its caption (a button, a tab, a checkbox)
    /// gives it as a label. Best-effort, like the web driver's.
    fn fingerprint(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<flowproof_trace::format::Fingerprint>, DriverError> {
        let Some(element) = self.resolve(selector).ok().flatten() else {
            return Ok(None);
        };
        // A target found by its text came from a walk, which leaves out
        // whether it is a link; look it up by id for that.
        let element = if selector.automation_id.is_some() {
            element
        } else {
            self.last_found = Some((
                selector.to_string(),
                std::time::Instant::now(),
                element.id.clone(),
            ));
            self.engine
                .find_by_id(&element.id)
                .ok()
                .flatten()
                .unwrap_or(element)
        };
        let filled = |text: &str| {
            Some(SapElement::without_required_marker(text).to_string()).filter(|t| !t.is_empty())
        };
        let captioned = matches!(
            element.kind.as_str(),
            "GuiButton" | "GuiTab" | "GuiCheckBox" | "GuiRadioButton" | "GuiLabel" | "GuiMenu"
        );
        let label =
            filled(&element.tooltip).or_else(|| captioned.then(|| filled(&element.text)).flatten());
        // A control on a popup is on the popup's screen, not the one behind.
        let window = format!("wnd[{}]", window_index(&element.id).unwrap_or(0));
        let title = self
            .engine
            .find_by_id(&window)
            .ok()
            .flatten()
            .and_then(|w| filled(&w.text));
        let app = self
            .engine
            .session_info()
            .ok()
            .flatten()
            .and_then(|info| filled(&info.transaction));
        Ok(Some(flowproof_trace::format::Fingerprint {
            kind: filled(&element.kind),
            name: filled(&element.name),
            label,
            title,
            app,
            ui5_type: None,
            hotspot: element.hotspot,
            output_field: element.output_field,
        }))
    }

    /// The scripting id of a target the step named by its text
    /// (`Click the "Sales" tab`), so the step also records the control
    /// itself: an exporter to a tool that finds SAP controls by id, such as
    /// Tosca, has nothing to go on otherwise, and a tab is opened through
    /// the strip its id names (flowproof-desktop#579). `None` for a target
    /// already given by its id, which the step records as it is.
    fn native_hint(&mut self, selector: &UiaSelector) -> Result<Option<String>, DriverError> {
        if selector.automation_id.is_some() {
            return Ok(None);
        }
        let key = selector.to_string();
        if let Some((_, _, id)) = self
            .last_found
            .take()
            .filter(|(found, at, _)| *found == key && at.elapsed() < LAST_FOUND_FOR)
        {
            return Ok(Some(id));
        }
        Ok(self
            .resolve(selector)
            .ok()
            .flatten()
            .map(|element| element.id)
            .filter(|id| !id.is_empty()))
    }

    fn invoke(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let element = self.require(selector)?;
        match element.kind.as_str() {
            "GuiButton" => self.engine.press(&element.id),
            "GuiCheckBox" => self
                .engine
                .set_selected(&element.id, !element.selected.unwrap_or(false)),
            "GuiRadioButton" | "GuiTab" | "GuiMenu" => self.engine.select(&element.id),
            // Labels, list rows, everything else: focus is the closest
            // scripted equivalent of a click.
            _ => self.engine.set_focus(&element.id),
        }?;
        self.reject_status_error(&format!("action on '{}'", element.id))
    }

    fn read_text(&mut self, selector: &UiaSelector) -> Result<String, DriverError> {
        let element = self.require(selector)?;
        Ok(if element.text.is_empty() {
            element.tooltip
        } else {
            element.text
        })
    }

    fn type_text(&mut self, selector: &UiaSelector, text: &str) -> Result<(), DriverError> {
        let element = self.require(selector)?;
        if !element.changeable {
            return Err(DriverError::Uia(format!(
                "sap: element '{}' ({}) is not changeable",
                element.id, element.kind
            )));
        }
        self.engine.set_focus(&element.id).ok();
        self.engine.set_text(&element.id, text)
    }

    fn clear_text(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        self.type_text(selector, "")
    }

    fn press_key(&mut self, key: &str, modifiers: &[KeyMod]) -> Result<(), DriverError> {
        if key.eq_ignore_ascii_case("F4") && modifiers == [KeyMod::Alt] {
            return self.engine.close_window();
        }
        let vkey = vkey_for(key, modifiers).ok_or_else(|| {
            DriverError::Uia(format!(
                "sap: no virtual key for '{key}' with these modifiers \
                 (supported: Enter, F1–F12, Shift/Ctrl+F1–F12, Alt+F4)"
            ))
        })?;
        self.engine.send_vkey(vkey)?;
        self.reject_status_error(&format!("key '{key}'"))
    }

    fn surface_text(&mut self) -> Result<String, DriverError> {
        // The desktop reading of "the surface": every visible text and
        // tooltip in the session tree, top-down — same contract as UIA
        // and the browser page text. Joined from `surface_parts`, so what a
        // page check reads and what it says held the text cannot drift.
        let parts = self.surface_parts()?;
        Ok(parts
            .into_iter()
            .map(|part| part.text)
            .collect::<Vec<_>>()
            .join("\n"))
    }

    fn surface_parts(&mut self) -> Result<Vec<flowproof_driver::SurfacePart>, DriverError> {
        let elements = self.engine.walk()?;
        let active_window = active_window(&elements);
        let mut parts = Vec::new();
        for element in elements {
            if active_window.is_some_and(|active| window_index(&element.id) != Some(active)) {
                continue;
            }
            // SAP exposes the complete menu hierarchy even while every menu
            // is closed. Those labels are not visible page text and must not
            // satisfy a `page shows` assertion.
            if element.kind == "GuiMenu" {
                continue;
            }
            let part = |text: &str| flowproof_driver::SurfacePart {
                id: element.id.clone(),
                kind: element.kind.clone(),
                text: text.to_string(),
            };
            if !element.text.trim().is_empty() {
                parts.push(part(element.text.trim()));
            }
            if !element.tooltip.trim().is_empty() && element.tooltip.trim() != element.text.trim() {
                parts.push(part(element.tooltip.trim()));
            }
        }
        Ok(parts)
    }

    fn navigate(&mut self, path: &str) -> Result<(), DriverError> {
        // `Go to /nVA01` — type the transaction code into the command
        // field and hit Enter, exactly how a user navigates SAP.
        let transaction = path.trim();
        if transaction.is_empty() {
            return Err(DriverError::Uia(
                "sap: transaction code must not be empty".into(),
            ));
        }
        // A human may simply say `Go to VA01`; `/n` is the deterministic SAP
        // OK-code form for replacing the current transaction.
        let ok_code = if transaction.starts_with('/') {
            transaction.to_string()
        } else {
            format!("/n{transaction}")
        };
        self.engine.set_text(OKCODE_FIELD, &ok_code)?;
        self.engine.send_vkey(0)?;
        self.reject_status_error(&format!("transaction '{ok_code}'"))
    }

    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        self.engine.screen_size()
    }

    fn capture(&mut self) -> Result<Option<image::RgbaImage>, DriverError> {
        #[cfg(windows)]
        {
            return flowproof_driver::gdi::capture_screen().map(Some);
        }
        #[cfg(not(windows))]
        Ok(None)
    }

    fn element_rect(&mut self, selector: &UiaSelector) -> Result<Option<PixelRect>, DriverError> {
        Ok(self.resolve(selector)?.and_then(|e| e.rect))
    }

    fn password_rects(&mut self) -> Result<Vec<PixelRect>, DriverError> {
        Ok(self
            .engine
            .walk()?
            .into_iter()
            .filter(|e| e.kind == "GuiPasswordField")
            .filter_map(|e| e.rect)
            .collect())
    }

    fn scene(&mut self) -> Result<Option<String>, DriverError> {
        // The grounding set for LLM authoring: interactable elements with
        // their `id:` TARGET TOKENS — same neutral contract as web/UIA.
        // SAP exposes the entire menu hierarchy in the session tree even
        // while those menus are closed. On a normal Easy Access window that
        // hierarchy can exhaust the scene cap before the first field is
        // reached. Preserve tree order within each group, but ground the
        // ordinary screen controls before background menu items.
        let mut elements = self.engine.walk()?;
        let active_window = active_window(&elements);
        if let Some(active) = active_window {
            elements.retain(|element| window_index(&element.id) == Some(active));
        }
        elements.sort_by_key(|element| element.kind == "GuiMenu");
        let mut entries: Vec<serde_json::Value> = Vec::new();
        for element in elements {
            if entries.len() >= 100 {
                break;
            }
            if !INTERACTABLE_KINDS.contains(&element.kind.as_str()) || element.id.is_empty() {
                continue;
            }
            let mut entry = serde_json::json!({
                "target": format!("id:{}", element.id),
                "type": element.kind,
            });
            if !element.name.is_empty() {
                entry["name"] = element.name.into();
            }
            if !element.text.is_empty() {
                entry["text"] = element.text.into();
            }
            if !element.tooltip.is_empty() {
                entry["label"] = element.tooltip.into();
            }
            entries.push(entry);
        }
        serde_json::to_string(&entries)
            .map(Some)
            .map_err(|e| DriverError::Uia(format!("sap: serializing scene: {e}")))
    }
}

/// An in-memory SAP screen: the [`SapEngine`] tests script. Mirrors what
/// `flowproof_driver::mock::MockAppDriver` does for UIA — the full
/// record→trace→replay pipeline runs against it on any platform.
pub mod fake {
    use super::*;

    #[derive(Debug, Default)]
    pub struct FakeEngine {
        pub elements: Vec<SapElement>,
        /// `(button id, element id, new text)` — pressing the button sets
        /// the element's text, so flows have observable effects to assert.
        pub on_press: Vec<(String, String, String)>,
        /// Connection description passed to `connect` (None = never called).
        pub connected: Option<String>,
        /// Who the session is logged in as, before and after `connect` —
        /// set it to model a system somebody is already on. The password is
        /// deliberately never kept: a test asserting on one would be a
        /// template for storing one somewhere real.
        pub logged_in_as: Option<String>,
        /// How many times `connect` had to open a NEW connection because the
        /// session it found belonged to another user.
        pub connections_opened: u32,
        pub pressed: Vec<String>,
        pub selected: Vec<String>,
        pub focused: Vec<String>,
        pub vkeys: Vec<u16>,
        pub set_texts: Vec<(String, String)>,
        pub session_info: Option<SapSessionInfo>,
        /// How many times the window was maximized and brought to the front.
        pub presented: u32,
        /// Make `present_window` fail, as a refused foreground would.
        pub refuse_present: bool,
        /// How many times the whole screen was walked: the slow read.
        pub walks: u32,
    }

    impl FakeEngine {
        pub fn with_elements(elements: Vec<SapElement>) -> Self {
            Self {
                elements,
                ..Self::default()
            }
        }

        fn index_of(&self, id: &str) -> Option<usize> {
            self.elements.iter().position(|e| e.id == id)
        }
    }

    impl SapEngine for FakeEngine {
        /// Models the real engine's identity rule, so it is exercised on
        /// every platform and not only where SAP GUI exists: another user's
        /// session is not taken over, a second connection is opened instead.
        fn connect(
            &mut self,
            connection: &str,
            credentials: Option<&LoginCredentials>,
            _timeout: Duration,
        ) -> Result<(), DriverError> {
            self.connected = Some(connection.to_string());
            let login = super::login_for(credentials)?;
            match (&self.logged_in_as, &login) {
                // Somebody else is on: open our own connection and log in.
                (Some(current), Some(wanted))
                    if !super::session_user_matches(Some(wanted), current) =>
                {
                    if connection.is_empty() {
                        return Err(DriverError::Uia(format!(
                            "sap: the open session is logged in as {current}, this flow runs \
                             as {}, and an attach-only flow cannot open a second connection",
                            wanted.user
                        )));
                    }
                    self.connections_opened += 1;
                    self.logged_in_as = Some(wanted.user.clone());
                }
                // Nobody named is on: log in as whoever was configured.
                (None, Some(wanted)) => self.logged_in_as = Some(wanted.user.clone()),
                // Already the right user, or nothing staged to disagree
                // with: take the session as it is, as SAP flows always have.
                _ => {}
            }
            Ok(())
        }

        fn find_by_id(&mut self, id: &str) -> Result<Option<SapElement>, DriverError> {
            Ok(self.index_of(id).map(|i| self.elements[i].clone()))
        }

        fn walk(&mut self) -> Result<Vec<SapElement>, DriverError> {
            self.walks += 1;
            // The real walk does not read these; only a lookup by id does.
            Ok(self
                .elements
                .iter()
                .cloned()
                .map(|e| SapElement {
                    hotspot: false,
                    output_field: false,
                    ..e
                })
                .collect())
        }

        fn set_text(&mut self, id: &str, text: &str) -> Result<(), DriverError> {
            let i = self
                .index_of(id)
                .ok_or_else(|| DriverError::Uia(format!("fake sap: no element '{id}'")))?;
            self.elements[i].text = text.to_string();
            self.set_texts.push((id.to_string(), text.to_string()));
            Ok(())
        }

        fn press(&mut self, id: &str) -> Result<(), DriverError> {
            self.pressed.push(id.to_string());
            for (button, element, text) in self.on_press.clone() {
                if button == id {
                    if let Some(i) = self.index_of(&element) {
                        self.elements[i].text = text;
                    }
                }
            }
            Ok(())
        }

        fn select(&mut self, id: &str) -> Result<(), DriverError> {
            self.selected.push(id.to_string());
            Ok(())
        }

        fn set_selected(&mut self, id: &str, selected: bool) -> Result<(), DriverError> {
            let i = self
                .index_of(id)
                .ok_or_else(|| DriverError::Uia(format!("fake sap: no element '{id}'")))?;
            self.elements[i].selected = Some(selected);
            Ok(())
        }

        fn set_focus(&mut self, id: &str) -> Result<(), DriverError> {
            self.focused.push(id.to_string());
            Ok(())
        }

        fn send_vkey(&mut self, vkey: u16) -> Result<(), DriverError> {
            self.vkeys.push(vkey);
            Ok(())
        }

        /// The topmost window and everything in it disappears.
        fn close_window(&mut self) -> Result<(), DriverError> {
            let active = super::active_window(&self.elements)
                .ok_or_else(|| DriverError::Uia("fake sap: no window to close".into()))?;
            self.elements
                .retain(|e| super::window_index(&e.id) != Some(active));
            Ok(())
        }

        fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
            Ok((1920, 1080))
        }

        /// Only a connected session has a window to present.
        fn present_window(&mut self) -> Result<(), DriverError> {
            if self.connected.is_none() {
                return Err(DriverError::Uia("fake sap: not connected".into()));
            }
            if self.refuse_present {
                return Err(DriverError::Uia("fake sap: foreground refused".into()));
            }
            self.presented += 1;
            Ok(())
        }

        fn session_info(&mut self) -> Result<Option<SapSessionInfo>, DriverError> {
            Ok(self.session_info.clone())
        }
    }
}

/// Start a program that outlives this one (SAP Logon) without handing it our
/// stdin, stdout or stderr. Whoever reads our output waits for end-of-file,
/// and a pipe stays open while any process still holds it: SAP Logon holding
/// it kept a finished `record` looking busy until SAP was closed. On Windows,
/// null stdio is not enough - every inheritable handle goes to the child, and
/// our own std handles came in inheritable - so they stop being inheritable
/// first. A later child that asks for `Stdio::inherit` still gets them: std
/// passes it its own inheritable duplicate.
#[cfg(any(windows, test))]
pub(crate) fn spawn_detached(
    command: &mut std::process::Command,
) -> std::io::Result<std::process::Child> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{
            SetHandleInformation, HANDLE, HANDLE_FLAGS, HANDLE_FLAG_INHERIT,
        };
        for raw in [
            std::io::stdin().as_raw_handle(),
            std::io::stdout().as_raw_handle(),
            std::io::stderr().as_raw_handle(),
        ] {
            if !raw.is_null() {
                // SAFETY: a handle this process owns for its whole life; only
                // its inherit flag changes. A failure leaves it as it was.
                let _ = unsafe {
                    SetHandleInformation(HANDLE(raw), HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0))
                };
            }
        }
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
}

/// SAP GUI Scripting over late-bound COM: exactly the `IDispatch` calls a
/// VBScript recording makes (`GetObject("SAPGUI")` → `GetScriptingEngine`
/// → `FindById` / property access), so behavior matches SAP's own tooling.
#[cfg(windows)]
pub mod com {
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::{Duration, Instant};

    use windows::core::{Interface, BSTR, GUID, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, CreateBindCtx, GetRunningObjectTable, IDispatch,
        COINIT_APARTMENTTHREADED, DISPATCH_FLAGS, DISPATCH_METHOD, DISPATCH_PROPERTYGET,
        DISPATCH_PROPERTYPUT, DISPPARAMS,
    };
    use windows::Win32::System::Ole::DISPID_PROPERTYPUT;
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SetForegroundWindow, SM_CXSCREEN, SM_CYSCREEN,
    };

    use super::{SapElement, SapEngine, SapSessionInfo};
    use flowproof_driver::{DriverError, LoginCredentials};

    fn com_err(context: &str, err: windows::core::Error) -> DriverError {
        DriverError::Uia(format!("sap-com: {context}: {err}"))
    }

    /// A late-bound COM object: name-based property/method access, the way
    /// scripting hosts drive the SAP GUI automation model.
    #[derive(Clone)]
    struct Disp(IDispatch);

    impl Disp {
        fn dispid(&self, name: &str) -> Result<i32, DriverError> {
            let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            let names = [PCWSTR(wide.as_ptr())];
            let mut dispid = 0i32;
            unsafe {
                self.0
                    .GetIDsOfNames(&GUID::zeroed(), names.as_ptr(), 1, 0, &mut dispid)
            }
            .map_err(|e| com_err(&format!("member '{name}' not found"), e))?;
            Ok(dispid)
        }

        fn invoke(
            &self,
            name: &str,
            flags: DISPATCH_FLAGS,
            args: &mut [VARIANT],
        ) -> Result<VARIANT, DriverError> {
            let dispid = self.dispid(name)?;
            // IDispatch takes arguments right-to-left.
            args.reverse();
            let mut named_put = DISPID_PROPERTYPUT;
            let mut params = DISPPARAMS {
                rgvarg: args.as_mut_ptr(),
                cArgs: args.len() as u32,
                ..Default::default()
            };
            if flags == DISPATCH_PROPERTYPUT {
                params.rgdispidNamedArgs = &mut named_put;
                params.cNamedArgs = 1;
            }
            let mut result = VARIANT::default();
            unsafe {
                self.0.Invoke(
                    dispid,
                    &GUID::zeroed(),
                    0,
                    flags,
                    &params,
                    Some(&mut result),
                    None,
                    None,
                )
            }
            .map_err(|e| com_err(&format!("invoking '{name}'"), e))?;
            Ok(result)
        }

        fn get(&self, name: &str) -> Result<VARIANT, DriverError> {
            self.invoke(name, DISPATCH_PROPERTYGET, &mut [])
        }

        fn get_string(&self, name: &str) -> String {
            self.get(name)
                .ok()
                .and_then(|v| BSTR::try_from(&v).ok())
                .map(|b| b.to_string())
                .unwrap_or_default()
        }

        fn get_bool(&self, name: &str) -> Option<bool> {
            self.get(name).ok().and_then(|v| bool::try_from(&v).ok())
        }

        fn get_i32(&self, name: &str) -> Option<i32> {
            self.get(name).ok().and_then(|v| i32::try_from(&v).ok())
        }

        fn get_disp(&self, name: &str) -> Result<Disp, DriverError> {
            let value = self.get(name)?;
            IDispatch::try_from(&value)
                .map(Disp)
                .map_err(|e| com_err(&format!("'{name}' is not an object"), e))
        }

        fn call(&self, name: &str, mut args: Vec<VARIANT>) -> Result<VARIANT, DriverError> {
            self.invoke(name, DISPATCH_METHOD, &mut args)
        }

        fn call_disp(&self, name: &str, args: Vec<VARIANT>) -> Result<Disp, DriverError> {
            let value = self.call(name, args)?;
            IDispatch::try_from(&value)
                .map(Disp)
                .map_err(|e| com_err(&format!("'{name}' returned no object"), e))
        }

        fn put(&self, name: &str, value: VARIANT) -> Result<(), DriverError> {
            self.invoke(name, DISPATCH_PROPERTYPUT, &mut [value])
                .map(|_| ())
        }
    }

    /// The production [`SapEngine`]: holds the attached `GuiSession`.
    #[derive(Default)]
    pub struct ComEngine {
        session: Option<Disp>,
    }

    impl ComEngine {
        pub fn new() -> Self {
            Self::default()
        }

        fn session(&self) -> Result<&Disp, DriverError> {
            self.session
                .as_ref()
                .ok_or_else(|| DriverError::Uia("sap-com: not connected: call launch first".into()))
        }

        /// The session-relative scripting id (`wnd[0]/…`): the `Id`
        /// property is absolute (`/app/con[0]/ses[0]/wnd[0]/…`), but
        /// `FindById` and the trace address elements from the session.
        fn relative_id(absolute: &str) -> String {
            absolute
                .find("wnd[")
                .map(|i| absolute[i..].to_string())
                .unwrap_or_else(|| absolute.to_string())
        }

        fn element_info(element: &Disp) -> SapElement {
            let rect = match (
                element.get_i32("ScreenLeft"),
                element.get_i32("ScreenTop"),
                element.get_i32("Width"),
                element.get_i32("Height"),
            ) {
                (Some(x), Some(y), Some(w), Some(h)) => {
                    Some((x, y, w.unsigned_abs(), h.unsigned_abs()))
                }
                _ => None,
            };
            SapElement {
                id: Self::relative_id(&element.get_string("Id")),
                kind: element.get_string("Type"),
                name: element.get_string("Name"),
                text: element.get_string("Text"),
                tooltip: element.get_string("Tooltip"),
                message_type: element.get_string("MessageType"),
                changeable: element.get_bool("Changeable").unwrap_or(false),
                selected: element.get_bool("Selected"),
                rect,
                hotspot: false,
                output_field: false,
            }
        }

        fn find_disp(&self, id: &str) -> Result<Option<Disp>, DriverError> {
            Ok(Self::find_in(self.session()?, id))
        }

        /// `FindById` scoped to an arbitrary session, not just `self.session`
        /// - needed by `connect()` to probe a *candidate* session before
        /// committing to it. Raises for unknown ids; that's the "not on
        /// screen" signal, same as a failed UIA match.
        fn find_in(session: &Disp, id: &str) -> Option<Disp> {
            session
                .call("FindById", vec![VARIANT::from(BSTR::from(id))])
                .ok()
                .and_then(|value| IDispatch::try_from(&value).ok())
                .map(Disp)
        }

        /// Start SAP Logon when a flow names a connection but no scripting
        /// root is running yet. SAP GUI does not register `SAPGUI` in the ROT
        /// until SAP Logon starts, so OpenConnection cannot be the first call.
        /// `SAP_LOGON_EXE` handles non-default and centrally managed installs;
        /// the two standard install roots and PATH cover normal clients.
        fn start_sap_logon() -> Result<(), DriverError> {
            let mut candidates = Vec::<PathBuf>::new();
            if let Some(explicit) = std::env::var("SAP_LOGON_EXE")
                .ok()
                .map(|value| value.trim().trim_matches('"').to_string())
                .filter(|value| !value.is_empty())
            {
                candidates.push(PathBuf::from(explicit));
            }
            if let Some(home) = std::env::var("SAPGUI_HOME")
                .ok()
                .filter(|value| !value.trim().is_empty())
            {
                candidates.push(PathBuf::from(home).join("saplogon.exe"));
            }
            for root in ["ProgramFiles(x86)", "ProgramFiles", "ProgramW6432"] {
                if let Some(root) = std::env::var(root)
                    .ok()
                    .filter(|value| !value.trim().is_empty())
                {
                    candidates.push(
                        PathBuf::from(root)
                            .join("SAP")
                            .join("FrontEnd")
                            .join("SAPgui")
                            .join("saplogon.exe"),
                    );
                }
            }
            candidates.push(PathBuf::from("saplogon.exe"));

            let mut failures = Vec::new();
            for executable in candidates {
                match super::spawn_detached(&mut Command::new(&executable)) {
                    Ok(_) => {
                        eprintln!("sap-com: started SAP Logon; waiting for scripting");
                        return Ok(());
                    }
                    Err(error) => failures.push(format!("{}: {error}", executable.display())),
                }
            }
            Err(DriverError::Uia(format!(
                "sap-com: could not start SAP Logon; set SAP_LOGON_EXE to saplogon.exe \
                 ({})",
                failures.join("; ")
            )))
        }

        /// SAP exposes several names for a connection depending on GUI
        /// version and landscape source. Match the Logon entry description
        /// first, while also accepting its technical name/system id.
        fn connection_matches(candidate: &Disp, requested: &str) -> bool {
            let requested = requested.trim();
            !requested.is_empty()
                && ["Description", "Name", "SystemName"]
                    .iter()
                    .map(|property| candidate.get_string(property))
                    .any(|value| value.trim().eq_ignore_ascii_case(requested))
        }

        /// Log in on SAP's own logon screen, using the standard fields every
        /// SAP system ships (client/user/password - the same ones a VBScript
        /// recording of a manual login would drive). Returns `Ok(false)` when
        /// no login is configured at all. A half-configured environment and a
        /// non-standard login screen are errors instead of a silent timeout.
        /// Values are used only for these property puts - never logged,
        /// traced, or stored by this function.
        fn try_auto_login(
            session: &Disp,
            staged: Option<&LoginCredentials>,
        ) -> Result<bool, DriverError> {
            let Some(login) = super::login_for(staged)? else {
                return Ok(false);
            };
            eprintln!(
                "sap-com: not logged in - attempting auto-login as {}",
                login.user
            );
            if let Some(client) = login.client.as_deref().filter(|c| !c.is_empty()) {
                if let Some(field) = Self::find_in(session, "wnd[0]/usr/txtRSYST-MANDT") {
                    field.put("Text", VARIANT::from(BSTR::from(client)))?;
                }
            }
            if let Some(language) = login.language.as_deref().filter(|value| !value.is_empty()) {
                if let Some(field) = Self::find_in(session, "wnd[0]/usr/txtRSYST-LANGU") {
                    field.put("Text", VARIANT::from(BSTR::from(language)))?;
                }
            }
            let user_field = Self::find_in(session, "wnd[0]/usr/txtRSYST-BNAME").ok_or_else(|| {
                DriverError::Uia(
                    "sap-com: login screen has no standard user field; SSO or a custom login dialog needs an already logged-in session".into(),
                )
            })?;
            user_field.put("Text", VARIANT::from(BSTR::from(login.user.as_str())))?;
            let password_field = Self::find_in(session, "wnd[0]/usr/pwdRSYST-BCODE")
                .ok_or_else(|| {
                    DriverError::Uia(
                        "sap-com: login screen has no standard password field; SSO or a custom login dialog needs an already logged-in session".into(),
                    )
                })?;
            password_field.put("Text", VARIANT::from(BSTR::from(login.password.as_str())))?;
            // Submit - Enter on the window, exactly how navigate() confirms
            // any other screen.
            let window = Self::find_in(session, "wnd[0]").ok_or_else(|| {
                DriverError::Uia("sap-com: login screen has no main window".into())
            })?;
            window.call("SendVKey", vec![VARIANT::from(0i32)])?;
            Ok(true)
        }

        fn walk_into(element: &Disp, depth: u32, out: &mut Vec<SapElement>) {
            if depth > 14 || out.len() >= 400 {
                return;
            }
            out.push(Self::element_info(element));
            // Leaves have no Children property — that's fine.
            let Ok(children) = element.get_disp("Children") else {
                return;
            };
            let count = children.get_i32("Count").unwrap_or(0);
            for i in 0..count {
                if let Ok(child) = children.call_disp("ElementAt", vec![VARIANT::from(i)]) {
                    Self::walk_into(&child, depth + 1, out);
                }
            }
        }
    }

    /// The name SAP GUI publishes itself under in the Running Object
    /// Table. An item moniker's display name carries its delimiter, so the
    /// entry may read `SAPGUI` or `!SAPGUI` depending on who created it;
    /// both mean the same object.
    const SAPGUI_ROT_NAME: &str = "SAPGUI";

    /// Bind to the running SAP GUI automation root by finding it in the
    /// Running Object Table.
    ///
    /// This is what `GetObject("SAPGUI")` reaches, spelled out. SAP does
    /// NOT register a `SAPGUI` ProgID - a real 7.60 install has no such
    /// key anywhere in HKCR - so `CLSIDFromProgID` + `GetActiveObject`,
    /// which this used to call, could never succeed against a live
    /// session. SAP publishes a plain ITEM MONIKER in the ROT instead.
    ///
    /// It enumerates rather than parsing the name into a moniker.
    /// `MkParseDisplayName("SAPGUI")` is the obvious shortcut and it
    /// returns MK_E_SYNTAX: with no ProgID to resolve, a bare word is not
    /// a parseable display name. Enumerating asks the ROT what is actually
    /// registered, which is also how the bug was diagnosed in the first
    /// place, and it does not care which delimiter the publisher chose.
    fn attach_to_sapgui() -> Result<IDispatch, DriverError> {
        let rot = unsafe { GetRunningObjectTable(0) }
            .map_err(|e| com_err("opening the Running Object Table", e))?;
        let running = unsafe { rot.EnumRunning() }
            .map_err(|e| com_err("enumerating the Running Object Table", e))?;
        let ctx =
            unsafe { CreateBindCtx(0) }.map_err(|e| com_err("creating a COM bind context", e))?;

        loop {
            let mut found = [const { None }; 1];
            let mut fetched = 0u32;
            unsafe { running.Next(&mut found, Some(&mut fetched)) }
                .ok()
                .map_err(|e| com_err("reading the Running Object Table", e))?;
            if fetched == 0 {
                break;
            }
            let Some(moniker) = found[0].take() else {
                continue;
            };
            let Ok(name) = (unsafe { moniker.GetDisplayName(&ctx, None) }) else {
                continue; // an entry we cannot name is not the one we want
            };
            // The name is COM-allocated; copy it out, then hand the memory
            // back whatever the comparison says.
            let display = unsafe { name.to_string() }.unwrap_or_default();
            unsafe { CoTaskMemFree(Some(name.0 as *const _)) };

            if !display
                .trim_start_matches(|c: char| !c.is_alphanumeric())
                .eq_ignore_ascii_case(SAPGUI_ROT_NAME)
            {
                continue;
            }
            let unknown = unsafe { rot.GetObject(&moniker) }
                .map_err(|e| com_err("binding the SAPGUI object", e))?;
            return unknown
                .cast::<IDispatch>()
                .map_err(|_| DriverError::Uia("sap-com: SAPGUI object is not scriptable".into()));
        }
        Err(DriverError::Uia(
            "sap-com: SAP GUI is not running (no 'SAPGUI' in the Running Object Table)".into(),
        ))
    }

    /// One SAP GUI session's login state, as `doctor --sap` sees it. Mirrors
    /// the two states `connect()` already distinguishes via `Info.User`
    /// (empty vs. populated) — this stops there rather than calling
    /// `try_auto_login` (plans/002-sap-fiori-doctor.md, "The SAP check:
    /// observe only").
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum SapSessionState {
        LoggedIn(String),
        AtLoginScreen,
    }

    /// What `doctor --sap` observed: a single pass over whatever is already
    /// there, with no retry loop and no side effect on the live system.
    #[derive(Debug, Clone, PartialEq, Eq, Default)]
    pub struct SapObservation {
        /// `SAPGUI` was found in the Running Object Table at all.
        pub attached: bool,
        /// `None` when `connection` was empty (attach-only, so "found"
        /// doesn't apply); `Some(true/false)` otherwise.
        pub connection_found: Option<bool>,
        /// Every session on the matching connection(s) — empty is itself an
        /// observation ("attached, but no session is open").
        pub sessions: Vec<SapSessionState>,
    }

    /// Look at what is already there. Unlike `connect()`, this never starts
    /// SAP Logon, never opens a connection that is not already open, and
    /// never submits a credential — each of those is an action on a live
    /// system, and this command's whole point is to observe without acting
    /// on it (plans/002-sap-fiori-doctor.md). `connection` empty means
    /// attach-only, the same convention `connect()` uses.
    pub fn observe(connection: &str) -> Result<SapObservation, DriverError> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let sapgui = match attach_to_sapgui() {
            Ok(sapgui) => Disp(sapgui),
            Err(_) => return Ok(SapObservation::default()),
        };
        let engine = sapgui.call_disp("GetScriptingEngine", vec![])?;
        let connections = engine.get_disp("Children")?;
        let count = connections.get_i32("Count").unwrap_or(0);

        let mut candidates = Vec::new();
        for index in 0..count {
            let candidate = connections.call_disp("ElementAt", vec![VARIANT::from(index)])?;
            if connection.is_empty() || ComEngine::connection_matches(&candidate, connection) {
                candidates.push(candidate);
            }
        }
        let connection_found = (!connection.is_empty()).then(|| !candidates.is_empty());

        let mut sessions = Vec::new();
        for candidate in &candidates {
            let session_list = candidate.get_disp("Children")?;
            let count = session_list.get_i32("Count").unwrap_or(0);
            for index in 0..count {
                let session = session_list.call_disp("ElementAt", vec![VARIANT::from(index)])?;
                let user = session
                    .get_disp("Info")
                    .map(|info| info.get_string("User"))
                    .unwrap_or_default();
                let user = user.trim();
                sessions.push(if user.is_empty() {
                    SapSessionState::AtLoginScreen
                } else {
                    SapSessionState::LoggedIn(user.to_string())
                });
            }
        }

        Ok(SapObservation {
            attached: true,
            connection_found,
            sessions,
        })
    }

    impl SapEngine for ComEngine {
        fn connect(
            &mut self,
            connection: &str,
            credentials: Option<&LoginCredentials>,
            timeout: Duration,
        ) -> Result<(), DriverError> {
            unsafe {
                // Per-thread; a prior init with another model just means
                // COM is already usable here.
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            // Starting SAP Logon, crossing SAProuter, and authenticating is a
            // materially longer bootstrap than attaching to an existing app.
            // Keep attach-only fast, but give named connections a practical
            // default and an explicit override for slow landscapes.
            let timeout = if connection.is_empty() {
                timeout
            } else {
                std::env::var("FLOWPROOF_SAP_CONNECT_TIMEOUT_MS")
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    .filter(|value| *value > 0)
                    .map(Duration::from_millis)
                    .unwrap_or_else(|| timeout.max(Duration::from_secs(60)))
            };
            let deadline = Instant::now() + timeout;
            let mut opened_connection: Option<Disp> = None;
            let mut sap_logon_start_attempted = false;
            let mut login_checked = false;
            let mut auto_login_submitted = false;
            let mut saw_login_screen = false;
            // Logged in, but as somebody else. Kept for the timeout message:
            // "TS3 is logged in as OTHER" is a different problem from
            // "nothing answered", and takes a different fix.
            let mut wrong_user: Option<String> = None;
            let mut startup_error: Option<DriverError> = None;
            let mut login_error: Option<DriverError> = None;
            let mut last_error: Option<DriverError> = None;
            loop {
                let attempt = (|| -> Result<Option<Disp>, DriverError> {
                    let sapgui = match attach_to_sapgui() {
                        Ok(sapgui) => Disp(sapgui),
                        Err(error) => {
                            // Attach-only remains attach-only. A named
                            // connection, however, contains enough intent to
                            // start SAP Logon before opening that connection.
                            if !connection.is_empty() && !sap_logon_start_attempted {
                                sap_logon_start_attempted = true;
                                if let Err(start_error) = Self::start_sap_logon() {
                                    startup_error = Some(start_error);
                                }
                            }
                            return Err(error);
                        }
                    };
                    let engine = sapgui.call_disp("GetScriptingEngine", vec![])?;
                    let connections = engine.get_disp("Children")?;

                    let mut candidates = Vec::new();
                    if let Some(opened) = &opened_connection {
                        candidates.push(opened.clone());
                    } else {
                        let count = connections.get_i32("Count").unwrap_or(0);
                        for index in 0..count {
                            let candidate =
                                connections.call_disp("ElementAt", vec![VARIANT::from(index)])?;
                            if connection.is_empty()
                                || Self::connection_matches(&candidate, connection)
                            {
                                candidates.push(candidate);
                            }
                        }

                        // SAP may already have an unrelated connection (or a
                        // connection object with no session). That must not
                        // suppress opening the connection named by this flow.
                        if candidates.is_empty() && !connection.is_empty() {
                            let opened = engine.call_disp(
                                "OpenConnection",
                                vec![VARIANT::from(BSTR::from(connection)), VARIANT::from(true)],
                            )?;
                            opened_connection = Some(opened.clone());
                            candidates.push(opened);
                        }
                    }

                    for candidate in candidates {
                        let sessions = candidate.get_disp("Children")?;
                        let count = sessions.get_i32("Count").unwrap_or(0);
                        for index in 0..count {
                            let session =
                                sessions.call_disp("ElementAt", vec![VARIANT::from(index)])?;
                            // A session object exists as soon as its window
                            // opens, including SAP's login screen. Info.User
                            // is populated only after authentication.
                            let session_user = session
                                .get_disp("Info")
                                .map(|info| info.get_string("User"))
                                .unwrap_or_default();
                            if !session_user.trim().is_empty() {
                                if super::session_user_matches(credentials, &session_user) {
                                    return Ok(Some(session));
                                }
                                // Logged in, but as somebody else. Driving it
                                // would run the flow as the wrong identity and
                                // pass — leave it alone and keep looking.
                                wrong_user = Some(session_user.trim().to_string());
                                continue;
                            }
                            saw_login_screen = true;
                            if !login_checked {
                                login_checked = true;
                                match Self::try_auto_login(&session, credentials) {
                                    Ok(submitted) => auto_login_submitted = submitted,
                                    Err(error) => login_error = Some(error),
                                }
                            }
                        }
                    }
                    // Every matching connection belongs to somebody else and
                    // none is on a login screen we could use. A second user
                    // needs a second connection: open one so this flow logs
                    // in beside the other session rather than hijacking it.
                    if credentials.is_some()
                        && wrong_user.is_some()
                        && !saw_login_screen
                        && !connection.is_empty()
                        && opened_connection.is_none()
                    {
                        let opened = engine.call_disp(
                            "OpenConnection",
                            vec![VARIANT::from(BSTR::from(connection)), VARIANT::from(true)],
                        )?;
                        opened_connection = Some(opened);
                    }
                    Ok(None)
                })();

                match attempt {
                    Ok(Some(session)) => {
                        self.session = Some(session);
                        return Ok(());
                    }
                    Ok(None) => {}
                    Err(error) => last_error = Some(error),
                }
                if Instant::now() >= deadline {
                    let detail = if let Some(error) = login_error {
                        error.to_string()
                    } else if let Some(error) = startup_error {
                        error.to_string()
                    } else if saw_login_screen && !auto_login_submitted {
                        "SAP reached its login screen; give the flow a `login:` block, or set \
                         both SAP_USER and SAP_PASSWORD (optionally SAP_CLIENT and \
                         SAP_LANGUAGE), or log in interactively"
                            .to_string()
                    } else if let Some(other) = wrong_user.filter(|_| credentials.is_some()) {
                        format!(
                            "the only session on '{connection}' is logged in as {other}, and \
                             this flow runs as {}; opening a second connection did not produce \
                             one (SAP may be refusing a further logon for this user, or the \
                             multiple-logon dialog is waiting)",
                            credentials.map(|c| c.user.as_str()).unwrap_or_default()
                        )
                    } else if saw_login_screen {
                        "SAP credentials were submitted but no logged-in session appeared; \
                         check the client and credentials, and dismiss any multi-login, SSO, \
                         password-change, or license dialog"
                            .to_string()
                    } else if let Some(error) = last_error {
                        error.to_string()
                    } else if connection.is_empty() {
                        "no logged-in SAP session was found; add `connection:` to open one, \
                         or log in before running an attach-only flow"
                            .to_string()
                    } else {
                        format!("connection '{connection}' did not produce an SAP session")
                    };
                    return Err(DriverError::Uia(format!(
                        "sap-com: timed out waiting for a logged-in SAP GUI session: {detail}. \
                         Ensure SAP GUI scripting is enabled on the client and server \
                         (sapgui/user_scripting = TRUE)"
                    )));
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }

        fn find_by_id(&mut self, id: &str) -> Result<Option<SapElement>, DriverError> {
            // Two more round trips for the one element, which the walk
            // skips: only a lookup by id (a step's target, a page check's
            // control) needs to say whether the element is a link (#578).
            Ok(self.find_disp(id)?.as_ref().map(|element| SapElement {
                hotspot: element.get_bool("IsHotspot").unwrap_or(false),
                output_field: element.get_bool("IsOField").unwrap_or(false),
                ..Self::element_info(element)
            }))
        }

        fn walk(&mut self) -> Result<Vec<SapElement>, DriverError> {
            let mut out = Vec::new();
            Self::walk_into(self.session()?, 0, &mut out);
            Ok(out)
        }

        fn set_text(&mut self, id: &str, text: &str) -> Result<(), DriverError> {
            let element = self
                .find_disp(id)?
                .ok_or_else(|| DriverError::Uia(format!("sap-com: no element '{id}'")))?;
            element.put("Text", VARIANT::from(BSTR::from(text)))
        }

        fn press(&mut self, id: &str) -> Result<(), DriverError> {
            let element = self
                .find_disp(id)?
                .ok_or_else(|| DriverError::Uia(format!("sap-com: no element '{id}'")))?;
            element.call("Press", vec![]).map(|_| ())
        }

        fn select(&mut self, id: &str) -> Result<(), DriverError> {
            let element = self
                .find_disp(id)?
                .ok_or_else(|| DriverError::Uia(format!("sap-com: no element '{id}'")))?;
            element.call("Select", vec![]).map(|_| ())
        }

        fn set_selected(&mut self, id: &str, selected: bool) -> Result<(), DriverError> {
            let element = self
                .find_disp(id)?
                .ok_or_else(|| DriverError::Uia(format!("sap-com: no element '{id}'")))?;
            element.put("Selected", VARIANT::from(selected))
        }

        fn set_focus(&mut self, id: &str) -> Result<(), DriverError> {
            let element = self
                .find_disp(id)?
                .ok_or_else(|| DriverError::Uia(format!("sap-com: no element '{id}'")))?;
            element.call("SetFocus", vec![]).map(|_| ())
        }

        fn send_vkey(&mut self, vkey: u16) -> Result<(), DriverError> {
            let window = self
                .find_disp("wnd[0]")?
                .ok_or_else(|| DriverError::Uia("sap-com: no active window".into()))?;
            window
                .call("SendVKey", vec![VARIANT::from(i32::from(vkey))])
                .map(|_| ())
        }

        fn close_window(&mut self) -> Result<(), DriverError> {
            self.session()?
                .get_disp("ActiveWindow")?
                .call("Close", vec![])
                .map(|_| ())
        }

        fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
            let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
            Ok((w.unsigned_abs().max(1), h.unsigned_abs().max(1)))
        }

        /// The main window, not the active one: a popup open at launch is
        /// owned by `wnd[0]` and comes forward with it, and maximizing the
        /// popup itself would fill the screen with a dialog.
        fn present_window(&mut self) -> Result<(), DriverError> {
            let window = self
                .find_disp("wnd[0]")?
                .ok_or_else(|| DriverError::Uia("sap-com: no main window".into()))?;
            // Maximize also restores a minimized window.
            window.call("Maximize", vec![])?;
            // `Handle` is the window's HWND as a Long; Windows sign-extends
            // 32-bit handles, so the cast is the documented conversion.
            if let Some(handle) = window.get_i32("Handle").filter(|handle| *handle != 0) {
                // Foregrounding can be refused (focus-steal prevention); the
                // window is still maximized and drivable, so not an error.
                let _ = unsafe { SetForegroundWindow(HWND(handle as isize as *mut _)) };
            }
            Ok(())
        }

        fn session_info(&mut self) -> Result<Option<SapSessionInfo>, DriverError> {
            let info = self.session()?.get_disp("Info")?;
            Ok(Some(SapSessionInfo {
                transaction: info.get_string("Transaction"),
                program: info.get_string("Program"),
                // A Long in the scripting API; SAP writes dynpros as four digits.
                screen_number: info
                    .get_i32("ScreenNumber")
                    .map(|n| format!("{n:04}"))
                    .unwrap_or_default(),
            }))
        }
    }
}

/// `doctor --sap` (plans/002-sap-fiori-doctor.md): a read-only look at
/// whatever SAP GUI session already exists, never a login attempt. Windows
/// only, like the rest of `com` — `driver_for("sap")` refuses this whole app
/// on every other platform before `flowproof-cli` would ever call it.
#[cfg(windows)]
pub use com::{observe, SapObservation, SapSessionState};

#[cfg(test)]
mod tests {
    use super::fake::FakeEngine;
    use super::*;

    fn order_screen() -> Vec<SapElement> {
        vec![
            SapElement {
                id: "wnd[0]/tbar[0]/okcd".into(),
                kind: "GuiOkCodeField".into(),
                name: "okcd".into(),
                changeable: true,
                ..Default::default()
            },
            SapElement {
                id: "wnd[0]/usr/ctxtVBAK-AUART".into(),
                kind: "GuiCTextField".into(),
                name: "VBAK-AUART".into(),
                // SAP prefixes mandatory fields with `*` on the real screen.
                tooltip: "*Order Type".into(),
                changeable: true,
                ..Default::default()
            },
            SapElement {
                id: "wnd[0]/tbar[1]/btn[8]".into(),
                kind: "GuiButton".into(),
                name: "btn[8]".into(),
                text: "Continue".into(),
                tooltip: "Continue (Enter)".into(),
                ..Default::default()
            },
            SapElement {
                id: "wnd[0]/sbar".into(),
                kind: "GuiStatusbar".into(),
                name: "sbar".into(),
                ..Default::default()
            },
        ]
    }

    fn driver() -> SapAppDriver<FakeEngine> {
        SapAppDriver::with_engine(FakeEngine::with_elements(order_screen()))
    }

    #[test]
    fn a_failure_reads_the_screen_sap_was_on() {
        let mut elements = order_screen();
        elements.push(SapElement {
            id: "wnd[0]".into(),
            kind: "GuiMainWindow".into(),
            text: "Create Sales Order: Initial Screen".into(),
            ..Default::default()
        });
        let status = elements
            .iter_mut()
            .find(|e| e.id == "wnd[0]/sbar")
            .expect("status bar");
        status.message_type = "E".into();
        status.text = "Sales document type ZZZ is not defined".into();
        let mut engine = FakeEngine::with_elements(elements);
        engine.session_info = Some(SapSessionInfo {
            transaction: "VA01".into(),
            program: "SAPMV45A".into(),
            screen_number: "0101".into(),
        });
        let mut d = SapAppDriver::with_engine(engine);

        let screen = d.failure_screen().expect("SAP shows something");
        assert_eq!(
            screen.title.as_deref(),
            Some("Create Sales Order: Initial Screen")
        );
        assert_eq!(screen.transaction.as_deref(), Some("VA01"));
        assert_eq!(screen.screen_number.as_deref(), Some("0101"));
        let status = screen.status.expect("status bar read");
        assert_eq!(status.severity, "error");
        assert_eq!(status.text, "Sales document type ZZZ is not defined");
        assert!(screen.popup.is_none(), "no window over the main one");
    }

    /// A recorded step says what its control is and which screen it is on,
    /// so an exporter can gather a screen's controls the way a tester does
    /// (one Tosca module per screen). A field's own text is a value and is
    /// never part of it.
    #[test]
    fn a_fingerprint_names_the_control_and_its_screen_but_not_its_value() {
        let mut elements = order_screen();
        elements
            .iter_mut()
            .find(|e| e.id == "wnd[0]/usr/ctxtVBAK-AUART")
            .expect("order type")
            .text = "OR".into();
        elements.extend([
            SapElement {
                id: "wnd[0]".into(),
                kind: "GuiMainWindow".into(),
                text: "Create Sales Order: Initial Screen".into(),
                ..Default::default()
            },
            SapElement {
                id: "wnd[1]".into(),
                kind: "GuiModalWindow".into(),
                text: "Exit Order Processing".into(),
                ..Default::default()
            },
            SapElement {
                id: "wnd[1]/usr/btnSPOP-OPTION1".into(),
                kind: "GuiButton".into(),
                name: "SPOP-OPTION1".into(),
                text: "Yes".into(),
                ..Default::default()
            },
        ]);
        let mut engine = FakeEngine::with_elements(elements);
        engine.session_info = Some(SapSessionInfo {
            transaction: "VA01".into(),
            program: "SAPMV45A".into(),
            screen_number: "0101".into(),
        });
        let mut d = SapAppDriver::with_engine(engine);
        let by_id = |id: &str| UiaSelector {
            automation_id: Some(id.into()),
            ..Default::default()
        };

        let field = d
            .fingerprint(&by_id("wnd[0]/usr/ctxtVBAK-AUART"))
            .expect("the driver answers")
            .expect("the field is on screen");
        assert_eq!(field.kind.as_deref(), Some("GuiCTextField"));
        assert_eq!(field.name.as_deref(), Some("VBAK-AUART"));
        assert_eq!(field.label.as_deref(), Some("Order Type"));
        assert_eq!(
            field.title.as_deref(),
            Some("Create Sales Order: Initial Screen")
        );
        assert_eq!(field.app.as_deref(), Some("VA01"));
        for part in [
            &field.kind,
            &field.name,
            &field.label,
            &field.title,
            &field.app,
        ] {
            assert_ne!(
                part.as_deref(),
                Some("OR"),
                "a field's value is not recorded"
            );
        }

        // A button's text is its caption, and a popup is its own screen.
        let yes = d
            .fingerprint(&by_id("wnd[1]/usr/btnSPOP-OPTION1"))
            .expect("the driver answers")
            .expect("the button is on screen");
        assert_eq!(yes.kind.as_deref(), Some("GuiButton"));
        assert_eq!(yes.label.as_deref(), Some("Yes"));
        assert_eq!(yes.title.as_deref(), Some("Exit Order Processing"));

        // Nothing on screen, nothing described.
        assert_eq!(
            d.fingerprint(&by_id("wnd[0]/usr/txtGONE"))
                .expect("the driver answers"),
            None
        );
    }

    /// #578: a fingerprint says whether the control is a hotspot and an
    /// output field, which Tosca needs to find it as a Link or a TextBox.
    /// A control found by its text came from a walk, which does not read
    /// these, so it is looked up by its id for them.
    #[test]
    fn a_fingerprint_says_whether_the_control_is_a_link_and_an_output_field() {
        let mut elements = order_screen();
        elements.extend([
            SapElement {
                id: "wnd[0]/usr/txtKUAGV-TXTPA".into(),
                kind: "GuiTextField".into(),
                name: "KUAGV-TXTPA".into(),
                text: "Company Bike World".into(),
                hotspot: true,
                output_field: true,
                ..Default::default()
            },
            SapElement {
                id: "wnd[0]/usr/txtVBKD-BSTKD".into(),
                kind: "GuiTextField".into(),
                name: "VBKD-BSTKD".into(),
                tooltip: "Customer Reference".into(),
                hotspot: true,
                ..Default::default()
            },
        ]);
        let mut d = SapAppDriver::with_engine(FakeEngine::with_elements(elements));
        let by_id = |id: &str| UiaSelector {
            automation_id: Some(id.into()),
            ..Default::default()
        };
        let name = d
            .fingerprint(&by_id("wnd[0]/usr/txtKUAGV-TXTPA"))
            .expect("the driver answers")
            .expect("on screen");
        assert!(name.hotspot && name.output_field);
        let reference = d
            .fingerprint(&UiaSelector {
                name: Some("Customer Reference".into()),
                ..Default::default()
            })
            .expect("the driver answers")
            .expect("found by its label");
        assert_eq!(reference.name.as_deref(), Some("VBKD-BSTKD"));
        assert!(reference.hotspot, "read by id although found in a walk");
        assert!(!reference.output_field);
        let plain = d
            .fingerprint(&by_id("wnd[0]/usr/ctxtVBAK-AUART"))
            .expect("the driver answers")
            .expect("on screen");
        assert!(!plain.hotspot && !plain.output_field);
    }

    #[test]
    fn a_failure_reads_the_popup_over_the_screen_but_not_its_buttons() {
        let mut elements = order_screen();
        elements.extend([
            SapElement {
                id: "wnd[1]".into(),
                kind: "GuiModalWindow".into(),
                text: "Information".into(),
                ..Default::default()
            },
            SapElement {
                id: "wnd[1]/usr/txtMESSTXT1".into(),
                kind: "GuiTextField".into(),
                text: "Pricing date is in the past".into(),
                ..Default::default()
            },
            SapElement {
                id: "wnd[1]/tbar[0]/btn[0]".into(),
                kind: "GuiButton".into(),
                text: "Continue".into(),
                ..Default::default()
            },
        ]);
        let mut d = SapAppDriver::with_engine(FakeEngine::with_elements(elements));

        let popup = d
            .failure_screen()
            .and_then(|s| s.popup)
            .expect("popup read");
        assert_eq!(popup.title, "Information");
        assert_eq!(popup.text, "Pricing date is in the past");
    }

    #[test]
    fn type_by_scripting_id_sets_the_field() {
        let mut d = driver();
        d.type_text(
            &UiaSelector::automation_id("wnd[0]/usr/ctxtVBAK-AUART"),
            "ZOR",
        )
        .expect("types");
        assert_eq!(
            d.engine.set_texts,
            vec![("wnd[0]/usr/ctxtVBAK-AUART".to_string(), "ZOR".to_string())]
        );
        assert_eq!(
            d.read_text(&UiaSelector::automation_id("wnd[0]/usr/ctxtVBAK-AUART"))
                .expect("reads"),
            "ZOR"
        );
    }

    /// A tab the step names by its caption also records its scripting id,
    /// which an exporter needs to open it on its strip (desktop#579). The
    /// recorder asks for it straight after the fingerprint, and that answer
    /// doesn't walk the screen a second time.
    #[test]
    fn a_target_found_by_its_text_gives_its_scripting_id_as_a_native_hint() {
        let mut elements = order_screen();
        elements.push(SapElement {
            id: "wnd[0]/usr/tabsTAXI_TABSTRIP_OVERVIEW/tabpT\\01".into(),
            kind: "GuiTab".into(),
            name: "T\\01".into(),
            text: "Sales".into(),
            ..Default::default()
        });
        let mut d = SapAppDriver::with_engine(FakeEngine::with_elements(elements));
        let sales = UiaSelector {
            name: Some("Sales".into()),
            ..Default::default()
        };
        let tab = "wnd[0]/usr/tabsTAXI_TABSTRIP_OVERVIEW/tabpT\\01";
        d.fingerprint(&sales).expect("the driver answers");
        let walks = d.engine.walks;
        assert_eq!(
            d.native_hint(&sales).expect("answers").as_deref(),
            Some(tab)
        );
        assert_eq!(d.engine.walks, walks, "the fingerprint's walk is reused");
        // Asked on its own, it walks to find the control.
        assert_eq!(
            d.native_hint(&sales).expect("answers").as_deref(),
            Some(tab)
        );
        assert_eq!(d.engine.walks, walks + 1);
        // A target given by its id already records it.
        let by_id = UiaSelector {
            automation_id: Some(tab.into()),
            ..Default::default()
        };
        assert_eq!(d.native_hint(&by_id).expect("answers"), None);
        let nothing = UiaSelector {
            name: Some("No such caption".into()),
            ..Default::default()
        };
        assert_eq!(d.native_hint(&nothing).expect("answers"), None);
    }

    #[test]
    fn text_anchor_resolves_via_tooltip_and_technical_name() {
        let mut d = driver();
        let by_tooltip = UiaSelector {
            name: Some("Order Type".into()),
            ..Default::default()
        };
        assert!(d.element_exists(&by_tooltip).expect("walks"));
        d.type_text(&by_tooltip, "ZOR").expect("types via anchor");
        let by_name = UiaSelector {
            name: Some("VBAK-AUART".into()),
            ..Default::default()
        };
        assert_eq!(d.read_text(&by_name).expect("reads"), "ZOR");
    }

    #[test]
    fn invoke_presses_buttons_and_press_can_change_the_screen() {
        let mut d = driver();
        d.engine.on_press.push((
            "wnd[0]/tbar[1]/btn[8]".into(),
            "wnd[0]/sbar".into(),
            "Order 4711 saved".into(),
        ));
        d.invoke(&UiaSelector {
            name: Some("Continue".into()),
            ..Default::default()
        })
        .expect("presses");
        assert_eq!(d.engine.pressed, vec!["wnd[0]/tbar[1]/btn[8]".to_string()]);
        assert!(d
            .surface_text()
            .expect("surface")
            .contains("Order 4711 saved"));
    }

    #[test]
    fn unchangeable_elements_refuse_typing() {
        let mut d = driver();
        let err = d
            .type_text(&UiaSelector::automation_id("wnd[0]/tbar[1]/btn[8]"), "x")
            .expect_err("buttons are not changeable");
        assert!(err.to_string().contains("not changeable"));
    }

    #[test]
    fn navigate_types_the_transaction_into_okcd() {
        let mut d = driver();
        d.navigate("/nVA01").expect("navigates");
        assert_eq!(
            d.engine.set_texts,
            vec![("wnd[0]/tbar[0]/okcd".to_string(), "/nVA01".to_string())]
        );
        assert_eq!(d.engine.vkeys, vec![0]);
    }

    #[test]
    fn navigate_normalizes_a_bare_transaction_code() {
        let mut d = driver();
        d.navigate("VA01").expect("navigates");
        assert_eq!(
            d.engine.set_texts,
            vec![("wnd[0]/tbar[0]/okcd".to_string(), "/nVA01".to_string())]
        );
    }

    #[test]
    fn navigate_reports_sap_status_bar_errors() {
        let mut d = driver();
        let status = d
            .engine
            .elements
            .iter_mut()
            .find(|element| element.id == "wnd[0]/sbar")
            .expect("status bar");
        status.message_type = "E".into();
        status.text = "This function is not possible".into();

        let error = d.navigate("/nSESSION_MANAGER").expect_err("SAP rejects it");
        assert!(error
            .to_string()
            .contains("transaction '/nSESSION_MANAGER'"));
        assert!(error.to_string().contains("This function is not possible"));
    }

    /// `SAP_USER` and friends are process-global — the very thing this
    /// feature escapes — so tests that set them must not run side by side.
    static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn credentials(user: &str) -> LoginCredentials {
        LoginCredentials {
            user: user.into(),
            password: "pw".into(),
            ..Default::default()
        }
    }

    /// The flow's own `login:` block outranks the environment — that is the
    /// whole point: two flows in one process, two users.
    #[test]
    fn a_staged_login_wins_over_the_environment() {
        let _guard = ENV.lock().expect("env lock");
        std::env::set_var("SAP_USER", "ENVUSER");
        std::env::set_var("SAP_PASSWORD", "envpw");
        let chosen = login_for(Some(&credentials("obeva")))
            .expect("resolves")
            .expect("some login");
        assert_eq!(chosen.user, "obeva", "the flow's own user, not the env's");
        std::env::remove_var("SAP_USER");
        std::env::remove_var("SAP_PASSWORD");
    }

    /// With no `login:` block, nothing changes for the specs that exist.
    #[test]
    fn the_environment_still_answers_when_no_login_block_is_staged() {
        let _guard = ENV.lock().expect("env lock");
        std::env::set_var("SAP_USER", "ENVUSER");
        std::env::set_var("SAP_PASSWORD", "envpw");
        std::env::set_var("SAP_CLIENT", "100");
        let chosen = login_for(None).expect("resolves").expect("some login");
        assert_eq!(chosen.user, "ENVUSER");
        assert_eq!(chosen.client.as_deref(), Some("100"));
        std::env::remove_var("SAP_USER");
        std::env::remove_var("SAP_PASSWORD");
        std::env::remove_var("SAP_CLIENT");
        assert!(
            login_for(None).expect("resolves").is_none(),
            "nothing configured is not an error: attach-only flows have always worked"
        );
    }

    /// Half an environment is an error, not a silent wait for a human.
    #[test]
    fn a_half_configured_environment_is_named() {
        let _guard = ENV.lock().expect("env lock");
        std::env::set_var("SAP_USER", "ENVUSER");
        std::env::remove_var("SAP_PASSWORD");
        let error = login_for(None).expect_err("refuses");
        assert!(
            error.to_string().contains("SAP_PASSWORD") && error.to_string().contains("login:"),
            "says what is missing and what the alternative is: {error}"
        );
        std::env::remove_var("SAP_USER");
    }

    #[test]
    fn identity_matching_is_case_insensitive_and_permissive_without_a_login_block() {
        assert!(
            session_user_matches(None, "ANYBODY"),
            "no `login:` block: take whatever session is open, as SAP flows always have"
        );
        assert!(
            session_user_matches(Some(&credentials("obeva")), "OBEVA"),
            "SAP reports the user uppercased"
        );
        assert!(!session_user_matches(Some(&credentials("obeva")), "OTHER"));
    }

    /// The regression this whole change exists to prevent: a flow that names
    /// a user must not silently drive somebody else's open session.
    #[test]
    fn a_second_user_opens_its_own_connection_instead_of_taking_the_open_one() {
        let mut driver = SapAppDriver::with_engine(FakeEngine {
            logged_in_as: Some("CLERK".into()),
            ..Default::default()
        });
        driver
            .stage_credentials(credentials("approver"))
            .expect("sap accepts credentials");
        driver
            .launch("TS3", "SAP", Duration::from_secs(1))
            .expect("connects");
        assert_eq!(
            driver.engine.connections_opened, 1,
            "the clerk's session is not ours to drive"
        );
        assert_eq!(driver.engine.logged_in_as.as_deref(), Some("approver"));
    }

    #[test]
    fn the_same_user_reuses_the_session_that_is_already_open() {
        let mut driver = SapAppDriver::with_engine(FakeEngine {
            logged_in_as: Some("OBEVA".into()),
            ..Default::default()
        });
        driver
            .stage_credentials(credentials("obeva"))
            .expect("sap accepts credentials");
        driver
            .launch("TS3", "SAP", Duration::from_secs(1))
            .expect("connects");
        assert_eq!(
            driver.engine.connections_opened, 0,
            "already the right identity: opening a second connection would be waste"
        );
    }

    /// A person watching a run sees SAP in front, as they see the browser,
    /// and again on every return visit from another surface.
    #[test]
    fn every_launch_brings_the_connected_window_to_the_front() {
        let mut driver = driver();
        driver
            .launch("TS3", "SAP", Duration::from_secs(1))
            .expect("connects");
        assert_eq!(driver.engine.presented, 1);
        driver
            .launch("TS3", "SAP", Duration::from_secs(1))
            .expect("re-attaches");
        assert_eq!(driver.engine.presented, 2);
    }

    #[test]
    fn a_window_that_will_not_come_forward_does_not_fail_the_launch() {
        let mut driver = SapAppDriver::with_engine(FakeEngine {
            refuse_present: true,
            ..FakeEngine::with_elements(order_screen())
        });
        driver
            .launch("TS3", "SAP", Duration::from_secs(1))
            .expect("scripting still drives a window behind others");
        assert_eq!(driver.engine.connected.as_deref(), Some("TS3"));
    }

    /// A password that reaches a log line or an error is a password that
    /// reaches CI output.
    #[test]
    fn the_password_is_not_in_the_debug_rendering() {
        let rendered = format!("{:?}", credentials("obeva"));
        assert!(!rendered.contains("pw"), "{rendered}");
        assert!(rendered.contains("redacted"), "{rendered}");
    }

    #[test]
    fn vkey_mapping_covers_enter_and_function_keys() {
        assert_eq!(vkey_for("Enter", &[]), Some(0));
        assert_eq!(vkey_for("F8", &[]), Some(8));
        assert_eq!(vkey_for("F3", &[KeyMod::Shift]), Some(15));
        assert_eq!(vkey_for("F1", &[KeyMod::Ctrl]), Some(25));
        assert_eq!(vkey_for("F2", &[KeyMod::Ctrl, KeyMod::Shift]), Some(38));
        assert_eq!(vkey_for("Escape", &[]), None);
        assert_eq!(vkey_for("Enter", &[KeyMod::Alt]), None);
    }

    #[test]
    fn scene_lists_interactables_with_id_tokens() {
        let mut d = driver();
        let scene = d.scene().expect("scene").expect("json");
        let entries: Vec<serde_json::Value> = serde_json::from_str(&scene).expect("parses");
        let targets: Vec<&str> = entries
            .iter()
            .filter_map(|e| e["target"].as_str())
            .collect();
        assert!(targets.contains(&"id:wnd[0]/usr/ctxtVBAK-AUART"));
        assert!(targets.contains(&"id:wnd[0]/tbar[1]/btn[8]"));
        // The status bar is not interactable — grounding must not offer it.
        assert!(!scene.contains("sbar"));
    }

    #[test]
    fn scene_prioritizes_screen_controls_over_the_closed_menu_hierarchy() {
        let mut elements = Vec::new();
        for index in 0..100 {
            elements.push(SapElement {
                id: format!("wnd[0]/mbar/menu[{index}]"),
                kind: "GuiMenu".into(),
                name: format!("menu[{index}]"),
                text: format!("Menu {index}"),
                ..Default::default()
            });
        }
        elements.push(SapElement {
            id: "wnd[0]/usr/ctxtVBAK-VBELN".into(),
            kind: "GuiCTextField".into(),
            name: "VBAK-VBELN".into(),
            tooltip: "Order".into(),
            changeable: true,
            ..Default::default()
        });
        let mut d = SapAppDriver::with_engine(FakeEngine::with_elements(elements));

        let scene = d.scene().expect("scene").expect("json");

        assert!(
            scene.contains("id:wnd[0]/usr/ctxtVBAK-VBELN"),
            "a screen control must not be crowded out by closed menu items: {scene}"
        );
    }

    /// #906: each piece of the surface reading names the control it came
    /// from, with the same filtering as `surface_text`, which joins them.
    #[test]
    fn surface_parts_name_the_control_each_text_came_from() {
        let mut d = SapAppDriver::with_engine(FakeEngine::with_elements(vec![
            SapElement {
                id: "wnd[0]".into(),
                kind: "GuiMainWindow".into(),
                text: "Create Standard Order: Overview".into(),
                ..Default::default()
            },
            SapElement {
                id: "wnd[0]/mbar/menu[0]".into(),
                kind: "GuiMenu".into(),
                text: "Sales Document".into(),
                ..Default::default()
            },
            SapElement {
                id: "wnd[0]/usr/ctxtVBAK-AUART".into(),
                kind: "GuiCTextField".into(),
                text: "OR".into(),
                tooltip: "Sales Document Type".into(),
                ..Default::default()
            },
            SapElement {
                id: "wnd[0]/sbar".into(),
                kind: "GuiStatusbar".into(),
                text: "Standard Order 4711 has been saved".into(),
                ..Default::default()
            },
        ]));

        let parts = d.surface_parts().expect("parts");
        let seen: Vec<(&str, &str, &str)> = parts
            .iter()
            .map(|p| (p.id.as_str(), p.kind.as_str(), p.text.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                ("wnd[0]", "GuiMainWindow", "Create Standard Order: Overview"),
                ("wnd[0]/usr/ctxtVBAK-AUART", "GuiCTextField", "OR"),
                (
                    "wnd[0]/usr/ctxtVBAK-AUART",
                    "GuiCTextField",
                    "Sales Document Type"
                ),
                (
                    "wnd[0]/sbar",
                    "GuiStatusbar",
                    "Standard Order 4711 has been saved"
                ),
            ],
            "a closed menu is not surface text"
        );
        assert_eq!(
            d.surface_text().expect("surface"),
            "Create Standard Order: Overview\nOR\nSales Document Type\n\
             Standard Order 4711 has been saved",
            "the surface text is exactly its parts, joined"
        );
    }

    #[test]
    fn surface_text_excludes_labels_from_closed_menus() {
        let mut d = SapAppDriver::with_engine(FakeEngine::with_elements(vec![
            SapElement {
                id: "wnd[0]".into(),
                kind: "GuiMainWindow".into(),
                text: "SAP Easy Access".into(),
                ..Default::default()
            },
            SapElement {
                id: "wnd[0]/mbar/menu[4]/menu[2]/menu[3]".into(),
                kind: "GuiMenu".into(),
                text: "User Profile".into(),
                tooltip: "User Profile".into(),
                ..Default::default()
            },
        ]));

        let surface = d.surface_text().expect("surface");

        assert!(surface.contains("SAP Easy Access"));
        assert!(
            !surface.contains("User Profile"),
            "a closed menu label is not visible page text: {surface}"
        );
    }

    #[test]
    fn surface_text_reads_the_modal_instead_of_the_background_window() {
        let mut d = SapAppDriver::with_engine(FakeEngine::with_elements(vec![
            SapElement {
                id: "wnd[0]".into(),
                kind: "GuiMainWindow".into(),
                text: "SAP Easy Access".into(),
                ..Default::default()
            },
            SapElement {
                id: "wnd[1]".into(),
                kind: "GuiModalWindow".into(),
                text: "Information".into(),
                ..Default::default()
            },
            SapElement {
                id: "wnd[1]/usr/txtMESSTXT1".into(),
                kind: "GuiTextField".into(),
                text: "Cannot start transaction SMEN".into(),
                ..Default::default()
            },
        ]));

        let surface = d.surface_text().expect("surface");

        assert!(surface.contains("Cannot start transaction SMEN"));
        assert!(
            !surface.contains("SAP Easy Access"),
            "background text must not satisfy an assertion while a modal is active: {surface}"
        );
    }

    #[test]
    fn scene_offers_modal_controls_instead_of_background_controls() {
        let mut d = SapAppDriver::with_engine(FakeEngine::with_elements(vec![
            SapElement {
                id: "wnd[0]/tbar[0]/btn[11]".into(),
                kind: "GuiButton".into(),
                text: "Save".into(),
                ..Default::default()
            },
            SapElement {
                id: "wnd[1]/tbar[0]/btn[0]".into(),
                kind: "GuiButton".into(),
                text: "Continue".into(),
                ..Default::default()
            },
        ]));

        let scene = d.scene().expect("scene").expect("json");

        assert!(scene.contains("id:wnd[1]/tbar[0]/btn[0]"));
        assert!(
            !scene.contains("id:wnd[0]/tbar[0]/btn[11]"),
            "background controls must not be actionable through an active modal: {scene}"
        );
    }

    /// SAP's VKey table has no Alt chords, so `Alt+F4` used to be refused
    /// outright — and it is how a flow closes a window, because a title-bar
    /// caption button is not in the scripting tree. It now closes the active
    /// window natively, like the keystroke it stands for: the modal on top
    /// goes, the window underneath stays.
    #[test]
    fn alt_f4_closes_the_active_window_natively() {
        let mut d = SapAppDriver::with_engine(FakeEngine::with_elements(vec![
            SapElement {
                id: "wnd[0]".into(),
                kind: "GuiMainWindow".into(),
                text: "SAP Easy Access".into(),
                ..Default::default()
            },
            SapElement {
                id: "wnd[1]".into(),
                kind: "GuiModalWindow".into(),
                text: "Information".into(),
                ..Default::default()
            },
        ]));

        d.press_key("F4", &[KeyMod::Alt])
            .expect("Alt+F4 closes the active window");

        assert!(
            d.engine.vkeys.is_empty(),
            "Alt+F4 has no VKey; nothing may be sent as one"
        );
        let surface = d.surface_text().expect("surface");
        assert!(surface.contains("SAP Easy Access"), "{surface}");
        assert!(!surface.contains("Information"), "{surface}");

        // Other Alt chords still have no SAP equivalent and stay refused.
        d.press_key("F3", &[KeyMod::Alt])
            .expect_err("Alt+F3 is not a SAP key");
    }

    /// The process the test plays: start a long-lived program the way SAP
    /// Logon is started, print its pid, and exit while it is still running.
    const DETACHED_PARENT: &str = "FLOWPROOF_TEST_DETACHED_PARENT";

    #[test]
    fn a_detached_program_does_not_hold_our_output_open() {
        if std::env::var_os(DETACHED_PARENT).is_some() {
            #[cfg(windows)]
            let mut sleeper = std::process::Command::new("ping");
            #[cfg(windows)]
            sleeper.args(["-n", "31", "127.0.0.1"]);
            #[cfg(not(windows))]
            let mut sleeper = std::process::Command::new("sleep");
            #[cfg(not(windows))]
            sleeper.arg("30");
            // Never waited on: outliving this process is the point.
            #[allow(clippy::zombie_processes)]
            let child = spawn_detached(&mut sleeper).expect("start the sleeper");
            println!("detached-pid={}", child.id());
            return;
        }

        // Run this test again as the engine, its output piped the way
        // flowproof desktop pipes it.
        let mut parent = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "sap_com::tests::a_detached_program_does_not_hold_our_output_open",
                "--exact",
                "--nocapture",
            ])
            .env(DETACHED_PARENT, "1")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("run the test as the parent");
        let stdout = parent.stdout.take().expect("piped stdout");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut out = String::new();
            let _ = std::io::Read::read_to_string(&mut { stdout }, &mut out);
            let _ = tx.send(out);
        });
        let out = rx.recv_timeout(Duration::from_secs(15));
        let _ = parent.wait();

        let pid = out
            .as_deref()
            .ok()
            .and_then(|out| out.lines().find_map(|l| l.strip_prefix("detached-pid=")))
            .map(str::to_owned);
        if let Some(pid) = &pid {
            #[cfg(windows)]
            let _ = std::process::Command::new("taskkill")
                .args(["/F", "/PID", pid])
                .output();
            #[cfg(not(windows))]
            let _ = std::process::Command::new("kill").arg(pid).output();
        }
        let out = out.expect("the parent's stdout stayed open after it exited");
        assert!(pid.is_some(), "the parent never started the sleeper: {out}");
    }
}
