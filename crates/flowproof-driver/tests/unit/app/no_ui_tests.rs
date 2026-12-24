//! Unit tests for `src/app.rs`. Compiled as that file's `no_ui_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! The two drivers that drive nothing: the one behind `app: api` flows,
//! and the stand-in for the Windows driver on other systems.

#[cfg(not(windows))]
use super::UiaAppDriver;
use super::{AppDriver, NoOpDriver, UiaSelector};
#[cfg(not(windows))]
use crate::DriverError;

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

#[cfg(not(windows))]
#[test]
fn every_operation_of_the_stand_in_reports_the_platform_gap() {
    let mut driver = UiaAppDriver::new().expect("stub constructs");
    let target = UiaSelector::automation_id("save");
    assert!(matches!(
        driver.element_exists(&target),
        Err(DriverError::UnsupportedPlatform)
    ));
    assert!(matches!(
        driver.invoke(&target),
        Err(DriverError::UnsupportedPlatform)
    ));
    assert!(matches!(
        driver.read_text(&target),
        Err(DriverError::UnsupportedPlatform)
    ));
    assert!(matches!(
        driver.type_text(&target, "abc"),
        Err(DriverError::UnsupportedPlatform)
    ));
    assert!(matches!(
        driver.type_focused("abc"),
        Err(DriverError::UnsupportedPlatform)
    ));
    assert!(matches!(
        driver.screen_size(),
        Err(DriverError::UnsupportedPlatform)
    ));
}
