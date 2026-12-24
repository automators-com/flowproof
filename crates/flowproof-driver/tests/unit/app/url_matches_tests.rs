//! Unit tests for `src/app.rs`. Compiled as that file's `url_matches_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::url_matches;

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
