//! Unit tests for `src/vision/ocr.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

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

/// `OcrLine::new` estimates word boxes for engines that cannot report
/// them: each word inside the line's box, in order, non-overlapping.
#[test]
fn estimated_word_boxes_stay_inside_the_line() {
    let line = OcrLine::new("one two three", (100, 50, 260, 20));
    let texts: Vec<&str> = line.words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, ["one", "two", "three"]);
    for word in &line.words {
        let (x, y, w, h) = word.rect;
        assert!(x >= 100 && x + w as i32 <= 100 + 260, "{word:?}");
        assert_eq!((y, h), (50, 20));
    }
    for pair in line.words.windows(2) {
        assert!(pair[0].rect.0 < pair[1].rect.0, "left to right");
    }
}
