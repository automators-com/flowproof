//! Unit tests for `src/app.rs`. Compiled as that file's `text_helper_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! Small text helpers shared by recording and replay.

use super::{absolute_url, ocr_fold, text_occurrences, url_matches, KeyMod};

#[test]
fn accented_letters_fold_to_their_plain_letter() {
    assert_eq!(ocr_fold("ÄÀÁÂÃÅ"), "AAAAAA");
    assert_eq!(ocr_fold("ÜÙÚÛ"), "UUUU");
    assert_eq!(ocr_fold("ÉÈÊË"), "EEEE");
    assert_eq!(ocr_fold("éèêë"), "eeee");
    assert_eq!(ocr_fold("Çç"), "Cc");
    assert_eq!(ocr_fold("Ññ"), "Nn");
}

#[test]
fn text_is_counted_without_regard_to_case_only_when_the_exact_count_is_zero() {
    assert_eq!(text_occurrences("Order", "Order order ORDER"), 1);
    assert_eq!(text_occurrences("ORDERS", "Orders and orders"), 2);
    assert_eq!(text_occurrences("invoice", "Orders and orders"), 0);
}

#[test]
fn a_relative_path_is_joined_to_the_origin_with_one_slash() {
    assert_eq!(
        absolute_url("settings", "http://host:3000/templates"),
        "http://host:3000/settings"
    );
    assert_eq!(
        absolute_url("/settings", "http://host:3000/templates"),
        "http://host:3000/settings"
    );
    // Nothing to join to: the path is kept as written.
    assert_eq!(absolute_url("settings", "about-blank"), "settings");
}

/// An address with no scheme is read as starting at its path.
#[test]
fn a_path_expectation_matches_an_address_without_a_scheme() {
    assert!(url_matches("/orders", true, "/orders?page=2"));
    assert!(!url_matches("/orders", true, "/signin"));
}

#[test]
fn the_meta_key_is_shown_by_name() {
    assert_eq!(KeyMod::Meta.to_string(), "Meta");
}
