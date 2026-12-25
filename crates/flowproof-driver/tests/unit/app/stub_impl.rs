//! Unit tests for `src/app/stub_impl.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use std::time::Duration;

use super::UiaAppDriver;
use crate::app::{AppDriver, UiaSelector};
use crate::DriverError;

#[cfg(not(windows))]
#[test]
fn stub_driver_reports_unsupported() {
    let mut driver = UiaAppDriver::new().expect("stub constructs");
    let err = driver
        .launch("calc.exe", "Calculator", Duration::from_secs(1))
        .expect_err("stub cannot launch");
    assert!(matches!(err, DriverError::UnsupportedPlatform));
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
