//! Unit tests for `src/spec/app.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn an_app_id_given_as_owned_text_is_the_same_app() {
    assert_eq!(AppSpec::from(String::from("calc")), AppSpec::from("calc"));
}

#[test]
fn an_app_is_shown_by_its_id() {
    assert_eq!(AppSpec::from("web").to_string(), "web");
    let launched = AppSpec::Launch {
        command: "notepad.exe".into(),
        window_title: "Untitled".into(),
    };
    assert_eq!(launched.to_string(), "windows");
}
