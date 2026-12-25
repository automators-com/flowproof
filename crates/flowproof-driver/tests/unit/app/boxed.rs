//! Unit tests for `src/app/boxed.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use std::time::Duration;

use crate::app::tests::Bare;
use crate::app::{AppDriver, UiaSelector};

/// `Box<dyn AppDriver>` forwards every method BY HAND, so a capability
/// added to the trait and to a real adapter still reaches the default -
/// silently - until it is forwarded here too. That is what happened to
/// `drag`: the web driver implemented it, and a boxed driver answered
/// "dragging is not supported by this driver" anyway.
///
/// The failure mode is quiet and the fix is one line, which is exactly
/// the combination that earns a test.
#[test]
fn a_boxed_driver_forwards_drag_to_the_inner_one() {
    let mut boxed: Box<dyn AppDriver> = Box::new(crate::mock::MockAppDriver::new(&["row", "bin"]));
    boxed
        .drag(
            &UiaSelector::automation_id("row"),
            &UiaSelector::automation_id("bin"),
        )
        .expect("a boxed drag must reach the driver underneath");
}

// A boxed driver forwards every method by hand, so each one needs a
// call that proves it reaches the driver underneath.

#[test]
fn a_boxed_driver_forwards_the_label_layout_question() {
    let mut boxed: Box<dyn AppDriver> = Box::new(Bare);
    let below = boxed
        .field_below_label(&UiaSelector::automation_id("name"))
        .expect("the inner driver answers");
    assert!(!below);
}

#[test]
fn a_boxed_driver_forwards_the_page_loading_question() {
    let mut boxed: Box<dyn AppDriver> = Box::new(Bare);
    assert!(!boxed.page_loading().expect("the inner driver answers"));
}

#[test]
fn a_boxed_driver_forwards_the_download_wait() {
    let mut boxed: Box<dyn AppDriver> = Box::new(Bare);
    let err = boxed
        .wait_for_download(Duration::ZERO)
        .expect_err("the inner driver has no downloads");
    assert!(
        err.to_string()
            .contains("waiting for a download is not supported"),
        "{err}"
    );
}
