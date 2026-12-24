//! Unit tests for `src/rules/action.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn a_cookie_fact_reads_the_way_browsers_spell_it() {
    assert_eq!(CookieFact::Exists.label(), "present");
    assert_eq!(CookieFact::HttpOnly.label(), "httpOnly");
    assert_eq!(CookieFact::Secure.label(), "secure");
    assert_eq!(CookieFact::Persistent.label(), "persistent");
}
