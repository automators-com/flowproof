//! Browser adapter: drives a page in headless Chromium over the DevTools
//! protocol, implementing the same [`AppDriver`] surface the UIA driver
//! exposes — so the recorder and replayer work unchanged.
//!
//! Selector mapping: `css` payload key, else `#<automation_id>`. `launch`
//! interprets `command` as the URL to open. The Chromium binary is found via
//! the `CHROME` env var or platform auto-detection ([`find_browser`]).

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use flowproof_driver::{
    AppDriver, DriverError, KeyMod, PixelRect, ScrollTo, UiaSelector, WebSession,
};
use headless_chrome::browser::tab::{ModifierKey, NoElementFound, Tab};
use headless_chrome::protocol::cdp::Target::CreateTarget;
use headless_chrome::protocol::cdp::{Accessibility, Emulation, Input, Network, Page, DOM};
use headless_chrome::types::Bounds;
use headless_chrome::{Browser, LaunchOptions};

use crate::AdapterError;

mod scene;
// Only the unit tests reach into the scene helpers from outside their file.
#[cfg(test)]
use scene::*;

mod click;
use click::*;

mod typing;

mod scroll;
use scroll::*;

mod launch;

mod frames;
use frames::*;

mod resolve;

mod session;

mod locator;
use locator::*;

mod browser;
use browser::*;
pub use browser::{shutdown_shared_browser, SharedBrowserGuard};

mod cdp;
use cdp::*;

mod page_scripts;
use page_scripts::*;

const FIND_TIMEOUT: Duration = Duration::from_secs(5);

/// The most [`WebAppDriver::settle_page`] waits for a document to finish
/// loading. A page whose `load` never comes (a third-party resource that
/// hangs) costs this once, then the step goes ahead as it always did.
const PAGE_READY_WAIT: Duration = Duration::from_secs(10);

/// The most [`WebAppDriver::settle_consent`] waits; the page-side cap in
/// `pending()` normally ends it sooner.
const CONSENT_SETTLE: Duration = Duration::from_secs(8);

/// How long a field that has a suggestion list is given to show one after
/// typing. Plain fields never wait; see `typed_suggestion`.
const SUGGESTION_WAIT: Duration = Duration::from_secs(2);

/// Entries in `dir` that are not still downloading. Chrome writes an
/// in-progress download under a `.crdownload` suffix and renames it to its
/// final name only on completion, so that suffix is the one signal needed
/// to tell "downloading" from "done" — this fork's `Browser` handle exposes
/// no listener for the CDP download-progress events, so the filesystem is
/// the only channel available.
fn list_finished_downloads(dir: &std::path::Path) -> Result<Vec<std::path::PathBuf>, DriverError> {
    let entries =
        std::fs::read_dir(dir).map_err(|e| web_err("reading the downloads directory", e))?;
    Ok(entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) != Some("crdownload"))
        .collect())
}

/// Two size reads, a beat apart, agreeing — the local signal that a file
/// already past the `.crdownload` rename has actually finished being
/// written to disk, not just renamed early.
fn is_size_stable(path: &std::path::Path) -> bool {
    let Ok(before) = std::fs::metadata(path).map(|m| m.len()) else {
        return false;
    };
    std::thread::sleep(Duration::from_millis(100));
    std::fs::metadata(path)
        .map(|m| m.len() == before)
        .unwrap_or(false)
}

/// Entries in `current` not yet in `claimed` — the poll-time diff
/// `wait_for_download` uses to decide what's new. Pure and directory-free
/// so the baseline-vs-poll comparison (including the "second call gets the
/// second file" sequencing) can be unit tested without a browser.
fn unclaimed_downloads<'a>(
    current: &'a [std::path::PathBuf],
    claimed: &std::collections::HashSet<std::path::PathBuf>,
) -> Vec<&'a std::path::PathBuf> {
    current.iter().filter(|p| !claimed.contains(*p)).collect()
}

// These tests live in `tests/unit/web/native_hint_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/web/native_hint_tests.rs"]
mod native_hint_tests;

// These tests live in `tests/unit/web/shared_browser_guard_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/web/shared_browser_guard_tests.rs"]
mod shared_browser_guard_tests;

/// How long an open request counts as the page still loading. A long-poll,
/// a streamed response, or a request whose finish event never arrives stays
/// open for the life of the page; counting it forever meant every settle
/// waited out `SCENE_SETTLE_BUSY_ROUNDS` - 30s or more per text check and
/// per authored step, on any app that keeps a connection open. Past this
/// age the request is background traffic, and settling falls back to the
/// scene's own shape agreeing.
const LOADING_REQUEST_WINDOW: Duration = Duration::from_secs(5);

/// CDP reuses one request ID through an HTTP redirect chain. Counting start
/// events loses that identity and never returns to idle after the final finish.
#[derive(Default)]
struct NetworkActivity {
    active: Mutex<std::collections::HashMap<String, Instant>>,
}

impl NetworkActivity {
    /// Kinds of request that are open by design and never mean loading.
    fn is_long_lived(kind: Option<&Network::ResourceType>) -> bool {
        matches!(
            kind,
            Some(
                Network::ResourceType::EventSource
                    | Network::ResourceType::WebSocket
                    | Network::ResourceType::Media
            )
        )
    }

    fn started(&self, id: &str) {
        self.started_at(id, Instant::now());
    }

    fn started_at(&self, id: &str, at: Instant) {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.into(), at);
    }

    fn finished(&self, id: &str) {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    fn idle(&self) -> bool {
        self.idle_at(Instant::now())
    }

    fn idle_at(&self, now: Instant) -> bool {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        active
            .retain(|_, started| now.saturating_duration_since(*started) < LOADING_REQUEST_WINDOW);
        active.is_empty()
    }
}

/// Browser-backed [`AppDriver`].
pub struct WebAppDriver {
    browser: Browser,
    /// Incognito context isolating this flow on the shared browser; `None`
    /// when the driver owns a private browser (the opt-out path), where a
    /// plain tab is already isolated.
    context_id: Option<String>,
    tab: Option<Arc<Tab>>,
    /// Session staged via [`AppDriver::stage_session`], applied by the next
    /// `launch` before the page loads.
    staged_session: Option<WebSession>,
    /// The CDP id of the localStorage seed script, held only until the
    /// first document has run it. See `drop_seed_script`.
    seed_script: Option<String>,
    /// Recent console/log lines from the page (bounded ring buffer),
    /// filled by a CDP event listener registered at launch — read
    /// retroactively when a step fails ([`AppDriver::debug_bundle`]).
    console: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
    /// Network mocks staged via [`AppDriver::stage_mocks`], installed by
    /// the next `launch` before navigation (CDP Fetch interception).
    staged_mocks: Vec<flowproof_driver::WebMock>,
    /// Browser config staged via [`AppDriver::stage_browser`], applied by
    /// the next `launch`: viewport/UA per-tab; extra flags swap in a
    /// private browser (flags only apply at process start).
    staged_browser: Option<flowproof_driver::WebBrowserConfig>,
    /// Native-dialog handling state, shared with the flow-wide
    /// `Page.javascriptDialogOpening` listener registered at launch. The
    /// listener runs on the tab's own event thread, so it responds to a
    /// dialog the instant it opens - a main-path CDP call would block behind
    /// the open dialog.
    dialogs: Arc<Mutex<DialogState>>,
    /// Where THIS launch's downloads land — `config.downloads_dir` if
    /// staged, otherwise a fresh directory this driver created and owns.
    /// Set once, at `launch`, from `Page.setDownloadBehavior`; read by
    /// `wait_for_download`. `None` until a `launch` with downloads enabled
    /// has run.
    downloads_dir: Option<std::path::PathBuf>,
    /// Finished downloads already accounted for — either present in
    /// `downloads_dir` before this launch (a pinned, reused directory) or
    /// matched by an earlier `wait_for_download` call. Snapshotted at
    /// `launch`, not re-diffed at call time, so a file that finishes
    /// between the step that triggers it and the later `wait_for_download`
    /// call is still correctly seen as new (see #489: a call-time baseline
    /// snapshot loses that race for fast downloads).
    claimed_downloads: std::collections::HashSet<std::path::PathBuf>,
    /// Active request identities, maintained by CDP. Redirects reuse their
    /// request ID and must not leave a phantom in-flight request behind.
    network_inflight: Arc<NetworkActivity>,
    /// The document (its `performance.timeOrigin`) already waited for by
    /// [`Self::settle_page`], so a page is waited for once, not per step.
    ready_document: Option<f64>,
    observed_collections: Vec<serde_json::Value>,
    /// A kept browser (`run --leave-open` / `--attach`): connected to, not
    /// launched, so it outlives this driver. See [`crate::kept_browser`].
    kept: bool,
    /// Carrying on in a kept browser an earlier run left open: its page is
    /// already where that run stopped, so `launch` neither navigates nor
    /// stages a session.
    attached: bool,
    /// Whether a kept browser has a window, fixed when it was started and
    /// read from its session. `None` for a browser this driver launched,
    /// which follows `FLOWPROOF_HEADED`.
    kept_headed: Option<bool>,
}

/// Shared state between the driver and the flow-wide dialog listener.
#[derive(Default)]
struct DialogState {
    /// A one-shot disposition armed for the NEXT trigger, consumed by the
    /// listener when the declared dialog opens. `None` = nothing armed, so
    /// any dialog is UNDECLARED and hits the safety net.
    armed: Option<flowproof_driver::DialogArm>,
    /// What the armed handler observed and did, drained by the post-condition.
    fired: Option<flowproof_driver::FiredDialog>,
    /// An UNDECLARED dialog the safety net dismissed, drained to fail its step.
    unexpected: Option<flowproof_driver::FiredDialog>,
}

/// Cap on retained console lines — enough context for a failure, bounded
/// so a chatty app can't balloon the run bundle.
const CONSOLE_TAIL_CAP: usize = 100;

/// Standard base64 for CDP `Fetch.fulfillRequest` bodies — hand-rolled
/// (~15 lines) rather than pulling a crate into the adapter for one call.
fn base64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

impl WebAppDriver {
    /// The OS PID of the Chromium process backing this driver - the shared
    /// browser's PID when on that path, a private browser's own otherwise.
    /// Exposed for diagnostics and for proving `shutdown_shared_browser`
    /// actually terminates the process it claims to.
    pub fn browser_process_id(&self) -> Option<u32> {
        self.browser.get_process_id()
    }

    fn tab(&self) -> Result<&Arc<Tab>, DriverError> {
        self.tab
            .as_ref()
            .ok_or_else(|| DriverError::Browser("no page open: call launch first".into()))
    }

    /// No request is currently in flight, per the `Network` listener
    /// registered at launch. `settled_scene`'s real signal for H2: `ready`
    /// (`document.readyState`) says the initial HTML parsed; this says the
    /// OData batch it then kicks off has actually come back.
    fn network_idle(&self) -> bool {
        self.network_inflight.idle()
    }
}

// These tests live in `tests/unit/web/transport_retry_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/web/transport_retry_tests.rs"]
mod transport_retry_tests;

// These tests live in `tests/unit/web/cdp_timeout_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/web/cdp_timeout_tests.rs"]
mod cdp_timeout_tests;

impl Drop for WebAppDriver {
    fn drop(&mut self) {
        // An inspected browser remains owned by Flowproof: wait until the user
        // closes its flow tab, then perform the ordinary Browser drop so the
        // child process is reaped and its temporary profile is removed. This
        // is intentionally a wait rather than a leaked/detached Chrome.
        if self.context_id.is_none() && keep_browser_open_requested() {
            if let Some(flow_tab) = self.tab.as_ref() {
                eprintln!(
                    "flow finished; keeping Chromium open (--keep-open). Close its window to exit."
                );
                wait_until_closed(
                    || {
                        self.browser
                            .get_tabs()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .iter()
                            .any(|tab| Arc::ptr_eq(tab, flow_tab))
                    },
                    || std::thread::sleep(Duration::from_millis(200)),
                );
            }
        }
        // The shared browser outlives this driver: close the flow tab so pages
        // don't accumulate across a suite. A private browser (opt-out or
        // headed) is torn down with its process.
        if self.context_id.is_some() {
            if let Some(tab) = self.tab.take() {
                let _ = tab.close(false);
            }
        }
    }
}

impl AppDriver for WebAppDriver {
    fn cell_hints(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<flowproof_driver::CellHints>, DriverError> {
        let Some(cell) = &selector.cell else {
            return Ok(None);
        };
        // Tag the winning cell, then read the field and row id off the tag,
        // harvested at record time so replay can fall back to them when the
        // header text or the anchor has since changed. No element handle
        // needed, so this skips resolve_cell's find step.
        if self.tag_cell(cell)? != "ok" {
            return Ok(None);
        }
        let raw = self
            .tab()?
            .evaluate(&format!("({CELL_HINTS})()"), false)
            .map_err(|e| web_err("reading cell hints", e))?
            .value
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let parsed: serde_json::Value =
            serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null);
        let field = parsed
            .get("field")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let id = parsed
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        Ok(Some(flowproof_driver::CellHints {
            column_field: field,
            row_id: id,
        }))
    }

    fn scope_hints(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<flowproof_driver::ScopeHints>, DriverError> {
        let Some(scope) = &selector.scope else {
            return Ok(None);
        };
        // Tag the winning container, then read its id off the tag. The same
        // pass answers the failure question: `anchor_without_container`
        // means the anchor IS on the page but no container holds it, which
        // is the one miss whose message should name the fix.
        let status = self.tag_scope(scope)?;
        if status == "anchor_without_container" {
            return Ok(Some(flowproof_driver::ScopeHints {
                container_id: None,
                anchor_without_container: true,
            }));
        }
        if status != "ok" {
            return Ok(None);
        }
        let raw = self
            .tab()?
            .evaluate(&format!("({SCOPE_HINTS})()"), false)
            .map_err(|e| web_err("reading container hints", e))?
            .value
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let parsed: serde_json::Value =
            serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null);
        Ok(Some(flowproof_driver::ScopeHints {
            container_id: parsed
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            anchor_without_container: false,
        }))
    }

    /// What `selector`'s target is (plans/014), as `describe_element_js`
    /// reads it: labels, never values. Every kind of web target is
    /// described - a plain locator, a table cell or scoped container's
    /// resolved element, and a target inside a same-origin frame.
    fn fingerprint(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<flowproof_trace::format::Fingerprint>, DriverError> {
        // Best-effort throughout: a page that throws, or a target that is
        // not there, has simply described nothing.
        let raw = if let Some(query) = &selector.frame {
            // Inside a frame there is no element handle: the frame's own
            // resolver finds the target the step's actions act on (#910 -
            // SAP WebGUI fields inside the Fiori launchpad live here).
            self.frame_act(query, "fingerprint", serde_json::Value::Null)
                .ok()
                .and_then(|status| status.strip_prefix("fingerprint:").map(str::to_owned))
        } else {
            // A cell or scoped target resolves to the element the step acts
            // on, through the same locator its actions use.
            let Some(locator) = Self::locator_of(selector) else {
                return Ok(None);
            };
            let Some(element) = self.try_find(&locator)? else {
                return Ok(None);
            };
            element
                .call_js_fn(FINGERPRINT_JS, vec![], false)
                .ok()
                .and_then(|r| r.value)
                .and_then(|v| v.as_str().map(str::to_owned))
        };
        let Some(raw) = raw else {
            return Ok(None);
        };
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
        let field = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        Ok(Some(flowproof_trace::format::Fingerprint {
            kind: field("kind"),
            name: field("name"),
            label: field("label"),
            title: field("title"),
            app: field("app"),
            ui5_type: field("ui5_type"),
            ..Default::default()
        }))
    }

    /// What a `<select>` has selected, as its options read on screen:
    /// `option.text`, the option's text with whitespace collapsed, in the
    /// control's own order. `None` for anything that is not a `<select>`,
    /// for a target that is no longer there, and for one inside a frame
    /// (a framed dropdown is typed into, not picked from, so there is no
    /// pick to describe). Best-effort, like `fingerprint`.
    fn selected_options(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<Vec<String>>, DriverError> {
        if selector.frame.is_some() {
            return Ok(None);
        }
        let Some(locator) = Self::locator_of(selector) else {
            return Ok(None);
        };
        let Some(element) = self.try_find(&locator)? else {
            return Ok(None);
        };
        let raw = element
            .call_js_fn(
                r#"function() {
                    if (this.tagName !== 'SELECT') { return null; }
                    return JSON.stringify(Array.from(this.selectedOptions).map(o => o.text));
                }"#,
                vec![],
                false,
            )
            .ok()
            .and_then(|r| r.value)
            .and_then(|v| v.as_str().map(str::to_owned));
        Ok(raw.and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok()))
    }

    /// Read the browser's own computed accessibility identity for
    /// `selector`'s target (docs/fiori-reliability/FINDINGS.md's design
    /// note for the `a11y` tier). `cell`/`scope` targets are addressed by
    /// container/anchor identity already, not by a single element's
    /// accessible name, so this only applies to a plain css/text locator -
    /// same split `cell_hints`/`scope_hints` make in the other direction.
    fn a11y_hint(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<flowproof_driver::A11yHints>, DriverError> {
        if selector.cell.is_some() || selector.scope.is_some() || selector.frame.is_some() {
            return Ok(None);
        }
        let Some(locator) = Self::locator_of(selector) else {
            return Ok(None);
        };
        let Some(element) = self.try_find(&locator)? else {
            return Ok(None);
        };
        // Chrome stops honouring `aria-hidden` on a subtree while focus is
        // inside it, so a field read straight after typing into it shows in
        // the tree even when its dialog says `aria-hidden="true"`. Replay
        // looks before anything has focus and finds nothing: Stadtwerke
        // Flensburg's calculator stays `aria-hidden` while open, and its
        // postcode field recorded a hint that could never resolve again.
        let hidden = element
            .call_js_fn(
                r#"function() { return !!this.closest('[aria-hidden="true"]'); }"#,
                vec![],
                false,
            )
            .map_err(|e| web_err("reading aria-hidden", e))?
            .value
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if hidden {
            return Ok(None);
        }
        let tab = self.tab()?;
        // Idempotent: enabling twice is a documented no-op on the CDP side,
        // cheaper than tracking an "already enabled" flag per tab.
        let _ = tab.call_method(Accessibility::Enable(None));
        // Raw JSON, not the crate's typed `Accessibility::GetAXNodeAndAncestors`
        // / `AXNode`: a live measurement against real Chrome found its
        // `AXPropertyName` enum missing a variant Chrome actually sends
        // (`"uninteresting"`), which fails strict deserialization of every
        // node's `properties`/`ignoredReasons` - fields this method never
        // reads. Same wire call, `nodes` decoded as `serde_json::Value` so
        // an unknown property name is just data, not a hard error.
        let nodes = tab
            .call_method(GetAxNodeAndAncestorsRaw {
                backend_node_id: Some(element.backend_node_id),
            })
            .map_err(|e| web_err("reading the accessibility tree", e))?
            .nodes;
        // The target itself, then its ancestors up to the root, per the
        // command's own documented order ("a node and all ancestors up to
        // and including the root").
        let Some(target) = nodes.first() else {
            return Ok(None);
        };
        let Some(role) = ax_node_value_string(target, "role") else {
            return Ok(None);
        };
        let Some(name) = ax_node_value_string(target, "name") else {
            return Ok(None);
        };
        if name.is_empty() {
            // A role with no accessible name identifies nothing more
            // specific than "some element of this role" - not useful as a
            // tier-0 selector, and every other rung already covers this
            // element by css/structural path.
            return Ok(None);
        }
        let ancestor = nodes.iter().skip(1).find_map(|node| {
            let role = ax_node_value_string(node, "role")?;
            let name = ax_node_value_string(node, "name").filter(|n| !n.is_empty())?;
            Some((role, name))
        });
        let hints = flowproof_driver::A11yHints {
            role,
            name,
            ancestor_role: ancestor.as_ref().map(|(r, _)| r.clone()),
            ancestor_name: ancestor.map(|(_, n)| n),
        };
        // Promotion must preserve the element selected by the original CSS,
        // id, or ordinal. An accessibility name alone is not proof of identity.
        let wanted = A11yLocator {
            role: hints.role.clone(),
            name: hints.name.clone(),
            ancestor_name: hints.ancestor_name.clone(),
            ancestor_role: hints.ancestor_role.clone(),
        };
        if self
            .resolve_a11y(&wanted, None)?
            .is_none_or(|resolved| resolved.backend_node_id != element.backend_node_id)
        {
            return Ok(None);
        }
        Ok(Some(hints))
    }

    fn native_hint(&mut self, selector: &UiaSelector) -> Result<Option<String>, DriverError> {
        // The same scope as `a11y_hint`: a cell, container or frame target is
        // resolved by its own reader, and its element is not addressable by
        // a page-wide CSS selector anyway.
        if selector.cell.is_some() || selector.scope.is_some() || selector.frame.is_some() {
            return Ok(None);
        }
        let Some(locator) = Self::locator_of(selector) else {
            return Ok(None);
        };
        let Some(element) = self.try_find(&locator)? else {
            return Ok(None);
        };
        // Best-effort: a page that throws here has simply offered no id.
        let raw = element
            .call_js_fn(NATIVE_JS, vec![], false)
            .ok()
            .and_then(|r| r.value)
            .and_then(|v| v.as_str().map(str::to_owned));
        Ok(raw
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .and_then(|report| native_css(&report)))
    }

    fn launch(
        &mut self,
        command: &str,
        _window_name: &str,
        _timeout: Duration,
    ) -> Result<(), DriverError> {
        self.launch_impl(command, _window_name, _timeout)
    }

    fn debug_bundle(&mut self) -> Result<Option<flowproof_driver::DebugBundle>, DriverError> {
        // Best-effort by contract: a half-captured bundle still beats none.
        let dom_html = self
            .tab()
            .ok()
            .and_then(|tab| {
                tab.evaluate("document.documentElement.outerHTML", false)
                    .ok()
            })
            .and_then(|v| v.value)
            .and_then(|v| v.as_str().map(str::to_string));
        let console = self
            .console
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        Ok(Some(flowproof_driver::DebugBundle { dom_html, console }))
    }

    fn element_checked(&mut self, selector: &UiaSelector) -> Result<Option<bool>, DriverError> {
        let locator = Self::locator(selector)?;
        let value = self.with_element(
            &locator,
            &format!("reading checked state of [{selector}]"),
            |element| element.call_js_fn(CHECKED_STATE_JS, vec![], false),
        )?;
        // The helper returns null for "not a checkbox-like control", which
        // is a different answer from false and must survive as one.
        Ok(value.value.and_then(|v| v.as_bool()))
    }

    fn set_checked(&mut self, selector: &UiaSelector, checked: bool) -> Result<(), DriverError> {
        let locator = Self::locator(selector)?;
        let current = self.element_checked(selector)?.ok_or_else(|| {
            DriverError::Browser(format!(
                "[{selector}] is not a checkbox, radio, or switch, so it cannot be checked"
            ))
        })?;
        if current != checked {
            // Click the element the USER would click. On the common MUI
            // shape the input is visually hidden inside a styled wrapper,
            // and clicking a zero-sized input does nothing - so the helper
            // hands back whichever ancestor is actually clickable.
            self.with_element(&locator, &format!("clicking [{selector}]"), |element| {
                click_element(element)
            })?;
        }
        // Verify it took: a click that lands on a disabled or intercepted
        // control must fail the step, not pass silently.
        let now = self.element_checked(selector)?;
        if now != Some(checked) {
            return Err(DriverError::Browser(format!(
                "[{selector}] did not become {}: it reads {}",
                if checked { "checked" } else { "unchecked" },
                match now {
                    Some(true) => "checked",
                    Some(false) => "unchecked",
                    None => "not a checkbox",
                }
            )));
        }
        Ok(())
    }

    fn current_url(&mut self) -> Result<String, DriverError> {
        let value = self
            .tab()?
            .evaluate("window.location.href", false)
            .map_err(|e| web_err("reading page url", e))?;
        Ok(value
            .value
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default())
    }
    fn probe_cookie(&mut self, name: &str) -> Result<flowproof_driver::CookieProbe, DriverError> {
        use flowproof_driver::{CookieFacts, CookieProbe};
        let cookies = self
            .tab()?
            .get_cookies()
            .map_err(|e| web_err("reading cookies", e))?;
        match cookies.iter().find(|c| c.name == name) {
            Some(cookie) => Ok(CookieProbe::Found(CookieFacts {
                http_only: cookie.http_only,
                secure: cookie.secure,
                // Session cookies report no expiry; anything with one
                // outlives the browser session.
                persistent: !cookie.session,
            })),
            // Names only. A cookie jar is full of credentials, and the
            // point of naming what IS there is to fix a typo, not to dump
            // the jar.
            None => Ok(CookieProbe::Absent {
                present: cookies.iter().map(|c| c.name.clone()).collect(),
            }),
        }
    }

    fn page_title(&mut self) -> Result<String, DriverError> {
        let value = self
            .tab()?
            .evaluate("document.title", false)
            .map_err(|e| web_err("reading page title", e))?;
        Ok(value
            .value
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default())
    }

    fn surface_text(&mut self) -> Result<String, DriverError> {
        // Visible text PLUS the accessible names of visible elements:
        // icon-only buttons (a command palette, an account menu) exist on
        // the page only as aria-labels, and `page shows` must see them.
        let value = self
            .tab()?
            .evaluate(
                r#"(() => {
                    const text = document.body ? document.body.innerText : '';
                    const names = [];
                    for (const el of document.querySelectorAll('[aria-label]')) {
                        const r = el.getBoundingClientRect();
                        if (r.width > 0 && r.height > 0) {
                            names.push(el.getAttribute('aria-label'));
                        }
                    }
                    return names.length ? text + '\n' + names.join('\n') : text;
                })()"#,
                false,
            )
            .map_err(|e| web_err("reading page text", e))?;
        Ok(value
            .value
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default())
    }

    fn stage_session(&mut self, session: WebSession) -> Result<(), DriverError> {
        self.staged_session = Some(session);
        Ok(())
    }

    fn stage_mocks(&mut self, rules: Vec<flowproof_driver::WebMock>) -> Result<(), DriverError> {
        self.staged_mocks = rules;
        Ok(())
    }

    fn stage_browser(
        &mut self,
        config: flowproof_driver::WebBrowserConfig,
    ) -> Result<(), DriverError> {
        self.staged_browser = Some(config);
        Ok(())
    }

    fn navigate(&mut self, url: &str) -> Result<(), DriverError> {
        let tab = self.tab()?;
        tab.navigate_to(url)
            .map_err(|e| web_err(&format!("navigating to {url}"), e))?;
        tab.wait_until_navigated()
            .map_err(|e| web_err("waiting for page load", e))?;
        Ok(())
    }

    fn reload(&mut self) -> Result<(), DriverError> {
        let tab = self.tab()?;
        tab.reload(false, None)
            .map_err(|e| web_err("reloading the page", e))?;
        tab.wait_until_navigated()
            .map_err(|e| web_err("waiting for reload", e))?;
        Ok(())
    }

    fn element_exists(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        // A framed target lives in another document, so the ordinary
        // locator cannot see it. Answering `false` here would be a lie
        // that reads as "absent" - the probe answers from inside the
        // frame, and a cross-origin frame is an error, not a `false`.
        if let Some(query) = &selector.frame {
            return match self.probe_frame(query)? {
                flowproof_driver::FrameProbe::Ready { present, .. } => Ok(present),
                flowproof_driver::FrameProbe::NoFrame { .. } => Ok(false),
                flowproof_driver::FrameProbe::CrossOrigin => Err(cross_origin(&query.frame)),
            };
        }
        let Some(locator) = Self::locator_of(selector) else {
            return Ok(false); // non-web ladder rungs simply don't match
        };
        // One round trip where the locator allows it; the CDP transport's
        // per-call latency makes the four-call element-handle path the
        // expensive way to learn a boolean.
        if let Some(resolver) = Self::js_resolver(&locator) {
            let value = self
                .tab()?
                .evaluate(&format!("!!({resolver})"), false)
                .map_err(|e| web_err(&format!("probing for [{selector}]"), e))?;
            return Ok(value.value.and_then(|v| v.as_bool()).unwrap_or(false));
        }
        self.exists(&locator)
    }

    fn actionability_gate(&mut self, target: &UiaSelector) -> Result<Option<String>, DriverError> {
        self.actionability_gate_impl(target)
    }

    fn element_enabled(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        // A framed target is not reachable through the ordinary locator.
        // The actionable gate is answered inside the frame instead - and
        // it is the SAME question `FRAME_ACT` refuses on, so a disabled
        // framed control is caught here rather than written into.
        if let Some(query) = &selector.frame {
            let query = query.clone();
            return match self.frame_act(&query, "enabled", serde_json::Value::Null) {
                Ok(status) => Ok(status == "enabled"),
                // `disabled`/`readonly` are answers, not faults.
                Err(DriverError::Browser(m)) if m.contains("is disabled") => Ok(false),
                Err(DriverError::Browser(m)) if m.contains("read-only") => Ok(false),
                Err(e) => Err(e),
            };
        }
        let locator = Self::locator(selector)?;
        let value = self.with_element(
            &locator,
            &format!("reading enabled state of [{selector}]"),
            |element| {
                element.call_js_fn(
                    r#"function() {
                        if (this.disabled === true) { return false; }
                        if (this.getAttribute('aria-disabled') === 'true') { return false; }
                        return !this.closest('fieldset[disabled]');
                    }"#,
                    vec![],
                    false,
                )
            },
        )?;
        Ok(value.value.and_then(|v| v.as_bool()).unwrap_or(true))
    }

    fn element_visible(&mut self, selector: &UiaSelector) -> Result<Option<bool>, DriverError> {
        let locator = Self::locator(selector)?;
        // A dialog can disappear between element_exists and this probe.
        // Resolve and read in one page operation: absence is a visibility
        // answer, while browser/transport failures must still propagate.
        if selector.frame.is_none() {
            if let Some(resolver) = Self::js_resolver(&locator) {
                let expression = format!(
                    "((element) => {{
                        if (!element) return false;
                        if (typeof element.checkVisibility === 'function' &&
                            !element.checkVisibility({{
                                contentVisibilityAuto: true,
                                opacityProperty: true,
                                visibilityProperty: true
                            }})) return false;
                        return element.getClientRects().length > 0;
                    }})({resolver})"
                );
                let value = self
                    .tab()?
                    .evaluate(&expression, false)
                    .map_err(|e| web_err(&format!("reading visibility of [{selector}]"), e))?;
                return value
                    .value
                    .and_then(|v| v.as_bool())
                    .map(Some)
                    .ok_or_else(|| {
                        DriverError::Browser("visibility probe did not return a boolean".into())
                    });
            }
        }
        let value = self.with_element(
            &locator,
            &format!("reading visibility of [{selector}]"),
            |element| {
                element.call_js_fn(
                    // `checkVisibility` is the browser's own answer and
                    // covers the cases a hand-rolled check keeps missing:
                    // `display:none` on an ancestor, `visibility:hidden`,
                    // `content-visibility`, and the `hidden` attribute. The
                    // box test behind it catches the other family - an
                    // element that is "visible" by style yet occupies no
                    // space at all, which no user can see or click.
                    r#"function() {
                        if (typeof this.checkVisibility === 'function'
                            && !this.checkVisibility({
                                contentVisibilityAuto: true,
                                opacityProperty: true,
                                visibilityProperty: true
                            })) { return false; }
                        var r = this.getClientRects();
                        return r.length > 0;
                    }"#,
                    vec![],
                    false,
                )
            },
        )?;
        Ok(Some(value.value.and_then(|v| v.as_bool()).unwrap_or(true)))
    }

    fn element_attribute(
        &mut self,
        selector: &UiaSelector,
        name: &str,
    ) -> Result<Option<String>, DriverError> {
        let locator = Self::locator(selector)?;
        // `getAttribute` is ASCII case-insensitive for HTML elements and
        // returns null for a missing attribute (-> None) but "" for a present
        // empty one (`download=""` -> Some("")); that distinction is the whole
        // point of `has attribute` vs a value comparison.
        let value = self.with_element(
            &locator,
            &format!("reading attribute '{name}' of [{selector}]"),
            |element| {
                element.call_js_fn(
                    "function(n) { return this.getAttribute(n); }",
                    vec![serde_json::json!(name)],
                    false,
                )
            },
        )?;
        Ok(value.value.and_then(|v| v.as_str().map(str::to_string)))
    }

    fn element_computed_style(
        &mut self,
        selector: &UiaSelector,
        prop: &str,
    ) -> Result<String, DriverError> {
        let locator = Self::locator(selector)?;
        let value = self.with_element(
            &locator,
            &format!("reading computed style '{prop}' of [{selector}]"),
            |element| {
                element.call_js_fn(
                    "function(p) { return getComputedStyle(this).getPropertyValue(p).trim(); }",
                    vec![serde_json::json!(prop)],
                    false,
                )
            },
        )?;
        Ok(value
            .value
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default())
    }

    fn scroll(&mut self, selector: Option<&UiaSelector>, to: ScrollTo) -> Result<(), DriverError> {
        self.scroll_impl(selector, to)
    }

    fn element_receives_events(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<bool>, DriverError> {
        // A framed target is in another document, and a framed action never
        // dispatches at a point - this gate exists to protect coordinate
        // clicks. `None` is the honest answer: the driver cannot tell from
        // here, so the gate is satisfied. (The gate that DOES matter for a
        // framed write - disabled/read-only - is answered inside the frame
        // by `element_enabled`.)
        if selector.frame.is_some() {
            return Ok(None);
        }
        // Recording's check before a click; the same settling as replay's
        // gate, so the two meet the page in the same state.
        self.settle_page()?;
        self.settle_consent()?;
        let locator = Self::locator(selector)?;
        let value =
            self.with_element(&locator, &format!("hit-testing [{selector}]"), |element| {
                // Scroll first, exactly as the click itself will: headless
                // chrome's `Element::click` begins with `scroll_into_view`,
                // so hit-testing before scrolling asks about a position the
                // click will never use. An element below the fold then reads
                // as "obscured" - `elementFromPoint` outside the viewport
                // returns null - and the gate blocks a click that would have
                // worked. A whole settings form under the fold was
                // untestable this way (field report, round 3).
                scroll_element_into_view(element)?;
                // Playwright's obscured check: does elementFromPoint at the
                // element's center resolve to it (or a relative)? A toast or
                // modal backdrop on top makes the click land elsewhere.
                element.call_js_fn(HIT_TEST_JS, vec![], false)
            })?;
        Ok(value.value.and_then(|v| v.as_bool()))
    }

    fn element_reachable(&mut self, selector: &UiaSelector) -> Result<Option<bool>, DriverError> {
        // The same question as `element_receives_events`, asked of the page
        // exactly as it is: no settling, no scrolling, no waiting. A reveal
        // guard decides whether to click from this, and reading it must not
        // be the thing that changes the answer.
        if selector.frame.is_some() {
            return Ok(None);
        }
        let locator = Self::locator(selector)?;
        let Some(element) = self.try_find(&locator)? else {
            return Ok(Some(false));
        };
        let value = element
            .call_js_fn(HIT_TEST_JS, vec![], false)
            .map_err(|e| web_err(&format!("hit-testing [{selector}] in place"), e))?;
        Ok(value.value.and_then(|v| v.as_bool()))
    }

    fn page_loading(&mut self) -> Result<bool, DriverError> {
        // A request in flight, or a document still loading. The network
        // half matters for an app that renders after the document is
        // complete: Stadtwerke Flensburg's order portal showed only a
        // spinner for longer than a step's five seconds.
        if !self.network_idle() {
            return Ok(true);
        }
        let complete = self
            .tab()?
            .evaluate("document.readyState", false)
            .ok()
            .and_then(|r| r.value)
            .and_then(|v| v.as_str().map(|state| state == "complete"))
            .unwrap_or(true);
        Ok(!complete)
    }

    fn page_size(&mut self) -> Result<Option<(u32, u32, f64)>, DriverError> {
        let read = self
            .tab()?
            .evaluate(
                "JSON.stringify([innerWidth, innerHeight, devicePixelRatio])",
                false,
            )
            .map_err(|e| web_err("reading the page size", e))?;
        let size = read
            .value
            .and_then(|v| v.as_str().map(str::to_string))
            .and_then(|json| serde_json::from_str::<(f64, f64, f64)>(&json).ok());
        Ok(size.and_then(|(width, height, ratio)| {
            (width >= 1.0 && height >= 1.0 && ratio > 0.0).then_some((
                width as u32,
                height as u32,
                ratio,
            ))
        }))
    }

    fn today(&mut self) -> Result<Option<String>, DriverError> {
        let value = self
            .tab()?
            // Built from local parts rather than `toISOString`: a pinned or
            // faked clock is free to leave that unimplemented, and it would
            // answer in UTC for a page whose own day has already turned.
            .evaluate(
                r#"(() => {
                    const d = new Date();
                    const p = n => String(n).padStart(2, '0');
                    return d.getFullYear() + '-' + p(d.getMonth() + 1) + '-' + p(d.getDate());
                })()"#,
                false,
            )
            .map_err(|e| web_err("reading the page's current date", e))?;
        Ok(value.value.and_then(|v| v.as_str().map(str::to_string)))
    }

    fn occluding_element(&mut self, selector: &UiaSelector) -> Result<Option<String>, DriverError> {
        if selector.frame.is_some() {
            return Ok(None);
        }
        let locator = Self::locator(selector)?;
        let value = self.with_element(
            &locator,
            &format!("naming what covers [{selector}]"),
            |element| {
                element.call_js_fn(
                    r#"function() {
                        const r = this.getBoundingClientRect();
                        const t = document.elementFromPoint(
                            r.x + r.width / 2, r.y + r.height / 2);
                        if (!t || t === this) { return null; }
                        const tag = t.tagName.toLowerCase();
                        if (t.id) { return tag + '#' + t.id; }
                        const cls = Array.from(t.classList).slice(0, 2).join('.');
                        const text = (t.textContent || '').trim().slice(0, 40);
                        return cls ? tag + '.' + cls
                            : (text ? tag + ' reading "' + text + '"' : tag);
                    }"#,
                    vec![],
                    false,
                )
            },
        )?;
        Ok(value.value.and_then(|v| v.as_str().map(str::to_string)))
    }

    fn invoke(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        self.invoke_impl(selector)
    }

    fn set_files(&mut self, selector: &UiaSelector, paths: &[String]) -> Result<(), DriverError> {
        // Absolute paths: Chrome resolves DOM.setFileInputFiles against ITS
        // working directory, not ours — canonicalize (which also fails
        // loudly on a missing file, before the step "passes" emptily).
        let mut absolute = Vec::with_capacity(paths.len());
        for path in paths {
            let canonical = std::fs::canonicalize(path)
                .map_err(|e| web_err(&format!("upload file '{path}'"), e))?;
            absolute.push(canonical.to_string_lossy().into_owned());
        }
        let locator = Self::locator(selector)?;
        self.with_element(
            &locator,
            &format!("setting files on [{selector}]"),
            |element| {
                let refs: Vec<&str> = absolute.iter().map(String::as_str).collect();
                element.set_input_files(&refs).map(|_| ())
            },
        )
    }

    /// Wait for exactly one NEW file to land in this launch's downloads
    /// directory and finish writing. "New" is judged against
    /// `self.claimed_downloads`, a baseline snapshotted once at `launch`
    /// (not re-diffed here at call time — see #489) and grown by one entry
    /// each time this call succeeds, so a flow with two downloads in
    /// sequence gets the second one on the second call rather than the
    /// first one twice.
    fn wait_for_download(&mut self, timeout: Duration) -> Result<std::path::PathBuf, DriverError> {
        let dir = self
            .downloads_dir
            .clone()
            .ok_or_else(|| DriverError::Browser("no page open: call launch first".into()))?;
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let current = list_finished_downloads(&dir)?;
            let fresh = unclaimed_downloads(&current, &self.claimed_downloads);
            match fresh.as_slice() {
                [one] if is_size_stable(one) => {
                    let path = (*one).clone();
                    self.claimed_downloads.insert(path.clone());
                    return Ok(path);
                }
                [_, _, ..] => {
                    return Err(DriverError::Browser(format!(
                        "wait for download: {} files landed at once - only one download was expected",
                        fresh.len()
                    )));
                }
                _ => {}
            }
            if std::time::Instant::now() >= deadline {
                return Err(DriverError::Browser(format!(
                    "wait for download: no download landed in {} within {timeout:?}",
                    dir.display()
                )));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn context_click(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        self.context_click_impl(selector)
    }

    fn double_click(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        self.double_click_impl(selector)
    }

    fn hover(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        self.hover_impl(selector)
    }

    fn arm_dialog(&mut self, arm: flowproof_driver::DialogArm) -> Result<(), DriverError> {
        // The flow-wide listener is installed at launch; arming just hands it
        // the one-shot disposition for the next trigger. A stale record from
        // an earlier step is cleared so this step's verify reads only its own.
        let mut state = self.dialogs.lock().unwrap_or_else(|e| e.into_inner());
        state.fired = None;
        state.armed = Some(arm);
        Ok(())
    }

    fn take_fired_dialog(&mut self) -> Option<flowproof_driver::FiredDialog> {
        let mut state = self.dialogs.lock().unwrap_or_else(|e| e.into_inner());
        // Disarm too: a declared dialog that never fired must not linger and
        // swallow a later, undeclared one that the safety net should catch.
        state.armed = None;
        state.fired.take()
    }

    fn take_unexpected_dialog(&mut self) -> Option<flowproof_driver::FiredDialog> {
        let mut state = self.dialogs.lock().unwrap_or_else(|e| e.into_inner());
        state.unexpected.take()
    }

    /// Probe a same-origin iframe: resolve the frame, then look the inner
    /// target up INSIDE its document. The three states come back distinct so
    /// the caller can auto-wait on a frame that has not rendered yet, stop
    /// hard on a cross-origin one, and never mistake either for "absent".
    fn probe_frame(
        &mut self,
        query: &flowproof_driver::FrameQuery,
    ) -> Result<flowproof_driver::FrameProbe, DriverError> {
        use flowproof_driver::FrameProbe;
        let js = |v: &Option<String>| {
            v.as_deref()
                .map(|x| serde_json::Value::from(x).to_string())
                .unwrap_or_else(|| "null".into())
        };
        let call = format!(
            "({FRAME_PROBE})({frame},{css},{id},{text})",
            frame = serde_json::Value::from(query.frame.as_str()),
            css = js(&query.inner_css),
            id = js(&query.inner_id),
            text = js(&query.inner_text),
        );
        // Retry on a transport fault, same recovery `with_element` gives
        // element-scoped calls (see medium-02-change-info-record-readonly's
        // real "probing an iframe: ... underlying connection is closed"
        // failure in docs/fiori-reliability/FINDINGS.md): this call talks to
        // the tab directly, with no element to re-resolve, so it never went
        // through that retry at all - any transient CDP hiccup here killed
        // the whole flow on the first blip, with zero chance to recover.
        let tab = self.tab().map(Arc::clone).map_err(|e| e.to_string());
        let status = retry_on_transport_fault(|| {
            let tab = tab.clone()?;
            let call = call.clone();
            // issue #616: bound this call's wait from the caller's side
            // instead of the vendored transport's much larger one.
            with_cdp_timeout(move || tab.evaluate(&call, false).map_err(|e| e.to_string()))
        })
        .map_err(|e| web_err("probing an iframe", e))?
        .value
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
        if status == "cross_origin" {
            return Ok(FrameProbe::CrossOrigin);
        }
        if let Some(names) = status.strip_prefix("no_frame:") {
            let available: Vec<String> = serde_json::from_str(names).unwrap_or_default();
            return Ok(FrameProbe::NoFrame { available });
        }
        let Some(payload) = status.strip_prefix("ok:") else {
            return Err(DriverError::Browser(format!(
                "could not probe iframe '{}' ({status})",
                query.frame
            )));
        };
        let parsed: serde_json::Value = serde_json::from_str(payload)
            .map_err(|e| DriverError::Browser(format!("malformed iframe probe: {e}")))?;
        Ok(FrameProbe::Ready {
            present: parsed
                .get("present")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            text: parsed
                .get("text")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
    }

    fn read_text(&mut self, selector: &UiaSelector) -> Result<String, DriverError> {
        if let Some(query) = &selector.frame {
            return match self.probe_frame(query)? {
                flowproof_driver::FrameProbe::Ready {
                    present: true,
                    text,
                } => Ok(text),
                flowproof_driver::FrameProbe::Ready { present: false, .. } => {
                    Err(DriverError::Browser(format!(
                        "the target was not found inside iframe '{}'",
                        query.frame
                    )))
                }
                probe @ flowproof_driver::FrameProbe::NoFrame { .. } => Err(DriverError::Browser(
                    flowproof_driver::frame_miss(&query.frame, &probe),
                )),
                flowproof_driver::FrameProbe::CrossOrigin => Err(cross_origin(&query.frame)),
            };
        }
        let locator = Self::locator(selector)?;
        // Inner text covers most elements; inputs expose their VALUE — the
        // text a user sees in the box (Playwright's toHaveValue reading).
        // Preserve the raw value for captures that are typed back into the
        // application. Layout normalization belongs to text comparisons.
        let value = self.with_element(
            &locator,
            &format!("reading text of [{selector}]"),
            |element| {
                element.call_js_fn(
                    r#"function() {
                        const tag = this.tagName;
                        if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') {
                            return this.value;
                        }
                        return this.innerText !== undefined ? this.innerText : (this.textContent || '');
                    }"#,
                    vec![],
                    false,
                )
            },
        )?;
        Ok(value
            .value
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default())
    }

    fn type_text(&mut self, selector: &UiaSelector, text: &str) -> Result<(), DriverError> {
        self.type_text_impl(selector, text)
    }

    fn typed_suggestion(
        &mut self,
        field: &UiaSelector,
        typed: &str,
    ) -> Result<Option<String>, DriverError> {
        self.typed_suggestion_impl(field, typed)
    }

    fn click_at(
        &mut self,
        selector: &UiaSelector,
        x_pct: f64,
        y_pct: f64,
    ) -> Result<(), DriverError> {
        self.click_at_impl(selector, x_pct, y_pct)
    }

    fn drag(&mut self, from: &UiaSelector, to: &UiaSelector) -> Result<(), DriverError> {
        self.drag_mouse(from, to)
    }

    fn select_options(
        &mut self,
        selector: &UiaSelector,
        values: &[String],
    ) -> Result<(), DriverError> {
        self.select_options_impl(selector, values)
    }

    fn clear_text(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        self.clear_text_impl(selector)
    }

    fn type_focused(&mut self, text: &str) -> Result<(), DriverError> {
        self.type_focused_impl(text)
    }

    fn press_key(&mut self, key: &str, modifiers: &[KeyMod]) -> Result<(), DriverError> {
        self.press_key_impl(key, modifiers)
    }

    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        // Headless default viewport; good enough for trace metadata.
        Ok((1280, 720))
    }

    fn capture(&mut self) -> Result<Option<image::RgbaImage>, DriverError> {
        let png = self
            .tab()?
            .capture_screenshot(Page::CaptureScreenshotFormatOption::Png, None, None, true)
            .map_err(|e| web_err("capturing screenshot", e))?;
        let frame = image::load_from_memory(&png)
            .map_err(|e| web_err("decoding screenshot", e))?
            .to_rgba8();
        Ok(Some(frame))
    }

    fn element_rect(&mut self, selector: &UiaSelector) -> Result<Option<PixelRect>, DriverError> {
        let Some(locator) = Self::locator_of(selector) else {
            return Ok(None);
        };
        let Some(element) = self.try_find(&locator)? else {
            return Ok(None);
        };
        let quad = element
            .get_box_model()
            .map_err(|e| web_err(&format!("box model of [{selector}]"), e))?
            .content;
        Ok(Some((
            quad.most_left().floor() as i32,
            quad.most_top().floor() as i32,
            quad.width().ceil() as u32,
            quad.height().ceil() as u32,
        )))
    }

    fn scene(&mut self) -> Result<Option<String>, DriverError> {
        self.scene_impl()
    }

    fn password_rects(&mut self) -> Result<Vec<PixelRect>, DriverError> {
        self.password_rects_impl()
    }
}

// These tests live in `tests/unit/web/tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/web/tests.rs"]
mod tests;

// These tests live in `tests/unit/web/startup_tab_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/web/startup_tab_tests.rs"]
mod startup_tab_tests;
