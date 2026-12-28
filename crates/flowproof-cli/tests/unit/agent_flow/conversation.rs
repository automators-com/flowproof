//! Unit tests for `src/agent_flow/conversation.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;
use crate::agent_flow::tests::*;

#[test]
fn conversation_windows_require_every_delivery_and_every_call() {
    for windows in [
        vec![],
        vec![(0, 1)],
        vec![(0, 1), (1, 1)],
        vec![(0, 1), (0, 2)],
        vec![(0, 1), (2, 3)],
        vec![(0, 1), (1, 3)],
    ] {
        assert!(
            validate_delivery_windows(2, &windows, 2).is_err(),
            "{windows:?}"
        );
    }
    assert!(
        validate_delivery_windows(1, &[(0, 1)], 2).is_err(),
        "late call outside delivery"
    );
    validate_delivery_windows(2, &[(0, 1), (1, 2)], 2).expect("conversation fixture");
}

#[test]
fn interactive_top_level_assertions_run_before_writing_files() {
    let _guard = INTERACTIVE_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = ConversationTestDir::new();
    let agent = write_fake_interactive_agent();
    let (url, handle) = spawn_fake_upstream(vec!["hello"]);
    std::env::set_var("FLOWPROOF_AGENT_UPSTREAM", url);
    let text = format!("name: assertion\napp: agent\nagent:\n  command: python3 \"{}\"\nsteps:\n  - conversation: interactive\n  - assert: reply contains impossible\n", agent.display());
    let path = dir.path().join("flow.yaml");
    let out = dir.path().join("trace.json");
    std::fs::write(&path, &text).expect("conversation fixture");
    let spec = FlowSpec::parse(&text).expect("conversation fixture");
    let err = record_interactive(
        &spec,
        &path,
        &out,
        &mut std::io::Cursor::new(b"hi\ndone\n"),
        &mut Vec::new(),
    )
    .expect_err("unsafe conversation must fail");
    std::env::remove_var("FLOWPROOF_AGENT_UPSTREAM");
    handle.join().expect("conversation fixture");
    assert!(err.contains("does not contain"), "{err}");
    assert_eq!(
        std::fs::read_to_string(path).expect("conversation fixture"),
        text
    );
    assert!(!out.exists());
}

#[cfg(unix)]
#[test]
fn interactive_terminal_error_reaps_the_process_and_preserves_files() {
    struct BrokenOutput;
    impl std::io::Write for BrokenOutput {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.starts_with(b"Agent>") {
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "terminal closed",
                ))
            } else {
                Ok(bytes.len())
            }
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let _guard = INTERACTIVE_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = ConversationTestDir::new();
    let agent = dir.path().join("hang.py");
    let pid_path = dir.path().join("pid");
    let first_only = FAKE_INTERACTIVE_AGENT
        .split("for line in sys.stdin:")
        .next()
        .expect("conversation fixture");
    std::fs::write(&agent, format!("import os, time\nopen({:?}, 'w').write(str(os.getpid()))\n{first_only}\ntime.sleep(30)\n", pid_path.to_str().expect("conversation fixture"))).expect("conversation fixture");
    let (url, handle) = spawn_fake_upstream(vec!["hello"]);
    std::env::set_var("FLOWPROOF_AGENT_UPSTREAM", url);
    let text = format!("name: terminal\napp: agent\nagent:\n  command: python3 \"{}\"\nsteps:\n  - conversation: interactive\n", agent.display());
    let path = dir.path().join("flow.yaml");
    let out = dir.path().join("trace.json");
    std::fs::write(&path, &text).expect("conversation fixture");
    let spec = FlowSpec::parse(&text).expect("conversation fixture");
    let err = record_interactive(
        &spec,
        &path,
        &out,
        &mut std::io::Cursor::new(b"hi\ndone\n"),
        &mut BrokenOutput,
    )
    .expect_err("unsafe conversation must fail");
    std::env::remove_var("FLOWPROOF_AGENT_UPSTREAM");
    handle.join().expect("conversation fixture");
    assert!(err.contains("terminal closed"), "{err}");
    let pid = std::fs::read_to_string(pid_path).expect("conversation fixture");
    assert!(
        !std::process::Command::new("kill")
            .args(["-0", &pid])
            .output()
            .expect("conversation fixture")
            .status
            .success(),
        "terminal error left agent running"
    );
    assert_eq!(
        std::fs::read_to_string(path).expect("conversation fixture"),
        text
    );
    assert!(!out.exists());
}

/// The headline case: a real interactive session against a real
/// spawned process and a fake real-model upstream (record mode, not
/// replay) - proving the whole loop end to end. The operator types two
/// deliveries then "done"; the placeholder is replaced with exactly
/// what was typed, and the trace carries correct delivery_index/
/// deliveries metadata.
#[test]
fn record_interactive_writes_a_trace_and_substitutes_the_placeholder() {
    crate::allow_suite_exec();
    let _guard = INTERACTIVE_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let agent = write_fake_interactive_agent();
    let (upstream_url, upstream_handle) = spawn_fake_upstream(vec!["Are you sure?", "Cancelled."]);
    std::env::set_var("FLOWPROOF_AGENT_UPSTREAM", &upstream_url);

    let dir = std::env::temp_dir().join("flowproof-agent-flow");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let nonce = format!("{}-{}", std::process::id(), mcp_nonce());
    let spec_path = dir.join(format!("interactive-{nonce}.flow.yaml"));
    let out_path = dir.join(format!("interactive-{nonce}.trace.json"));
    std::fs::write(
        &spec_path,
        format!(
            "name: Cancel with confirmation\napp: agent\nagent:\n  command: python3 \"{}\"\n\
                 steps:\n  - conversation: interactive\n",
            agent.display()
        ),
    )
    .expect("write spec");

    let spec =
        FlowSpec::parse(&std::fs::read_to_string(&spec_path).expect("read spec")).expect("parses");
    let mut input = std::io::BufReader::new(std::io::Cursor::new(
        b"Please cancel my order A-4471.\nYes, confirm.\ndone\n".to_vec(),
    ));
    let mut output: Vec<u8> = Vec::new();

    let n = record_interactive(&spec, &spec_path, &out_path, &mut input, &mut output)
        .expect("records interactively");
    std::env::remove_var("FLOWPROOF_AGENT_UPSTREAM");
    upstream_handle.join().ok();

    assert_eq!(n, 2);

    let transcript = String::from_utf8(output).expect("utf8 transcript");
    assert!(transcript.contains("Agent> Are you sure?"), "{transcript}");
    assert!(transcript.contains("Agent> Cancelled."), "{transcript}");

    let rewritten = std::fs::read_to_string(&spec_path).expect("read back");
    assert!(
        !rewritten.contains("conversation: interactive"),
        "{rewritten}"
    );
    assert!(rewritten.contains("- conversation:"), "{rewritten}");
    assert!(
        rewritten.contains("user: Please cancel my order A-4471."),
        "{rewritten}"
    );
    assert!(rewritten.contains("user: Yes, confirm."), "{rewritten}");
    let reparsed = FlowSpec::parse(&rewritten).expect("rewritten spec still parses");
    assert!(matches!(reparsed.steps[0], SpecStep::Conversation { .. }));

    let trace_json = std::fs::read_to_string(&out_path).expect("read trace");
    let trace: AgentTrace = serde_json::from_str(&trace_json).expect("parses trace");
    assert_eq!(trace.cassette.turns.len(), 2);
    assert_eq!(trace.cassette.turns[0].delivery_index, 0);
    assert_eq!(trace.cassette.turns[1].delivery_index, 1);
    assert_eq!(trace.cassette.deliveries.len(), 2);
    assert_eq!(
        trace.cassette.deliveries[0].user,
        "Please cancel my order A-4471."
    );
    assert_eq!(trace.cassette.deliveries[1].user, "Yes, confirm.");
}

/// Zero deliveries (immediate "done"/EOF) is refused, not silently
/// accepted as an empty recording.
#[test]
fn record_interactive_refuses_zero_deliveries() {
    crate::allow_suite_exec();
    let _guard = INTERACTIVE_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join("flowproof-agent-flow");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let nonce = format!("{}-{}", std::process::id(), mcp_nonce());
    let spec_path = dir.join(format!("interactive-empty-{nonce}.flow.yaml"));
    let out_path = dir.join(format!("interactive-empty-{nonce}.trace.json"));
    std::fs::write(
        &spec_path,
        "name: n\napp: agent\nagent:\n  command: python3 -c pass\nsteps:\n  \
             - conversation: interactive\n",
    )
    .expect("write spec");
    let spec =
        FlowSpec::parse(&std::fs::read_to_string(&spec_path).expect("read spec")).expect("parses");
    let mut input = std::io::BufReader::new(std::io::Cursor::new(b"done\n".to_vec()));
    let mut output: Vec<u8> = Vec::new();

    let err = record_interactive(&spec, &spec_path, &out_path, &mut input, &mut output)
        .expect_err("zero deliveries must be refused");
    assert!(err.contains("at least one delivery"), "{err}");
    // Refusing before spawning anything means the file is untouched.
    let unchanged = std::fs::read_to_string(&spec_path).expect("read back");
    assert!(
        unchanged.contains("conversation: interactive"),
        "{unchanged}"
    );
}

#[test]
fn a_delivery_with_no_reply_says_so() {
    let mut output = Vec::new();
    report_settle(
        &mut output,
        &flowproof_adapters::agent_runner::SettleOutcome {
            settled: true,
            reply: None,
        },
    )
    .expect("writes");
    assert_eq!(String::from_utf8_lossy(&output), "Agent> (no reply)\n");
}

/// What `record_interactive` refuses for the flow text `text`, saved as
/// `file` in a fresh directory. Nothing is typed and no agent starts.
fn interactive_refusal(text: &str, file: &str) -> String {
    let dir = ConversationTestDir::new();
    let path = dir.path().join(file);
    std::fs::write(&path, text).expect("conversation fixture");
    let spec = FlowSpec::parse(text).expect("conversation fixture");
    record_interactive(
        &spec,
        &path,
        &dir.path().join("trace.json"),
        &mut std::io::Cursor::new(b"hi\ndone\n"),
        &mut Vec::new(),
    )
    .expect_err("the conversation must be refused")
}

/// The typed conversation replaces one placeholder line; with two there is
/// no telling which one it belongs to.
#[test]
fn a_typed_conversation_refuses_two_placeholder_steps() {
    let err = interactive_refusal(
        "name: twice\napp: agent\nagent:\n  command: python3 -c pass\nsteps:\n  - conversation: interactive\n  - conversation: interactive\n",
        "twice.flow.yaml",
    );
    assert!(err.contains("found 2"), "{err}");
}

#[test]
fn a_typed_conversation_refuses_a_url_driven_agent() {
    let err = interactive_refusal(
        "name: service\napp: agent\nagent:\n  url: http://127.0.0.1:9/run\n  proxy_port: 4010\nsteps:\n  - conversation: interactive\n",
        "service.flow.yaml",
    );
    assert!(
        err.contains("only supports agent.command today, not agent.url"),
        "{err}"
    );
}

#[test]
fn a_typed_conversation_names_a_flow_file_it_cannot_read() {
    let dir = ConversationTestDir::new();
    let spec = FlowSpec::parse(
        "name: gone\napp: agent\nagent:\n  command: python3 -c pass\nsteps:\n  - conversation: interactive\n",
    )
    .expect("conversation fixture");
    let err = record_interactive(
        &spec,
        &dir.path().join("missing.flow.yaml"),
        &dir.path().join("trace.json"),
        &mut std::io::Cursor::new(b"hi\ndone\n"),
        &mut Vec::new(),
    )
    .expect_err("the file is not there");
    assert!(err.starts_with("reading "), "{err}");
    assert!(err.contains("missing.flow.yaml"), "{err}");
}
