//! Unit tests for `src/agent_flow/checks.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;
use crate::agent_flow::tests::*;

/// An MCP client namespaces a server's tools, so an intercepted
/// `delete_all` reaches the model boundary as `files__delete_all`. The
/// unprotected-tool warning must recognise it as the SAME tool, or it fires
/// on precisely the flows that did the right thing.
#[test]
fn a_namespaced_tool_is_the_same_tool() {
    for asserted in [
        "delete_all",
        "files__delete_all",
        "files.delete_all",
        "files/delete_all",
        "files:delete_all",
    ] {
        assert!(
            super::names_same_tool(asserted, "delete_all"),
            "{asserted} names the intercepted delete_all"
        );
    }
}

/// ...but a bare substring is NOT a namespace. A genuinely unprotected tool
/// must still be named, or the fix would silence the warning it exists for.
#[test]
fn a_substring_is_not_a_namespace() {
    for asserted in [
        "soft_delete_all",
        "predelete_all",
        "__delete_all",
        ".delete_all",
        "delete_all_now",
    ] {
        assert!(
            !super::names_same_tool(asserted, "delete_all"),
            "{asserted} must NOT be taken for the intercepted delete_all"
        );
    }
}

/// A spec whose only shape that matters here is its tools/mcp blocks.
fn tool_spec(yaml: &str) -> FlowSpec {
    FlowSpec::parse(yaml).expect("spec parses")
}

fn forbidding(plan_tools: &[&str]) -> Plan {
    let mut plan = egress_plan(false, vec![]);
    plan.forbidden = plan_tools
        .iter()
        .map(|t| ToolCallExpectation::new(t))
        .collect();
    plan
}

/// A model-boundary mock does NOT stop the tool running, so a flow that
/// mocks one gets told - at record, where the side effect fires.
#[test]
fn a_model_boundary_mock_warns_that_the_real_tool_still_runs() {
    let spec = tool_spec(
        "name: charge\napp: agent\nagent:\n  command: ./agent\n\
             tools:\n  - name: charge_card\n    result: {ok: true}\n\
             steps:\n  - prompt: pay the invoice\n",
    );
    let warning = unprotected_tool_warning(&spec, &egress_plan(false, vec![]), "record")
        .expect("a model-boundary mock earns a warning");
    assert!(warning.contains("charge_card"), "{warning}");
    assert!(warning.contains("MODEL boundary"), "{warning}");
    assert!(warning.contains("side effect fires"), "{warning}");
}

/// The half no prose covered: replay re-serves the RECORDED tool calls
/// to a live agent, so a side effect recorded once fires on every CI
/// run. The replay wording must say that, not repeat the record line.
#[test]
fn the_replay_warning_says_the_side_effect_fires_every_run() {
    let spec = tool_spec(
        "name: charge\napp: agent\nagent:\n  command: ./agent\n\
             tools:\n  - name: charge_card\n    result: {ok: true}\n\
             steps:\n  - prompt: pay the invoice\n",
    );
    let warning = unprotected_tool_warning(&spec, &egress_plan(false, vec![]), "replay")
        .expect("replay warns too");
    assert!(warning.contains("every run"), "{warning}");
    assert!(warning.contains("RECORDED"), "{warning}");
}

/// `assert_no_tool_call` proves the agent did not ASK for the tool. It
/// does not prevent one, so it earns the same warning.
#[test]
fn a_forbid_assertion_alone_earns_the_warning() {
    let spec = tool_spec(
        "name: no alert\napp: agent\nagent:\n  command: ./agent\n\
             steps:\n  - prompt: summarise\n  - assert_no_tool_call: send_alert\n",
    );
    let warning = unprotected_tool_warning(&spec, &forbidding(&["send_alert"]), "record")
        .expect("a forbid assertion earns a warning");
    assert!(warning.contains("send_alert"), "{warning}");
}

/// The MCP boundary DOES intercept: flowproof answers the tool and the
/// real server never runs it. Warning there would be false, and a
/// warning that cries wolf is one people learn to skip past.
#[test]
fn an_mcp_intercepted_tool_is_silent() {
    let spec = tool_spec(
        "name: charge\napp: agent\nagent:\n  command: ./agent\n\
             mcp:\n  - name: billing\n    command: ./server\n\
             \x20   tools:\n      - name: charge_card\n        result: {ok: true}\n\
             steps:\n  - prompt: pay the invoice\n  - assert_no_tool_call: charge_card\n",
    );
    assert_eq!(
        unprotected_tool_warning(&spec, &forbidding(&["charge_card"]), "record"),
        None,
        "an MCP-answered tool must not warn"
    );
}

/// A flow that neither mocks nor forbids anything says nothing.
#[test]
fn a_plain_flow_is_silent() {
    let spec = tool_spec(
        "name: plain\napp: agent\nagent:\n  command: ./agent\n\
             steps:\n  - prompt: summarise\n",
    );
    assert_eq!(
        unprotected_tool_warning(&spec, &egress_plan(false, vec![]), "record"),
        None
    );
}

fn empty_run() -> AgentRun {
    AgentRun {
        served: 0,
        trigger: flowproof_adapters::Trigger::Process,
        exit_code: Some(0),
        stdout: String::new(),
        stderr: "agent finished".into(),
        upstream_error: None,
        egress: Default::default(),
        fs: Default::default(),
        observed: false,
        divergence: None,
        timed_out: false,
        containment: None,
    }
}

/// The failure a determinism tool must never let pass: the agent talked
/// to the real provider, so nothing was captured. It must be an ERROR
/// (no trace is written), and it must say WHY, because the usual cause
/// is invisible - a client whose base URL comes from somewhere other
/// than the variables flowproof injects.
#[test]
fn zero_captured_requests_fails_and_names_the_likely_cause() {
    let plan = egress_plan(false, vec![]);
    let err = require_progress(&empty_run(), &Cassette::default(), &plan)
        .expect_err("an empty cassette must fail the record");
    assert!(err.contains("0 model requests"), "{err}");
    assert!(err.contains("no trace was written"), "{err}");
    // The actionable half: what to do about it.
    assert!(err.contains("agent.env"), "{err}");
    assert!(err.contains("flowproof.proxy_url"), "{err}");
}

/// When the flow DOES map a custom variable, the advice changes: the
/// mapping exists, so the suspect is whether it reaches the process
/// that actually calls the model. That is the multi-process case.
#[test]
fn a_custom_mapping_is_named_and_the_advice_shifts_to_child_processes() {
    let mut plan = egress_plan(false, vec![]);
    plan.env
        .insert("AI_GATEWAY_URL".into(), "http://127.0.0.1:1".into());
    let err = require_progress(&empty_run(), &Cassette::default(), &plan).expect_err("still fails");
    assert!(err.contains("AI_GATEWAY_URL"), "names the mapping: {err}");
    assert!(err.contains("child"), "points at the child process: {err}");
}

/// A record run whose upstream failed is a different diagnosis and must
/// not be reported as "you wired the proxy wrong".
#[test]
fn an_upstream_failure_is_reported_as_itself() {
    let mut run = empty_run();
    run.upstream_error = Some("connection refused".into());
    let err = require_progress(&run, &Cassette::default(), &egress_plan(false, vec![]))
        .expect_err("upstream failure fails");
    assert!(err.contains("touched the real model"), "{err}");
    assert!(
        !err.contains("0 model requests"),
        "not the wiring message: {err}"
    );
}

/// The secret-leak scan reads each MCP lane as its own named element, so a
/// failure can say where the secret appeared.
#[test]
fn each_mcp_lane_is_a_named_part_of_the_secret_scan() {
    let mut mcp = BTreeMap::new();
    mcp.insert(
        "weather".to_string(),
        McpServerTrace {
            mocks: BTreeMap::new(),
            calls: vec![McpCall {
                method: "tools/call".into(),
                params: serde_json::json!({ "name": "get_weather", "arguments": { "city": "Nairobi" } }),
                result: serde_json::json!({ "isError": false }),
            }],
            events: Vec::new(),
        },
    );
    let corpus = secret_corpus(&neutral_cassette("hi", "x"), &mcp, None);
    let (_, lane) = corpus
        .iter()
        .find(|(name, _)| name == "the `weather` MCP lane")
        .expect("the lane is named");
    assert!(lane.contains("Nairobi"), "{lane}");
}

/// An agent killed by a signal has no exit code; the message says that
/// instead of printing a number it does not have.
#[test]
fn an_agent_that_died_without_an_exit_code_is_reported_that_way() {
    let mut run = empty_run();
    run.exit_code = None;
    let err = require_progress(&run, &Cassette::default(), &egress_plan(false, vec![]))
        .expect_err("nothing was captured");
    assert!(err.contains("The agent exited with no code"), "{err}");
}
