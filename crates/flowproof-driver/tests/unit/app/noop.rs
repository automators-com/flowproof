//! Unit tests for `src/app/noop.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::NoOpDriver;
use crate::app::{AppDriver, UiaSelector, WebMock};

/// A non-web surface refuses a page-title assertion by name instead of
/// answering an empty string, which would make the assertion quietly
/// pass. Same rule the url sibling follows.
#[test]
fn a_non_web_surface_refuses_a_page_title_read() {
    let err = NoOpDriver
        .page_title()
        .expect_err("no page title off the web");
    let message = err.to_string();
    assert!(message.contains("page title"), "{message}");
    assert!(
        message.contains("window caption"),
        "the refusal must say what a desktop app has INSTEAD: {message}"
    );
    // The url sibling refuses for the same reason.
    assert!(NoOpDriver.current_url().is_err());
}

#[test]
fn non_web_drivers_reject_mocks_loudly() {
    let mut driver = NoOpDriver::new();
    assert!(driver.stage_mocks(Vec::new()).is_ok(), "empty is fine");
    let err = driver
        .stage_mocks(vec![WebMock::from_rule_parts("/x", None, 200, None, None)])
        .expect_err("silently ignoring a mock would change the test");
    assert!(err.to_string().contains("not supported"));
}

#[test]
fn an_api_flow_that_reaches_for_the_screen_is_told_it_has_none() {
    let mut driver = NoOpDriver::new();
    let target = UiaSelector::automation_id("save");
    let click = driver.invoke(&target).expect_err("no UI to click");
    assert!(
        click
            .to_string()
            .contains("app 'api' has no UI: 'click' is not available"),
        "{click}"
    );
    let read = driver.read_text(&target).expect_err("no UI to read");
    assert!(
        read.to_string().contains("'read_text' is not available"),
        "{read}"
    );
    let typed = driver
        .type_text(&target, "abc")
        .expect_err("no UI to type into");
    assert!(
        typed.to_string().contains("'type_text' is not available"),
        "{typed}"
    );
}
