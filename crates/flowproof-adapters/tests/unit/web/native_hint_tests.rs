//! Unit tests for `src/web.rs`. Compiled as that file's `native_hint_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::{looks_generated, native_css};

fn report(id: &str, id_unique: bool, name: &str, name_unique: bool) -> serde_json::Value {
    serde_json::json!({
        "id": id, "id_css": if id.is_empty() { String::new() } else { format!("#{id}") },
        "id_unique": id_unique,
        "name": name,
        "name_css": if name.is_empty() { String::new() } else { format!("input[name=\"{name}\"]") },
        "name_unique": name_unique,
    })
}

/// The Fiori login page from #907: its fields carry stable ids.
#[test]
fn a_unique_stable_id_is_the_native_selector() {
    assert_eq!(
        native_css(&report("USERNAME_FIELD-inner", true, "sap-user", true)),
        Some("#USERNAME_FIELD-inner".into())
    );
}

#[test]
fn a_generated_or_shared_id_falls_back_to_a_unique_name() {
    let want = Some("input[name=\"sap-user\"]".to_string());
    assert_eq!(
        native_css(&report("__xmlview0--user", true, "sap-user", true)),
        want
    );
    assert_eq!(native_css(&report("user", false, "sap-user", true)), want);
    assert_eq!(native_css(&report("", false, "sap-user", true)), want);
}

#[test]
fn nothing_unique_and_stable_records_nothing() {
    assert_eq!(native_css(&report("", false, "", false)), None);
    assert_eq!(native_css(&report("M0:46:::1:34", true, "q", false)), None);
    assert_eq!(native_css(&report("ember1234", true, "", false)), None);
}

#[test]
fn framework_ids_look_generated() {
    for id in [
        "__xmlview0--loginButton",
        "__button3",
        "__text6-__clone0",
        "M0:46:::1:34",
        ":r1:",
        "ember1234",
        "input-1683",
    ] {
        assert!(looks_generated(id), "{id}");
    }
    for id in [
        "USERNAME_FIELD-inner",
        "LOGIN_LINK",
        "sap-user",
        "application-Shell-home-component---app--table",
        "email",
        "step2",
    ] {
        assert!(!looks_generated(id), "{id}");
    }
}
