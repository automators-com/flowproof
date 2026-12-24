//! Unit tests for `src/app.rs`. Compiled as that file's `visible_text_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::{normalize_visible_text, text_contains, text_occurrences};

#[test]
fn soft_hyphens_are_layout_hints_not_visible_text() {
    let actual = "Dis\u{00ad}play Pur\u{00ad}chas\u{00ad}ing Info Record by Supplier";
    let expected = "Display Purchasing Info Record by Supplier";

    assert_eq!(normalize_visible_text(actual), expected);
    assert!(text_contains(actual, expected));
    assert_eq!(text_occurrences(expected, actual), 1);
}

/// A host terminal through Citrix, as Windows OCR read it: zeros as
/// `Ø` and `O`, its values broken at their punctuation.
#[test]
fn ocr_text_forgives_a_terminal_screens_zeros_and_breaks() {
    use super::ocr_text_contains;
    assert!(ocr_text_contains("1 ØØ1 BEL XB3Ø", "001 BEL XB30"));
    assert!(ocr_text_contains("SUM 1250, OO EUR", "1250,00"));
    assert!(ocr_text_contains("5, oo", "5,00"));
    assert!(ocr_text_contains("ReDat 15.12. 25", "15.12.25"));
    assert!(ocr_text_contains(
        "1 Kür zung nach Abs S5",
        "Kürzung nach Abs §5"
    ));
    assert!(ocr_text_contains(
        "GrOße der Roiie prüfen",
        "Größe der Rolle prüfen"
    ));
    assert!(ocr_text_contains("Kurzung", "Kürzung"));
    assert!(
        !ocr_text_contains("XE30", "XB30"),
        "a letter OCR got wrong is still wrong"
    );
    assert!(
        !ocr_text_contains("1 2", "12"),
        "two characters are not squeezed"
    );
}

/// Plan 15, finding 6: the greeter page showed `Hello, Ada!` and real
/// OCR read it back as `Hello Adal`.
#[test]
fn ocr_text_forgives_punctuation_at_word_edges() {
    use super::ocr_text_contains;
    assert!(!text_contains("Hello Adal", "Hello, Ada"), "exact misses");
    assert!(ocr_text_contains("Hello Adal", "Hello, Ada"));
    assert!(ocr_text_contains("Order  saved.", "order saved"));
    assert!(ocr_text_contains("Total: 42", "Total 42"));
}

/// The loosening must never reach INSIDE a word: an amount or an id
/// whose punctuation OCR kept is a different value without it.
#[test]
fn ocr_text_keeps_punctuation_inside_a_word() {
    use super::ocr_text_contains;
    assert!(!ocr_text_contains("Balance $1000", "$10.00"));
    assert!(!ocr_text_contains("Qty 1000", "1,000"));
    assert!(!ocr_text_contains("ab-12", "ab12"));
    assert!(
        !ocr_text_contains("anything", "!!"),
        "all-punctuation expectation matches nothing, not everything"
    );
}
