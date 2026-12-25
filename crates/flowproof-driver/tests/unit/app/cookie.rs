//! Unit tests for `src/app/cookie.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::{cookie_verdict, secure_over_http_warning, CookieFacts, CookieProbe};

/// The verdict is shared by record and replay so the phases cannot
/// disagree, and it never has a value to leak.
#[test]
fn a_cookie_verdict_names_the_fact_that_failed_and_no_value() {
    let facts = CookieFacts {
        http_only: false,
        secure: true,
        persistent: false,
    };
    let probe = CookieProbe::Found(facts);
    assert!(cookie_verdict("sid", "exists", &probe).is_ok());
    assert!(cookie_verdict("sid", "secure", &probe).is_ok());
    let err = cookie_verdict("sid", "http_only", &probe).expect_err("not httpOnly");
    assert!(err.contains("not httpOnly"), "{err}");
    assert!(err.contains("sid"), "{err}");
}

/// A missing cookie names the ones that ARE there, so a typo is
/// fixable - names only, because a cookie jar is full of credentials.
#[test]
fn a_missing_cookie_names_the_others_but_never_a_value() {
    let probe = CookieProbe::Absent {
        present: vec!["csrf".into(), "locale".into()],
    };
    let err = cookie_verdict("sid", "http_only", &probe).expect_err("absent");
    assert!(err.contains("never set"), "{err}");
    assert!(err.contains("csrf") && err.contains("locale"), "{err}");
}

/// `is secure` over plain http proves nothing: browsers exempt
/// localhost. It passes, but the run must say so.
#[test]
fn secure_over_http_warns_but_https_is_silent() {
    assert!(secure_over_http_warning("secure", "https://app.example.com/x").is_none());
    assert!(secure_over_http_warning("http_only", "http://localhost:3000/x").is_none());
    let warning = secure_over_http_warning("secure", "http://localhost:3000/login")
        .expect("http + secure must warn");
    assert!(warning.contains("does not certify"), "{warning}");
}

#[test]
fn a_missing_cookie_on_a_page_with_none_says_so() {
    let reason = cookie_verdict("sid", "exists", &CookieProbe::Absent { present: vec![] })
        .expect_err("no cookie");
    assert_eq!(
        reason,
        "cookie 'sid' was never set (no cookies are set on this page)"
    );
}

#[test]
fn an_unknown_cookie_fact_is_named() {
    let found = CookieProbe::Found(CookieFacts {
        http_only: true,
        secure: true,
        persistent: true,
    });
    assert_eq!(
        cookie_verdict("sid", "same_site", &found),
        Err("unknown cookie fact 'same_site'".to_string())
    );
}
