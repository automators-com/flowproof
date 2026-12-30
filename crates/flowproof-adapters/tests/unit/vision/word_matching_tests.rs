//! Unit tests for `src/vision/look.rs`. Compiled as that file's `word_matching_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

/// A keypad row: one OCR line, three addressable cells. Word boxes are
/// spelled out rather than estimated so the assertions are about the
/// MATCHER, not about the estimator.
fn keypad() -> Vec<OcrLine> {
    vec![
        OcrLine {
            text: "1 2 3".into(),
            rect: (10, 10, 230, 20),
            words: vec![
                OcrWord {
                    text: "1".into(),
                    rect: (10, 10, 10, 20),
                },
                OcrWord {
                    text: "2".into(),
                    rect: (110, 10, 10, 20),
                },
                OcrWord {
                    text: "3".into(),
                    rect: (230, 10, 10, 20),
                },
            ],
        },
        OcrLine {
            text: "Total Due 42".into(),
            rect: (10, 60, 300, 20),
            words: vec![
                OcrWord {
                    text: "Total".into(),
                    rect: (10, 60, 60, 20),
                },
                OcrWord {
                    text: "Due".into(),
                    rect: (80, 60, 40, 20),
                },
                OcrWord {
                    text: "42".into(),
                    rect: (130, 60, 20, 20),
                },
            ],
        },
    ]
}

fn hit(needle: &str, nth: Option<u32>) -> Option<OcrHit> {
    let mut driver = VisionAppDriver::with_parts(
        fake::FakeScreen::with_frames(vec![RgbaImage::from_pixel(
            400,
            200,
            image::Rgba([255, 255, 255, 255]),
        )]),
        fake::FakeOcr::with_lines(keypad()),
    );
    driver
        .resolve(&UiaSelector {
            name: Some(needle.into()),
            nth,
            ..Default::default()
        })
        .expect("resolve runs")
}

/// The whole point of #69: a cell inside a line becomes addressable.
/// Before word matching, "2" matched no line exactly and no line by
/// prefix either, because the row starts with "1".
#[test]
fn a_word_inside_a_line_is_addressable() {
    assert_eq!(hit("2", None).expect("2 resolves").rect, (110, 10, 10, 20));
    assert_eq!(hit("3", None).expect("3 resolves").rect, (230, 10, 10, 20));
}

/// An exact whole token beats an in-line substring: "1" is the first
/// word of the keypad row AND a prefix of the line "1 2 3". The word
/// must win, or clicking "1" would click the middle of the whole row.
#[test]
fn an_exact_word_beats_a_line_prefix() {
    let digit = hit("1", None).expect("1 resolves");
    assert_eq!(digit.rect, (10, 10, 10, 20), "the digit, not the row");
}

/// A whole line still wins over any word: the strongest match first.
#[test]
fn an_exact_line_still_wins() {
    let line = hit("1 2 3", None).expect("the line resolves");
    assert_eq!(line.rect, (10, 10, 230, 20));
}

/// A multi-word anchor matches ADJACENT words and takes the union, so
/// the click lands in the middle of the phrase.
#[test]
fn a_multi_word_anchor_joins_adjacent_words() {
    let phrase = hit("Total Due", None).expect("phrase resolves");
    assert_eq!(phrase.rect, (10, 60, 110, 20), "union of Total and Due");
    // Non-adjacent words must NOT join across the gap.
    assert!(hit("Total 42", None).is_none(), "words are not adjacent");
}

/// Ordinals count top-to-bottom then left-to-right.
#[test]
fn ordinals_run_in_reading_order() {
    let lines = vec![
        OcrLine {
            text: "x y".into(),
            rect: (10, 10, 100, 20),
            words: vec![
                OcrWord {
                    text: "go".into(),
                    rect: (10, 10, 30, 20),
                },
                OcrWord {
                    text: "go".into(),
                    rect: (60, 10, 30, 20),
                },
            ],
        },
        OcrLine {
            text: "z".into(),
            rect: (10, 60, 30, 20),
            words: vec![OcrWord {
                text: "go".into(),
                rect: (10, 60, 30, 20),
            }],
        },
    ];
    let mut driver = VisionAppDriver::with_parts(
        fake::FakeScreen::with_frames(vec![RgbaImage::from_pixel(
            400,
            200,
            image::Rgba([255, 255, 255, 255]),
        )]),
        fake::FakeOcr::with_lines(lines),
    );
    let mut nth = |n: u32| {
        driver
            .resolve(&UiaSelector {
                name: Some("go".into()),
                nth: Some(n),
                ..Default::default()
            })
            .expect("resolve runs")
            .expect("resolves")
            .rect
    };
    assert_eq!(nth(1), (10, 10, 30, 20), "top row, left");
    assert_eq!(nth(2), (60, 10, 30, 20), "top row, right");
    assert_eq!(nth(3), (10, 60, 30, 20), "second row");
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
