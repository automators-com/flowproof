//! Unit tests for `src/vision/look.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;
use crate::vision::fake::{FakeOcr, FakeScreen};
use crate::vision::tests::*;

/// Calculator's `×` as OCR reads it: `X`. The author writes the symbol
/// the key shows, and it must still be found - but never on the
/// caption's close button, and a letter never stands in for a digit.
#[test]
fn keypad_symbols_match_what_ocr_reads_them_as() {
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        FakeOcr::with_lines(vec![
            // The caption buttons as OCR read them live: maximize's
            // square as `O`, close as `X`. Matched first, top to bottom,
            // the close button shut Calculator.
            OcrLine::new("O", (350, 10, 11, 11)),
            OcrLine::new("X", (390, 9, 16, 14)),
            // The keys above the digits: `1/x` and the italic `x` of
            // `x²`, both read before the keypad, top to bottom.
            OcrLine::new("1x", (44, 52, 14, 13)),
            OcrLine::new("x", (118, 52, 18, 16)),
            OcrLine::new("X", (200, 60, 12, 16)),
            // Calculator's `9`, misread.
            OcrLine::new("O", (100, 120, 12, 16)),
        ]),
    );
    assert_eq!(
        d.resolve(&anchor("×")).expect("reads").map(|h| h.rect),
        Some((200, 60, 12, 16))
    );
    assert!(d.resolve(&anchor("0")).expect("reads").is_none());
    assert!(
        d.resolve(&anchor("1")).expect("reads").is_none(),
        "`1` is not `1/x`"
    );
}

/// OCR read Calculator's maximize box as a literal `0`, above the
/// keypad, so `Click the "0" button` maximised the window mid-flow.
#[test]
fn the_window_caption_buttons_are_never_a_target() {
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        FakeOcr::with_lines(vec![
            OcrLine::new("Calculator", (26, 8, 70, 14)),
            OcrLine::new("0", (250, 9, 15, 13)),
            OcrLine::new("0", (125, 140, 10, 14)),
        ]),
    );
    assert_eq!(
        d.resolve(&anchor("0")).expect("reads").map(|h| h.rect),
        Some((125, 140, 10, 14))
    );
    assert!(
        d.resolve(&anchor("Calculator")).expect("reads").is_some(),
        "a word in the caption band is still text"
    );
}
