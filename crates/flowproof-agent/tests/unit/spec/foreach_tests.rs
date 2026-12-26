//! Unit tests for `src/spec.rs`. Compiled as that file's `foreach_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! `foreach:` tokens that cannot be filled in, and the values that can.

use super::*;

/// The refusal for one `foreach:` over `values` with a single template step.
fn foreach_error(values: &str, template: &str) -> String {
    FlowSpec::parse(&format!(
        "name: x\napp: api\nsteps:\n  - foreach:\n      values: {values}\n      steps:\n        - {template}\n"
    ))
    .expect_err("the foreach cannot be expanded")
    .to_string()
}

#[test]
fn a_token_inside_text_that_cannot_be_filled_in_says_why() {
    for (values, template, expected) in [
        ("[a]", r#""go ${each now""#, "malformed `${each` token"),
        (
            "[a]",
            r#""Type ${each.name} now""#,
            "`${each.name}` needs a mapping iteration value, but got a scalar",
        ),
        (
            "[a]",
            r#""Type ${eachfoo} now""#,
            "malformed token `${eachfoo}`",
        ),
    ] {
        let message = foreach_error(values, template);
        assert!(message.starts_with("invalid foreach:"), "{message}");
        assert!(message.contains(expected), "'{template}' -> {message}");
    }
}

#[test]
fn a_token_that_is_the_whole_value_needs_a_mapping_with_that_key() {
    let scalar = foreach_error("[a]", r#""${each.name}""#);
    assert!(
        scalar.contains("`${each.name}` needs a mapping iteration value, but got a scalar"),
        "{scalar}"
    );
    let missing = foreach_error("[{a: 1}]", r#""${each.missing}""#);
    assert!(
        missing.contains("iteration value has no key `missing`"),
        "{missing}"
    );
}

/// The same refusals reach the author from a token nested in a list or a
/// mapping, not only from a top-level string.
#[test]
fn a_bad_token_nested_in_a_list_or_a_mapping_is_still_refused() {
    let in_list = foreach_error("[a]", r#"["${each.name}"]"#);
    assert!(
        in_list.contains("needs a mapping iteration value"),
        "{in_list}"
    );
    let in_mapping = foreach_error("[a]", r#"{assert: "${each.name}"}"#);
    assert!(
        in_mapping.contains("needs a mapping iteration value"),
        "{in_mapping}"
    );
}

#[test]
fn numbers_and_booleans_are_written_into_text_as_they_read() {
    let flow = FlowSpec::parse(
        "name: x\napp: api\nsteps:\n  - foreach:\n      values: [5, true]\n      steps:\n        - \"Type ${each} now\"\n",
    )
    .expect("expands");
    assert_eq!(
        flow.steps,
        vec![
            SpecStep::Plain("Type 5 now".into()),
            SpecStep::Plain("Type true now".into()),
        ]
    );
}

/// A list is filled in like any other template, then refused for what it
/// is: not a step.
#[test]
fn a_template_that_is_a_list_is_expanded_and_then_refused_as_a_step() {
    let message = foreach_error("[a]", r#"[x, "${each}"]"#);
    assert!(message.contains("got a sequence"), "{message}");
}

#[test]
fn an_empty_template_is_refused() {
    let message = FlowSpec::parse(
        "name: x\napp: api\nsteps:\n  - foreach:\n      values: [a]\n      steps: []\n",
    )
    .expect_err("nothing to repeat")
    .to_string();
    assert!(
        message.contains("`steps` (the template) must not be empty"),
        "{message}"
    );
}

/// A value that itself carries a token would leave one behind after the
/// substitution, where it could be mistaken for a secret reference.
#[test]
fn a_token_left_over_after_expansion_is_refused() {
    let message = foreach_error(r#"["${each.x}"]"#, r#""${each}""#);
    assert!(
        message.contains("unsubstituted `${each...}` token remains"),
        "{message}"
    );
}

/// The word alone does not make a foreach: with no `steps:` list there is
/// nothing to expand, and the ordinary checks report the flow.
#[test]
fn a_flow_that_only_mentions_foreach_is_left_to_the_ordinary_checks() {
    let err = FlowSpec::parse("name: x\napp: api\n# foreach comes later\n")
        .expect_err("a flow needs steps");
    assert!(
        matches!(err, SpecError::Parse(_) | SpecError::Empty),
        "{err}"
    );
}

#[test]
fn text_that_is_not_yaml_does_not_use_foreach() {
    assert!(!uses_foreach("steps: [foreach"));
}
