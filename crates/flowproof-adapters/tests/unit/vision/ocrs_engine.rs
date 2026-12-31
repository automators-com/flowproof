//! Unit tests for `src/vision/ocrs_engine.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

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
