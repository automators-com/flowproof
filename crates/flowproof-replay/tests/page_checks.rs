//! What the replayer reports when a check about the page as a whole does
//! not hold: its title, its address, a cookie, or all the text on it.
//! Each check carries `timeout_ms: 0`, so it gives up after one reading.

mod support;

use flowproof_replay::run_trace;
use serde_json::json;
use support::{check, failure, step, web_trace, Cookie, Page};

/// Replay one page-level check against `page` and return the run.
fn run_check(
    test: &str,
    expect: serde_json::Value,
    page: &mut Page,
) -> Result<flowproof_replay::RunReport, flowproof_replay::ReplayError> {
    let trace = web_trace(test, &[step("s1", check(expect), json!([]))]);
    run_trace(&trace, page).map(|(report, _)| report)
}

/// A page whose every reading fails the way a dropped connection does.
fn dead_page() -> Page {
    Page {
        dead: true,
        ..Page::default()
    }
}

#[test]
fn a_wrong_title_names_the_title_it_found() {
    let mut page = Page {
        title: "Sign in".into(),
        ..Page::default()
    };
    let report = run_check(
        "title-wrong",
        json!({"title_equals": "Orders", "timeout_ms": 0}),
        &mut page,
    )
    .expect("replay runs");
    let reason = failure(&report);
    assert!(
        reason.contains("expected page title 'Orders', got 'Sign in'"),
        "{reason}"
    );
}

#[test]
fn an_empty_title_is_reported_as_empty() {
    let mut page = Page::default();
    let report = run_check(
        "title-empty",
        json!({"title_contains": "Orders", "timeout_ms": 0}),
        &mut page,
    )
    .expect("replay runs");
    let reason = failure(&report);
    assert!(
        reason.contains("expected page title containing 'Orders', but the page title is empty"),
        "{reason}"
    );
}

#[test]
fn a_title_checked_against_a_variable_is_masked_in_the_failure() {
    std::env::set_var("FLOWPROOF_FAILPATH_TITLE", "Orders for Avery");
    let mut page = Page {
        title: "Orders for Blake".into(),
        ..Page::default()
    };
    let report = run_check(
        "title-masked",
        json!({"title_equals": "${FLOWPROOF_FAILPATH_TITLE}", "timeout_ms": 0}),
        &mut page,
    )
    .expect("replay runs");
    let reason = failure(&report);
    assert!(reason.contains("got '<masked>'"), "{reason}");
    assert!(!reason.contains("Blake"), "{reason}");
}

#[test]
fn a_title_check_naming_an_unset_variable_fails_by_name() {
    let mut page = Page::default();
    let report = run_check(
        "title-unset",
        json!({"title_equals": "${FLOWPROOF_FAILPATH_UNSET_TITLE}", "timeout_ms": 0}),
        &mut page,
    )
    .expect("replay runs");
    let reason = failure(&report);
    assert!(
        reason.contains("FLOWPROOF_FAILPATH_UNSET_TITLE"),
        "{reason}"
    );
}

#[test]
fn a_title_that_could_never_be_read_is_a_driver_error_not_a_mismatch() {
    let err = run_check(
        "title-dead",
        json!({"title_equals": "Orders", "timeout_ms": 0}),
        &mut dead_page(),
    )
    .expect_err("a dead connection is an error");
    let message = err.to_string();
    assert!(
        message.contains("underlying connection is closed"),
        "{message}"
    );
}

#[test]
fn a_url_check_naming_an_unset_variable_fails_by_name() {
    let mut page = Page::default();
    let report = run_check(
        "url-unset",
        json!({"url_contains": "${FLOWPROOF_FAILPATH_UNSET_URL}", "timeout_ms": 0}),
        &mut page,
    )
    .expect("replay runs");
    let reason = failure(&report);
    assert!(reason.contains("FLOWPROOF_FAILPATH_UNSET_URL"), "{reason}");
}

#[test]
fn a_wrong_url_names_the_address_it_found() {
    let mut page = Page {
        url: "https://e.test/signin".into(),
        ..Page::default()
    };
    let report = run_check(
        "url-wrong",
        json!({"url_contains": "/orders", "timeout_ms": 0}),
        &mut page,
    )
    .expect("replay runs");
    let reason = failure(&report);
    assert!(
        reason.contains("expected url containing '/orders', got 'https://e.test/signin'"),
        "{reason}"
    );
}

#[test]
fn a_url_that_could_never_be_read_is_a_driver_error() {
    let err = run_check(
        "url-dead",
        json!({"url_contains": "/orders", "timeout_ms": 0}),
        &mut dead_page(),
    )
    .expect_err("a dead connection is an error");
    assert!(
        err.to_string().contains("underlying connection is closed"),
        "{err}"
    );
}

#[test]
fn a_cookie_that_was_never_set_lists_the_cookies_that_are() {
    let mut page = Page {
        cookie: Some(Cookie::Absent(vec!["theme".into()])),
        ..Page::default()
    };
    let report = run_check(
        "cookie-absent",
        json!({"cookie": "sid", "timeout_ms": 0}),
        &mut page,
    )
    .expect("replay runs");
    let reason = failure(&report);
    assert!(
        reason.contains("cookie 'sid' was never set (cookies present: theme)"),
        "{reason}"
    );
}

#[test]
fn a_cookie_that_could_never_be_read_is_a_driver_error() {
    let err = run_check(
        "cookie-dead",
        json!({"cookie": "sid", "timeout_ms": 0}),
        &mut dead_page(),
    )
    .expect_err("a dead connection is an error");
    assert!(
        err.to_string().contains("underlying connection is closed"),
        "{err}"
    );
}

/// The check passes: a `secure` cookie over plain http only earns a
/// warning on stderr, because browsers exempt localhost.
#[test]
fn a_secure_cookie_over_plain_http_still_passes() {
    let mut page = Page {
        cookie: Some(Cookie::Found { secure: true }),
        url: "http://localhost:3000/".into(),
        ..Page::default()
    };
    let report = run_check(
        "cookie-secure-http",
        json!({"cookie": "sid", "cookie_fact": "secure", "timeout_ms": 0}),
        &mut page,
    )
    .expect("replay runs");
    assert!(report.passed, "{report:?}");
}

#[test]
fn a_page_expected_to_be_empty_names_what_it_shows() {
    let mut page = Page {
        surface: "Hello".into(),
        ..Page::default()
    };
    let report = run_check(
        "surface-not-empty",
        json!({"scope": "surface", "value_empty": true, "timeout_ms": 0}),
        &mut page,
    )
    .expect("replay runs");
    let reason = failure(&report);
    assert!(
        reason.contains("expected the target to be empty, but it shows 'Hello'"),
        "{reason}"
    );
}

#[test]
fn a_page_expected_to_show_something_says_it_is_empty() {
    let mut page = Page::default();
    let report = run_check(
        "surface-empty",
        json!({"scope": "surface", "value_empty": false, "timeout_ms": 0}),
        &mut page,
    )
    .expect("replay runs");
    let reason = failure(&report);
    assert!(
        reason.contains("expected the target to be non-empty, but it is empty"),
        "{reason}"
    );
}

#[test]
fn page_text_checked_against_a_variable_is_masked_in_the_failure() {
    std::env::set_var("FLOWPROOF_FAILPATH_SURFACE", "token-alpha");
    let mut page = Page {
        surface: "token-beta".into(),
        ..Page::default()
    };
    let report = run_check(
        "surface-masked",
        json!({"scope": "surface", "value_equals": "${FLOWPROOF_FAILPATH_SURFACE}",
               "timeout_ms": 0}),
        &mut page,
    )
    .expect("replay runs");
    let reason = failure(&report);
    assert!(reason.contains("<masked>"), "{reason}");
    assert!(!reason.contains("token-beta"), "{reason}");
}

#[test]
fn a_page_check_with_nothing_to_compare_is_refused() {
    let mut page = Page::default();
    let report = run_check(
        "surface-unsupported",
        json!({"scope": "surface", "timeout_ms": 0}),
        &mut page,
    )
    .expect("replay runs");
    let reason = failure(&report);
    assert!(
        reason.contains("unsupported element_state expectation"),
        "{reason}"
    );
}
