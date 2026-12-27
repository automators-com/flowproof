//! Unit tests for `src/spec/step.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn every_yaml_kind_has_a_name_for_error_messages() {
    use serde_yaml::Value;
    let tagged: Value = serde_yaml::from_str("!thing x").expect("a tagged scalar is YAML");
    for (value, expected) in [
        (Value::Null, "null"),
        (Value::Bool(true), "a boolean"),
        (Value::Number(5.into()), "a number"),
        (Value::String("x".into()), "a string"),
        (Value::Sequence(Vec::new()), "a sequence"),
        (Value::Mapping(Default::default()), "a mapping"),
        (tagged, "a tagged value"),
    ] {
        assert_eq!(yaml_kind(&value), expected, "{value:?}");
    }
}

#[test]
fn the_tool_call_checks_are_written_back_under_their_own_key() {
    let called = SpecStep::AssertToolCall {
        assert_tool_call: "search_flights".into(),
    };
    assert_eq!(
        serde_yaml::to_string(&called).expect("serializes").trim(),
        "assert_tool_call: search_flights"
    );
    let not_called = SpecStep::AssertNoToolCall {
        assert_no_tool_call: "book_flight".into(),
    };
    assert_eq!(
        serde_yaml::to_string(&not_called)
            .expect("serializes")
            .trim(),
        "assert_no_tool_call: book_flight"
    );
}
