//! Unit tests for `src/author/scene.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test.

use super::*;

/// The narrowest reading that is still useful. Everything else is
/// someone's prose, and guessing at it is how a tool starts inventing
/// refusals the application never made.
#[test]
fn only_a_plainly_stated_range_is_read() {
    assert_eq!(
        stated_range("Must be a number between 1 and 1000"),
        Some((1.0, 1000.0))
    );
    assert_eq!(stated_range("Must be a valid date"), None);
    assert_eq!(stated_range("Required"), None);
    assert_eq!(stated_range("between one and ten"), None);
    assert_eq!(stated_range("between 90 and 10"), None, "backwards bounds");
}

#[test]
fn a_drag_has_two_targets_and_a_scroll_of_an_element_has_one() {
    let drag = ResolvedAction::Drag {
        label: "Card".into(),
        target: Target::css("#card"),
        onto_label: "Done".into(),
        onto: Target::css("#done"),
    };
    assert_eq!(
        action_targets(&drag),
        vec![&Target::css("#card"), &Target::css("#done")]
    );
    let scroll = ResolvedAction::Scroll {
        target: Some(Target::css("#list")),
        to: crate::rules::ScrollTo::IntoView,
    };
    assert_eq!(action_targets(&scroll), vec![&Target::css("#list")]);
}
