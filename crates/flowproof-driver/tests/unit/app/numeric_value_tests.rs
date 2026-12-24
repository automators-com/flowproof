//! Unit tests for `src/app.rs`. Compiled as that file's `numeric_value_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::numeric_value;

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
