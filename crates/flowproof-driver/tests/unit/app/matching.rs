//! Unit tests for `src/app/matching.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::{
    absolute_url, attribute_value_matches, normalize_visible_text, numeric_value, ocr_fold,
    text_contains, text_occurrences, url_matches,
};

#[test]
fn attribute_value_matcher_is_exact_and_case_sensitive() {
    // Exact, case-sensitive: no text ladder.
    assert!(attribute_value_matches("/new", false, Some("/new")));
    assert!(!attribute_value_matches("/new", false, Some("/NEW")));
    // A missing attribute never equals a value...
    assert!(!attribute_value_matches("/new", false, None));
    // ...so the negative form passes when absent OR different.
    assert!(attribute_value_matches("/new", true, None));
    assert!(attribute_value_matches("/new", true, Some("/old")));
    assert!(!attribute_value_matches("/new", true, Some("/new")));
}

#[test]
fn numeric_value_parses_display_text() {
    assert_eq!(numeric_value("Display is 8"), Some(8.0));
    assert_eq!(numeric_value("Display is 1,234.5"), Some(1234.5));
    assert_eq!(numeric_value("8"), Some(8.0));
    assert_eq!(numeric_value("Display is"), None);
}

#[test]
fn plain_numbers_are_unchanged() {
    assert_eq!(numeric_value("8"), Some(8.0));
    assert_eq!(numeric_value("Display is 8"), Some(8.0));
    assert_eq!(numeric_value("1,234"), Some(1234.0));
    assert_eq!(numeric_value("-5.5"), Some(-5.5));
    assert_eq!(numeric_value("no digits here"), None);
}

/// Money is the motivating case for computed assertions, and a currency
/// symbol used to defeat parsing entirely.
#[test]
fn currency_formatting_is_ignored() {
    assert_eq!(numeric_value("$1,000.00"), Some(1000.0));
    assert_eq!(numeric_value("-$50.00"), Some(-50.0));
    assert_eq!(numeric_value("Account Balance $930.26"), Some(930.26));
    assert_eq!(numeric_value("€1.234"), Some(1.234));
    assert_eq!(numeric_value("£12"), Some(12.0));
}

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

/// `page url is /path` is path-shaped on purpose: it maps
/// `cy.location("pathname").should("equal", "/signin")` one to one.
#[test]
fn a_path_expectation_compares_the_pathname_only() {
    assert!(url_matches("/signin", true, "http://localhost:3000/signin"));
    assert!(url_matches("/signin", true, "https://app.test/signin#top"));
    // The query is ignored unless the expectation asks for one.
    assert!(url_matches(
        "/orders",
        true,
        "https://app.test/orders?page=2"
    ));
    assert!(!url_matches("/signin", true, "https://app.test/signup"));
    // A path expectation must not match a mere prefix.
    assert!(!url_matches("/order", true, "https://app.test/orders"));
}

#[test]
fn a_query_or_fragment_in_the_expectation_makes_it_significant() {
    assert!(url_matches(
        "/orders?page=2",
        true,
        "https://app.test/orders?page=2"
    ));
    assert!(!url_matches(
        "/orders?page=2",
        true,
        "https://app.test/orders?page=3"
    ));
    assert!(!url_matches(
        "/orders?page=2",
        true,
        "https://app.test/orders"
    ));
    assert!(url_matches(
        "/docs#install",
        true,
        "https://app.test/docs#install"
    ));
    assert!(!url_matches(
        "/docs#install",
        true,
        "https://app.test/docs#usage"
    ));
}

#[test]
fn a_full_url_expectation_compares_the_whole_url() {
    assert!(url_matches(
        "https://app.test/signin",
        true,
        "https://app.test/signin"
    ));
    // Different scheme or host is a different URL, even at the same path.
    assert!(!url_matches(
        "https://app.test/signin",
        true,
        "http://app.test/signin"
    ));
}

#[test]
fn contains_is_a_plain_substring_of_the_whole_url() {
    assert!(url_matches(
        "checkout",
        false,
        "https://app.test/cart/checkout?step=1"
    ));
    assert!(url_matches("app.test", false, "https://app.test/cart"));
    assert!(!url_matches("checkout", false, "https://app.test/cart"));
}

/// Edge shapes that must not panic or silently mis-compare: a bare
/// origin has the root path, and non-ASCII paths are byte-safe.
#[test]
fn origins_and_multibyte_paths_are_handled() {
    assert!(url_matches("/", true, "https://app.test"));
    assert!(url_matches("/", true, "https://app.test/"));
    assert!(url_matches(
        "/konto/überweisung",
        true,
        "https://app.test/konto/überweisung"
    ));
    assert!(url_matches(
        "überweisung",
        false,
        "https://app.test/konto/überweisung"
    ));
    assert!(!url_matches(
        "/konto/überweisung",
        true,
        "https://app.test/konto/uberweisung"
    ));
}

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
