//! Unit tests for `src/app.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use std::collections::HashMap;
use std::time::Duration;

use super::{
    composed_actionability_gate, split_command_line, visible_now, AppDriver, FrameQuery, KeyMod,
    LoginCredentials, NoOpDriver, PixelRect, ScrollTo, UiaSelector, WebBrowserConfig, WebClock,
    WebSession,
};
use crate::DriverError;

#[test]
fn a_bare_program_has_no_arguments() {
    assert_eq!(
        split_command_line("notepad.exe"),
        Some(("notepad.exe".into(), String::new()))
    );
}

#[test]
fn arguments_are_kept_verbatim() {
    assert_eq!(
        split_command_line("app.exe --flag --name=value"),
        Some(("app.exe".into(), "--flag --name=value".into()))
    );
}

/// The case that makes a naive split wrong: Windows paths have spaces,
/// so the program itself is quoted.
#[test]
fn a_quoted_program_path_survives_its_spaces() {
    assert_eq!(
        split_command_line("\"C:\\Program Files\\My App\\app.exe\" --flag"),
        Some(("C:\\Program Files\\My App\\app.exe".into(), "--flag".into()))
    );
    assert_eq!(
        split_command_line("\"C:\\Program Files\\app.exe\""),
        Some(("C:\\Program Files\\app.exe".into(), String::new()))
    );
}

#[test]
fn empty_and_malformed_are_rejected_not_guessed() {
    assert_eq!(split_command_line(""), None);
    assert_eq!(split_command_line("   "), None);
    // An unterminated quote is a typo, not a program name.
    assert_eq!(split_command_line("\"C:\\app.exe --flag"), None);
    assert_eq!(split_command_line("\"\" --flag"), None);
}

#[test]
fn non_ascii_paths_are_handled() {
    assert_eq!(
        split_command_line("\"C:\\Programme\\Büro\\app.exe\" --öffnen"),
        Some(("C:\\Programme\\Büro\\app.exe".into(), "--öffnen".into()))
    );
}

// What a driver answers for an operation it does not implement. A driver
// only has to provide six methods; every other one has a default here,
// and a default must refuse by name instead of doing nothing.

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

/// A surface that resolves everything, and answers the rendered-ness
/// question however the test asks it to.
struct VisibilityStub(Option<bool>);

impl AppDriver for VisibilityStub {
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
    fn element_visible(&mut self, _s: &UiaSelector) -> Result<Option<bool>, DriverError> {
        Ok(self.0)
    }
    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        Ok((1, 1))
    }
}

/// The bug this pins: a `display:none` element is in the DOM and
/// answers every selector, so a presence-only `is visible` reported it
/// visible and the assertion could not fail. Resolution and
/// rendered-ness are now separate answers.
#[test]
fn a_resolved_but_unrendered_element_is_not_visible() {
    let selector = UiaSelector::default();

    let (resolved, visible) =
        visible_now(&mut VisibilityStub(Some(false)), &selector).expect("stub answers");
    assert!(resolved, "the element IS in the tree");
    assert!(!visible, "but a hidden element must not count as visible");

    let (resolved, visible) =
        visible_now(&mut VisibilityStub(Some(true)), &selector).expect("stub answers");
    assert!(resolved && visible, "a rendered element is visible");
}

/// A surface with no notion of rendered-ness keeps the presence answer
/// rather than guessing - the desktop reading is unchanged by the fix.
#[test]
fn a_surface_without_a_visibility_notion_keeps_the_presence_answer() {
    let selector = UiaSelector::default();
    let (resolved, visible) =
        visible_now(&mut VisibilityStub(None), &selector).expect("stub answers");
    assert!(resolved && visible);

    // And an element that does not resolve is not visible anywhere.
    let (resolved, visible) = visible_now(&mut NoOpDriver, &selector).expect("no-op answers");
    assert!(!resolved && !visible);
}

/// An element whose box is somewhere else on every reading.
struct Moving(i32);

impl AppDriver for Moving {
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
    fn element_rect(&mut self, _selector: &UiaSelector) -> Result<Option<PixelRect>, DriverError> {
        self.0 += 10;
        Ok(Some((self.0, 0, 40, 20)))
    }
}

#[test]
fn an_element_still_moving_is_not_ready_to_be_clicked() {
    let verdict = composed_actionability_gate(&mut Moving(0), &UiaSelector::automation_id("save"))
        .expect("the gate reads the element");
    assert_eq!(
        verdict.as_deref(),
        Some("unstable (still moving/animating)")
    );
}

#[test]
fn the_meta_key_is_shown_by_name() {
    assert_eq!(KeyMod::Meta.to_string(), "Meta");
}
