//! Unit tests for `src/vision/matching.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;
use crate::vision::fake::{FakeOcr, FakeScreen};
use crate::vision::tests::*;

/// The dashes and the division sign fold to the characters a keyboard has,
/// like the other look-alikes.
#[test]
fn dashes_and_the_division_sign_fold_to_their_keyboard_characters() {
    assert_eq!(look_alike("7 − 2 – 4 — 0 ÷ 5"), "7 - 2 - 4 - 0 / 5");
}

/// What a screen reader calls each calculator key: the name the
/// accessibility tree gives a key whose face OCR cannot read.
#[test]
fn every_calculator_key_has_the_name_the_tree_gives_it() {
    for (glyph, name) in [
        ("4", "four"),
        ("6", "six"),
        (" 7 ", "seven"),
        ("8", "eight"),
        ("9", "nine"),
        ("+", "plus"),
        ("-", "minus"),
        ("\u{2212}", "minus"),
        ("\u{2013}", "minus"),
        ("/", "divide by"),
        ("\u{f7}", "divide by"),
        (".", "decimal separator"),
        (",", "decimal separator"),
        ("%", "percent"),
        ("\u{b1}", "positive negative"),
        ("+/-", "positive negative"),
        ("C", "clear"),
        ("CE", "clear entry"),
        ("\u{232b}", "backspace"),
    ] {
        assert_eq!(spoken_key_name(glyph), Some(name), "{glyph:?}");
    }
    assert_eq!(spoken_key_name("Sign in"), None);
}

/// The last rung of matching: no whole line and no whole words, but a
/// line that starts with the anchor. An anchor of nothing matches nothing.
#[test]
fn the_start_of_a_line_finds_it_when_no_whole_line_or_word_does() {
    let mut d = driver();
    d.invoke(&anchor("Sign in wi"))
        .expect("by how the line starts");
    assert_eq!(d.screen.clicks, vec![(95, 148)]);
    type Driver = VisionAppDriver<FakeScreen, FakeOcr>;
    assert!(Driver::exact_words(&login_lines(), "  ").is_empty());
    assert!(Driver::resolve_in(&login_lines(), &anchor("  ")).is_none());
}
