//! Unit tests for `src/app/selector.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::{frame_miss, FrameProbe, UiaSelector};

#[test]
fn selector_display_lists_set_fields() {
    let sel = UiaSelector {
        automation_id: Some("num5Button".into()),
        name: Some("Five".into()),
        ..UiaSelector::default()
    };
    assert_eq!(sel.to_string(), "automation_id=num5Button,name=Five");
    assert!(!sel.is_empty());
    assert!(UiaSelector::default().is_empty());
    assert_eq!(sel.css_selector().as_deref(), Some("#num5Button"));
    assert_eq!(
        UiaSelector::css("#name").css_selector().as_deref(),
        Some("#name")
    );
}

#[test]
fn a_missing_frame_on_a_page_with_none_says_so() {
    assert_eq!(
        frame_miss("pay", &FrameProbe::NoFrame { available: vec![] }),
        "iframe 'pay' was never found (no iframes are on the page)"
    );
}

#[test]
fn a_target_missing_inside_a_frame_names_the_frame() {
    let probe = FrameProbe::Ready {
        present: false,
        text: String::new(),
    };
    assert_eq!(
        frame_miss("pay", &probe),
        "the target was not found inside iframe 'pay'"
    );
}
