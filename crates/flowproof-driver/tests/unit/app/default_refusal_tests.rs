//! Unit tests for `src/app.rs`. Compiled as that file's `default_refusal_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! What a driver answers for an operation it does not implement. A driver
//! only has to provide six methods; every other one has a default here,
//! and a default must refuse by name instead of doing nothing.

use std::collections::HashMap;
use std::time::Duration;

use super::{
    AppDriver, FrameQuery, KeyMod, LoginCredentials, ScrollTo, UiaSelector, WebBrowserConfig,
    WebClock, WebSession,
};
use crate::DriverError;

/// A driver with only the six required methods, so every other call
/// reaches the trait's default.
pub(super) struct Bare;

impl AppDriver for Bare {
    fn launch(&mut self, _c: &str, _w: &str, _t: Duration) -> Result<(), DriverError> {
        Ok(())
    }
    fn element_exists(&mut self, _selector: &UiaSelector) -> Result<bool, DriverError> {
        Ok(true)
    }
    fn invoke(&mut self, _selector: &UiaSelector) -> Result<(), DriverError> {
        Ok(())
    }
    fn read_text(&mut self, _selector: &UiaSelector) -> Result<String, DriverError> {
        Ok(String::new())
    }
    fn type_text(&mut self, _s: &UiaSelector, _t: &str) -> Result<(), DriverError> {
        Ok(())
    }
    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        Ok((1, 1))
    }
}

fn target() -> UiaSelector {
    UiaSelector::automation_id("save")
}

/// The refusal `result` carries, as the text a failed step would show.
fn refusal<T>(result: Result<T, DriverError>) -> String {
    match result {
        Ok(_) => panic!("the default must refuse"),
        Err(err) => err.to_string(),
    }
}

#[test]
fn keyboard_and_text_operations_refuse_by_name() {
    let mut driver = Bare;
    assert!(refusal(driver.clear_text(&target())).contains("clear_text is not supported"));
    assert!(refusal(driver.type_focused("abc")).contains("type_focused is not supported"));
    assert!(
        refusal(driver.press_key("Enter", &[KeyMod::Ctrl])).contains("press_key is not supported")
    );
    assert!(refusal(driver.surface_text()).contains("surface_text is not supported"));
}

#[test]
fn pointer_operations_refuse_by_name() {
    let mut driver = Bare;
    assert!(refusal(driver.click_at(&target(), 10.0, 90.0))
        .contains("clicking at an offset is not supported"));
    assert!(refusal(driver.drag(&target(), &target())).contains("dragging is not supported"));
    assert!(refusal(driver.scroll(None, ScrollTo::Top)).contains("scrolling is not supported"));
}

/// These three name the element they were asked about, so the failed step
/// says which target could not be reached.
#[test]
fn a_refused_click_variant_names_its_target() {
    let mut driver = Bare;
    let named = target().to_string();
    let right = refusal(driver.context_click(&target()));
    assert!(right.contains("right-click is not supported"), "{right}");
    assert!(right.contains(&named), "{right}");
    let double = refusal(driver.double_click(&target()));
    assert!(double.contains("double-click is not supported"), "{double}");
    assert!(double.contains(&named), "{double}");
    let hover = refusal(driver.hover(&target()));
    assert!(hover.contains("hover is not supported"), "{hover}");
    assert!(hover.contains(&named), "{hover}");
}

#[test]
fn element_state_questions_refuse_by_name() {
    let mut driver = Bare;
    assert!(refusal(driver.element_checked(&target())).contains("element_checked is not supported"));
    assert!(refusal(driver.element_attribute(&target(), "href"))
        .contains("attribute assertions are for web flows"));
    assert!(refusal(driver.element_computed_style(&target(), "color"))
        .contains("style assertions are for web flows"));
    assert!(refusal(driver.probe_cookie("sid")).contains("`cookie` assertions are for web flows"));
}

#[test]
fn a_frame_probe_reports_the_platform_gap() {
    let err = Bare
        .probe_frame(&FrameQuery::default())
        .expect_err("no frames without a browser");
    assert!(matches!(err, DriverError::UnsupportedPlatform));
}

#[test]
fn navigation_and_window_operations_refuse_by_name() {
    let mut driver = Bare;
    assert!(refusal(driver.navigate("https://e.test/")).contains("navigate is not supported"));
    assert!(refusal(driver.reload()).contains("reload is not supported"));
    assert!(refusal(driver.set_window_geometry(800, 600, None))
        .contains("window geometry is not supported"));
}

#[test]
fn file_operations_refuse_by_name() {
    let mut driver = Bare;
    let upload = refusal(driver.set_files(&target(), &["a.txt".to_string()]));
    assert!(upload.contains("file upload is not supported"), "{upload}");
    assert!(upload.contains(&target().to_string()), "{upload}");
    assert!(refusal(driver.wait_for_download(Duration::ZERO))
        .contains("waiting for a download is not supported"));
}

#[test]
fn staged_state_is_refused_instead_of_being_dropped() {
    let mut driver = Bare;
    assert!(refusal(driver.stage_session(WebSession::default()))
        .contains("stage_session is not supported"));
    assert!(
        refusal(driver.stage_credentials(LoginCredentials::default()))
            .contains("this app does not log in at launch")
    );
    assert!(
        refusal(driver.stage_surface_credentials("sap", LoginCredentials::default()))
            .contains("does not support named surface credentials")
    );
}

/// A pinned clock is named as such: it is the part of the browser setup a
/// flow's result depends on most.
#[test]
fn a_refused_browser_setup_says_whether_it_was_the_clock() {
    let mut driver = Bare;
    let emulation = refusal(driver.stage_browser(WebBrowserConfig::default()));
    assert!(
        emulation.contains("browser emulation is not supported"),
        "{emulation}"
    );
    let clock = refusal(driver.stage_browser(WebBrowserConfig {
        clock: Some(WebClock::default()),
        ..WebBrowserConfig::default()
    }));
    assert!(clock.contains("clock control is not supported"), "{clock}");
}

#[test]
fn an_agent_step_is_refused() {
    let steps = serde_json::json!([]);
    let reason = refusal(Bare.agent_segment(&steps, None, &HashMap::new()));
    assert!(
        reason.contains("This surface cannot run agent steps"),
        "{reason}"
    );
}

/// Hints are optional extras: a driver without them answers "none", and
/// the recording goes on without the hint.
#[test]
fn record_time_hints_default_to_none() {
    let mut driver = Bare;
    assert_eq!(driver.cell_hints(&target()).expect("no hint"), None);
    assert_eq!(driver.scope_hints(&target()).expect("no hint"), None);
    assert_eq!(driver.page_size().expect("no page"), None);
    assert!(!driver.field_below_label(&target()).expect("no layout"));
}
