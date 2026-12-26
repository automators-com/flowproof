//! Unit tests for `src/spec.rs`. Compiled as that file's `step_form_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! One step written the wrong way, and the sentence the author gets back.

use super::*;

/// The refusal for a flow whose only step is `step` (a YAML list entry).
fn step_error(step: &str) -> String {
    FlowSpec::parse(&format!(
        "name: n\napp: web\nurl: http://x\nsteps:\n  - {step}\n"
    ))
    .expect_err("the step is malformed")
    .to_string()
}

#[test]
fn a_step_keyword_given_the_wrong_kind_of_value_names_what_it_takes() {
    for (step, expected) in [
        ("assert: [a, b]", "`assert:` takes a string"),
        ("prompt: 5", "`prompt:` takes a string"),
        ("assert_tool_call: 5", "`assert_tool_call:` takes a string"),
        (
            "assert_no_tool_call: [search]",
            "`assert_no_tool_call:` takes a string",
        ),
        (
            "assert_no_side_effect: [fs_write]",
            "`assert_no_side_effect:` takes one kind",
        ),
    ] {
        let message = step_error(step);
        assert!(message.contains(expected), "'{step}' -> {message}");
    }
}

#[test]
fn a_secret_leak_check_names_what_it_was_given_instead_of_a_variable() {
    for (step, expected) in [
        (
            "assert_no_secret_leak: [5]",
            "list entries are `${VAR}` strings; got a number",
        ),
        (
            "assert_no_secret_leak: true",
            "takes a `${VAR}` selector or a list of them; got a boolean",
        ),
        (
            "assert_no_secret_leak: ~",
            "takes a `${VAR}` selector or a list of them; got null",
        ),
        (
            "assert_no_secret_leak: {name: A}",
            "takes a `${VAR}` selector or a list of them; got a mapping",
        ),
        (
            "assert_no_secret_leak: []",
            "names at least one `${VAR}` secret",
        ),
    ] {
        let message = step_error(step);
        assert!(message.contains(expected), "'{step}' -> {message}");
    }
}

#[test]
fn a_malformed_structured_step_says_which_step_it_is_in() {
    for (step, expected) in [
        ("assert_sql: 5", "in `assert_sql` step:"),
        ("assert_screenshot: 5", "in `assert_screenshot` step:"),
        ("when: page shows X\n    steps: nope", "in `when` step:"),
        ("in: gui\n    steps: nope", "in `in` step:"),
    ] {
        let message = step_error(step);
        assert!(message.contains(expected), "'{step}' -> {message}");
    }
}

#[test]
fn a_step_that_is_no_text_and_no_mapping_is_named_by_its_kind() {
    for (step, expected) in [("[a, b]", "got a sequence"), ("~", "got null")] {
        let message = step_error(step);
        assert!(message.contains("a step must be"), "'{step}' -> {message}");
        assert!(message.contains(expected), "'{step}' -> {message}");
    }
}

/// A key that is not text is shown the way YAML read it.
#[test]
fn a_step_key_that_is_not_text_is_an_unknown_key() {
    let message = step_error("5: x");
    assert!(message.contains("unknown step key"), "{message}");
}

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

#[test]
fn agent_steps_describe_themselves_by_their_keyword() {
    let flow = FlowSpec::parse(
        "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - conversation:\n      - user: hi\n",
    )
    .expect("parses");
    assert_eq!(flow.steps[0].intent(), "conversation: 1 deliveries");
    assert_eq!(
        SpecStep::ConversationPlaceholder.intent(),
        "conversation: interactive"
    );
    assert_eq!(
        SpecStep::AssertToolCall {
            assert_tool_call: "search_flights".into()
        }
        .intent(),
        "assert_tool_call: search_flights"
    );
    assert_eq!(
        SpecStep::AssertNoToolCall {
            assert_no_tool_call: "book_flight".into()
        }
        .intent(),
        "assert_no_tool_call: book_flight"
    );
}

/// A plain step counts wherever it sits, so a flow whose only plain step is
/// inside a loop or a branch can still ask for model authoring.
#[test]
fn a_plain_step_inside_a_loop_or_a_branch_still_counts_as_plain() {
    let looped = FlowSpec::parse(
        "name: n\napp: web\nurl: http://x\nsteps:\n  - repeat:\n      until: page shows Done\n      max: 2\n      steps:\n        - Press next\n",
    )
    .expect("parses");
    assert!(looped.has_plain_steps());
    let branched = FlowSpec::parse(
        "name: n\napp: web\nurl: http://x\nsteps:\n  - when: page shows ERROR\n    steps:\n      - Press reset\n",
    )
    .expect("parses");
    assert!(branched.has_plain_steps());
    let structured = FlowSpec::parse(
        "name: n\napp: web\nurl: http://x\nsteps:\n  - repeat:\n      until: page shows Done\n      max: 2\n      steps:\n        - assert: page shows Next\n",
    )
    .expect("parses");
    assert!(!structured.has_plain_steps());
}
