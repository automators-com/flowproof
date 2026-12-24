//! Unit tests for `src/app.rs`. Compiled as that file's `boxed_driver_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! A boxed driver forwards every method by hand, so each one needs a
//! call that proves it reaches the driver underneath.

use std::time::Duration;

use super::default_refusal_tests::Bare;
use super::{AppDriver, UiaSelector};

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
