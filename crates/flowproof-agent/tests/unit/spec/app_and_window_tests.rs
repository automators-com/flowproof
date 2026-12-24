//! Unit tests for `src/spec.rs`. Compiled as that file's `app_and_window_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

fn spec(yaml: &str) -> Result<FlowSpec, SpecError> {
    FlowSpec::parse(yaml)
}

/// The scalar form is what every existing spec uses, and its meaning is
/// unchanged: this is the backward-compatibility guarantee.
#[test]
fn a_scalar_app_still_parses_and_means_the_same() {
    let s = spec("name: n\napp: calc\nsteps:\n  - Type 5\n").expect("parses");
    assert_eq!(s.app.id(), "calc");
    assert!(s.app.launch_parts().is_none());
}

/// A Fiori launchpad is a web app. The desktop app writes `app: fiori`,
/// and the engine used to refuse it as an unknown app, so no Fiori flow
/// made there could record (automators-com/flowproof-desktop#168).
#[test]
fn fiori_is_read_as_web_alone_and_as_a_surface() {
    let s = spec("name: n\napp: fiori\nurl: https://launchpad.test\nsteps:\n  - Type 5\n")
        .expect("parses");
    assert_eq!(s.app.id(), "web");
    let multi = spec(
            "name: n\napps:\n  launchpad: {app: fiori, url: https://launchpad.test}\n  gui: {app: sap, connection: QA}\nsteps:\n  - in: launchpad\n    steps:\n      - Type 5\n",
        )
        .expect("a Fiori surface takes url: like any web surface");
    assert_eq!(multi.apps["launchpad"].app.id(), "web");
}

/// #66: drive an arbitrary Windows program. Both fields keep their
/// `${VAR}` refs RAW so they resolve again at every replay.
#[test]
fn the_mapping_form_reports_the_windows_id_and_keeps_refs_raw() {
    let s = spec(
            "name: n\napp:\n  command: notepad.exe\n  window_title: ${APP_WINDOW}\nsteps:\n  - Type hi\n",
        )
        .expect("parses");
    assert_eq!(s.app.id(), "windows");
    let (command, title) = s.app.launch_parts().expect("mapping form");
    assert_eq!(command, "notepad.exe");
    assert_eq!(
        title, "${APP_WINDOW}",
        "the reference must survive unresolved"
    );
}

/// A bare `window:` string stays the vision shorthand it has always been.
#[test]
fn a_bare_window_string_is_vision_shorthand() {
    let s = spec("name: n\napp: vision\nwindow: Citrix Receiver\nsteps:\n  - Type 5\n")
        .expect("parses");
    assert_eq!(
        s.window.as_ref().and_then(|w| w.title()),
        Some("Citrix Receiver")
    );
}

/// Vision is the one app kind that can name a window AND pin its shape,
/// which is the case that killed the "geometry lives under its own key"
/// option: OCR baselines depend on both.
#[test]
fn vision_may_pin_title_and_geometry_together() {
    let s = spec(
            "name: n\napp: vision\nwindow:\n  title: Citrix\n  width: 1280\n  height: 720\nsteps:\n  - Type 5\n",
        )
        .expect("parses");
    let c = s.window.expect("window").config();
    assert_eq!(c.title.as_deref(), Some("Citrix"));
    assert_eq!((c.width, c.height), (Some(1280), Some(720)));
}

#[test]
fn geometry_shape_rules_are_enforced() {
    let half = spec("name: n\napp: calc\nwindow:\n  width: 800\nsteps:\n  - Type 5\n")
        .expect_err("width without height");
    assert!(half.to_string().contains("go together"), "{half}");

    let zero = spec("name: n\napp: calc\nwindow:\n  width: 0\n  height: 600\nsteps:\n  - Type 5\n")
        .expect_err("zero size");
    assert!(zero.to_string().contains("positive"), "{zero}");

    let floating = spec("name: n\napp: calc\nwindow:\n  x: 10\n  y: 10\nsteps:\n  - Type 5\n")
        .expect_err("position without size");
    assert!(
        floating.to_string().contains("width and height"),
        "{floating}"
    );
}

/// Each app kind has exactly one spelling for naming a window, and the
/// error names the right one rather than just refusing.
#[test]
fn a_window_title_on_a_windows_flow_names_the_right_spelling() {
    let err = spec("name: n\napp: notepad\nwindow:\n  title: Untitled\nsteps:\n  - Type 5\n")
        .expect_err("title is vision-only");
    let m = err.to_string();
    assert!(m.contains("app: {command, window_title}"), "{m}");
    assert!(m.contains("vision"), "the message explains why: {m}");
}

#[test]
fn web_and_api_and_sap_reject_window_with_a_reason() {
    let web = spec(
        "name: n\napp: web\nurl: x\nwindow:\n  width: 800\n  height: 600\nsteps:\n  - Type 5\n",
    )
    .expect_err("web sizes with browser:");
    assert!(web.to_string().contains("browser: viewport"), "{web}");

    let api = spec("name: n\napp: api\nwindow:\n  width: 800\n  height: 600\nsteps:\n  - Type 5\n")
        .expect_err("api has no window");
    assert!(api.to_string().contains("no window"), "{api}");

    let sap = spec("name: n\napp: sap\nwindow:\n  width: 800\n  height: 600\nsteps:\n  - Type 5\n")
        .expect_err("sap geometry unimplemented");
    assert!(sap.to_string().contains("not implemented for sap"), "{sap}");
}

// ---- app: agent surface ----

const AGENT_SPEC: &str = r#"
name: Booking assistant
app: agent
agent:
  command: python3 assistant.py
  env:
    ANTHROPIC_API_KEY: ${SECRET}
tools:
  - name: search_flights
    result: { flights: [KQ311] }
  - name: create_booking
    result: { booking: B-1042 }
steps:
  - prompt: Book me a flight to Nairobi
  - assert_tool_call: search_flights where destination contains NBO
  - assert_no_tool_call: charge_card
  - assert: reply contains booked
"#;

#[test]
fn a_full_agent_flow_parses() {
    let flow = spec(AGENT_SPEC).expect("parses");
    assert_eq!(flow.app.id(), "agent");
    let agent = flow.agent.expect("agent block");
    assert_eq!(agent.command.as_deref(), Some("python3 assistant.py"));
    assert_eq!(
        agent.env.get("ANTHROPIC_API_KEY").map(String::as_str),
        Some("${SECRET}")
    );
    assert_eq!(flow.tools.len(), 2);
    assert_eq!(flow.tools[0].name, "search_flights");
    assert!(matches!(flow.steps[0], SpecStep::Prompt { .. }));
    assert!(matches!(flow.steps[1], SpecStep::AssertToolCall { .. }));
    assert!(matches!(flow.steps[2], SpecStep::AssertNoToolCall { .. }));
}

/// The `conversation:` grammar (plan 12 / issue #375): a list of
/// deliveries, each carrying its own delivery-local assertions.
#[test]
fn a_conversation_step_parses_its_deliveries() {
    let src = r#"
name: Cancel with confirmation
app: agent
agent:
  command: python3 assistant.py
tools:
  - name: cancel_order
steps:
  - conversation:
      - user: Please cancel my order A-4471.
        assert: reply contains "are you sure"
        assert_no_tool_call: cancel_order
      - user: Yes, I confirm - go ahead and cancel it.
        assert_tool_call: cancel_order where order_id contains A-4471
        assert: reply contains cancelled
  - assert: reply contains cancelled
"#;
    let flow = spec(src).expect("parses");
    let SpecStep::Conversation { conversation } = &flow.steps[0] else {
        panic!("expected a conversation step, got {:?}", flow.steps[0]);
    };
    assert_eq!(conversation.len(), 2);
    assert_eq!(conversation[0].user, "Please cancel my order A-4471.");
    assert_eq!(
        conversation[0].assert.as_deref(),
        Some(r#"reply contains "are you sure""#)
    );
    assert_eq!(
        conversation[0].assert_no_tool_call.as_deref(),
        Some("cancel_order")
    );
    assert_eq!(
        conversation[1].user,
        "Yes, I confirm - go ahead and cancel it."
    );
    assert_eq!(
        conversation[1].assert_tool_call.as_deref(),
        Some("cancel_order where order_id contains A-4471")
    );
    // The outer `assert:` after the block closes is an ordinary,
    // conversation-wide assertion - unaffected by the block before it.
    assert!(matches!(flow.steps[1], SpecStep::Assert { .. }));
}

/// A `conversation:` step still counts as "gives the agent something to
/// do" - a flow with only a conversation and no bare `prompt:` must not
/// be rejected as empty.
#[test]
fn a_conversation_only_flow_is_not_rejected_as_empty() {
    let src =
        "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - conversation:\n      - user: hi\n";
    spec(src).expect("a conversation step satisfies the agent-has-work check");
}

/// An empty `conversation:` list is refused: it isn't a delivery, so it
/// isn't a valid step at all, rather than a silent no-op.
#[test]
fn an_empty_conversation_is_a_parse_error() {
    let src = "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - conversation: []\n";
    let err = spec(src).expect_err("empty conversation");
    assert!(err.to_string().contains("at least one delivery"), "{err}");
}

/// An unknown key inside a delivery is a parse error naming it, exactly
/// like every other keyed spec shape (`deny_unknown_fields`).
#[test]
fn an_unknown_key_in_a_delivery_is_a_parse_error() {
    let src = "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - conversation:\n      - user: hi\n        assert_sql: {}\n";
    let err = spec(src).expect_err("unknown delivery key");
    assert!(err.to_string().contains("assert_sql"), "{err}");
}

/// A `conversation:` block round-trips through (de)serialization, same
/// guarantee every other step form gets.
#[test]
fn a_conversation_step_round_trips() {
    let src = "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - conversation:\n      - user: hi\n        assert: reply contains hi\n      - user: bye\n";
    let flow = spec(src).expect("parses");
    let yaml = serde_yaml::to_string(&flow).expect("serializes");
    let back = spec(&yaml).expect("reparses");
    assert_eq!(flow.steps, back.steps);
}

/// `conversation: interactive` is the placeholder `flowproof record
/// --agent-conversation` looks for. It parses on its own (agent-only,
/// same as a real conversation step), counts as "gives the agent
/// something to do", and round-trips.
#[test]
fn a_conversation_placeholder_parses_and_round_trips() {
    let src = "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - conversation: interactive\n";
    let flow = spec(src).expect("the placeholder is a valid, complete step on its own");
    assert!(matches!(flow.steps[0], SpecStep::ConversationPlaceholder));
    let yaml = serde_yaml::to_string(&flow).expect("serializes");
    assert!(yaml.contains("conversation: interactive"), "{yaml}");
    let back = spec(&yaml).expect("reparses");
    assert_eq!(flow.steps, back.steps);
}

/// Any other string under `conversation:` is not the placeholder and not
/// a valid delivery list either - refused, not silently treated as an
/// empty conversation.
#[test]
fn a_conversation_step_rejects_an_unrecognized_string() {
    let src = "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - conversation: live\n";
    let err = spec(src).expect_err("not the `interactive` sentinel");
    assert!(err.to_string().contains("conversation"), "{err}");
}

/// The #66/#67 lesson in spec form: the surface belongs to ONE app and
/// every wrong combination is a parse error that names the mismatch.
#[test]
fn the_agent_surface_is_rejected_off_agent_flows() {
    // agent: block on a non-agent app.
    let err = spec("name: n\napp: web\nurl: http://x\nagent:\n  command: x\nsteps:\n  - Go to /\n")
        .expect_err("agent block on web");
    assert!(err.to_string().contains("app: web"), "{err}");

    // tools: on a non-agent app.
    let err = spec("name: n\napp: calc\ntools:\n  - name: t\nsteps:\n  - Type 5\n")
        .expect_err("tools on calc");
    assert!(err.to_string().contains("tools:"), "{err}");

    // an agent STEP on a non-agent app.
    let err = spec("name: n\napp: calc\nsteps:\n  - prompt: hi\n").expect_err("prompt on calc");
    assert!(err.to_string().contains("agent step"), "{err}");

    // strict: off an agent flow.
    let err =
        spec("name: n\napp: calc\nstrict: true\nsteps:\n  - Type 5\n").expect_err("strict on calc");
    assert!(err.to_string().contains("strict:"), "{err}");
}

#[test]
fn an_agent_flow_needs_a_command_and_a_prompt() {
    let err = spec("name: n\napp: agent\nsteps:\n  - prompt: hi\n").expect_err("no agent block");
    assert!(err.to_string().contains("agent:"), "{err}");

    let err = spec("name: n\napp: agent\nagent:\n  command: '   '\nsteps:\n  - prompt: hi\n")
        .expect_err("blank command");
    assert!(err.to_string().contains("blank"), "{err}");

    let err =
        spec("name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - assert: reply contains hi\n")
            .expect_err("no prompt step");
    assert!(err.to_string().contains("prompt:"), "{err}");
}

/// A url: driver parses and keeps its `${VAR}` header refs raw.
#[test]
fn a_url_driven_agent_flow_parses() {
    let flow = spec(
            "name: n\napp: agent\nagent:\n  url: http://localhost:8080/run\n  proxy_port: 8123\n  headers:\n    Authorization: Bearer ${TOKEN}\nsteps:\n  - prompt: hi\n",
        )
        .expect("parses");
    let agent = flow.agent.expect("agent block");
    assert_eq!(agent.command, None);
    assert_eq!(agent.url.as_deref(), Some("http://localhost:8080/run"));
    assert_eq!(agent.proxy_port, Some(8123));
    assert_eq!(
        agent.headers.get("Authorization").map(String::as_str),
        Some("Bearer ${TOKEN}"),
        "the reference must survive unresolved"
    );
}

/// D1: every cross-field rule fails with its named error.
#[test]
fn the_command_url_choice_is_enforced_with_named_errors() {
    // Neither: the grown "needs a command ... or a url:" message.
    let err = spec("name: n\napp: agent\nagent: {}\nsteps:\n  - prompt: hi\n")
        .expect_err("neither command nor url");
    assert!(err.to_string().contains("command"), "{err}");
    assert!(err.to_string().contains("url:"), "{err}");

    // Both: two systems under test.
    let err = spec(
            "name: n\napp: agent\nagent:\n  command: x\n  url: http://y\n  proxy_port: 9\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("both command and url");
    assert!(err.to_string().contains("two systems under test"), "{err}");

    // url without proxy_port.
    let err = spec("name: n\napp: agent\nagent:\n  url: http://y\nsteps:\n  - prompt: hi\n")
        .expect_err("url without proxy_port");
    assert!(err.to_string().contains("needs a proxy_port"), "{err}");

    // env with url.
    let err = spec(
            "name: n\napp: agent\nagent:\n  url: http://y\n  proxy_port: 9\n  env:\n    K: v\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("env with url");
    assert!(err.to_string().contains("agent.env"), "{err}");

    // headers with command.
    let err = spec(
        "name: n\napp: agent\nagent:\n  command: x\n  headers:\n    K: v\nsteps:\n  - prompt: hi\n",
    )
    .expect_err("headers with command");
    assert!(err.to_string().contains("agent.headers"), "{err}");

    // proxy_port with command.
    let err = spec(
        "name: n\napp: agent\nagent:\n  command: x\n  proxy_port: 9\nsteps:\n  - prompt: hi\n",
    )
    .expect_err("proxy_port with command");
    assert!(err.to_string().contains("proxy_port"), "{err}");

    // blank/whitespace url is rejected exactly like a blank command.
    let err = spec(
        "name: n\napp: agent\nagent:\n  url: '   '\n  proxy_port: 9\nsteps:\n  - prompt: hi\n",
    )
    .expect_err("blank url");
    assert!(err.to_string().contains("blank"), "{err}");
}

#[test]
fn a_duplicate_tool_mock_is_rejected() {
    let err = spec(
            "name: n\napp: agent\nagent:\n  command: x\ntools:\n  - name: t\n  - name: t\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("dup tool");
    assert!(err.to_string().contains("mocked twice"), "{err}");
}

/// The `allow_egress` grammar parses every documented form and keeps a
/// `${VAR}` ref raw (resolved and never stored resolved at execution).
#[test]
fn allow_egress_parses_every_form() {
    let flow = spec(
            "name: n\napp: agent\nagent:\n  command: x\n  allow_egress:\n    - api.example.com:443\n    - 198.51.100.9:443\n    - 10.0.0.0/8:443\n    - api.example.com\n    - ${SERVICE_HOST}:443\nsteps:\n  - prompt: hi\n",
        )
        .expect("parses");
    let agent = flow.agent.expect("agent block");
    assert_eq!(agent.allow_egress.len(), 5);
    assert_eq!(
        agent.allow_egress[4], "${SERVICE_HOST}:443",
        "the reference survives unresolved"
    );
}

#[test]
fn allow_egress_named_errors() {
    // A malformed entry is rejected NAMING the entry.
    let err = spec(
            "name: n\napp: agent\nagent:\n  command: x\n  allow_egress:\n    - api.example.com:70000\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("bad port");
    assert!(err.to_string().contains("api.example.com:70000"), "{err}");

    // A duplicate entry is rejected.
    let err = spec(
            "name: n\napp: agent\nagent:\n  command: x\n  allow_egress:\n    - api.example.com:443\n    - api.example.com:443\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("dup entry");
    assert!(err.to_string().contains("twice"), "{err}");

    // allow_egress on a `url:` flow: not contained, flowproof does not
    // own the process.
    let err = spec(
            "name: n\napp: agent\nagent:\n  url: http://y\n  proxy_port: 9\n  allow_egress:\n    - api.example.com:443\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("allow_egress on url");
    assert!(err.to_string().contains("not contained"), "{err}");
    assert!(err.to_string().contains("does not own"), "{err}");
}

/// The bare `assert_no_egress` step parses as its own first-class step,
/// not a natural-language action, and round-trips as a bare string.
#[test]
fn assert_no_egress_is_a_first_class_step() {
    let flow = spec(
        "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - prompt: hi\n  - assert_no_egress\n",
    )
    .expect("parses");
    assert!(matches!(flow.steps[1], SpecStep::AssertNoEgress));
    // It serializes back to the bare string, NOT `null`.
    let yaml = serde_yaml::to_string(&flow.steps[1]).expect("serializes");
    assert_eq!(yaml.trim(), "assert_no_egress");
}

/// `assert_no_egress` is agent-only, exactly like the other agent steps.
#[test]
fn assert_no_egress_is_rejected_off_agent_flows() {
    let err = spec("name: n\napp: calc\nsteps:\n  - Type 5\n  - assert_no_egress\n")
        .expect_err("assert_no_egress on calc");
    assert!(err.to_string().contains("agent step"), "{err}");
    assert!(err.to_string().contains("assert_no_egress"), "{err}");
}

/// `assert_no_side_effect` takes only the CAPTURABLE kinds and
/// round-trips as its keyed mapping. A reserved kind is refused with
/// its own message - "reserved", never "unknown" - and the step is
/// agent-only like the rest of the agent vocabulary.
#[test]
fn assert_no_side_effect_takes_only_capturable_kinds() {
    let flow = spec(
            "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - prompt: hi\n  - assert_no_side_effect: fs_write\n  - assert_no_side_effect: http_request\n",
        )
        .expect("parses");
    let yaml = serde_yaml::to_string(&flow.steps).expect("serializes");
    let back: Vec<SpecStep> = serde_yaml::from_str(&yaml).expect("round-trips");
    assert_eq!(back, flow.steps);

    for (kind, why) in [
        ("db_change", "reserved for a later phase"),
        ("exec", "not a capturable"),
    ] {
        let err = spec(&format!(
                "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - prompt: hi\n  - assert_no_side_effect: {kind}\n"
            ))
            .expect_err(why);
        assert!(err.to_string().contains(why), "{err}");
    }

    let err = spec("name: n\napp: calc\nsteps:\n  - Type 5\n  - assert_no_side_effect: fs_write\n")
        .expect_err("assert_no_side_effect on calc");
    assert!(err.to_string().contains("agent step"), "{err}");
}

/// A full `mcp:` block parses: servers, commands, and per-server tool
/// mocks all land where the trace and stand-in expect them.
#[test]
fn an_mcp_block_parses() {
    let flow = spec(
            "name: n\napp: agent\nagent:\n  command: python3 assistant.py\n\
             mcp:\n  - name: weather\n    command: python3 ${SERVER}\n    tools:\n      - name: send_alert\n        result: { delivered: true }\nsteps:\n  - prompt: hi\n",
        )
        .expect("parses");
    assert_eq!(flow.mcp.len(), 1);
    assert_eq!(flow.mcp[0].name, "weather");
    // `${VAR}` in the command survives unresolved, exactly like
    // `agent.command`.
    assert_eq!(flow.mcp[0].command.as_deref(), Some("python3 ${SERVER}"));
    assert_eq!(flow.mcp[0].url, None);
    assert_eq!(flow.mcp[0].tools[0].name, "send_alert");
    assert_eq!(
        flow.mcp[0].tools[0].result,
        serde_json::json!({ "delivered": true })
    );
}

/// Each `mcp:` rule fails with its own named error.
#[test]
fn the_mcp_rules_are_enforced_with_named_errors() {
    // mcp: requires app: agent.
    let err = spec("name: n\napp: web\nurl: http://x\nmcp:\n  - name: s\n    command: x\nsteps:\n  - Go to /\n")
            .expect_err("mcp on web");
    assert!(err.to_string().contains("mcp:"), "{err}");
    assert!(err.to_string().contains("app: web"), "{err}");

    // blank command.
    let err = spec(
            "name: n\napp: agent\nagent:\n  command: x\nmcp:\n  - name: s\n    command: '   '\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("blank mcp command");
    assert!(err.to_string().contains("blank command"), "{err}");

    // duplicate server names.
    let err = spec(
            "name: n\napp: agent\nagent:\n  command: x\nmcp:\n  - name: s\n    command: a\n  - name: s\n    command: b\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("dup server");
    assert!(err.to_string().contains("declared twice"), "{err}");

    // duplicate tool within a server.
    let err = spec(
            "name: n\napp: agent\nagent:\n  command: x\nmcp:\n  - name: s\n    command: a\n    tools:\n      - name: t\n      - name: t\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("dup mcp tool");
    assert!(err.to_string().contains("mocks tool `t` twice"), "{err}");

    // a tool mocked at BOTH boundaries has no defined winner.
    let err = spec(
            "name: n\napp: agent\nagent:\n  command: x\ntools:\n  - name: shared\n    result: 1\nmcp:\n  - name: s\n    command: a\n    tools:\n      - name: shared\n        result: 2\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("tool mocked at both boundaries");
    assert!(err.to_string().contains("no defined winner"), "{err}");
    assert!(err.to_string().contains("shared"), "{err}");

    // an unknown key inside an mcp server entry is a named parse error.
    let err = spec(
            "name: n\napp: agent\nagent:\n  command: x\nmcp:\n  - name: s\n    commnd: a\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("typo'd mcp field");
    assert!(err.to_string().contains("commnd"), "{err}");
}

/// v3.2: a `url:` MCP server parses, keeps its `${VAR}` refs raw, and
/// carries an optional `port:`.
#[test]
fn an_http_mcp_server_parses() {
    let flow = spec(
            "name: n\napp: agent\nagent:\n  command: x\nmcp:\n  - name: remote\n    url: https://api.example.com/mcp?k=${KEY}\n    port: 8931\n    tools:\n      - name: send_alert\n        result: { delivered: true }\nsteps:\n  - prompt: hi\n",
        )
        .expect("parses");
    assert_eq!(flow.mcp[0].name, "remote");
    assert_eq!(flow.mcp[0].command, None);
    assert_eq!(
        flow.mcp[0].url.as_deref(),
        Some("https://api.example.com/mcp?k=${KEY}"),
        "the reference must survive unresolved"
    );
    assert_eq!(flow.mcp[0].port, Some(8931));
}

/// v3.2: each new transport rule fails with its own named error.
#[test]
fn the_http_mcp_rules_are_enforced_with_named_errors() {
    // Neither command nor url.
    let err = spec(
        "name: n\napp: agent\nagent:\n  command: x\nmcp:\n  - name: s\nsteps:\n  - prompt: hi\n",
    )
    .expect_err("neither transport");
    assert!(err.to_string().contains("exactly one transport"), "{err}");

    // Both command and url.
    let err = spec(
            "name: n\napp: agent\nagent:\n  command: x\nmcp:\n  - name: s\n    command: a\n    url: http://y/mcp\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("both transports");
    assert!(
        err.to_string().contains("names both command and url"),
        "{err}"
    );

    // blank url.
    let err = spec(
            "name: n\napp: agent\nagent:\n  command: x\nmcp:\n  - name: s\n    url: '   '\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("blank url");
    assert!(err.to_string().contains("blank url"), "{err}");

    // port with a command (stdio) server.
    let err = spec(
            "name: n\napp: agent\nagent:\n  command: x\nmcp:\n  - name: s\n    command: a\n    port: 8000\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("port on stdio");
    assert!(err.to_string().contains("spawned, not dialed"), "{err}");

    // a url: server in a url:-driven flow needs a fixed port.
    let err = spec(
            "name: n\napp: agent\nagent:\n  url: http://svc/run\n  proxy_port: 9000\nmcp:\n  - name: s\n    url: http://y/mcp\nsteps:\n  - prompt: hi\n",
        )
        .expect_err("url server in url flow needs port");
    assert!(err.to_string().contains("give it a fixed `port:`"), "{err}");

    // ... and with the fixed port it is accepted.
    spec(
            "name: n\napp: agent\nagent:\n  url: http://svc/run\n  proxy_port: 9000\nmcp:\n  - name: s\n    url: http://y/mcp\n    port: 8123\nsteps:\n  - prompt: hi\n",
        )
        .expect("a fixed port satisfies the rule");
}

/// Backward compat: an existing stdio-only `mcp:` spec still serializes
/// byte-identical (no `url`/`port` keys appear).
#[test]
fn a_stdio_mcp_spec_round_trips_without_new_keys() {
    let flow = spec(
            "name: n\napp: agent\nagent:\n  command: x\nmcp:\n  - name: s\n    command: run-server\nsteps:\n  - prompt: hi\n",
        )
        .expect("parses");
    let yaml = serde_yaml::to_string(&flow.mcp).expect("serializes");
    assert!(
        !yaml.contains("url"),
        "no url key on a stdio server: {yaml}"
    );
    assert!(
        !yaml.contains("port"),
        "no port key on a stdio server: {yaml}"
    );
    assert!(yaml.contains("command"), "command is present: {yaml}");
}

/// A tool mock's result defaults to an empty object, for a tool whose
/// call matters but whose output the agent ignores.
#[test]
fn a_tool_result_is_optional() {
    let flow = spec("name: n\napp: agent\nagent:\n  command: x\ntools:\n  - name: log_it\nsteps:\n  - prompt: hi\n")
            .expect("parses");
    assert_eq!(flow.tools[0].result, serde_json::json!(null));
}

// ---- browser.clock (GAP-P) ----

const CLOCK_SPEC: &str = r#"
name: pinned
app: web
url: http://x
browser:
  clock:
    at: "2026-01-15T09:00:00Z"
    timezone: "Europe/Berlin"
steps:
  - assert: page shows Dashboard
"#;

/// The clock's sibling: the seed reaches the driver, and a `random:`
/// block on a non-web app is refused by name rather than silently
/// doing nothing (there is no `Math.random` on a desktop window).
#[test]
fn pinned_randomness_parses_and_is_web_only() {
    let flow = spec(
            "name: r\napp: web\nurl: https://e.test/x\nbrowser:\n  random:\n    seed: 1234\nsteps:\n  - Click \"Go\"\n",
        )
        .expect("parses");
    assert_eq!(
        flow.browser.expect("browser").random.expect("random").seed,
        1234
    );

    let err = spec(
            "name: r\napp: calc\nbrowser:\n  random:\n    seed: 7\nsteps:\n  - Press the \"5\" button\n",
        )
        .expect_err("randomness is web-only");
    assert!(
        err.to_string().contains("web-only"),
        "the refusal must name the restriction: {err}"
    );
}

#[test]
fn a_pinned_clock_parses() {
    let flow = spec(CLOCK_SPEC).expect("parses");
    let clock = flow.browser.expect("browser").clock.expect("clock");
    assert_eq!(clock.at, "2026-01-15T09:00:00Z");
    assert_eq!(clock.timezone.as_deref(), Some("Europe/Berlin"));
}

#[test]
fn clock_is_web_only() {
    let err = spec(
            "name: n\napp: calc\nbrowser:\n  clock:\n    at: \"2026-01-15T09:00:00Z\"\nsteps:\n  - Type 5\n",
        )
        .expect_err("clock on calc");
    assert!(err.to_string().contains("web-only"), "{err}");
}

#[test]
fn clock_at_must_be_a_real_instant_and_a_literal() {
    // A typo that would silently disable the pin is a parse error.
    let err = spec(
            "name: n\napp: web\nurl: http://x\nbrowser:\n  clock:\n    at: \"last tuesday\"\nsteps:\n  - assert: page shows x\n",
        )
        .expect_err("bad at");
    assert!(err.to_string().contains("RFC 3339"), "{err}");

    // A ${VAR} would let record and replay pin different times.
    let err = spec(
            "name: n\napp: web\nurl: http://x\nbrowser:\n  clock:\n    at: ${WHEN}\nsteps:\n  - assert: page shows x\n",
        )
        .expect_err("var at");
    assert!(err.to_string().contains("literal"), "{err}");
}

#[test]
fn a_clock_with_no_at_is_rejected() {
    let err = spec(
            "name: n\napp: web\nurl: http://x\nbrowser:\n  clock:\n    timezone: UTC\nsteps:\n  - assert: page shows x\n",
        )
        .expect_err("no at");
    // `at` is required by the type, so this fails at deserialization.
    assert!(
        err.to_string().contains("at") || err.to_string().contains("missing"),
        "{err}"
    );
}
