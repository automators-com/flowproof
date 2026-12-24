//! Unit tests for `src/app/browser_config.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::WebMock;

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
