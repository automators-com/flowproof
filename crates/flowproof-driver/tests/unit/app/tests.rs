//! Unit tests for `src/app.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

/// `Box<dyn AppDriver>` forwards every method BY HAND, so a capability
/// added to the trait and to a real adapter still reaches the default -
/// silently - until it is forwarded here too. That is what happened to
/// `drag`: the web driver implemented it, and a boxed driver answered
/// "dragging is not supported by this driver" anyway.
///
/// The failure mode is quiet and the fix is one line, which is exactly
/// the combination that earns a test.
#[test]
fn a_boxed_driver_forwards_drag_to_the_inner_one() {
    let mut boxed: Box<dyn AppDriver> = Box::new(crate::mock::MockAppDriver::new(&["row", "bin"]));
    boxed
        .drag(
            &UiaSelector::automation_id("row"),
            &UiaSelector::automation_id("bin"),
        )
        .expect("a boxed drag must reach the driver underneath");
}

/// A surface that resolves everything, and answers the rendered-ness
/// question however the test asks it to.
struct VisibilityStub(Option<bool>);

impl AppDriver for VisibilityStub {
    fn launch(&mut self, _c: &str, _w: &str, _t: Duration) -> Result<(), DriverError> {
        Ok(())
    }
    fn element_exists(&mut self, _selector: &UiaSelector) -> Result<bool, DriverError> {
        Ok(true)
    }
    fn invoke(&mut self, _selector: &UiaSelector) -> Result<(), DriverError> {
        Ok(())
    }
    fn read_text(&mut self, _selector: &UiaSelector) -> Result<String, DriverError> {
        Ok(String::new())
    }
    fn type_text(&mut self, _s: &UiaSelector, _t: &str) -> Result<(), DriverError> {
        Ok(())
    }
    fn element_visible(&mut self, _s: &UiaSelector) -> Result<Option<bool>, DriverError> {
        Ok(self.0)
    }
    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        Ok((1, 1))
    }
}

/// The bug this pins: a `display:none` element is in the DOM and
/// answers every selector, so a presence-only `is visible` reported it
/// visible and the assertion could not fail. Resolution and
/// rendered-ness are now separate answers.
#[test]
fn a_resolved_but_unrendered_element_is_not_visible() {
    let selector = UiaSelector::default();

    let (resolved, visible) =
        visible_now(&mut VisibilityStub(Some(false)), &selector).expect("stub answers");
    assert!(resolved, "the element IS in the tree");
    assert!(!visible, "but a hidden element must not count as visible");

    let (resolved, visible) =
        visible_now(&mut VisibilityStub(Some(true)), &selector).expect("stub answers");
    assert!(resolved && visible, "a rendered element is visible");
}

/// A surface with no notion of rendered-ness keeps the presence answer
/// rather than guessing - the desktop reading is unchanged by the fix.
#[test]
fn a_surface_without_a_visibility_notion_keeps_the_presence_answer() {
    let selector = UiaSelector::default();
    let (resolved, visible) =
        visible_now(&mut VisibilityStub(None), &selector).expect("stub answers");
    assert!(resolved && visible);

    // And an element that does not resolve is not visible anywhere.
    let (resolved, visible) = visible_now(&mut NoOpDriver, &selector).expect("no-op answers");
    assert!(!resolved && !visible);
}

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

/// A non-web surface refuses a page-title assertion by name instead of
/// answering an empty string, which would make the assertion quietly
/// pass. Same rule the url sibling follows.
#[test]
fn a_non_web_surface_refuses_a_page_title_read() {
    let err = NoOpDriver
        .page_title()
        .expect_err("no page title off the web");
    let message = err.to_string();
    assert!(message.contains("page title"), "{message}");
    assert!(
        message.contains("window caption"),
        "the refusal must say what a desktop app has INSTEAD: {message}"
    );
    // The url sibling refuses for the same reason.
    assert!(NoOpDriver.current_url().is_err());
}

#[test]
fn colors_compare_canonically() {
    // Every spelling of pure red parses to the same RGBA as the computed
    // `rgb(255, 0, 0)`, so a spec may write any of them.
    let red = parse_css_color("rgb(255, 0, 0)").expect("computed red");
    for spelling in [
        "red",
        "#f00",
        "#ff0000",
        "#FF0000",
        "rgb(255,0,0)",
        "rgba(255, 0, 0, 1)",
    ] {
        assert_eq!(parse_css_color(spelling), Some(red), "'{spelling}' == red");
    }
    // Different colors are not equal.
    assert_ne!(parse_css_color("green"), parse_css_color("lime"));
    assert_eq!(parse_css_color("green"), Some([0, 128, 0, 255]));
    // Alpha participates: translucent red is not opaque red.
    assert_ne!(parse_css_color("rgba(255,0,0,0.5)"), Some(red));
    // Non-colors do not parse.
    assert_eq!(parse_css_color("not-a-color"), None);
    assert_eq!(parse_css_color("100px"), None);
}

#[test]
fn style_matches_colors_and_keywords() {
    // Canonical color equality, both polarities.
    assert_eq!(
        style_matches("color", "red", false, "rgb(255, 0, 0)"),
        Ok(true)
    );
    assert_eq!(
        style_matches("color", "green", true, "rgb(255, 0, 0)"),
        Ok(true)
    );
    assert_eq!(
        style_matches("color", "green", false, "rgb(255, 0, 0)"),
        Ok(false)
    );
    // text-transform is a case-insensitive keyword compare.
    assert_eq!(
        style_matches("text-transform", "UPPERCASE", false, "uppercase"),
        Ok(true)
    );
    // An unparseable computed color fails naming what was seen, whatever
    // the polarity.
    assert!(style_matches("color", "red", false, "chartreuseish").is_err());
    assert!(style_matches("color", "red", true, "chartreuseish").is_err());
}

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
fn web_mock_body_conventions() {
    // String body: served verbatim as text/plain.
    let m = WebMock::from_rule_parts(
        "/api/x",
        None,
        200,
        None,
        Some(&serde_json::Value::String("hello".into())),
    );
    assert_eq!(m.content_type, "text/plain");
    assert_eq!(m.body, b"hello");
    // Structured body: serialized as application/json.
    let m = WebMock::from_rule_parts(
        "/api/x",
        Some("post"),
        503,
        None,
        Some(&serde_json::json!({"ok": false})),
    );
    assert_eq!(m.content_type, "application/json");
    assert_eq!(m.body, br#"{"ok":false}"#);
    assert_eq!(m.method.as_deref(), Some("POST"), "method uppercased");
    assert_eq!(m.status, 503);
    // Explicit content type wins; no body = empty.
    let m = WebMock::from_rule_parts("/x", None, 204, Some("text/event-stream"), None);
    assert_eq!(m.content_type, "text/event-stream");
    assert!(m.body.is_empty());
}

#[test]
fn non_web_drivers_reject_mocks_loudly() {
    let mut driver = NoOpDriver::new();
    assert!(driver.stage_mocks(Vec::new()).is_ok(), "empty is fine");
    let err = driver
        .stage_mocks(vec![WebMock::from_rule_parts("/x", None, 200, None, None)])
        .expect_err("silently ignoring a mock would change the test");
    assert!(err.to_string().contains("not supported"));
}

#[test]
fn selector_display_lists_set_fields() {
    let sel = UiaSelector {
        automation_id: Some("num5Button".into()),
        name: Some("Five".into()),
        ..UiaSelector::default()
    };
    assert_eq!(sel.to_string(), "automation_id=num5Button,name=Five");
    assert!(!sel.is_empty());
    assert!(UiaSelector::default().is_empty());
    assert_eq!(sel.css_selector().as_deref(), Some("#num5Button"));
    assert_eq!(
        UiaSelector::css("#name").css_selector().as_deref(),
        Some("#name")
    );
}

#[test]
fn numeric_value_parses_display_text() {
    assert_eq!(numeric_value("Display is 8"), Some(8.0));
    assert_eq!(numeric_value("Display is 1,234.5"), Some(1234.5));
    assert_eq!(numeric_value("8"), Some(8.0));
    assert_eq!(numeric_value("Display is"), None);
}

#[cfg(not(windows))]
#[test]
fn stub_driver_reports_unsupported() {
    let mut driver = UiaAppDriver::new().expect("stub constructs");
    let err = driver
        .launch("calc.exe", "Calculator", Duration::from_secs(1))
        .expect_err("stub cannot launch");
    assert!(matches!(err, DriverError::UnsupportedPlatform));
}
