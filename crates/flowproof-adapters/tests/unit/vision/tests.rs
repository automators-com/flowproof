//! Helpers shared by the unit tests in `tests/unit/vision/`, and the tests of
//! `src/vision.rs` itself. Compiled as that file's `tests` module (see the
//! `#[path]` there); each file under `vision/` has its own tests beside it and
//! reaches the helpers through `crate::vision::tests`.

use super::fake::{FakeOcr, FakeScreen};
use super::*;

pub(super) fn blank_frame() -> RgbaImage {
    RgbaImage::from_pixel(400, 200, image::Rgba([255, 255, 255, 255]))
}

pub(super) fn login_lines() -> Vec<OcrLine> {
    vec![
        OcrLine::new("User name", (20, 20, 90, 16)),
        OcrLine::new("Password", (20, 60, 80, 16)),
        OcrLine::new("Sign in", (20, 100, 70, 20)),
        OcrLine::new("Sign in with SSO", (20, 140, 150, 16)),
    ]
}

pub(super) fn driver() -> VisionAppDriver<FakeScreen, FakeOcr> {
    VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        FakeOcr::with_lines(login_lines()),
    )
}

pub(super) fn anchor(text: &str) -> UiaSelector {
    UiaSelector {
        name: Some(text.into()),
        ..UiaSelector::default()
    }
}

pub(super) fn control(name: &str, rect: PixelRect) -> AccessibleControl {
    AccessibleControl {
        name: name.into(),
        control_type: "Button".into(),
        rect,
    }
}

#[test]
fn two_engines_reading_one_line_count_it_once_and_differing_readings_both_stay() {
    let merged = merge_readings(
        vec![
            OcrLine::new("Total", (10, 10, 50, 16)),
            OcrLine::new("Sta ndard", (10, 40, 80, 16)),
        ],
        vec![
            OcrLine::new("total:", (11, 11, 52, 15)),
            OcrLine::new("Standard", (10, 40, 80, 16)),
            OcrLine::new("7", (200, 200, 10, 16)),
        ],
    );
    let texts: Vec<&str> = merged.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(texts, vec!["Total", "Sta ndard", "Standard", "7"]);
}

#[test]
fn a_line_splits_where_its_words_stand_controls_apart() {
    // A keypad row: four 17px glyphs about 80px apart.
    let keypad = [
        (40, 300, 10, 17),
        (118, 300, 10, 17),
        (196, 300, 10, 17),
        (272, 300, 12, 17),
    ];
    assert_eq!(split_at_gaps(&keypad), vec![0..1, 1..2, 2..3, 3..4]);
    // Running text: words a fraction of a height apart stay one line.
    let phrase = [(20, 20, 40, 16), (66, 20, 30, 16), (102, 20, 50, 16)];
    assert_eq!(split_at_gaps(&phrase), vec![0..3]);
    // A label and its value across a form's column gap come apart.
    let row = [(20, 60, 50, 16), (76, 60, 30, 16), (300, 60, 60, 16)];
    assert_eq!(split_at_gaps(&row), vec![0..2, 2..3]);
    assert!(split_at_gaps(&[]).is_empty());
}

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

#[test]
fn keystrokes_for_a_calculation_are_keyed_by_their_operands() {
    type D = VisionAppDriver<FakeScreen, FakeOcr>;
    // Calculator shows `42` for `12+30=`, never `1230`: no key, no
    // false "never appeared".
    assert!(D::readback_keys("12+30=").is_empty());
    assert_eq!(D::readback_keys("1234*5678="), vec!["1234", "5678"]);
    // Text keeps its keys across the punctuation it carries.
    assert_eq!(
        D::readback_keys("slow.typing@email.com"),
        vec!["slowty", "emailc"]
    );
    assert_eq!(D::readback_keys("ORD-1234"), vec!["ord1234"]);
}

/// Typed `5,00` on a terminal screen read back as `5, oo`: the value
/// arrived, and is counted as on screen.
#[test]
fn a_typed_value_read_with_look_alike_glyphs_is_counted() {
    type D = VisionAppDriver<FakeScreen, FakeOcr>;
    let lines = vec![OcrLine::new("Betrag 5, oo", (20, 20, 140, 16))];
    let keys = D::readback_keys("5,00");
    assert_eq!(D::key_count(&lines, &keys[0]), 1);
}

#[test]
fn a_blinking_caret_is_not_a_click_answered_but_a_ticked_box_is() {
    let before = blank_frame();
    let mut caret = before.clone();
    for y in 40..60 {
        caret.put_pixel(100, y, image::Rgba([0, 0, 0, 255]));
        caret.put_pixel(101, y, image::Rgba([0, 0, 0, 255]));
    }
    assert!(only_caret_differs(&before, &caret));
    let mut tick = before.clone();
    for i in 0..8 {
        tick.put_pixel(30 + i, 30 + i, image::Rgba([0, 0, 0, 255]));
    }
    assert!(
        !only_caret_differs(&before, &tick),
        "a few pixels of tick still count"
    );
}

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

/// Two captures are the same screen when all but a few pixels agree, and
/// never when their sizes differ.
#[test]
fn frames_differing_by_a_few_pixels_are_the_same_screen() {
    let black = image::Rgba([0, 0, 0, 255]);
    let a = blank_frame();
    assert!(nearly_same(&a, &a.clone()));
    let mut few = a.clone();
    for x in 0..64 {
        few.put_pixel(x, 0, black);
    }
    assert!(nearly_same(&a, &few), "64 pixels of a 400x200 frame");
    let mut many = a.clone();
    for x in 0..65 {
        many.put_pixel(x, 0, black);
    }
    assert!(!nearly_same(&a, &many), "one pixel more");
    let other = RgbaImage::from_pixel(300, 200, image::Rgba([255, 255, 255, 255]));
    assert!(!nearly_same(&a, &other));
    assert!(!only_caret_differs(&a, &other));
}

/// A frame with one icon drawn on it: two strokes no OCR reads.
pub(super) fn icon_frame() -> RgbaImage {
    let mut frame = blank_frame();
    for i in 0..16 {
        for t in 0..3 {
            frame.put_pixel(300 + i, 80 + i.min(13) + t, image::Rgba([20, 20, 20, 255]));
            frame.put_pixel(300 + t, 80 + i, image::Rgba([20, 20, 20, 255]));
        }
    }
    frame
}

/// What the grounding benchmark scores: every line, every word of a line
/// with more than one, every control the tree names and every icon, each
/// with the point a click on it would land - and nothing touched.
#[test]
fn targets_lists_lines_words_controls_and_icons_with_their_click_points() {
    let mut lines = login_lines();
    lines.push(OcrLine::new("   ", (200, 20, 30, 16)));
    let mut screen = FakeScreen::with_frames(vec![icon_frame()]);
    screen.controls = vec![control("Equals", (300, 150, 60, 40))];
    let mut d = VisionAppDriver::with_parts(screen, FakeOcr::with_lines(lines));
    let targets = d.targets().expect("reads");
    let at = |text: &str| targets.iter().find(|t| t.text == text).map(|t| t.point);
    assert_eq!(at("User name"), Some((65, 28)));
    assert_eq!(at("Password"), Some((60, 68)));
    assert!(at("User").is_some() && at("name").is_some(), "each word");
    assert_eq!(at("Equals"), Some((330, 170)));
    assert!(
        targets.iter().any(|t| t.text.starts_with(ICON_PREFIX)),
        "the icon, by its pixels"
    );
    assert!(targets.iter().all(|t| !t.text.is_empty()), "no blank line");
    assert!(d.screen.clicks.is_empty());
}

/// Where a click would land, asked without clicking or scrolling.
#[test]
fn locate_point_says_where_a_click_would_land_and_touches_nothing() {
    let mut d = driver();
    assert_eq!(
        d.locate_point("Sign in", 1, "inside").expect("looks"),
        Some((55, 110))
    );
    assert_eq!(
        d.locate_point("User name", 1, "right_of").expect("looks"),
        Some((126, 28)),
        "beside the label, as typing would click"
    );
    let second = d
        .locate_point("Sign in", 2, "inside")
        .expect("looks")
        .expect("the same words inside the SSO line");
    assert!((140..156).contains(&second.1), "{second:?}");
    assert_eq!(d.locate_point("Nowhere", 1, "inside").expect("looks"), None);
    assert_eq!(d.window_origin().expect("origin"), (0, 0));
    assert!(d.screen.clicks.is_empty() && d.screen.scrolls.is_empty());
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
