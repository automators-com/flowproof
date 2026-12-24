//! Shared by the replayer's failure-path tests: a scripted driver and a
//! writer for hand-built traces. Not a test target of its own; each test
//! file pulls it in with `mod support;` and uses the parts it needs.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use flowproof_driver::{
    AppDriver, CookieFacts, CookieProbe, DialogArm, DriverError, FiredDialog, FrameProbe,
    FrameQuery, KeyMod, ScrollTo, UiaSelector, WebBrowserConfig,
};
use flowproof_replay::{RunReport, StepStatus};
use serde_json::{json, Value};

/// One element of the scripted page.
#[derive(Clone)]
pub struct Element {
    pub text: String,
    pub enabled: bool,
    /// `None` is a surface that cannot tell rendered from hidden.
    pub visible: Option<bool>,
    /// `None` is "not a checkbox".
    pub checked: Option<bool>,
    /// How many elements the selector matches.
    pub count: usize,
    pub attributes: HashMap<String, String>,
    pub styles: HashMap<String, String>,
}

impl Default for Element {
    fn default() -> Self {
        Self {
            text: String::new(),
            enabled: true,
            visible: None,
            checked: None,
            count: 1,
            attributes: HashMap::new(),
            styles: HashMap::new(),
        }
    }
}

/// What a probe of the page's iframe answers.
pub enum Frame {
    CrossOrigin,
    Missing(Vec<String>),
    Ready { present: bool, text: String },
}

/// What a cookie probe answers.
pub enum Cookie {
    Absent(Vec<String>),
    Found { secure: bool },
}

/// A page whose every answer a test sets up front. Elements are keyed by
/// the selector's css, else its automation id, else its name.
#[derive(Default)]
pub struct Page {
    pub elements: HashMap<String, Element>,
    pub title: String,
    pub url: String,
    pub surface: String,
    pub cookie: Option<Cookie>,
    pub frame: Option<Frame>,
    pub scene: Option<String>,
    /// Every read fails as a dropped connection would.
    pub dead: bool,
    /// What `typed_value_arrived` answers after typing.
    pub typed_arrives: Option<bool>,
    pub refuse_scroll: bool,
    pub download: Option<PathBuf>,
    /// A dialog nobody declared, reported once.
    pub unexpected_dialog: Option<String>,
    /// The size of the frame `capture` hands back.
    pub frame_size: Option<(u32, u32)>,
}

impl Page {
    pub fn with(mut self, key: &str, element: Element) -> Self {
        self.elements.insert(key.to_string(), element);
        self
    }

    fn alive(&self) -> Result<(), DriverError> {
        if self.dead {
            Err(DriverError::Transport(
                "underlying connection is closed".into(),
            ))
        } else {
            Ok(())
        }
    }

    fn element(&self, selector: &UiaSelector) -> Result<&Element, DriverError> {
        self.alive()?;
        let key = key(selector);
        self.elements
            .get(&key)
            .ok_or_else(|| DriverError::Browser(format!("no element '{key}' on the page")))
    }
}

fn key(selector: &UiaSelector) -> String {
    selector
        .css
        .clone()
        .or_else(|| selector.automation_id.clone())
        .or_else(|| selector.name.clone())
        .unwrap_or_default()
}

impl AppDriver for Page {
    fn launch(&mut self, _command: &str, _window: &str, _t: Duration) -> Result<(), DriverError> {
        Ok(())
    }

    fn element_exists(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        self.alive()?;
        Ok(match self.elements.get(&key(selector)) {
            Some(element) => selector.nth.is_none_or(|n| n as usize <= element.count),
            None => false,
        })
    }

    fn invoke(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        self.element(selector).map(|_| ())
    }

    fn read_text(&mut self, selector: &UiaSelector) -> Result<String, DriverError> {
        self.element(selector).map(|e| e.text.clone())
    }

    fn type_text(&mut self, selector: &UiaSelector, _text: &str) -> Result<(), DriverError> {
        self.element(selector).map(|_| ())
    }

    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        Ok((1280, 720))
    }

    fn type_focused(&mut self, _text: &str) -> Result<(), DriverError> {
        self.alive()
    }

    fn typed_value_arrived(&mut self, _text: &str) -> Result<Option<bool>, DriverError> {
        Ok(self.typed_arrives)
    }

    fn press_key(&mut self, _key: &str, _modifiers: &[KeyMod]) -> Result<(), DriverError> {
        self.alive()
    }

    fn element_enabled(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        self.element(selector).map(|e| e.enabled)
    }

    fn element_visible(&mut self, selector: &UiaSelector) -> Result<Option<bool>, DriverError> {
        self.element(selector).map(|e| e.visible)
    }

    fn element_checked(&mut self, selector: &UiaSelector) -> Result<Option<bool>, DriverError> {
        self.element(selector).map(|e| e.checked)
    }

    fn element_attribute(
        &mut self,
        selector: &UiaSelector,
        name: &str,
    ) -> Result<Option<String>, DriverError> {
        self.element(selector)
            .map(|e| e.attributes.get(name).cloned())
    }

    fn element_computed_style(
        &mut self,
        selector: &UiaSelector,
        prop: &str,
    ) -> Result<String, DriverError> {
        self.element(selector)
            .map(|e| e.styles.get(prop).cloned().unwrap_or_default())
    }

    fn drag(&mut self, from: &UiaSelector, to: &UiaSelector) -> Result<(), DriverError> {
        self.element(from)?;
        self.element(to).map(|_| ())
    }

    fn scroll(
        &mut self,
        _selector: Option<&UiaSelector>,
        _to: ScrollTo,
    ) -> Result<(), DriverError> {
        if self.refuse_scroll {
            Err(DriverError::Browser("this page cannot be scrolled".into()))
        } else {
            self.alive()
        }
    }

    fn surface_text(&mut self) -> Result<String, DriverError> {
        self.alive()?;
        Ok(self.surface.clone())
    }

    fn current_url(&mut self) -> Result<String, DriverError> {
        self.alive()?;
        Ok(self.url.clone())
    }

    fn page_title(&mut self) -> Result<String, DriverError> {
        self.alive()?;
        Ok(self.title.clone())
    }

    fn probe_cookie(&mut self, _name: &str) -> Result<CookieProbe, DriverError> {
        self.alive()?;
        Ok(match &self.cookie {
            Some(Cookie::Found { secure }) => CookieProbe::Found(CookieFacts {
                http_only: false,
                secure: *secure,
                persistent: false,
            }),
            Some(Cookie::Absent(present)) => CookieProbe::Absent {
                present: present.clone(),
            },
            None => CookieProbe::Absent {
                present: Vec::new(),
            },
        })
    }

    fn probe_frame(&mut self, _query: &FrameQuery) -> Result<FrameProbe, DriverError> {
        self.alive()?;
        Ok(match &self.frame {
            Some(Frame::CrossOrigin) => FrameProbe::CrossOrigin,
            Some(Frame::Ready { present, text }) => FrameProbe::Ready {
                present: *present,
                text: text.clone(),
            },
            Some(Frame::Missing(available)) => FrameProbe::NoFrame {
                available: available.clone(),
            },
            None => FrameProbe::NoFrame {
                available: Vec::new(),
            },
        })
    }

    fn scene(&mut self) -> Result<Option<String>, DriverError> {
        Ok(self.scene.clone())
    }

    fn capture(&mut self) -> Result<Option<image::RgbaImage>, DriverError> {
        Ok(self
            .frame_size
            .map(|(width, height)| image::RgbaImage::new(width, height)))
    }

    fn wait_for_download(&mut self, _timeout: Duration) -> Result<PathBuf, DriverError> {
        self.download
            .clone()
            .ok_or_else(|| DriverError::Browser("no download started".into()))
    }

    fn arm_dialog(&mut self, _arm: DialogArm) -> Result<(), DriverError> {
        Ok(())
    }

    fn take_unexpected_dialog(&mut self) -> Option<FiredDialog> {
        self.unexpected_dialog.take().map(|message| FiredDialog {
            dialog_type: "alert".into(),
            message,
            accepted: false,
            reply: None,
        })
    }

    fn stage_browser(&mut self, _config: WebBrowserConfig) -> Result<(), DriverError> {
        Ok(())
    }
}

/// A header for a trace of `app` (the `app` object of the header line).
pub fn header(app: Value) -> Value {
    json!({
        "format": "flowproof-trace",
        "version": 1,
        "trace_id": "00000000-0000-4000-8000-000000000001",
        "recorded_at": "2026-01-01T00:00:00Z",
        "spec": {"name": "Failure paths"},
        "app": app,
        "env": {"os": "linux", "resolution": [1280, 720]}
    })
}

/// The header of a web trace opened at a test address.
pub fn web_header() -> Value {
    header(json!({"name": "web", "adapter": "web", "url": "https://e.test/x"}))
}

/// Write `lines` as a trace in a fresh directory named after the test and
/// return the trace's path.
pub fn write_trace(test: &str, lines: &[Value]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "flowproof-failure-paths-{test}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    let path = dir.join("flow.trace.jsonl");
    std::fs::write(&path, text).expect("trace written");
    path
}

/// A web trace holding `steps`.
pub fn web_trace(test: &str, steps: &[Value]) -> PathBuf {
    let mut lines = vec![web_header()];
    lines.extend(steps.iter().cloned());
    write_trace(test, &lines)
}

/// One step with nothing to wait for before or after it.
pub fn step(id: &str, action: Value, selectors: Value) -> Value {
    step_with_sync(id, action, selectors, json!({"pre": [], "post": []}))
}

pub fn step_with_sync(id: &str, action: Value, selectors: Value, sync: Value) -> Value {
    json!({
        "id": id,
        "intent": id,
        "action": action,
        "selectors": selectors,
        "sync": sync,
        "artifacts": {}
    })
}

/// An `element_state` assertion. Tests pass `"timeout_ms": 0` so a check
/// that cannot hold gives up after its first reading.
pub fn check(expect: Value) -> Value {
    json!({"type": "assert", "params": {"kind": "element_state", "expect": expect}})
}

pub fn action(kind: &str, params: Value) -> Value {
    json!({"type": kind, "params": params})
}

/// A one-rung selector ladder naming an element by css.
pub fn css(selector: &str) -> Value {
    json!([css_rung(selector)])
}

pub fn css_rung(selector: &str) -> Value {
    json!({"tier": "native_id", "provenance": "web", "confidence": 1.0,
           "payload": {"css": selector}})
}

/// A selector for `inner_css` inside the iframe named `frame`.
pub fn framed(frame: &str, inner_css: &str) -> Value {
    json!([{"tier": "native_id", "provenance": "web", "confidence": 1.0,
            "payload": {"kind": "framed", "frame": frame, "inner_css": inner_css}}])
}

/// Wait for the element to exist, giving up at once: the timeout a gate
/// before an action then inherits.
pub fn exists_now() -> Value {
    json!({"pre": [{"kind": "element_exists", "selector_ref": 0, "timeout_ms": 0}], "post": []})
}

/// The reason the run's failed step gave.
pub fn failure(report: &RunReport) -> String {
    assert!(!report.passed, "the run should have failed: {report:?}");
    report
        .steps
        .iter()
        .find(|step| step.status == StepStatus::Failed)
        .and_then(|step| step.detail.clone())
        .unwrap_or_else(|| panic!("no failed step carries a reason: {report:?}"))
}
