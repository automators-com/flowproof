//! Unit tests for `src/agent_flow/plan.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

/// `reply is` is the alias of `reply contains`; any other `assert:` wording
/// is refused with the text the author wrote.
#[test]
fn an_agent_assert_accepts_reply_is_and_names_any_other_form() {
    assert_eq!(
        parse_reply_contains("  reply is sunny  ").expect("the alias"),
        "sunny"
    );
    let err = parse_reply_contains("the tool was called").expect_err("an unsupported form");
    assert!(
        err.contains("only supports `reply contains <text>`"),
        "{err}"
    );
    assert!(err.contains("`the tool was called`"), "{err}");
}

/// The refusal `plan` gives for `spec`.
fn plan_error(spec: &FlowSpec) -> String {
    match plan(spec) {
        Ok(_) => panic!("the plan must be refused"),
        Err(err) => err,
    }
}

#[test]
fn an_interactive_step_beside_predefined_deliveries_is_refused() {
    let spec = FlowSpec::parse(
        "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - conversation: interactive\n  - conversation:\n      - user: hi\n",
    )
    .expect("parses");
    let err = plan_error(&spec);
    assert!(
        err.contains("cannot be mixed with predefined deliveries"),
        "{err}"
    );
}

/// The spec parser refuses this shape, so it is built by hand: the plan
/// still says what is missing instead of assuming the parser ran.
#[test]
fn an_agent_block_with_neither_command_nor_url_cannot_be_planned() {
    let mut spec =
        FlowSpec::parse("name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - prompt: hi\n")
            .expect("parses");
    spec.agent.as_mut().expect("the agent block").command = None;
    let err = plan_error(&spec);
    assert!(
        err.contains("needs an agent.command or an agent.url"),
        "{err}"
    );
}

#[test]
fn a_url_driven_agent_keeps_its_request_headers() {
    let spec = FlowSpec::parse(
        "name: n\napp: agent\nagent:\n  url: http://127.0.0.1:9/run\n  proxy_port: 4010\n  headers:\n    x-tenant: acme\nsteps:\n  - prompt: hi\n",
    )
    .expect("parses");
    let planned = match plan(&spec) {
        Ok(planned) => planned,
        Err(err) => panic!("a url flow plans: {err}"),
    };
    let Driver::Http { headers, .. } = &planned.driver else {
        panic!("a url flow gets the http driver");
    };
    assert_eq!(headers.get("x-tenant").map(String::as_str), Some("acme"));
}
