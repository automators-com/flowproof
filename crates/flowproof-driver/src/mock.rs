//! A scriptable in-memory [`AppDriver`] used by unit tests across the
//! workspace (recorder and replayer logic is driver-generic, so the full
//! record→replay pipeline is testable on any platform).

use std::collections::HashMap;
use std::time::Duration;

use crate::app::{A11yHints, AppDriver, KeyMod, PixelRect, UiaSelector};
use crate::DriverError;

#[derive(Debug, Default)]
pub struct MockAppDriver {
    /// `(command, window_name)` captured by `launch`.
    pub launched: Option<(String, String)>,
    /// Automation ids that exist in the fake UI tree.
    pub elements: Vec<String>,
    /// How many elements an id stands for, when more than one. A real
    /// screen has three rows matching "Row"; without this the mock could
    /// only ever model one of anything, and no count assertion could be
    /// tested off a real adapter.
    pub occurrences: HashMap<String, usize>,
    /// Text returned by `read_text`, keyed by automation id.
    pub texts: HashMap<String, String>,
    /// Automation ids invoked, in order.
    pub invoked: Vec<String>,
    /// `(automation_id, text)` pairs typed, in order.
    pub typed: Vec<(String, String)>,
    pub screen: (u32, u32),
    /// Frame returned by `capture` (None = capture unsupported).
    pub frame: Option<image::RgbaImage>,
    /// Element rects by automation id / css key, for redaction tests.
    pub rects: HashMap<String, PixelRect>,
    /// Labels whose field is drawn under them, not beside them - see
    /// `AppDriver::field_below_label`.
    pub fields_drawn_below: Vec<String>,
    /// Password-field rects, always masked.
    pub password_fields: Vec<PixelRect>,
    /// When set, `element_rect` fails — exercises fail-closed redaction.
    pub fail_element_rect: bool,
    /// Scene JSON returned by `scene` (None = authoring unavailable).
    pub scene: Option<String>,
    /// Number of settled-scene reads requested. Replay uses this to prove
    /// navigation has settled before judging text on asynchronous web apps.
    pub scene_reads: usize,
    /// Scripted scenes: each `scene` call pops the next entry, falling back
    /// to `scene` when drained — the same shape as `text_sequence`, for the
    /// same reason. A recorder that reads the screen again after acting is
    /// asking whether the world moved; against a single fixed scene the
    /// answer is always "no", so the loop under test cannot be observed.
    pub scene_sequence: std::collections::VecDeque<String>,
    /// The date the app believes it is, returned by `today` (None = this
    /// driver cannot tell, the trait's default).
    pub today: Option<String>,
    /// What `occluding_element` names as standing in the way. Only ever
    /// asked about a refused click, so one answer covers the screen. It is
    /// cleared automatically once nothing is obscured any more — the two
    /// answers must not contradict each other.
    pub occluder: Option<String>,
    /// Element keys invoking `key` brings onto the screen — a click that
    /// expands a section or opens the next page of a wizard.
    pub reveals: HashMap<String, Vec<String>>,
    /// Element keys invoking `key` takes off the screen — a click that
    /// submits a form and leaves it behind.
    pub hides: HashMap<String, Vec<String>>,
    /// Element keys invoking `key` un-obscures — a click that dismisses the
    /// overlay sitting on top of them.
    pub dismisses: HashMap<String, Vec<String>>,
    /// Failure-time diagnostics returned by `debug_bundle` (None = the
    /// trait default: driver has nothing to add).
    pub debug: Option<crate::DebugBundle>,
    /// What `reads_text_by_ocr` answers: true stands in for `app: vision`.
    pub ocr: bool,
    /// Element keys whose center a click would NOT reach (toast/overlay on
    /// top) — `element_receives_events` reports Some(false) for these.
    pub obscured: Vec<String>,
    /// Element keys still animating: each `element_rect` call while the
    /// remaining count is > 0 returns a shifted rect (and decrements), so
    /// stability gates see movement that later settles.
    pub moving: std::collections::HashMap<String, u32>,
    /// Network mocks captured by `stage_mocks` — the mock stands in for
    /// the web driver here, so tests can assert the staging happened.
    pub staged_mocks: Vec<crate::WebMock>,
    /// Source/target pairs passed to `drag`, in order.
    pub dragged: Vec<(String, String)>,
    /// Fingerprints returned by `fingerprint`, keyed like `disabled`.
    pub fingerprints: HashMap<String, flowproof_trace::format::Fingerprint>,
    /// What `selected_options` answers, keyed like `fingerprints`: the
    /// visible text of the options a dropdown has selected.
    pub selected: HashMap<String, Vec<String>>,
    /// Element keys that report as disabled via `element_enabled`.
    pub disabled: Vec<String>,
    /// Scripted text sequences: each `read_text` on the key pops the next
    /// entry (falling back to `texts` when drained) — simulates a slow UI
    /// whose text changes over time, for auto-wait tests.
    pub text_sequence: HashMap<String, std::collections::VecDeque<String>>,
    /// Keys pressed via `press_key`, formatted like `Ctrl+V` / `Enter`.
    pub keys_pressed: Vec<String>,
    /// Element keys whose text was cleared, in order.
    pub cleared: Vec<String>,
    /// Text typed into the focused element, in order.
    pub typed_focused: Vec<String>,
    /// Session staged via `stage_session` (resolved values).
    pub staged_session: Option<crate::app::WebSession>,
    /// URLs visited via `navigate`, in order.
    pub navigations: Vec<String>,
    /// Number of `reload` calls.
    pub reloads: usize,
    /// `(element key, file path)` pairs from `set_files`, in order.
    pub uploads: Vec<(String, String)>,
    /// Element keys right-clicked via `context_click`, in order.
    pub context_clicked: Vec<String>,
    /// Element keys double-clicked via `double_click`, in order.
    pub double_clicked: Vec<String>,
    /// Element keys hovered via `hover`, in order.
    pub hovered: Vec<String>,
    /// Browser config captured by `stage_browser` — the mock stands in
    /// for the web driver here, so tests can assert the staging happened.
    pub staged_browser: Option<crate::WebBrowserConfig>,
    /// Geometry applied via `set_window_geometry`, for tests.
    pub geometry: Option<(u32, u32, i32, i32)>,
    /// When set, `set_window_geometry` fails - exercises the rule that a
    /// window which cannot be shaped ERRORS rather than minting a baseline.
    pub fail_geometry: bool,
    /// Checkbox state by element key. Absent = not a checkbox, which the
    /// driver reports as `None` so tests can cover that third answer.
    pub checked: HashMap<String, bool>,
    /// URL reported by `current_url`, for `page url is|contains` tests.
    pub url: Option<String>,
    /// Leading `surface_text` calls that fail with a TRANSPORT fault before
    /// any real answer — a dead CDP socket during an auto-wait poll.
    /// `u32::MAX` never recovers, which is how the "budget expired without
    /// a single reading" path is exercised.
    pub surface_faults: u32,
    /// DOM attributes by element key -> (attribute name -> value). A name
    /// present with value `""` models `download=""`; a name absent from the
    /// inner map models a missing attribute (`element_attribute` -> None).
    pub attributes: HashMap<String, HashMap<String, String>>,
    /// Computed CSS values by element key -> (property -> value).
    pub styles: HashMap<String, HashMap<String, String>>,
    /// Scroll calls in order: `(element key or None for the page, edge)`
    /// where edge is `"top"`, `"bottom"`, or `"into_view"`.
    pub scrolls: Vec<(Option<String>, String)>,
    /// Element keys passed to `AppDriver::reveal`, in order.
    pub revealed: Vec<String>,
    /// What `surface_parts` answers: the surface text per control.
    pub surface_parts: Vec<crate::SurfacePart>,
    /// What `typed_value_arrived` answers (None = cannot tell, the default).
    pub typed_arrived: Option<bool>,
    /// Field key -> the suggestion label `typed_suggestion` offers after a
    /// type into that field. Absent = no suggestion list (the default).
    pub suggestions: HashMap<String, String>,
    /// Element key -> how many `element_exists` lookups still miss it: an
    /// element that renders late, after a slow app has loaded.
    pub late: HashMap<String, u32>,
    /// What `page_loading` answers.
    pub loading: bool,
    /// When set, `page_loading` answers `loading` this many more times and
    /// then no: a page that goes quiet for a moment while still loading.
    pub loading_reads: Option<u32>,
    /// Element key -> what `a11y_hint` reads for it. Absent = no hint.
    pub a11y: HashMap<String, A11yHints>,
    /// Element key -> the CSS `native_hint` reads for it. Absent = none.
    pub native: HashMap<String, String>,
    /// What `page_size` answers: width, height, device pixel ratio.
    pub page_size: Option<(u32, u32, f64)>,
    /// A form whose fields sit BELOW their labels: `typed_value_arrived`
    /// answers yes only for typing aimed `below`, and records each aim.
    pub fields_below: bool,
    pub typed_relations: Vec<Option<String>>,
    /// What `page_title` answers. Absent = this mock has no document title.
    pub title: Option<String>,
    /// Cookie name -> its facts, for `probe_cookie`. A name not here is a
    /// cookie that was never set.
    pub cookies: HashMap<String, crate::CookieFacts>,
}

impl MockAppDriver {
    pub fn new(elements: &[&str]) -> Self {
        Self {
            elements: elements.iter().map(|s| s.to_string()).collect(),
            screen: (1920, 1080),
            ..Self::default()
        }
    }

    /// Model `count` elements matching this id, rather than one.
    pub fn with_occurrences(mut self, automation_id: &str, count: usize) -> Self {
        if !self.elements.iter().any(|e| e == automation_id) {
            self.elements.push(automation_id.into());
        }
        self.occurrences.insert(automation_id.into(), count);
        self
    }

    pub fn with_text(mut self, automation_id: &str, text: &str) -> Self {
        self.texts.insert(automation_id.into(), text.into());
        self
    }

    /// Key under which `surface_text` (and its scripted sequence) is stored.
    pub const SURFACE: &'static str = "__surface__";

    pub fn with_surface_text(mut self, text: &str) -> Self {
        self.texts.insert(Self::SURFACE.into(), text.into());
        self
    }

    pub fn with_checkbox(mut self, key: &str, checked: bool) -> Self {
        self.checked.insert(key.into(), checked);
        self
    }

    pub fn with_url(mut self, url: &str) -> Self {
        self.url = Some(url.into());
        self
    }

    pub fn with_title(mut self, title: &str) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Set a cookie on the page, with the facts a `cookie` check can ask for.
    pub fn with_cookie(mut self, name: &str, facts: crate::CookieFacts) -> Self {
        self.cookies.insert(name.into(), facts);
        self
    }

    /// Give element `key` a DOM attribute. A value of `""` models a present
    /// but empty attribute (`download=""`); an attribute never added at all
    /// reads back as absent (`None`).
    pub fn with_attribute(mut self, key: &str, name: &str, value: &str) -> Self {
        self.attributes
            .entry(key.into())
            .or_default()
            .insert(name.to_ascii_lowercase(), value.into());
        self
    }

    /// Give element `key` a computed value for CSS property `prop`.
    pub fn with_style(mut self, key: &str, prop: &str, value: &str) -> Self {
        self.styles
            .entry(key.into())
            .or_default()
            .insert(prop.to_ascii_lowercase(), value.into());
        self
    }

    /// Script the scenes `scene` hands out, in order. Once they run out the
    /// static `scene` answers, exactly as a drained `text_sequence` falls
    /// back to `texts`.
    pub fn with_scene_sequence(mut self, scenes: &[&str]) -> Self {
        self.scene_sequence = scenes.iter().map(|s| (*s).to_string()).collect();
        self
    }

    /// The date the application itself reports, `YYYY-MM-DD`.
    pub fn with_today(mut self, date: &str) -> Self {
        self.today = Some(date.into());
        self
    }

    /// Put something in the way, described the way the real driver would
    /// describe it ("a `div.modal-backdrop`"). Obscures `over` as well, so
    /// the element that cannot be clicked and the thing blocking it are one
    /// fact rather than two a test could set inconsistently.
    pub fn with_occluder(mut self, description: &str, over: &[&str]) -> Self {
        self.occluder = Some(description.into());
        for key in over {
            self.obscured.push((*key).to_string());
        }
        self
    }

    /// Invoking `key` brings `keys` onto the screen.
    pub fn revealing(mut self, key: &str, keys: &[&str]) -> Self {
        self.reveals
            .entry(key.into())
            .or_default()
            .extend(keys.iter().map(|k| (*k).to_string()));
        self
    }

    /// Invoking `key` takes `keys` off the screen.
    pub fn hiding(mut self, key: &str, keys: &[&str]) -> Self {
        self.hides
            .entry(key.into())
            .or_default()
            .extend(keys.iter().map(|k| (*k).to_string()));
        self
    }

    /// Invoking `key` un-obscures `keys` — the dismiss button on an overlay.
    pub fn dismissing(mut self, key: &str, keys: &[&str]) -> Self {
        self.dismisses
            .entry(key.into())
            .or_default()
            .extend(keys.iter().map(|k| (*k).to_string()));
        self
    }

    /// Fail the next `count` surface reads with a transport fault. Models
    /// the field case behind GAP-A: the socket dies mid-flow while the app
    /// itself is fine, so a poll learns nothing and must not fail the step.
    pub fn with_surface_faults(mut self, count: u32) -> Self {
        self.surface_faults = count;
        self
    }

    /// The key a selector matches in the fake UI tree: automation id, css,
    /// or — like the real UIA driver's find-by-name — the accessible name
    /// (used by structural / text-anchor ladder rungs).
    fn id_of(selector: &UiaSelector) -> Result<&str, DriverError> {
        selector
            .automation_id
            .as_deref()
            .or(selector.css.as_deref())
            .or(selector.name.as_deref())
            .ok_or_else(|| {
                DriverError::Uia("mock driver only matches automation ids, css, or names".into())
            })
    }
}

impl AppDriver for MockAppDriver {
    fn field_below_label(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        Ok(selector.relation.is_none()
            && selector
                .name
                .as_deref()
                .is_some_and(|name| self.fields_drawn_below.iter().any(|f| f == name)))
    }

    fn launch(
        &mut self,
        command: &str,
        window_name: &str,
        _timeout: Duration,
    ) -> Result<(), DriverError> {
        self.launched = Some((command.into(), window_name.into()));
        Ok(())
    }

    fn element_exists(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        // Ladder rungs without any matchable key simply don't match in the
        // mock, rather than erroring.
        match selector
            .automation_id
            .as_ref()
            .or(selector.css.as_ref())
            .or(selector.name.as_ref())
        {
            Some(id) => {
                if let Some(misses) = self.late.get_mut(id) {
                    if *misses > 0 {
                        *misses -= 1;
                        return Ok(false);
                    }
                }
                if !self.elements.contains(id) {
                    return Ok(false);
                }
                // The Nth exists only while N is within the id's
                // multiplicity, which is what every real adapter does with
                // an ordinal and what makes counting mean the same thing
                // here as it does against a browser.
                let available = self.occurrences.get(id).copied().unwrap_or(1);
                Ok(selector.nth.unwrap_or(1).max(1) as usize <= available)
            }
            None => Ok(false),
        }
    }

    fn fingerprint(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<flowproof_trace::format::Fingerprint>, DriverError> {
        // Like a real adapter, only an element on the screen can be
        // described: one a click has just taken away describes nothing.
        let key = selector.automation_id.as_ref().or(selector.css.as_ref());
        Ok(key
            .filter(|k| self.elements.contains(k))
            .and_then(|k| self.fingerprints.get(k).cloned()))
    }

    fn selected_options(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<Vec<String>>, DriverError> {
        let key = selector.automation_id.as_ref().or(selector.css.as_ref());
        Ok(key
            .filter(|k| self.elements.contains(k))
            .and_then(|k| self.selected.get(k).cloned()))
    }

    fn element_enabled(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        let key = selector
            .automation_id
            .as_ref()
            .or(selector.css.as_ref())
            .or(selector.name.as_ref())
            .ok_or_else(|| DriverError::Uia("mock: selector has no matchable key".into()))?;
        Ok(!self.disabled.contains(key))
    }

    fn drag(&mut self, from: &UiaSelector, to: &UiaSelector) -> Result<(), DriverError> {
        let (a, b) = (Self::id_of(from)?, Self::id_of(to)?);
        for id in [a, b] {
            if !self.elements.iter().any(|e| e == id) {
                return Err(DriverError::Uia(format!("mock element '{id}' not found")));
            }
        }
        self.dragged.push((a.to_string(), b.to_string()));
        Ok(())
    }

    fn invoke(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let id = Self::id_of(selector)?.to_string();
        if !self.elements.contains(&id) {
            return Err(DriverError::Uia(format!("mock element '{id}' not found")));
        }
        self.invoked.push(id.clone());
        // The click lands, THEN the screen changes — an element this click
        // hides is still the element that was clicked.
        for key in self.reveals.get(&id).cloned().unwrap_or_default() {
            // Revealed means reachable too: a menu that opens puts its
            // links where a click lands, not just into the page.
            self.obscured.retain(|o| *o != key);
            if !self.elements.contains(&key) {
                self.elements.push(key);
            }
        }
        for key in self.hides.get(&id).cloned().unwrap_or_default() {
            self.elements.retain(|e| *e != key);
        }
        for key in self.dismisses.get(&id).cloned().unwrap_or_default() {
            self.obscured.retain(|k| *k != key);
        }
        // Nothing obscured means nothing is in the way; leaving the occluder
        // behind would let the mock name a blocker that no longer blocks.
        if self.obscured.is_empty() {
            self.occluder = None;
        }
        Ok(())
    }

    fn read_text(&mut self, selector: &UiaSelector) -> Result<String, DriverError> {
        let id = Self::id_of(selector)?;
        if let Some(queue) = self.text_sequence.get_mut(id) {
            if let Some(next) = queue.pop_front() {
                return Ok(next);
            }
        }
        self.texts
            .get(id)
            .cloned()
            .ok_or_else(|| DriverError::Uia(format!("mock element '{id}' has no text")))
    }

    fn type_text(&mut self, selector: &UiaSelector, text: &str) -> Result<(), DriverError> {
        let id = Self::id_of(selector)?;
        if !self.elements.iter().any(|e| e == id) {
            return Err(DriverError::Uia(format!("mock element '{id}' not found")));
        }
        // Typing appends to the element's text, like a real edit control.
        self.texts.entry(id.to_string()).or_default().push_str(text);
        self.typed.push((id.to_string(), text.to_string()));
        self.typed_relations.push(selector.relation.clone());
        Ok(())
    }

    fn set_window_geometry(
        &mut self,
        width: u32,
        height: u32,
        position: Option<(i32, i32)>,
    ) -> Result<(u32, u32, i32, i32), DriverError> {
        if self.fail_geometry {
            return Err(DriverError::Uia("mock refuses to resize".into()));
        }
        // No position asked for: report where it "landed", which is what a
        // real window manager decides and what the trace then pins.
        let (x, y) = position.unwrap_or((40, 60));
        self.geometry = Some((width, height, x, y));
        Ok((width, height, x, y))
    }

    fn element_checked(&mut self, selector: &UiaSelector) -> Result<Option<bool>, DriverError> {
        let id = Self::id_of(selector)?;
        Ok(self.checked.get(id).copied())
    }

    fn set_checked(&mut self, selector: &UiaSelector, checked: bool) -> Result<(), DriverError> {
        let id = Self::id_of(selector)?.to_string();
        if !self.checked.contains_key(&id) {
            return Err(DriverError::Uia(format!("{id} is not a checkbox")));
        }
        self.checked.insert(id, checked);
        Ok(())
    }

    fn element_attribute(
        &mut self,
        selector: &UiaSelector,
        name: &str,
    ) -> Result<Option<String>, DriverError> {
        let id = Self::id_of(selector)?;
        // ASCII case-insensitive on the attribute name, like the DOM.
        Ok(self
            .attributes
            .get(id)
            .and_then(|attrs| attrs.get(&name.to_ascii_lowercase()))
            .cloned())
    }

    fn element_computed_style(
        &mut self,
        selector: &UiaSelector,
        prop: &str,
    ) -> Result<String, DriverError> {
        let id = Self::id_of(selector)?;
        Ok(self
            .styles
            .get(id)
            .and_then(|s| s.get(&prop.to_ascii_lowercase()))
            .cloned()
            .unwrap_or_default())
    }

    fn scroll(
        &mut self,
        selector: Option<&UiaSelector>,
        to: crate::app::ScrollTo,
    ) -> Result<(), DriverError> {
        let key = match selector {
            Some(s) => Some(Self::id_of(s)?.to_string()),
            None => None,
        };
        let edge = match to {
            crate::app::ScrollTo::Top => "top",
            crate::app::ScrollTo::Bottom => "bottom",
            crate::app::ScrollTo::IntoView => "into_view",
            crate::app::ScrollTo::Offset(_) => "offset",
        };
        self.scrolls.push((key, edge.into()));
        Ok(())
    }

    fn reveal(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        // Like a real driver's reveal, never an error: a selector the
        // mock cannot key is simply not recorded.
        if let Ok(id) = Self::id_of(selector) {
            self.revealed.push(id.to_string());
        }
        Ok(())
    }

    fn typed_value_arrived(&mut self, _text: &str) -> Result<Option<bool>, DriverError> {
        if self.fields_below {
            let aimed = self.typed_relations.last().cloned().flatten();
            return Ok(Some(aimed.as_deref() == Some("below")));
        }
        Ok(self.typed_arrived)
    }

    fn a11y_hint(&mut self, selector: &UiaSelector) -> Result<Option<A11yHints>, DriverError> {
        // Match the real web adapter: a hint is read from the element on
        // screen, so an element the previous action already took off the
        // page describes nothing - same discipline as `fingerprint`.
        let key = selector
            .automation_id
            .as_ref()
            .or(selector.css.as_ref())
            .or(selector.name.as_ref());
        Ok(key
            .filter(|k| self.elements.contains(*k))
            .and_then(|key| self.a11y.get(key))
            .cloned())
    }

    fn native_hint(&mut self, selector: &UiaSelector) -> Result<Option<String>, DriverError> {
        let key = selector
            .automation_id
            .as_ref()
            .or(selector.css.as_ref())
            .or(selector.name.as_ref());
        Ok(key
            .filter(|k| self.elements.contains(*k))
            .and_then(|key| self.native.get(key))
            .cloned())
    }

    fn page_size(&mut self) -> Result<Option<(u32, u32, f64)>, DriverError> {
        Ok(self.page_size)
    }

    fn page_loading(&mut self) -> Result<bool, DriverError> {
        if let Some(reads) = self.loading_reads.as_mut() {
            if *reads == 0 {
                return Ok(false);
            }
            *reads -= 1;
        }
        Ok(self.loading)
    }

    fn typed_suggestion(
        &mut self,
        field: &UiaSelector,
        _typed: &str,
    ) -> Result<Option<String>, DriverError> {
        Ok(Self::id_of(field)
            .ok()
            .and_then(|id| self.suggestions.get(id).cloned()))
    }

    fn current_url(&mut self) -> Result<String, DriverError> {
        self.url
            .clone()
            .ok_or_else(|| DriverError::Uia("mock has no url".into()))
    }

    fn page_title(&mut self) -> Result<String, DriverError> {
        self.title
            .clone()
            .ok_or_else(|| DriverError::Uia("mock has no page title".into()))
    }

    fn probe_cookie(&mut self, name: &str) -> Result<crate::CookieProbe, DriverError> {
        Ok(match self.cookies.get(name) {
            Some(facts) => crate::CookieProbe::Found(facts.clone()),
            None => {
                let mut present: Vec<String> = self.cookies.keys().cloned().collect();
                present.sort();
                crate::CookieProbe::Absent { present }
            }
        })
    }

    fn surface_parts(&mut self) -> Result<Vec<crate::SurfacePart>, DriverError> {
        Ok(self.surface_parts.clone())
    }

    fn surface_text(&mut self) -> Result<String, DriverError> {
        if self.surface_faults > 0 {
            // u32::MAX means "never recovers": leave it saturated.
            if self.surface_faults != u32::MAX {
                self.surface_faults -= 1;
            }
            return Err(DriverError::Transport(
                "Unable to make method calls because underlying connection is closed".into(),
            ));
        }
        if let Some(queue) = self.text_sequence.get_mut(Self::SURFACE) {
            if let Some(next) = queue.pop_front() {
                return Ok(next);
            }
        }
        self.texts
            .get(Self::SURFACE)
            .cloned()
            .ok_or_else(|| DriverError::Uia("mock has no surface text".into()))
    }

    fn clear_text(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let id = Self::id_of(selector)?;
        if !self.elements.iter().any(|e| e == id) {
            return Err(DriverError::Uia(format!("mock element '{id}' not found")));
        }
        self.texts.insert(id.to_string(), String::new());
        self.cleared.push(id.to_string());
        Ok(())
    }

    fn type_focused(&mut self, text: &str) -> Result<(), DriverError> {
        self.typed_focused.push(text.to_string());
        Ok(())
    }

    fn press_key(&mut self, key: &str, modifiers: &[KeyMod]) -> Result<(), DriverError> {
        let mut chord: Vec<String> = modifiers.iter().map(ToString::to_string).collect();
        chord.push(key.to_string());
        self.keys_pressed.push(chord.join("+"));
        Ok(())
    }

    fn stage_session(&mut self, session: crate::app::WebSession) -> Result<(), DriverError> {
        self.staged_session = Some(session);
        Ok(())
    }

    fn navigate(&mut self, url: &str) -> Result<(), DriverError> {
        self.navigations.push(url.to_string());
        Ok(())
    }

    fn reload(&mut self) -> Result<(), DriverError> {
        self.reloads += 1;
        Ok(())
    }

    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        Ok(self.screen)
    }

    fn capture(&mut self) -> Result<Option<image::RgbaImage>, DriverError> {
        Ok(self.frame.clone())
    }

    fn element_rect(&mut self, selector: &UiaSelector) -> Result<Option<PixelRect>, DriverError> {
        if self.fail_element_rect {
            return Err(DriverError::Uia("mock element_rect failure".into()));
        }
        let key = selector
            .automation_id
            .as_deref()
            .or(selector.css.as_deref())
            .unwrap_or_default();
        // Scripted animation: shift the rect while polls remain.
        if let Some(remaining) = self.moving.get_mut(key) {
            if *remaining > 0 {
                *remaining -= 1;
                let offset = *remaining as i32 + 1;
                let (x, y, w, h) = self.rects.get(key).copied().unwrap_or((0, 0, 10, 10));
                return Ok(Some((x + offset, y, w, h)));
            }
        }
        Ok(self.rects.get(key).copied())
    }

    fn password_rects(&mut self) -> Result<Vec<PixelRect>, DriverError> {
        Ok(self.password_fields.clone())
    }

    fn scene(&mut self) -> Result<Option<String>, DriverError> {
        self.scene_reads += 1;
        if let Some(next) = self.scene_sequence.pop_front() {
            return Ok(Some(next));
        }
        Ok(self.scene.clone())
    }

    fn today(&mut self) -> Result<Option<String>, DriverError> {
        Ok(self.today.clone())
    }

    fn occluding_element(
        &mut self,
        _selector: &UiaSelector,
    ) -> Result<Option<String>, DriverError> {
        Ok(self.occluder.clone())
    }

    fn debug_bundle(&mut self) -> Result<Option<crate::DebugBundle>, DriverError> {
        Ok(self.debug.clone())
    }

    fn reads_text_by_ocr(&mut self) -> Result<bool, DriverError> {
        Ok(self.ocr)
    }

    fn element_receives_events(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<bool>, DriverError> {
        let key = selector
            .automation_id
            .as_deref()
            .or(selector.css.as_deref())
            .or(selector.name.as_deref())
            .unwrap_or_default();
        Ok(Some(!self.obscured.iter().any(|k| k == key)))
    }

    fn stage_mocks(&mut self, rules: Vec<crate::WebMock>) -> Result<(), DriverError> {
        self.staged_mocks = rules;
        Ok(())
    }

    fn set_files(&mut self, selector: &UiaSelector, paths: &[String]) -> Result<(), DriverError> {
        let id = Self::id_of(selector)?;
        if !self.elements.iter().any(|e| e == id) {
            return Err(DriverError::Uia(format!("mock element '{id}' not found")));
        }
        for path in paths {
            self.uploads.push((id.to_string(), path.clone()));
        }
        Ok(())
    }

    fn context_click(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let id = Self::id_of(selector)?;
        if !self.elements.iter().any(|e| e == id) {
            return Err(DriverError::Uia(format!("mock element '{id}' not found")));
        }
        self.context_clicked.push(id.to_string());
        Ok(())
    }

    fn double_click(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let id = Self::id_of(selector)?;
        if !self.elements.iter().any(|e| e == id) {
            return Err(DriverError::Uia(format!("mock element '{id}' not found")));
        }
        self.double_clicked.push(id.to_string());
        Ok(())
    }

    fn hover(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let id = Self::id_of(selector)?;
        if !self.elements.iter().any(|e| e == id) {
            return Err(DriverError::Uia(format!("mock element '{id}' not found")));
        }
        self.hovered.push(id.to_string());
        Ok(())
    }

    fn stage_browser(&mut self, config: crate::WebBrowserConfig) -> Result<(), DriverError> {
        self.staged_browser = Some(config);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn element_attribute_distinguishes_missing_from_empty() {
        // `download=""` is PRESENT with an empty value; a never-set attribute
        // is ABSENT. The two are different answers a value assertion needs.
        let mut driver = MockAppDriver::new(&["#export"])
            .with_attribute("#export", "download", "")
            .with_attribute("#export", "href", "/file.csv");
        let sel = UiaSelector::css("#export");
        assert_eq!(
            driver.element_attribute(&sel, "download").expect("read"),
            Some(String::new())
        );
        assert_eq!(
            driver.element_attribute(&sel, "href").expect("read"),
            Some("/file.csv".into())
        );
        // A missing attribute reads back as None (case-insensitive name).
        assert_eq!(
            driver.element_attribute(&sel, "HREF").expect("read"),
            Some("/file.csv".into())
        );
        assert_eq!(
            driver.element_attribute(&sel, "target").expect("read"),
            None
        );
    }

    #[test]
    fn scene_sequence_pops_once_per_read_then_falls_back() {
        // Same contract as `text_sequence`: the queue answers first, and a
        // drained queue is indistinguishable from one that was never set.
        let mut driver = MockAppDriver::new(&["#next"]).with_scene_sequence(&["[{\"a\":1}]"]);
        driver.scene = Some("[{\"settled\":true}]".into());
        assert_eq!(driver.scene().expect("scene"), Some("[{\"a\":1}]".into()));
        assert_eq!(
            driver.scene().expect("scene"),
            Some("[{\"settled\":true}]".into())
        );
        assert_eq!(
            driver.scene().expect("scene"),
            Some("[{\"settled\":true}]".into())
        );

        // No sequence, no scene: authoring is simply unavailable here.
        assert_eq!(MockAppDriver::new(&["#next"]).scene().expect("scene"), None);
    }

    #[test]
    fn today_and_occluder_are_unknown_until_a_test_says_otherwise() {
        // Both default to the trait's "cannot tell", so a test that does not
        // care about them gets the same answer a real driver without the
        // capability gives, rather than a fabricated one.
        let mut plain = MockAppDriver::new(&["#start"]);
        assert_eq!(plain.today().expect("today"), None);
        assert_eq!(
            plain
                .occluding_element(&UiaSelector::css("#start"))
                .expect("occluder"),
            None
        );

        let mut dated = MockAppDriver::new(&["#start"]).with_today("2026-08-07");
        assert_eq!(dated.today().expect("today"), Some("2026-08-07".into()));
    }

    #[test]
    fn a_click_reveals_what_it_opens_and_hides_what_it_leaves() {
        let mut driver = MockAppDriver::new(&["#expand", "#address"])
            .revealing("#expand", &["#billing"])
            .hiding("#expand", &["#address"]);
        let billing = UiaSelector::css("#billing");
        let address = UiaSelector::css("#address");
        assert!(!driver.element_exists(&billing).expect("exists"));
        assert!(driver.element_exists(&address).expect("exists"));

        driver.invoke(&UiaSelector::css("#expand")).expect("invoke");

        assert!(driver.element_exists(&billing).expect("exists"));
        assert!(!driver.element_exists(&address).expect("exists"));
        // The click itself is still recorded even when it hides something.
        assert_eq!(driver.invoked, vec!["#expand"]);
    }

    #[test]
    fn a_click_can_dismiss_the_overlay_that_refused_it() {
        // The shape a recording loop must be able to rehearse: a click is
        // refused, the overlay is dismissed, the same click now lands.
        let mut driver = MockAppDriver::new(&["#submit", "#close-toast"])
            .with_occluder("a `div.toast`", &["#submit"])
            .dismissing("#close-toast", &["#submit"]);
        let submit = UiaSelector::css("#submit");

        assert_eq!(
            driver.element_receives_events(&submit).expect("hit test"),
            Some(false)
        );
        assert_eq!(
            driver.occluding_element(&submit).expect("occluder"),
            Some("a `div.toast`".into())
        );

        driver
            .invoke(&UiaSelector::css("#close-toast"))
            .expect("invoke");

        assert_eq!(
            driver.element_receives_events(&submit).expect("hit test"),
            Some(true)
        );
        // Nothing is in the way any more, so nothing may be named as being
        // in the way — the refusal message would otherwise cite a ghost.
        assert_eq!(driver.occluding_element(&submit).expect("occluder"), None);

        driver.invoke(&submit).expect("invoke");
        assert_eq!(driver.invoked, vec!["#close-toast", "#submit"]);
    }

    #[test]
    fn one_overlay_lifting_does_not_clear_another() {
        let mut driver = MockAppDriver::new(&["#a", "#b", "#close"])
            .with_occluder("a `div.modal-backdrop`", &["#a", "#b"])
            .dismissing("#close", &["#a"]);

        driver.invoke(&UiaSelector::css("#close")).expect("invoke");

        assert_eq!(
            driver
                .element_receives_events(&UiaSelector::css("#a"))
                .expect("hit test"),
            Some(true)
        );
        assert_eq!(
            driver
                .element_receives_events(&UiaSelector::css("#b"))
                .expect("hit test"),
            Some(false)
        );
        // `#b` is still covered, so the backdrop is still the answer.
        assert_eq!(
            driver
                .occluding_element(&UiaSelector::css("#b"))
                .expect("occluder"),
            Some("a `div.modal-backdrop`".into())
        );
    }

    #[test]
    fn mock_scripts_a_ui() {
        let mut driver = MockAppDriver::new(&["num5Button", "CalculatorResults"])
            .with_text("CalculatorResults", "Display is 8");
        driver
            .launch("calc.exe", "Calculator", Duration::from_secs(1))
            .expect("mock launch");
        let five = UiaSelector::automation_id("num5Button");
        assert!(driver.element_exists(&five).expect("exists check"));
        driver.invoke(&five).expect("invoke");
        assert_eq!(driver.invoked, vec!["num5Button"]);
        assert_eq!(
            driver
                .read_text(&UiaSelector::automation_id("CalculatorResults"))
                .expect("read"),
            "Display is 8"
        );
    }
}
