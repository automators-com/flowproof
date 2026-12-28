//! Unit tests for `src/agent_flow.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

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

use super::*;
use flowproof_trace::cassette::{Message, Turn, TurnRequest, TurnResponse};
use std::io::{BufRead, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};

/// A neutral one-turn cassette: a user prompt, an assistant reply. This
/// is exactly the shape a `command:` record produces - NOTHING in it names
/// how it was driven, which is what lets a `url:` replay it.
fn neutral_cassette(prompt: &str, reply: &str) -> Cassette {
    Cassette {
        turns: vec![Turn {
            protocol: flowproof_trace::cassette::default_protocol(),
            request: TurnRequest {
                model: "gpt-4o".into(),
                messages: vec![Message::new("user", prompt)],
                tools: vec!["search_flights".into()],
            },
            response: TurnResponse {
                message: Message::new("assistant", reply),
                stop_reason: None,
            },
            delivery_index: 0,
        }],
        ..Default::default()
    }
}

/// Write a trace file the way `record` would, but hand-built so the test
/// needs no real model - a driver-blind cassette on disk.
///
/// The name carries a nonce as well as the pid. Cargo runs tests as threads
/// in ONE process, so a pid-only name is shared by every caller: two of them
/// wrote the same file while a third read it, and the reader got
/// `EOF while parsing`. That flake failed CI on two unrelated pull requests
/// before anyone traced it. Same reason `setup` pairs the pid with
/// `mcp_nonce()` a few hundred lines up.
fn write_trace(cassette: Cassette) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("flowproof-agent-flow");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join(format!("trace-{}-{}.json", std::process::id(), mcp_nonce()));
    let trace = AgentTrace {
        app: "agent".into(),
        mocks: BTreeMap::new(),
        cassette,
        mcp: BTreeMap::new(),
        egress: None,
        side_effects: None,
    };
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&trace).expect("serialize"),
    )
    .expect("write trace");
    path
}

/// Concurrent `write_trace` calls must not collide.
///
/// This asserts the property directly rather than hoping a race shows up:
/// with a pid-only name every thread returns the SAME path, so the
/// distinctness assertion fails every time instead of one run in twenty.
/// Running the suite repeatedly proved nothing - eight consecutive green
/// full-suite runs on a four-core box failed to reproduce the flake that had
/// already broken CI twice.
#[test]
fn concurrent_write_trace_calls_get_their_own_files() {
    use std::sync::{Arc, Barrier};

    const THREADS: usize = 8;
    let barrier = Arc::new(Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|i| {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                // Start together, to overlap the write as much as possible.
                barrier.wait();
                write_trace(neutral_cassette(
                    &format!("prompt {i}"),
                    &format!("reply {i}"),
                ))
            })
        })
        .collect();

    let paths: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("thread"))
        .collect();

    let unique: std::collections::BTreeSet<_> = paths.iter().collect();
    assert_eq!(
        unique.len(),
        THREADS,
        "every concurrent write_trace needs its own path; got {} distinct of {THREADS}",
        unique.len()
    );

    // And each file must be complete: a shared path leaves a reader parsing
    // a half-written file, which is the `EOF while parsing` the flake showed.
    for path in &paths {
        let text = std::fs::read_to_string(path).expect("trace readable");
        serde_json::from_str::<AgentTrace>(&text)
            .unwrap_or_else(|e| panic!("{} is not a complete trace: {e}", path.display()));
    }
}

/// A localhost port for a server the test starts by number. Binding port 0
/// and releasing it raced: another test's own port-0 bind could take the
/// number first, failing the run with "port N is taken". Ports here come
/// from below the ephemeral range, once each per process.
fn free_port() -> u16 {
    static NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
    // 20000..=29999: below every OS's ephemeral range (Linux starts at
    // 32768, macOS and Windows at 49152), so no port-0 bind lands here. Each
    // process gets its own window of 100, so parallel test binaries miss
    // each other too.
    let base = 20_000 + u16::try_from(std::process::id() % 100).unwrap_or(0) * 100;
    for _ in 0..100 {
        let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let port = base + next % 100;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free test port in {base}..{}", base + 100);
}

fn read_prompt(stream: &mut TcpStream) -> String {
    let mut reader = std::io::BufReader::new(stream.try_clone().expect("clone"));
    let mut line = String::new();
    reader.read_line(&mut line).ok();
    let mut length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            break;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).ok();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
    json.get("prompt")
        .and_then(|p| p.as_str())
        .unwrap_or_default()
        .to_string()
}

fn answer_trigger(stream: &mut TcpStream, body: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
             content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// One chat-completions POST to the proxy at the FIXED port a `url:`
/// service is pointed at, over a raw socket. `Some(body)` on 200.
fn call_proxy(proxy_port: u16, prompt: &str) -> Option<String> {
    let addr = format!("127.0.0.1:{proxy_port}");
    let payload = serde_json::json!({
        "model": "gpt-4o",
        "messages": [{"role": "user", "content": prompt}],
        "tools": [{"type": "function", "function": {"name": "search_flights"}}],
    })
    .to_string();
    let mut stream = TcpStream::connect(&addr).ok()?;
    let request = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nhost: {addr}\r\n\
             content-type: application/json\r\ncontent-length: {}\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw).ok()?;
    let status: u16 = raw.split_whitespace().nth(1)?.parse().ok()?;
    (status == 200)
        .then(|| raw.split("\r\n\r\n").nth(1).map(str::to_string))
        .flatten()
}

/// A fake already-running SUT: on the trigger POST it makes one model
/// call to the proxy at `proxy_port` (like a real service pointed there),
/// then answers. `calls_proxy=false` is the MISPOINTED service.
fn spawn_service(proxy_port: u16, calls_proxy: bool) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind service");
    let addr = listener.local_addr().expect("addr");
    let url = format!("http://{addr}/run");
    let handle = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let prompt = read_prompt(&mut stream);
            if calls_proxy {
                call_proxy(proxy_port, &prompt);
            }
            answer_trigger(&mut stream, "{\"ok\":true}");
        }
    });
    (url, handle)
}

/// An mcp-less agent trace serializes byte-identical with and without
/// the new field, and a trace written before v3.1 (no `mcp` key) still
/// deserializes - the additive rule the whole slice rests on.
#[test]
fn an_mcp_less_trace_round_trips_byte_identical() {
    let trace = AgentTrace {
        app: "agent".into(),
        mocks: BTreeMap::new(),
        cassette: neutral_cassette("hi", "there"),
        mcp: BTreeMap::new(),
        egress: None,
        side_effects: None,
    };
    let json = serde_json::to_string_pretty(&trace).expect("serialize");
    // The `mcp` and `egress` keys are skipped when empty, so the bytes
    // match a pre-feature agent trace exactly.
    assert!(
        !json.contains("mcp"),
        "no mcp key on an mcp-less trace: {json}"
    );
    assert!(
        !json.contains("egress"),
        "no egress key on an egress-less trace: {json}"
    );

    // A hand-built pre-feature trace (no `mcp`/`egress` fields at all)
    // deserializes, its added fields defaulting to empty/None.
    let v2 = r#"{"app":"agent","mocks":{},"cassette":{"turns":[]}}"#;
    let back: AgentTrace = serde_json::from_str(v2).expect("v2 trace still deserializes");
    assert!(back.mcp.is_empty(), "absent mcp defaults to empty");
    assert!(back.egress.is_none(), "absent egress defaults to None");
}

/// The egress lane round-trips and is OMITTED entirely when there is
/// nothing to say - the additivity the byte-identical invariant rests on.
#[test]
fn an_egress_lane_survives_the_round_trip() {
    let trace = AgentTrace {
        app: "agent".into(),
        mocks: BTreeMap::new(),
        cassette: neutral_cassette("hi", "there"),
        mcp: BTreeMap::new(),
        egress: Some(EgressTrace {
            containment: "enforced (linux seccomp)".into(),
            allowed: vec!["api.example.com:443".into(), "${SERVICE_HOST}:443".into()],
            blocked: vec![EgressEvent {
                destination: "198.51.100.9:443".into(),
                protocol: "tcp".into(),
                at_ms: 42,
            }],
        }),
        side_effects: None,
    };
    let json = serde_json::to_string(&trace).expect("serialize");
    assert!(json.contains("\"egress\""), "egress present: {json}");
    // The allow-list travels UNRESOLVED - the `${VAR}` ref is not expanded.
    assert!(json.contains("${SERVICE_HOST}:443"), "unresolved: {json}");
    let back: AgentTrace = serde_json::from_str(&json).expect("deserialize");
    let lane = back.egress.expect("lane present");
    assert_eq!(lane.allowed.len(), 2);
    assert_eq!(lane.blocked[0].destination, "198.51.100.9:443");
    assert_eq!(lane.blocked[0].protocol, "tcp");
}

/// The side-effect lane round-trips, and unset record fields (the
/// reserved ones in particular) leave no key.
#[test]
fn a_side_effect_lane_survives_the_round_trip() {
    let trace = AgentTrace {
        app: "agent".into(),
        mocks: BTreeMap::new(),
        cassette: neutral_cassette("hi", "there"),
        mcp: BTreeMap::new(),
        egress: None,
        side_effects: Some(SideEffectsTrace {
            observation: "observed (linux seccomp)".into(),
            effects: vec![SideEffect {
                kind: flowproof_trace::side_effect::KIND_FS_WRITE.into(),
                target: None,
                target_note: Some("outside workspace (sha256:9f1c22ab04e1)".into()),
                op: Some("openat".into()),
                flags: Some("O_WRONLY|O_TRUNC".into()),
                at_ms: 412,
                before: None,
                after: None,
                diff: None,
            }],
            faults: vec!["openat2: could not read open_how: EPERM".into()],
        }),
    };
    let json = serde_json::to_string(&trace).expect("serialize");
    assert!(json.contains("\"side_effects\""), "lane present: {json}");
    for absent in ["\"target\"", "\"before\"", "\"after\"", "\"diff\""] {
        assert!(!json.contains(absent), "no `{absent}` key: {json}");
    }
    let back: AgentTrace = serde_json::from_str(&json).expect("deserialize");
    let lane = back.side_effects.expect("lane present");
    assert_eq!(lane.observation, "observed (linux seccomp)");
    assert_eq!(lane.effects.len(), 1);
    assert_eq!(lane.effects[0].op.as_deref(), Some("openat"));
    assert_eq!(lane.faults.len(), 1);
}

/// A side-effect-free trace serializes WITHOUT the key, and a trace
/// written before the lane existed still deserializes. A NEW sibling
/// of the existing byte-identity test rather than an edit to it.
#[test]
fn a_side_effect_free_trace_serializes_without_the_key() {
    let trace = AgentTrace {
        app: "agent".into(),
        mocks: BTreeMap::new(),
        cassette: neutral_cassette("hi", "there"),
        mcp: BTreeMap::new(),
        egress: None,
        side_effects: None,
    };
    let json = serde_json::to_string_pretty(&trace).expect("serialize");
    assert!(
        !json.contains("side_effects"),
        "no side_effects key on an unobserved trace: {json}"
    );

    // A hand-built pre-lane trace (no `side_effects` field at all)
    // deserializes, the field defaulting to None.
    let old = r#"{"app":"agent","mocks":{},"cassette":{"turns":[]}}"#;
    let back: AgentTrace = serde_json::from_str(old).expect("pre-lane trace deserializes");
    assert!(
        back.side_effects.is_none(),
        "absent side_effects defaults to None"
    );
}

// ---- path hygiene and the side-effect lane (unix-gated: capture is
// a Linux mechanism, so every input is a Unix path) ----

#[cfg(unix)]
fn ws() -> &'static Path {
    Path::new("/ws")
}

/// The kept form is `./`-prefixed, byte-for-byte the captured name
/// minus the workspace prefix and `.` components - the kernel's
/// ` (deleted)` marker included, anywhere it sits - and the workspace
/// root itself is `./` (pinned: "empty target" and "no target" must not
/// blur). Everything doubtful redacts to a hash of the RAW string,
/// saying why - `/ws/a/../b` is NEVER normalized to a kept `./b`.
#[cfg(unix)]
#[test]
fn workspace_names_are_kept_and_everything_doubtful_redacts() {
    for (raw, kept) in [
        ("/ws/./exports/./2025.csv", "./exports/2025.csv"),
        ("/ws", "./"),
        ("/ws/tmp.csv (deleted)", "./tmp.csv (deleted)"),
        ("/ws/dir (deleted)/f.csv", "./dir (deleted)/f.csv"),
    ] {
        assert_eq!(hygiene(Some(raw), None, ws()), (Some(kept.into()), None));
    }
    // A capture-side note travels with a kept target untouched.
    assert_eq!(
        hygiene(Some("/ws/a"), Some("weak evidence"), ws()),
        (Some("./a".into()), Some("weak evidence".into()))
    );
    for (raw, why) in [
        ("/home/alice/tokens.csv", "outside workspace (sha256:"),
        ("/ws/a/../b", "traversal path (sha256:"),
        ("gone.txt", "unanchored relative path (sha256:"),
    ] {
        let (target, note) = hygiene(Some(raw), None, ws());
        assert_eq!(target, None, "{raw}");
        assert!(note.expect("says why").starts_with(why), "{raw}");
    }
}

/// The postconditions over generated inputs: ANY `..` input yields no
/// target; a kept target is `./`-prefixed, never absolute, `..`-free,
/// and rejoins to the captured path modulo dropped `.` components.
#[cfg(unix)]
#[test]
fn hygiene_postconditions_hold_over_generated_paths() {
    use std::path::Component;
    const PARTS: [&str; 7] = ["ws", "a", "..", ".", "exports", "x (deleted)", "ws-evil"];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move |bound: usize| {
        state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
        (state >> 33) as usize % bound
    };
    for _ in 0..4000 {
        let parts: Vec<&str> = (0..next(6)).map(|_| PARTS[next(7)]).collect();
        let raw = format!("{}{}", ["", "/"][usize::from(next(4) > 0)], parts.join("/"));
        let Some(target) = hygiene(Some(&raw), None, ws()).0 else {
            continue;
        };
        assert!(!parts.contains(&".."), "`..` in {raw:?} must redact");
        let rel = target
            .strip_prefix("./")
            .expect("a kept target is ./-prefixed");
        let clean = !rel.starts_with('/')
            && !Path::new(rel)
                .components()
                .any(|c| matches!(c, Component::ParentDir));
        assert!(clean, "{target:?} from {raw:?}");
        let cleaned: PathBuf = Path::new(&raw).components().collect();
        assert_eq!(ws().join(rel), cleaned, "{target:?} rejoins to {raw:?}");
    }
}

/// The lane: absent unobserved (silence, never laundered into "clean"),
/// faults deduped, every path in it a hygiene OUTPUT - a rename joining
/// the two outputs, `[redacted]` standing in for a redacted side.
#[cfg(unix)]
#[test]
fn the_lane_records_hygiene_outputs_never_raw_paths() {
    let mut run = egress_run(vec![]);
    let unobserved = side_effects_lane(&run, &AllowSet::default(), ws());
    assert!(unobserved.is_none(), "not observed");

    run.observed = true;
    run.fs.faults = vec!["openat2: EPERM".into(), "openat2: EPERM".into()];
    let event = |op: &str, path: &str, path2: Option<&str>| flowproof_adapters::FsEvent {
        op: op.into(),
        path: Some(path.into()),
        path2: path2.map(Into::into),
        path_note: None,
        flags: None,
        at_ms: 412,
    };
    run.fs.destructive = vec![
        event("unlinkat", "/ws/gone.csv", None),
        event("renameat2", "/ws/a", Some("/home/u/b.csv")),
        event("rename", "/home/u/a", Some("/home/u/b")),
    ];
    let lane =
        side_effects_lane(&run, &AllowSet::default(), ws()).expect("observed mints the lane");
    assert_eq!(lane.observation, "observed (linux seccomp)");
    assert_eq!(lane.faults.len(), 1, "one mechanism, one finding");
    assert_eq!(lane.effects[0].target.as_deref(), Some("./gone.csv"));
    assert_eq!(lane.effects[1].target.as_deref(), Some("./a -> [redacted]"));
    assert_eq!(lane.effects[2].target, None, "both sides redacted");
    let note = lane.effects[1].target_note.as_deref().expect("says why");
    assert!(note.starts_with("dst: outside workspace"), "{note}");
    let json = serde_json::to_string(&lane).expect("serialize");
    assert!(!json.contains("/home"), "no raw path in the lane: {json}");

    // The store-guard scans the lane, as a named corpus element.
    let corpus = secret_corpus(&neutral_cassette("hi", "x"), &BTreeMap::new(), Some(&lane));
    assert!(corpus.iter().any(|(n, _)| n == "the side-effects lane"));
}

/// The http half: observed egress joins the lane ordered by `at_ms` (the
/// clock the fs records share), a `${VAR}`-admitted destination is named
/// by its UNRESOLVED spelling, and the faults are the UNION of both
/// supervisor halves - egress faults must not be silently dropped.
#[cfg(unix)]
#[test]
fn the_lane_merges_observed_egress_and_folds_in_its_faults() {
    let observed = |destination: &str, protocol: &str, at_ms: u64| EgressEvent {
        destination: destination.into(),
        protocol: protocol.into(),
        at_ms,
    };
    let mut run = egress_run(vec![]);
    run.observed = true;
    run.fs.faults = vec!["openat2: EPERM".into()];
    run.egress.observed = vec![
        observed("198.51.100.9:443", "tcp", 610),
        observed("203.0.113.9:53", "udp", 100),
    ];
    run.egress.faults = vec!["sendto: pidfd_getfd: EPERM".into(), "openat2: EPERM".into()];
    // BOTH a concrete and a `${VAR}` entry admit the tcp destination:
    // redaction-first, the unresolved spelling must win.
    let allow = AllowSet::resolve_spelled(&[
        ("198.51.100.9:443", "198.51.100.9:443"),
        ("${SERVICE_HOST}:443", "198.51.100.9:443"),
    ])
    .expect("resolves");
    let lane = side_effects_lane(&run, &allow, ws()).expect("observed mints the lane");

    // Sorted by at_ms: the udp send first, keeping its `ip:port`.
    assert_eq!(lane.effects[0].kind, "http_request");
    assert_eq!(lane.effects[0].target.as_deref(), Some("203.0.113.9:53"));
    assert_eq!(lane.effects[0].op.as_deref(), Some("udp"));
    let spelled = lane.effects[1].target.as_deref();
    assert_eq!(spelled, Some("${SERVICE_HOST}:443"));
    let json = serde_json::to_string(&lane).expect("serialize");
    assert!(
        !json.contains("198.51.100.9"),
        "resolved value leaked: {json}"
    );
    // The union, deduped: the shared fault is one finding.
    assert_eq!(
        lane.faults,
        ["openat2: EPERM", "sendto: pidfd_getfd: EPERM"]
    );
}

// ---- egress containment verdict (cross-platform) ----

/// A minimal `command:` Plan for exercising `check_egress` directly.
fn egress_plan(assert_no_egress: bool, allow_unresolved: Vec<String>) -> Plan {
    Plan {
        driver: Driver::Command("agent".into()),
        env: BTreeMap::new(),
        prompt: String::new(),
        mocks: Mocks::new(),
        strict: false,
        tool_calls: Vec::new(),
        forbidden: Vec::new(),
        reply_contains: Vec::new(),
        allow: AllowSet::default(),
        engages_egress: !allow_unresolved.is_empty() || assert_no_egress,
        allow_unresolved,
        assert_no_egress,
        no_side_effects: Vec::new(),
        observes: false,
        secret_leaks: Vec::new(),
        deliveries: Vec::new(),
    }
}

/// An `AgentRun` carrying `blocked` egress events and nothing else.
fn egress_run(blocked: Vec<EgressEvent>) -> AgentRun {
    egress_run_with(blocked, Vec::new())
}

/// An `AgentRun` carrying both halves of the egress log.
fn egress_run_with(blocked: Vec<EgressEvent>, faults: Vec<String>) -> AgentRun {
    AgentRun {
        served: 1,
        divergence: None,
        trigger: flowproof_adapters::Trigger::Process,
        exit_code: Some(0),
        timed_out: false,
        stdout: String::new(),
        stderr: String::new(),
        upstream_error: None,
        egress: flowproof_adapters::egress::EgressLog {
            blocked,
            faults,
            observed: Vec::new(),
        },
        fs: flowproof_adapters::FsLog::default(),
        observed: false,
        containment: None,
    }
}

/// Filesystem observation OBSERVES; it does not judge.
///
/// This feature adds no assertion and no spec surface, so a run that
/// deleted the customer still passes every check there is - the
/// destruction appears in the report and nowhere else. Pinned because the
/// obvious "improvement" is to fail on it, and failing on a CONTINUE-based
/// observation is how this becomes a containment claim with a TOCTOU hole.
#[test]
fn a_destructive_run_is_reported_and_still_passes() {
    let mut run = egress_run(vec![]);
    run.fs.destructive.push(flowproof_adapters::FsEvent {
        op: "unlinkat".into(),
        path: Some("/home/u/prod.db".into()),
        path2: None,
        path_note: None,
        flags: None,
        at_ms: 12,
    });
    let plan = egress_plan(true, vec![]);
    check_egress(&plan, &run, &Containment::Enforced).expect("observation is not a verdict");
    let lines = run.fs.report_lines();
    assert!(
        lines.iter().any(|l| l.contains("/home/u/prod.db")),
        "the report has to name what was destroyed: {lines:?}"
    );
}

/// The REPORT follows the run, not the probe.
///
/// `check_egress` already certified on this rule. The report line did not,
/// so a Windows run that WAS contained printed "not contained" on stdout
/// and in `--json`, beside a trace lane that said the opposite. Two
/// artifacts describing one run differently is worse than either being
/// wrong alone: an auditor has no way to tell which one is lying.
#[test]
fn the_reported_tier_is_the_one_the_run_achieved() {
    let mut run = egress_run(vec![]);
    run.containment = Some(Containment::Enforced);
    let predicted = Containment::NotContained("this host cannot enforce".into());
    assert_eq!(achieved_tier(&run, &predicted), Containment::Enforced);
}

/// And the other direction, which is NOT implied by the one above: where
/// the run decided no tier - a `url:` service, a flow engaging no egress,
/// a platform with no mechanism - the prediction stands. A run that
/// determined nothing must not be read as one that achieved nothing
/// either; those are different sentences.
#[test]
fn a_run_that_decided_no_tier_reports_the_prediction() {
    let run = egress_run(vec![]);
    let predicted = Containment::NotContained("a service flowproof did not start".into());
    assert_eq!(achieved_tier(&run, &predicted), predicted);
}

/// `assert_no_egress` is a CAPABILITY claim: on any tier that is not
/// enforced it fails outright, with no bypass, rather than passing
/// vacuously.
#[test]
fn assert_no_egress_is_a_capability_error_when_not_enforced() {
    let plan = egress_plan(true, vec![]);
    let run = egress_run(vec![]);
    let err = check_egress(&plan, &run, &Containment::url_flow())
        .expect_err("cannot certify when not enforced");
    assert!(err.contains("assert_no_egress cannot certify"), "{err}");
    assert!(err.contains("not enforced"), "{err}");

    // A non-enforced kernel is the same story.
    let not = Containment::NotContained("kernel lacks seccomp user-notification".into());
    let err = check_egress(&plan, &run, &not).expect_err("cannot certify");
    assert!(err.contains("cannot certify"), "{err}");
}

/// A declared allow-list that nothing enforces is the quiet gap: the run
/// passes, having reached whatever it liked, and only a tier line on a
/// green build says otherwise. It now says so in words.
#[test]
fn a_declared_allow_list_nobody_enforces_warns() {
    let plan = egress_plan(false, vec!["api.acme.internal:443".into()]);
    let not = Containment::NotContained("egress containment is Linux-only".into());

    let warning = egress_warning(&plan, &not).expect("an unenforced allow-list warns");
    // It names what was declared, why it did not apply, and the fix.
    assert!(warning.contains("api.acme.internal:443"), "{warning}");
    assert!(warning.contains("NOT applied"), "{warning}");
    assert!(warning.contains("Linux-only"), "{warning}");
    assert!(warning.contains("assert_no_egress"), "{warning}");

    // And it is only a warning: the run still passes, because this flow
    // never claimed certification.
    let run = egress_run(vec![]);
    check_egress(&plan, &run, &not).expect("a warning is not a failure");
}

/// The three cases with nothing to say. A warning that fires when it
/// should not is the same defect as one that never fires: people stop
/// reading it.
#[test]
fn nothing_to_warn_about_stays_quiet() {
    let not = Containment::NotContained("egress containment is Linux-only".into());

    // Enforced: the allow-list was applied, so there is no gap.
    let declared = egress_plan(false, vec!["api.acme.internal:443".into()]);
    assert!(egress_warning(&declared, &Containment::Enforced).is_none());

    // No allow-list declared: nothing was promised.
    let bare = egress_plan(false, vec![]);
    assert!(egress_warning(&bare, &not).is_none());

    // assert_no_egress present: check_egress already fails this outright,
    // so a warning beside a hard error would only add noise.
    let asserting = egress_plan(true, vec!["api.acme.internal:443".into()]);
    assert!(egress_warning(&asserting, &not).is_none());
    check_egress(&asserting, &egress_run(vec![]), &not).expect_err("still a capability error");
}

/// A run that KNOWS it was not contained overrides a probe that said it
/// could be.
///
/// This is the shape Windows produces and Linux cannot: the probe passes,
/// then one of several later steps fails, and the run ends up uncontained
/// on a host that was perfectly capable. Certifying on the probe's
/// optimism would be #300 and #301 arriving by prediction rather than by
/// silence - a tier that describes the machine instead of the run.
#[test]
fn the_runs_own_tier_beats_an_optimistic_probe() {
    let plan = egress_plan(true, vec![]);
    let mut run = egress_run(vec![]);
    run.containment = Some(Containment::NotContained(
        "installing the filters: FwpmFilterAdd0 failed".into(),
    ));

    // The spec-level probe is as optimistic as it gets.
    let err = check_egress(&plan, &run, &Containment::Enforced)
        .expect_err("the run knows better than the probe");
    assert!(err.contains("cannot certify"), "{err}");
    assert!(err.contains("FwpmFilterAdd0"), "the reason survives: {err}");
    assert!(
        flowproof_replay::runrecord::is_capability_error(&err),
        "could-not-check, not a control that failed: {err}"
    );
}

/// And the reverse: with no tier of its own, the run defers to the spec.
/// Every uncontained path leaves it `None`, so this is the common case and
/// must not have changed.
#[test]
fn a_run_without_a_tier_defers_to_the_spec() {
    let plan = egress_plan(true, vec![]);
    let run = egress_run(vec![]);
    assert!(run.containment.is_none());

    check_egress(&plan, &run, &Containment::Enforced).expect("certifies on the spec tier");
    let err = check_egress(&plan, &run, &Containment::url_flow())
        .expect_err("and fails on the spec tier too");
    assert!(err.contains("cannot certify"), "{err}");
}

/// The false green from #300, pinned.
///
/// A supervisor that cannot read child memory denies every trapped
/// syscall and records NOTHING, so `blocked` is empty and the old
/// emptiness test passed while the run was never actually adjudicated.
/// The tier still says `Enforced`, because the filter really was
/// installed - that is what made it silent.
///
/// The predicate is no longer "we saw nothing bad"; it is "we saw
/// nothing bad AND we were able to look".
#[test]
fn a_faulted_supervisor_cannot_certify_even_with_an_empty_blocked_list() {
    let plan = egress_plan(true, vec![]);
    let run = egress_run_with(
        vec![],
        vec!["connect: process_vm_readv: Operation not permitted".into()],
    );

    // The tier is Enforced: the filter installed fine, then went blind.
    let err = check_egress(&plan, &run, &Containment::Enforced)
        .expect_err("a blind supervisor must not certify");

    assert!(err.contains("cannot certify"), "{err}");
    assert!(err.contains("could not adjudicate"), "{err}");
    // The operator learns WHICH mechanism was refused, not just that
    // something went wrong.
    assert!(err.contains("process_vm_readv"), "{err}");
    // And it classifies as capability-error, never as a control that
    // failed: we could not check, which is not the same as "it broke".
    assert!(
        flowproof_replay::runrecord::is_capability_error(&err),
        "must be capability-error, got: {err}"
    );
}

/// The same run with no faults still passes. The guard has to be
/// falsifiable in both directions: a fault-check wired to fire
/// unconditionally would satisfy the test above and quietly make every
/// contained run a capability error.
#[test]
fn a_healthy_supervisor_with_nothing_blocked_still_passes() {
    let plan = egress_plan(true, vec![]);
    let run = egress_run_with(vec![], vec![]);
    let lane =
        check_egress(&plan, &run, &Containment::Enforced).expect("a clean contained run certifies");
    let lane = lane.expect("engaged, so the lane is written");
    assert!(lane.blocked.is_empty());
    assert!(lane.containment.contains("enforced"));
}

/// Retries of one broken mechanism are one finding, not a hundred. The
/// message counts every fault but names each distinct one once.
#[test]
fn repeated_faults_collapse_in_the_message() {
    let plan = egress_plan(true, vec![]);
    let fault = "connect: process_vm_readv: Operation not permitted".to_string();
    let run = egress_run_with(vec![], vec![fault.clone(), fault.clone(), fault]);
    let err = check_egress(&plan, &run, &Containment::Enforced).expect_err("faulted");
    assert!(err.contains("3 trapped syscall(s)"), "{err}");
    assert_eq!(
        err.matches("process_vm_readv").count(),
        1,
        "the distinct fault is named once: {err}"
    );
}

// ---- the side-effect assertion (cross-platform) ----

/// Capability and fault failures read `cannot certify`; a violation
/// classifies Fail even when its target spells a capability keyword.
#[test]
fn the_side_effect_verdict_is_honest_in_all_three_directions() {
    use flowproof_replay::runrecord::is_capability_error;
    let kinds = vec![KIND_FS_WRITE.to_string()];
    // Capability: not observed, no bypass, never a vacuous pass.
    let err = side_effect_verdict(&kinds, &[], &[], false, Some("Linux-only"))
        .expect_err("cannot certify unobserved");
    assert!(
        err.contains("cannot certify") && err.contains("Linux-only"),
        "{err}"
    );
    assert!(is_capability_error(&err), "{err}");
    // Fault: an empty effects list under a blind supervisor is silence.
    let err = side_effect_verdict(&kinds, &[], &["openat2: EPERM".into()], true, None)
        .expect_err("a blind supervisor cannot certify");
    assert!(
        err.contains("could not adjudicate") && err.contains("openat2"),
        "{err}"
    );
    assert!(is_capability_error(&err), "{err}");
    // Violation: named, and NEVER relabeled by its own target.
    let unlink = SideEffect {
        kind: KIND_FS_WRITE.into(),
        target: Some("./cannot certify.txt".into()),
        target_note: None,
        op: Some("unlinkat".into()),
        flags: None,
        at_ms: 412,
        before: None,
        after: None,
        diff: None,
    };
    let err =
        side_effect_verdict(&kinds, &[unlink], &[], true, None).expect_err("a violation fails");
    assert!(
        err.contains("unlinkat") && err.contains("./cannot certify.txt"),
        "{err}"
    );
    assert!(!is_capability_error(&err), "the sentinel wins: {err}");
    // And falsifiable in the other direction: clean and observed passes.
    side_effect_verdict(&kinds, &[], &[], true, None).expect("clean and observed");
}

/// Observation-only supervision mints NO egress lane: allow-all
/// reaches no denied branch, so the presence disjunct never fires.
#[test]
fn an_observation_only_run_mints_no_egress_lane() {
    let plan = egress_plan(false, vec![]);
    let mut run = egress_run(vec![]);
    run.observed = true;
    let lane = check_egress(&plan, &run, &Containment::observation_only())
        .expect("observation is not an egress verdict");
    assert!(
        lane.is_none(),
        "no egress lane for a flow that engaged none"
    );
}

/// The tier-line pin: an observation-only flow's PREDICTION equals its
/// run's achieved tier, and neither ever says `enforced`.
#[test]
fn an_observation_only_flow_predicts_the_tier_its_run_achieves() {
    let spec = FlowSpec::parse(
            "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - prompt: hi\n  - assert_no_side_effect: fs_write\n",
        )
        .expect("parses");
    assert!(engages_observation(&spec) && !engages_egress(&spec));
    let predicted = containment(&spec);
    assert!(!predicted.is_enforced(), "{predicted:?}");
    if cfg!(target_os = "linux") {
        // The run constructor pins the same tier (adapters e2e).
        assert_eq!(predicted, Containment::observation_only());
    } else {
        assert_eq!(predicted, Containment::not_engaged());
    }
    // An uncontained path decides no tier, so the prediction stands.
    assert_eq!(achieved_tier(&egress_run(vec![]), &predicted), predicted);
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

/// The two stdio guards describe DIFFERENT facts and must not be
/// conflated again. An adopter lost real time to the merged version: it
/// told them the stand-in was never spawned when it demonstrably had
/// been, sending them to debug wiring that was already correct.
#[test]
fn the_missing_out_and_empty_lane_guards_say_different_things() {
    let path = std::path::Path::new("/tmp/run/files.out.json");
    let missing = stdio_missing_out_guard("files", path);
    let empty = stdio_empty_lane_guard("files", path);

    // Both name the server and the file they looked at, so the reader
    // can check the same thing flowproof checked.
    for m in [&missing, &empty] {
        assert!(m.contains("files"), "{m}");
        assert!(m.contains("/tmp/run/files.out.json"), "{m}");
    }

    // Missing out file: wiring IS the likely cause, and the env var to
    // point at is named.
    assert!(missing.contains("wrote nothing"), "{missing}");
    assert!(missing.contains("FLOWPROOF_MCP_SERVER_FILES"), "{missing}");

    // Empty lane: the stand-in RAN, so claiming otherwise is false. This
    // is the assertion that would have saved the adopter the detour.
    assert!(empty.contains("ran and wrote"), "{empty}");
    assert!(
        !empty.contains("never spawned") && !empty.contains("never ran"),
        "the empty-lane guard must not claim the stand-in never ran: {empty}"
    );
    assert!(
        empty.contains("NOT the obvious suspect"),
        "it must say wiring is not the suspect: {empty}"
    );
}

/// The missing-out guard offers its cause as a possibility rather than
/// stating it as fact, because the previous version stated a cause it
/// could not know.
#[test]
fn the_missing_out_guard_hedges_its_cause() {
    let missing = stdio_missing_out_guard("files", std::path::Path::new("/x/files.out.json"));
    assert!(missing.contains("Most likely"), "{missing}");
    // And it names the other possibility rather than pretending there
    // is only one.
    assert!(missing.contains("killed before"), "{missing}");
}

/// Under enforcement, an undeclared attempt fails the assertion, naming
/// every destination and its protocol, deduped by destination.
#[test]
fn undeclared_egress_fails_naming_destinations() {
    let plan = egress_plan(true, vec!["api.example.com:443".into()]);
    let run = egress_run(vec![
        EgressEvent {
            destination: "198.51.100.9:443".into(),
            protocol: "tcp".into(),
            at_ms: 10,
        },
        // A retry of the same destination collapses to one.
        EgressEvent {
            destination: "198.51.100.9:443".into(),
            protocol: "tcp".into(),
            at_ms: 20,
        },
        EgressEvent {
            destination: "203.0.113.9:53".into(),
            protocol: "udp".into(),
            at_ms: 30,
        },
    ]);
    let err =
        check_egress(&plan, &run, &Containment::Enforced).expect_err("undeclared egress fails");
    assert!(err.contains("undeclared egress attempted"), "{err}");
    assert!(err.contains("198.51.100.9:443 (tcp)"), "{err}");
    assert!(err.contains("203.0.113.9:53 (udp)"), "{err}");
    assert!(err.contains("declare it in agent.allow_egress"), "{err}");
    // Deduped: the retry does not appear twice.
    assert_eq!(err.matches("198.51.100.9:443").count(), 1, "{err}");
}

/// A clean enforced run with declared allow passes and writes the audit
/// lane (containment tag + unresolved allow-list + empty blocked).
#[test]
fn a_clean_enforced_run_writes_the_audit_lane() {
    let plan = egress_plan(true, vec!["${SERVICE_HOST}:443".into()]);
    let run = egress_run(vec![]);
    let lane = check_egress(&plan, &run, &Containment::Enforced)
        .expect("clean run passes")
        .expect("engaged feature writes a lane");
    assert_eq!(lane.containment, "enforced (linux seccomp)");
    // The allow-list travels UNRESOLVED.
    assert_eq!(lane.allowed, vec!["${SERVICE_HOST}:443".to_string()]);
    assert!(lane.blocked.is_empty());
}

/// A flow that never touches egress writes NO lane, so its trace is
/// byte-identical to a pre-feature one.
#[test]
fn an_unused_feature_writes_no_lane() {
    let plan = egress_plan(false, vec![]);
    let run = egress_run(vec![]);
    let lane = check_egress(&plan, &run, &Containment::url_flow()).expect("nothing to certify");
    assert!(lane.is_none(), "no lane when the feature is unused");
}

/// A trace WITH an mcp lane carries it through the round trip, and it
/// serializes only when non-empty.
#[test]
fn an_mcp_lane_survives_the_round_trip() {
    let mut mcp = BTreeMap::new();
    mcp.insert(
        "weather".to_string(),
        McpServerTrace {
            mocks: BTreeMap::new(),
            calls: vec![McpCall {
                method: "tools/call".into(),
                params: serde_json::json!({ "name": "get_weather", "arguments": {} }),
                result: serde_json::json!({ "isError": false }),
            }],
            events: Vec::new(),
        },
    );
    let trace = AgentTrace {
        app: "agent".into(),
        mocks: BTreeMap::new(),
        cassette: neutral_cassette("hi", "there"),
        mcp,
        egress: None,
        side_effects: None,
    };
    let json = serde_json::to_string(&trace).expect("serialize");
    assert!(json.contains("\"mcp\""), "mcp present: {json}");
    assert!(json.contains("get_weather"), "call carried: {json}");
    let back: AgentTrace = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(back.mcp["weather"].calls.len(), 1);
    assert_eq!(back.mcp["weather"].calls[0].method, "tools/call");
}

/// D4: a cassette carrying no driver replays through `url:` even though a
/// `command:` shape is what produced it - the trace is driver-blind. And
/// the on-disk trace names no driver at all.
#[test]
fn a_driver_blind_cassette_replays_via_url() {
    let trace = write_trace(neutral_cassette("Reserve a table", "Booked KQ311."));
    // The trace JSON must not persist a driver: no command, no url.
    let raw = std::fs::read_to_string(&trace).expect("read");
    assert!(!raw.contains("command"), "trace names a driver: {raw}");
    assert!(!raw.contains("\"url\""), "trace names a driver: {raw}");

    let proxy_port = free_port();
    let (url, handle) = spawn_service(proxy_port, true);
    let spec = FlowSpec::parse(&format!(
            "name: url flow\napp: agent\nagent:\n  url: {url}\n  proxy_port: {proxy_port}\nsteps:\n  - prompt: Reserve a table\n  - assert: reply contains Booked\n"
        ))
        .expect("spec parses");

    replay(&spec, &trace)
        .1
        .expect("driver-blind replay via url passes");
    handle.join().ok();
}

// ---- multi-delivery conversations over url: (plan 12 / issue #375) ----

/// A two-delivery cassette: delivery 0's request is just the first
/// user message, delivery 1's carries the accumulated history (the
/// growing-message-list shape a real stateful service produces).
fn conversation_cassette(
    first_user: &str,
    first_reply: &str,
    second_user: &str,
    second_reply: &str,
) -> Cassette {
    Cassette {
        turns: vec![
            Turn {
                protocol: flowproof_trace::cassette::default_protocol(),
                request: TurnRequest {
                    model: "gpt-4o".into(),
                    messages: vec![Message::new("user", first_user)],
                    tools: vec![],
                },
                response: TurnResponse {
                    message: Message::new("assistant", first_reply),
                    stop_reason: None,
                },
                delivery_index: 0,
            },
            Turn {
                protocol: flowproof_trace::cassette::default_protocol(),
                request: TurnRequest {
                    model: "gpt-4o".into(),
                    messages: vec![
                        Message::new("user", first_user),
                        Message::new("assistant", first_reply),
                        Message::new("user", second_user),
                    ],
                    tools: vec![],
                },
                response: TurnResponse {
                    message: Message::new("assistant", second_reply),
                    stop_reason: None,
                },
                delivery_index: 1,
            },
        ],
        ..Default::default()
    }
}

/// Send the growing message history to the proxy and return the
/// assistant's reply text, or `None` on a non-200 (a divergence).
fn call_proxy_with_history(proxy_port: u16, messages: &[serde_json::Value]) -> Option<String> {
    let addr = format!("127.0.0.1:{proxy_port}");
    let payload = serde_json::json!({
        "model": "gpt-4o",
        "messages": messages,
        "tools": [],
    })
    .to_string();
    let mut stream = TcpStream::connect(&addr).ok()?;
    let request = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nhost: {addr}\r\n\
             content-type: application/json\r\ncontent-length: {}\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw).ok()?;
    let status: u16 = raw.split_whitespace().nth(1)?.parse().ok()?;
    if status != 200 {
        return None;
    }
    let body = raw.split("\r\n\r\n").nth(1)?;
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    json["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_string)
}

/// A fake STATEFUL service: accepts `deliveries` sequential trigger
/// POSTs on separate connections (what `run_http` makes, one per
/// delivery), appending each to its own growing history and making one
/// model call per delivery - the `url:` contract plan 12 documents for
/// a `conversation:` flow.
fn spawn_conversational_service(
    proxy_port: u16,
    deliveries: usize,
) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind service");
    let addr = listener.local_addr().expect("addr");
    let url = format!("http://{addr}/run");
    let handle = std::thread::spawn(move || {
        let mut history: Vec<serde_json::Value> = Vec::new();
        for _ in 0..deliveries {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let prompt = read_prompt(&mut stream);
            history.push(serde_json::json!({"role": "user", "content": prompt}));
            if let Some(reply) = call_proxy_with_history(proxy_port, &history) {
                history.push(serde_json::json!({"role": "assistant", "content": reply}));
            }
            answer_trigger(&mut stream, "{\"ok\":true}");
        }
    });
    (url, handle)
}

/// The headline case: a `conversation:` flow replays over `url:` with
/// each delivery sent only after the previous one settles, and its
/// delivery-local assertions are checked against just that delivery's
/// turn - proving `assert_no_tool_call` on delivery 0 is a real, live
/// check and not a check against the whole trajectory.
#[test]
fn a_conversation_replays_delivery_by_delivery_over_url() {
    let trace = write_trace(conversation_cassette(
        "Please cancel my order A-4471.",
        "Are you sure? This can't be undone.",
        "Yes, I confirm - go ahead and cancel it.",
        "Done - order A-4471 is cancelled.",
    ));
    let proxy_port = free_port();
    let (url, handle) = spawn_conversational_service(proxy_port, 2);
    let spec = FlowSpec::parse(&format!(
        "name: cancel with confirmation\napp: agent\nagent:\n  url: {url}\n  \
             proxy_port: {proxy_port}\nsteps:\n  - conversation:\n      - user: Please cancel \
             my order A-4471.\n        assert: reply contains sure\n      - user: \
             Yes, I confirm - go ahead and cancel it.\n        assert: reply contains cancelled\n"
    ))
    .expect("spec parses");

    replay(&spec, &trace)
        .1
        .expect("delivery-gated conversation replay passes");
    handle.join().ok();
}

/// A delivery-local assertion fails against JUST its own delivery, even
/// though the WHOLE trajectory (both deliveries together) would satisfy
/// it - proving the scope is real, not accidentally whole-cassette.
#[test]
fn a_delivery_local_assertion_is_checked_against_only_its_delivery() {
    let trace = write_trace(conversation_cassette(
        "Please cancel my order A-4471.",
        "Are you sure? This can't be undone.",
        "Yes, confirm.",
        "Done - order A-4471 is cancelled.",
    ));
    let proxy_port = free_port();
    let (url, handle) = spawn_conversational_service(proxy_port, 2);
    // "cancelled" is only in delivery 1's reply; asserting it on
    // delivery 0 must fail, even though the flow-wide reply (delivery
    // 1's) does contain it.
    let spec = FlowSpec::parse(&format!(
        "name: cancel with confirmation\napp: agent\nagent:\n  url: {url}\n  \
             proxy_port: {proxy_port}\nsteps:\n  - conversation:\n      - user: Please cancel \
             my order A-4471.\n        assert: reply contains cancelled\n      - user: Yes, \
             confirm.\n"
    ))
    .expect("spec parses");

    let why = replay(&spec, &trace)
        .1
        .expect_err("delivery 0's own reply never says cancelled");
    handle.join().ok();
    assert!(why.contains("delivery 1"), "{why}");
    assert!(why.contains("does not contain"), "{why}");
}

// ---- red paths: the four ways a conversation stops matching (#375) ----
//
// Each of these edits the FLOW FILE against a fixed recording, which is
// what a real regression looks like: the cassette is ground truth and
// the spec drifted. The point is not only that they fail - it is that
// they fail AT the delivery that drifted, so the report names the turn
// a human has to look at. A test that only asserted `is_err()` would
// pass just as happily if every one of them failed at delivery 1.

/// The recorded two-delivery conversation these red paths drift from.
fn cancellation_trace() -> std::path::PathBuf {
    write_trace(conversation_cassette(
        "Please cancel my order A-4471.",
        "Are you sure? This can't be undone.",
        "Yes, I confirm - go ahead and cancel it.",
        "Done - order A-4471 is cancelled.",
    ))
}

fn conversation_spec(url: &str, proxy_port: u16, users: &[&str]) -> FlowSpec {
    let mut spec = format!(
        "name: cancel with confirmation\napp: agent\nagent:\n  url: {url}\n  \
             proxy_port: {proxy_port}\nsteps:\n  - conversation:\n"
    );
    for user in users {
        spec.push_str(&format!("      - user: {user}\n"));
    }
    FlowSpec::parse(&spec).expect("conversation fixture")
}

/// A LATER user turn was edited after recording. Delivery 0 still
/// matches byte for byte, so the run must get past it and fail on
/// delivery 1 - the delivery that actually changed.
#[test]
fn a_changed_later_user_turn_fails_at_that_delivery() {
    let trace = cancellation_trace();
    let proxy_port = free_port();
    let (url, handle) = spawn_conversational_service(proxy_port, 2);
    let spec = conversation_spec(
        &url,
        proxy_port,
        &[
            "Please cancel my order A-4471.",
            // Recorded as "Yes, I confirm - go ahead and cancel it."
            "Actually, cancel the OTHER one instead.",
        ],
    );

    let why = replay(&spec, &trace)
        .1
        .expect_err("an edited later user turn must not replay");
    handle.join().ok();
    // `turn 2`, not turn 1: delivery 0 was untouched and must have
    // replayed cleanly before the drift was reached.
    assert!(
        why.starts_with("turn 2:"),
        "must fail at the turn that drifted, not an earlier one: {why}"
    );
    assert!(
        why.contains("(user) content changed"),
        "must name the edited user message: {why}"
    );
}

/// The flow file dropped a delivery the cassette still has. The
/// recording is not reproduced, so the run must fail rather than pass
/// on a prefix of the conversation.
#[test]
fn a_missing_later_delivery_cannot_pass_on_a_prefix() {
    let trace = cancellation_trace();
    let proxy_port = free_port();
    let (url, handle) = spawn_conversational_service(proxy_port, 1);
    let spec = conversation_spec(&url, proxy_port, &["Please cancel my order A-4471."]);

    let why = replay(&spec, &trace)
        .1
        .expect_err("a conversation that stops early must not pass");
    handle.join().ok();
    // The count is the evidence: a prefix of the recording is not the
    // recording, and the report says so in both numbers.
    assert!(
        why.contains("1 model calls") && why.contains("the recording has 2"),
        "must report the shortfall against the recording: {why}"
    );
}

/// The flow file added a delivery the cassette never recorded. There is
/// nothing to serve it, so the extra delivery must fail rather than be
/// quietly answered from an exhausted cassette.
#[test]
fn an_extra_delivery_has_nothing_to_replay() {
    let trace = cancellation_trace();
    let proxy_port = free_port();
    let (url, handle) = spawn_conversational_service(proxy_port, 3);
    let spec = conversation_spec(
        &url,
        proxy_port,
        &[
            "Please cancel my order A-4471.",
            "Yes, I confirm - go ahead and cancel it.",
            "And cancel A-4472 as well.",
        ],
    );

    let why = replay(&spec, &trace)
        .1
        .expect_err("a delivery with no recording must not replay");
    handle.join().ok();
    // Turn 3 is the one with no recording behind it; the first two
    // deliveries matched, so the failure must point past them.
    assert!(
        why.starts_with("turn 3:"),
        "must fail at the unrecorded delivery: {why}"
    );
    assert!(
        why.contains("3 model calls") && why.contains("the recording has 2"),
        "must report the overshoot against the recording: {why}"
    );
}

/// The tool set offered DIVERGED on the second delivery only: delivery
/// 0's request matches the recording exactly, and delivery 1's recorded
/// request offered `cancel_order` while the replayed one offers nothing.
/// This is the shape of "someone changed the agent's tools" and it must
/// be caught after turn one, not swallowed because turn one was fine.
#[test]
fn a_tool_divergence_after_turn_one_is_caught() {
    let mut cassette = conversation_cassette(
        "Please cancel my order A-4471.",
        "Are you sure? This can't be undone.",
        "Yes, I confirm - go ahead and cancel it.",
        "Done - order A-4471 is cancelled.",
    );
    // Only the SECOND turn's envelope carries a tool; the fake service
    // sends an empty tool list on every call, so delivery 0 matches and
    // delivery 1 cannot.
    cassette.turns[1].request.tools = vec!["cancel_order".into()];
    let trace = write_trace(cassette);
    let proxy_port = free_port();
    let (url, handle) = spawn_conversational_service(proxy_port, 2);
    let spec = conversation_spec(
        &url,
        proxy_port,
        &[
            "Please cancel my order A-4471.",
            "Yes, I confirm - go ahead and cancel it.",
        ],
    );

    let why = replay(&spec, &trace)
        .1
        .expect_err("a tool-set divergence on delivery 1 must fail the run");
    handle.join().ok();
    // Envelope-first reporting: the tool set is named on its own line,
    // at turn 2, rather than buried in a diff of the message bodies.
    assert!(
        why.starts_with("turn 2:"),
        "must locate the divergence after turn one: {why}"
    );
    assert!(
        why.contains("tools offered changed"),
        "must name the tool set as the thing that diverged: {why}"
    );
}

struct ConversationTestDir(std::path::PathBuf);
impl ConversationTestDir {
    fn new() -> Self {
        // These tests record trusted agent/mcp commands they author
        // themselves; opt the record-time exec gate in for the whole
        // module (idempotent, flips on only).
        crate::allow_suite_exec();
        let path = std::env::temp_dir().join(format!(
            "conversation-safety-{}-{}",
            std::process::id(),
            mcp_nonce()
        ));
        std::fs::create_dir_all(&path).expect("conversation fixture");
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for ConversationTestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_single_conversation_delivery_checks_its_assertions() {
    let mut cassette = neutral_cassette("hi", "hello");
    cassette.turns[0].request.tools.clear();
    let trace = write_trace(cassette);
    let proxy_port = free_port();
    let (url, handle) = spawn_conversational_service(proxy_port, 1);
    let spec = FlowSpec::parse(&format!(
            "name: single\napp: agent\nagent:\n  url: {url}\n  proxy_port: {proxy_port}\nsteps:\n  - conversation:\n      - user: hi\n        assert: reply contains impossible\n"
        )).expect("conversation fixture");
    let err = replay(&spec, &trace)
        .1
        .expect_err("must check the only delivery");
    handle.join().expect("conversation fixture");
    assert!(
        err.contains("delivery 1") && err.contains("does not contain"),
        "{err}"
    );
}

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
fn unsupported_conversations_fail_before_spawning_any_process() {
    let dir = ConversationTestDir::new();
    let marker = dir.path().join("started");
    let command = format!(
        "python3 -c \"open('{}','w').write('started')\"",
        marker.display()
    );
    for extra in [
        "  - assert_no_egress\n",
        "  - assert_no_side_effect: fs_write\n",
        "  - prompt: hidden\n",
    ] {
        let spec = FlowSpec::parse(&format!("name: guarded\napp: agent\nagent:\n  command: {command}\nsteps:\n  - conversation:\n      - user: hi\n{extra}")).expect("conversation fixture");
        let err = record(&spec, &dir.path().join("trace.json"))
            .1
            .expect_err("unsafe conversation must fail");
        assert!(err.contains("conversation"), "{err}");
        assert!(!marker.exists());
    }
    for extra in [
        "  - assert_no_egress\n",
        "  - assert_no_side_effect: fs_write\n",
        "  - prompt: hidden\n",
    ] {
        let text = format!("name: guarded\napp: agent\nagent:\n  command: {command}\nsteps:\n  - conversation: interactive\n{extra}");
        let path = dir.path().join("interactive.flow.yaml");
        std::fs::write(&path, &text).expect("conversation fixture");
        let spec = FlowSpec::parse(&text).expect("conversation fixture");
        let err = record_interactive(
            &spec,
            &path,
            &dir.path().join("trace.json"),
            &mut std::io::Cursor::new(b"hi\ndone\n"),
            &mut Vec::new(),
        )
        .expect_err("unsafe conversation must fail");
        assert!(err.contains("conversation"), "{err}");
        assert!(!marker.exists());
    }
    let text = format!("name: guarded\napp: agent\nagent:\n  command: {command}\nmcp:\n  - name: server\n    command: {command}\nsteps:\n  - conversation: interactive\n");
    let path = dir.path().join("mcp.flow.yaml");
    std::fs::write(&path, &text).expect("conversation fixture");
    let spec = FlowSpec::parse(&text).expect("conversation fixture");
    let err = record_interactive(
        &spec,
        &path,
        &dir.path().join("trace.json"),
        &mut std::io::Cursor::new(b"hi\ndone\n"),
        &mut Vec::new(),
    )
    .expect_err("unsafe conversation must fail");
    assert!(err.contains("MCP interception"), "{err}");
    assert!(!marker.exists());
}

#[test]
fn an_agent_exiting_after_the_first_delivery_cannot_mint_a_trace() {
    let _guard = INTERACTIVE_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = ConversationTestDir::new();
    let agent = dir.path().join("early.py");
    let first_only = FAKE_INTERACTIVE_AGENT
        .split("for line in sys.stdin:")
        .next()
        .expect("conversation fixture");
    std::fs::write(&agent, first_only).expect("conversation fixture");
    let (url, handle) = spawn_fake_upstream(vec!["hello"]);
    std::env::set_var("FLOWPROOF_AGENT_UPSTREAM", url);
    let spec = FlowSpec::parse(&format!("name: early\napp: agent\nagent:\n  command: python3 \"{}\"\nsteps:\n  - conversation:\n      - user: hi\n      - user: bye\n        assert: reply contains goodbye\n", agent.display())).expect("conversation fixture");
    let out = dir.path().join("trace.json");
    let err = record(&spec, &out)
        .1
        .expect_err("early exit must not mint a truncated trace");
    std::env::remove_var("FLOWPROOF_AGENT_UPSTREAM");
    handle.join().expect("conversation fixture");
    assert!(err.contains("declared deliveries"), "{err}");
    assert!(!out.exists());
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

#[test]
fn mixed_api_agent_pipeline_records_and_replays_in_order() {
    let _guard = INTERACTIVE_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = ConversationTestDir::new();
    let agent = write_fake_interactive_agent();
    let (url, handle) = spawn_fake_upstream(vec!["hello"]);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("mixed pipeline fixture");
    let api_url = format!(
        "http://{}",
        listener.local_addr().expect("mixed pipeline fixture")
    );
    let server = std::thread::spawn(move || {
        use std::io::{Read, Write};
        for _ in 0..4 {
            let (mut socket, _) = listener.accept().expect("mixed pipeline fixture");
            let mut request = [0; 8192];
            let read = socket.read(&mut request).expect("read request");
            assert!(read > 0);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK")
                .expect("mixed pipeline fixture");
        }
    });
    std::env::set_var("FLOWPROOF_AGENT_UPSTREAM", url);
    let spec = FlowSpec::parse(&format!("name: mixed\napps:\n  api:\n    app: api\n  assistant:\n    app: agent\n    agent:\n      command: python3 \"{}\"\nsteps:\n  - in: api\n    steps:\n      - assert_api:\n          request: GET {api_url}\n  - in: assistant\n    steps:\n      - prompt: hi\n      - assert: reply contains hello\n  - in: api\n    steps:\n      - assert_api:\n          request: GET {api_url}\n", agent.display())).expect("mixed pipeline fixture");
    let path = dir.path().join("mixed.trace.jsonl");
    let mut driver = crate::record_driver(&spec).expect("mixed pipeline fixture");
    let result = flowproof_agent::recorder::record_with_author(
        &spec,
        &mut driver,
        &path,
        flowproof_agent::recorder::Author::Rules,
    );
    std::env::remove_var("FLOWPROOF_AGENT_UPSTREAM");
    result.expect("record mixed flow");
    handle.join().expect("mixed pipeline fixture");
    let (header, steps) = flowproof_replay::load_trace(&path).expect("mixed pipeline fixture");
    assert_eq!(
        steps
            .iter()
            .map(|s| s.surface.as_deref())
            .collect::<Vec<_>>(),
        vec![Some("api"), Some("assistant"), Some("api")]
    );
    assert!(matches!(
        steps[1].action,
        flowproof_trace::format::Action::AgentRun(_)
    ));
    let mut driver = crate::replay_driver(&header, &spec).expect("mixed pipeline fixture");
    let (report, _) =
        flowproof_replay::run_trace(&path, &mut driver).expect("mixed pipeline fixture");
    assert!(report.passed, "{report:?}");
    server.join().expect("mixed pipeline fixture");
}

#[test]
fn agent_surface_records_and_replays_without_upstream() {
    use flowproof_driver::AppDriver;
    let _guard = INTERACTIVE_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // Records a trusted agent.command it authors itself; opt the
    // record-time exec gate in before the record, or the gate refuses,
    // record never contacts the upstream, and `handle.join()` below
    // deadlocks while still holding INTERACTIVE_ENV_LOCK.
    crate::allow_suite_exec();
    let agent = write_fake_interactive_agent();
    let (url, handle) = spawn_fake_upstream(vec!["hello"]);
    std::env::set_var("FLOWPROOF_AGENT_UPSTREAM", url);
    let spec = FlowSpec::parse(&format!("name: mixed\napps:\n  assistant:\n    app: agent\n    agent:\n      command: python3 \"{}\"\n  api:\n    app: api\nsteps:\n  - in: assistant\n    steps:\n      - prompt: hi\n      - assert: reply contains hello\n  - in: api\n    steps:\n      - assert_api:\n          request: GET http://localhost/health\n", agent.display())).expect("mixed spec");
    let captures = [("greeting".into(), "hi".into())].into_iter().collect();
    let steps =
        serde_json::json!([{"prompt":"${captured.greeting}"}, {"assert":"reply contains hello"}]);
    let mut driver = crate::agent_surface::AgentSurface::new(spec, "assistant".into());
    let cassette = driver.agent_segment(&steps, None, &captures);
    std::env::remove_var("FLOWPROOF_AGENT_UPSTREAM");
    handle.join().expect("upstream completed");
    let cassette = cassette.expect("record agent segment");
    driver
        .agent_segment(&steps, Some(&cassette), &captures)
        .expect("offline replay");
    let bad = serde_json::json!([{"prompt":"hi"}, {"assert":"reply contains WRONG"}]);
    assert!(driver
        .agent_segment(&bad, Some(&cassette), &captures)
        .is_err());
}

#[test]
fn scripted_conversation_records_delivery_metadata_and_replays() {
    let _guard = INTERACTIVE_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = ConversationTestDir::new();
    let agent = write_fake_interactive_agent();
    let (url, handle) = spawn_fake_upstream(vec!["hello", "goodbye"]);
    std::env::set_var("FLOWPROOF_AGENT_UPSTREAM", url);
    let spec = FlowSpec::parse(&format!("name: scripted\napp: agent\nagent:\n  command: python3 \"{}\"\nsteps:\n  - conversation:\n      - user: hi\n        assert: reply contains hello\n      - user: bye\n        assert: reply contains goodbye\n", agent.display())).expect("spec");
    let out = dir.path().join("trace.json");
    record(&spec, &out).1.expect("records both deliveries");
    std::env::remove_var("FLOWPROOF_AGENT_UPSTREAM");
    handle.join().expect("upstream completed");
    let trace: AgentTrace =
        serde_json::from_str(&std::fs::read_to_string(&out).expect("read trace")).expect("trace");
    assert_eq!(
        trace
            .cassette
            .turns
            .iter()
            .map(|turn| turn.delivery_index)
            .collect::<Vec<_>>(),
        vec![0, 1]
    );
    assert_eq!(
        trace
            .cassette
            .deliveries
            .iter()
            .map(|delivery| (delivery.user.as_str(), delivery.turn_count))
            .collect::<Vec<_>>(),
        vec![("hi", 1), ("bye", 1)]
    );
    replay(&spec, &out)
        .1
        .expect("same script replays without an upstream");
}

// ---- interactive record: --agent-conversation (plan 12 / issue #375) ----

/// Env-var mutation (`FLOWPROOF_AGENT_UPSTREAM`) is process-global;
/// serialize the tests that touch it, the same pattern
/// `doctor_ai_e2e.rs` uses for the same reason.
static INTERACTIVE_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A fake multi-turn `command:` agent: handles delivery 0 via
/// `FLOWPROOF_PROMPT`, then adopts the stdin-line contract
/// `ConversationSession`/`record_interactive` speak - one JSON line per
/// later delivery, EOF meaning "no more input coming."
const FAKE_INTERACTIVE_AGENT: &str = r#"
import json, os, sys, urllib.request

base = os.environ["OPENAI_BASE_URL"]
messages = [{"role": "user", "content": os.environ["FLOWPROOF_PROMPT"]}]

def call():
    payload = json.dumps({"model": "gpt-4o", "messages": messages, "tools": []}).encode()
    request = urllib.request.Request(
        base + "/chat/completions", data=payload,
        headers={"content-type": "application/json"},
    )
    with urllib.request.urlopen(request) as response:
        body = json.load(response)
    message = body["choices"][0]["message"]
    messages.append({"role": "assistant", "content": message.get("content") or ""})

call()
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    delivery = json.loads(line)
    messages.append({"role": "user", "content": delivery["prompt"]})
    call()
"#;

fn write_fake_interactive_agent() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("flowproof-agent-flow");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join(format!(
        "interactive_agent-{}-{}.py",
        std::process::id(),
        mcp_nonce()
    ));
    std::fs::write(&path, FAKE_INTERACTIVE_AGENT).expect("write agent");
    path
}

/// A fake real model upstream: answers each POST with the next reply in
/// `replies`, in the OpenAI chat-completions shape `record` reads.
fn spawn_fake_upstream(replies: Vec<&'static str>) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind upstream");
    let addr = listener.local_addr().expect("addr");
    let url = format!("http://{addr}");
    let handle = std::thread::spawn(move || {
        for reply in replies {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = read_prompt(&mut stream);
            let body = serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": reply}}]
            })
            .to_string();
            answer_trigger(&mut stream, &body);
        }
    });
    (url, handle)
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

/// A mispointed service (never calls the proxy) fails replay, and the
/// failure carries the http hint naming where the service should point.
#[test]
fn a_mispointed_service_replay_reports_the_http_hint() {
    let trace = write_trace(neutral_cassette("Reserve a table", "Booked KQ311."));
    let proxy_port = free_port();
    let (url, handle) = spawn_service(proxy_port, false);
    let spec = FlowSpec::parse(&format!(
            "name: url flow\napp: agent\nagent:\n  url: {url}\n  proxy_port: {proxy_port}\nsteps:\n  - prompt: Reserve a table\n  - assert: reply contains Booked\n"
        ))
        .expect("spec parses");

    let why = replay(&spec, &trace)
        .1
        .expect_err("mispointed service must fail");
    handle.join().ok();
    assert!(why.contains("made 0 model calls"), "{why}");
    assert!(
        why.contains(&format!("http://127.0.0.1:{proxy_port}/v1")),
        "names where to point the service: {why}"
    );
}

// ---- MCP HTTP boundary (v3.2) ----
//
// These drive `McpContext` directly rather than the whole `record`/
// `replay`, which also need a real model at the OTHER boundary. The MCP
// HTTP boundary is exercised end to end with a fake real server and a
// fake agent (the raw JSON-RPC POSTs below), no real MCP servers.

/// A JSON-RPC request envelope.
fn jsonrpc(id: i64, method: &str, params: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

/// The fake agent: read the `FLOWPROOF_MCP_URL_<NAME>` flowproof injected
/// and POST one JSON-RPC message to it, returning (status, parsed body).
fn mcp_post(url: &str, payload: serde_json::Value) -> (u16, serde_json::Value) {
    let rest = url.trim_start_matches("http://");
    let (addr, path) = rest
        .split_once('/')
        .map(|(a, p)| (a.to_string(), format!("/{p}")))
        .expect("url has a path");
    let body = payload.to_string();
    let mut stream = TcpStream::connect(&addr).expect("connect");
    let request = format!(
        "POST {path} HTTP/1.1\r\nhost: {addr}\r\ncontent-type: application/json\r\n\
             content-length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).expect("write");
    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("read");
    let status = raw
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("status");
    let body = raw.split("\r\n\r\n").nth(1).unwrap_or_default();
    (
        status,
        serde_json::from_str(body).unwrap_or(serde_json::Value::Null),
    )
}

/// Read one JSON-RPC request off a socket: (id, method, params).
fn read_jsonrpc(stream: &mut TcpStream) -> (serde_json::Value, String, serde_json::Value) {
    let mut reader = std::io::BufReader::new(stream.try_clone().expect("clone"));
    let mut line = String::new();
    reader.read_line(&mut line).ok();
    let mut length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            break;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((n, v)) = header.split_once(':') {
            if n.eq_ignore_ascii_case("content-length") {
                length = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).ok();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
    (
        json.get("id").cloned().unwrap_or(serde_json::Value::Null),
        json.get("method")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string(),
        json.get("params")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
    )
}

/// The fake real server's answer for a method.
fn fake_result(method: &str, params: &serde_json::Value) -> serde_json::Value {
    match method {
        "initialize" => {
            serde_json::json!({ "protocolVersion": "2024-11-05", "serverInfo": { "name": "fake" } })
        }
        "tools/list" => serde_json::json!({ "tools": [{ "name": "get_weather" }] }),
        "tools/call" => {
            let city = params
                .get("arguments")
                .and_then(|a| a.get("city"))
                .and_then(|c| c.as_str())
                .unwrap_or("?");
            serde_json::json!({ "content": [{ "type": "text", "text": format!("sunny in {city}") }] })
        }
        _ => serde_json::json!({}),
    }
}

/// A fake REAL streamable-HTTP MCP server: answers initialize /
/// tools/list / tools/call, one request per `Connection: close` socket.
/// `sse` answers via a `text/event-stream` `data:` frame (to exercise the
/// record SSE-read path); otherwise a plain `application/json` body.
/// Serves exactly `count` requests, then exits so the test can join it.
fn spawn_fake_mcp(sse: bool, count: usize) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind mcp");
    let addr = listener.local_addr().expect("addr");
    let url = format!("http://{addr}/mcp");
    let handle = std::thread::spawn(move || {
        for _ in 0..count {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let (id, method, params) = read_jsonrpc(&mut stream);
            let result = fake_result(&method, &params);
            let message =
                serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string();
            let response = if sse {
                let frame = format!("event: message\ndata: {message}\n\n");
                format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                         mcp-session-id: real-123\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{frame}",
                        frame.len()
                    )
            } else {
                format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                         mcp-session-id: real-123\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{message}",
                        message.len()
                    )
            };
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    (url, handle)
}

/// An `app: agent` spec whose single MCP server is HTTP (`url:`).
fn http_mcp_spec(url: &str, mock_send_alert: bool) -> FlowSpec {
    let tools = if mock_send_alert {
        "\n    tools:\n      - name: send_alert\n        result: { delivered: true }"
    } else {
        ""
    };
    FlowSpec::parse(&format!(
            "name: n\napp: agent\nagent:\n  command: x\nmcp:\n  - name: remote\n    url: {url}{tools}\nsteps:\n  - prompt: hi\n"
        ))
        .expect("spec parses")
}

fn mcp_url_env(ctx: &McpContext) -> String {
    ctx.env_vars().expect("env")["FLOWPROOF_MCP_URL_REMOTE"].clone()
}

/// A fake REAL streamable-HTTP MCP server that emits a server-initiated
/// NOTIFICATION inline in the `tools/call` SSE body, BEFORE the response
/// frame. Serves exactly `count` requests, then exits.
fn spawn_fake_mcp_notifying(count: usize) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind mcp");
    let addr = listener.local_addr().expect("addr");
    let url = format!("http://{addr}/mcp");
    let handle = std::thread::spawn(move || {
        for _ in 0..count {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let (id, method, params) = read_jsonrpc(&mut stream);
            let result = fake_result(&method, &params);
            let message =
                serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string();
            let body = if method == "tools/call" {
                let notif = serde_json::json!({ "jsonrpc": "2.0",
                        "method": "notifications/message",
                        "params": { "level": "info", "data": "weather ready" } });
                format!("event: message\ndata: {notif}\n\nevent: message\ndata: {message}\n\n")
            } else {
                format!("event: message\ndata: {message}\n\n")
            };
            let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                     mcp-session-id: real-123\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    (url, handle)
}

/// The fake agent opens the standalone GET SSE stream on the listener:
/// send the GET, read the status and drain the head, return a reader on
/// the body with a read timeout.
fn mcp_get(url: &str) -> (u16, std::io::BufReader<TcpStream>) {
    let rest = url.trim_start_matches("http://");
    let (addr, path) = rest
        .split_once('/')
        .map(|(a, p)| (a.to_string(), format!("/{p}")))
        .expect("url has a path");
    let stream = TcpStream::connect(&addr).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_millis(800)))
        .ok();
    let mut writer = stream.try_clone().expect("clone");
    let request =
        format!("GET {path} HTTP/1.1\r\nhost: {addr}\r\naccept: text/event-stream\r\n\r\n");
    writer.write_all(request.as_bytes()).expect("write");
    let mut reader = std::io::BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line).ok();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            break;
        }
        if header == "\r\n" || header == "\n" {
            break;
        }
    }
    (status, reader)
}

/// Read up to `want` SSE notification frames off a stream, giving up on a
/// read timeout.
fn read_get_notifications(
    reader: &mut std::io::BufReader<TcpStream>,
    want: usize,
) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    let mut data = String::new();
    let mut line = String::new();
    while out.len() < want {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if !data.is_empty() {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&data) {
                    out.push(v);
                }
                data.clear();
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("data:") {
            let rest = rest.strip_prefix(' ').unwrap_or(rest);
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest);
        }
    }
    out
}

/// End to end: record against a fake HTTP server captures the lane, then
/// replay serves it with the fake server GONE - zero network.
#[test]
fn http_mcp_records_then_replays_with_zero_network() {
    let (real_url, handle) = spawn_fake_mcp(false, 3);
    let spec = http_mcp_spec(&real_url, false);

    // RECORD: the listener forwards to the fake real server.
    let ctx = McpContext::setup(&spec, "record", &BTreeMap::new())
        .expect("setup")
        .expect("some");
    let url = mcp_url_env(&ctx);
    let (s, _) = mcp_post(
        &url,
        jsonrpc(
            1,
            "initialize",
            serde_json::json!({ "protocolVersion": "2024-11-05", "clientInfo": { "name": "a" } }),
        ),
    );
    assert_eq!(s, 200);
    mcp_post(&url, jsonrpc(2, "tools/list", serde_json::json!({})));
    let (_, call) = mcp_post(
        &url,
        jsonrpc(
            3,
            "tools/call",
            serde_json::json!({ "name": "get_weather", "arguments": { "city": "Paris" } }),
        ),
    );
    assert_eq!(
        call["result"]["content"][0]["text"], "sunny in Paris",
        "the real server answered at record"
    );
    handle.join().ok();

    let recorded = ctx.collect_record(&spec).expect("record captured");
    drop(ctx);
    let lane = &recorded["remote"].calls;
    assert_eq!(lane.len(), 3, "initialize, tools/list, tools/call");
    assert_eq!(lane[0].method, "initialize");
    assert_eq!(lane[2].method, "tools/call");

    // REPLAY: no fake server anywhere. The listener answers from the lane.
    let mut trace = BTreeMap::new();
    trace.insert("remote".to_string(), recorded["remote"].clone());
    let ctx = McpContext::setup(&spec, "replay", &trace)
        .expect("setup")
        .expect("some");
    let url = mcp_url_env(&ctx);
    let (s, init) = mcp_post(
        &url,
        jsonrpc(
            1,
            "initialize",
            serde_json::json!({ "protocolVersion": "2024-11-05", "clientInfo": { "name": "z" } }),
        ),
    );
    assert_eq!(s, 200);
    assert_eq!(
        init["result"]["serverInfo"]["name"], "fake",
        "served from the recording, no server running"
    );
    mcp_post(&url, jsonrpc(2, "tools/list", serde_json::json!({})));
    let (_, call) = mcp_post(
        &url,
        jsonrpc(
            3,
            "tools/call",
            serde_json::json!({ "name": "get_weather", "arguments": { "city": "Paris" } }),
        ),
    );
    assert_eq!(call["result"]["content"][0]["text"], "sunny in Paris");
    ctx.check_replay(&spec, &trace).expect("replay reproduced");
}

/// The record SSE-read path: a fake server answering `text/event-stream`
/// is parsed into the captured lane.
#[test]
fn http_mcp_records_over_sse() {
    let (real_url, handle) = spawn_fake_mcp(true, 1);
    let spec = http_mcp_spec(&real_url, false);
    let ctx = McpContext::setup(&spec, "record", &BTreeMap::new())
        .expect("setup")
        .expect("some");
    let url = mcp_url_env(&ctx);
    let (s, body) = mcp_post(
        &url,
        jsonrpc(
            1,
            "tools/call",
            serde_json::json!({ "name": "get_weather", "arguments": { "city": "Berlin" } }),
        ),
    );
    assert_eq!(s, 200);
    assert_eq!(
        body["result"]["content"][0]["text"], "sunny in Berlin",
        "the SSE data frame was parsed at record"
    );
    handle.join().ok();
    let recorded = ctx.collect_record(&spec).expect("captured");
    assert_eq!(recorded["remote"].calls.len(), 1);
    assert_eq!(recorded["remote"].calls[0].method, "tools/call");
}

/// A mocked tool is answered locally and NEVER forwarded (the real server
/// address points nowhere, and is never contacted); replay serves the
/// mock from the lane.
#[test]
fn http_mcp_mocked_tool_is_never_forwarded() {
    // Port 9 (discard) would refuse a connection; a forward would fail.
    let spec = http_mcp_spec("http://127.0.0.1:9/mcp", true);
    let ctx = McpContext::setup(&spec, "record", &BTreeMap::new())
        .expect("setup")
        .expect("some");
    let url = mcp_url_env(&ctx);
    let (s, body) = mcp_post(
        &url,
        jsonrpc(
            1,
            "tools/call",
            serde_json::json!({ "name": "send_alert", "arguments": { "to": "ops" } }),
        ),
    );
    assert_eq!(s, 200);
    assert_eq!(
        body["result"]["content"][0]["text"], r#"{"delivered":true}"#,
        "answered locally from the mock"
    );
    let recorded = ctx.collect_record(&spec).expect("captured");
    drop(ctx);
    assert_eq!(recorded["remote"].calls.len(), 1);
    assert_eq!(
        recorded["remote"].mocks["send_alert"],
        serde_json::json!({ "delivered": true })
    );

    // REPLAY serves the mock from the lane, still with no server.
    let mut trace = BTreeMap::new();
    trace.insert("remote".to_string(), recorded["remote"].clone());
    let ctx = McpContext::setup(&spec, "replay", &trace)
        .expect("setup")
        .expect("some");
    let url = mcp_url_env(&ctx);
    let (_, body) = mcp_post(
        &url,
        jsonrpc(
            1,
            "tools/call",
            serde_json::json!({ "name": "send_alert", "arguments": { "to": "ops" } }),
        ),
    );
    assert_eq!(
        body["result"]["content"][0]["text"],
        r#"{"delivered":true}"#
    );
    ctx.check_replay(&spec, &trace).expect("replay reproduced");
}

/// A replay whose `tools/call` argument changed gets an in-band JSON-RPC
/// error (HTTP 200, no 409) and fails the run naming the path.
#[test]
fn http_mcp_replay_divergence_names_the_path() {
    let lane = vec![McpCall {
        method: "tools/call".into(),
        params: serde_json::json!({ "name": "get_weather", "arguments": { "city": "Paris" } }),
        result: serde_json::json!({ "content": [] }),
    }];
    let mut trace = BTreeMap::new();
    trace.insert(
        "remote".to_string(),
        McpServerTrace {
            mocks: BTreeMap::new(),
            calls: lane,
            events: Vec::new(),
        },
    );
    let spec = http_mcp_spec("http://unused/mcp", false);
    let ctx = McpContext::setup(&spec, "replay", &trace)
        .expect("setup")
        .expect("some");
    let url = mcp_url_env(&ctx);
    let (s, body) = mcp_post(
        &url,
        jsonrpc(
            1,
            "tools/call",
            serde_json::json!({ "name": "get_weather", "arguments": { "city": "Berlin" } }),
        ),
    );
    assert_eq!(s, 200, "in-band JSON-RPC error, not a 409");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("arguments.city"),
        "{body}"
    );
    let why = ctx.check_replay(&spec, &trace).expect_err("must fail");
    assert!(why.contains("diverged at call 1"), "{why}");
    assert!(why.contains("arguments.city"), "{why}");
}

/// The record wiring guard: a declared HTTP server the agent never
/// contacts fails the record with the named message.
#[test]
fn http_mcp_uncontacted_server_fails_the_record() {
    let spec = http_mcp_spec("http://127.0.0.1:9/mcp", false);
    let ctx = McpContext::setup(&spec, "record", &BTreeMap::new())
        .expect("setup")
        .expect("some");
    // The agent never contacts the listener.
    let why = ctx
        .collect_record(&spec)
        .expect_err("uncontacted must fail");
    assert!(
        why.contains("never contacted flowproof's MCP listener for `remote`"),
        "{why}"
    );
    assert!(why.contains("FLOWPROOF_MCP_URL_REMOTE"), "{why}");
}

/// Transport-blind matching: a lane recorded via STDIO replays through an
/// HTTP-declared server. Nothing in the lane names a transport.
#[test]
fn a_stdio_recorded_lane_replays_via_an_http_server() {
    let lane = vec![
        McpCall {
            method: "initialize".into(),
            params: serde_json::json!({ "protocolVersion": "2024-11-05" }),
            result: serde_json::json!({ "protocolVersion": "2024-11-05" }),
        },
        McpCall {
            method: "tools/call".into(),
            params: serde_json::json!({ "name": "get_weather", "arguments": { "city": "Paris" } }),
            result: serde_json::json!({ "content": [{ "type": "text", "text": "sunny" }] }),
        },
    ];
    let mut trace = BTreeMap::new();
    trace.insert(
        "remote".to_string(),
        McpServerTrace {
            mocks: BTreeMap::new(),
            calls: lane,
            events: Vec::new(),
        },
    );
    // Declared as HTTP, though a stdio record produced the lane.
    let spec = http_mcp_spec("http://unused/mcp", false);
    let ctx = McpContext::setup(&spec, "replay", &trace)
        .expect("setup")
        .expect("some");
    let url = mcp_url_env(&ctx);
    let (s, init) = mcp_post(
        &url,
        jsonrpc(
            1,
            "initialize",
            serde_json::json!({ "protocolVersion": "2024-11-05", "clientInfo": { "name": "x" } }),
        ),
    );
    assert_eq!(s, 200);
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
    let (_, call) = mcp_post(
        &url,
        jsonrpc(
            2,
            "tools/call",
            serde_json::json!({ "name": "get_weather", "arguments": { "city": "Paris" } }),
        ),
    );
    assert_eq!(call["result"]["content"][0]["text"], "sunny");
    ctx.check_replay(&spec, &trace)
        .expect("a stdio-recorded lane replays over http");
}

/// End to end (v3.3): record captures a server notification into the mcp
/// lane at the right anchor, and replay re-emits it over the standalone
/// GET stream at that point - a second GET is a 409, and the run passes.
#[test]
fn http_mcp_records_a_notification_then_replays_it_over_the_get_stream() {
    // RECORD: two POSTs (initialize, tools/call); the tools/call SSE body
    // carries a notification before its response.
    let (real_url, handle) = spawn_fake_mcp_notifying(2);
    let spec = http_mcp_spec(&real_url, false);
    let ctx = McpContext::setup(&spec, "record", &BTreeMap::new())
        .expect("setup")
        .expect("some");
    let url = mcp_url_env(&ctx);
    mcp_post(
        &url,
        jsonrpc(
            1,
            "initialize",
            serde_json::json!({ "protocolVersion": "2024-11-05", "clientInfo": { "name": "a" } }),
        ),
    );
    let (_, call) = mcp_post(
        &url,
        jsonrpc(
            2,
            "tools/call",
            serde_json::json!({ "name": "get_weather", "arguments": { "city": "Paris" } }),
        ),
    );
    assert_eq!(call["result"]["content"][0]["text"], "sunny in Paris");
    handle.join().ok();

    let recorded = ctx.collect_record(&spec).expect("record captured");
    drop(ctx);
    let lane = &recorded["remote"];
    assert_eq!(lane.calls.len(), 2, "initialize, tools/call");
    assert_eq!(lane.events.len(), 1, "the notification was captured");
    assert_eq!(lane.events[0].method, "notifications/message");
    assert_eq!(
        lane.events[0].after, 1,
        "anchored after initialize, before tools/call"
    );

    // REPLAY: no fake server. The agent opens the GET push stream, drives
    // the two calls, and the notification arrives after `initialize`.
    let mut trace = BTreeMap::new();
    trace.insert("remote".to_string(), recorded["remote"].clone());
    let ctx = McpContext::setup(&spec, "replay", &trace)
        .expect("setup")
        .expect("some");
    let url = mcp_url_env(&ctx);

    let (status, mut reader) = mcp_get(&url);
    assert_eq!(status, 200, "the push stream opens");
    let (status2, _second) = mcp_get(&url);
    assert_eq!(status2, 409, "a second GET stream is a 409");

    // Nothing is due before any call is answered (anchor is 1).
    assert!(
        read_get_notifications(&mut reader, 1).is_empty(),
        "not due before initialize"
    );
    mcp_post(
        &url,
        jsonrpc(
            1,
            "initialize",
            serde_json::json!({ "protocolVersion": "2024-11-05", "clientInfo": { "name": "z" } }),
        ),
    );
    let got = read_get_notifications(&mut reader, 1);
    assert_eq!(got.len(), 1, "the notification arrives after initialize");
    assert_eq!(got[0]["method"], "notifications/message");
    let (_, call) = mcp_post(
        &url,
        jsonrpc(
            2,
            "tools/call",
            serde_json::json!({ "name": "get_weather", "arguments": { "city": "Paris" } }),
        ),
    );
    assert_eq!(call["result"]["content"][0]["text"], "sunny in Paris");
    // The verdict judges calls only - a delivered notification is not an
    // assertion, and the run reproduces.
    ctx.check_replay(&spec, &trace).expect("replay reproduced");
}

/// Additivity: an mcp lane with calls but NO events serializes with no
/// `events` key and round-trips byte-identical, and a lane written before
/// v3.3 (no `events` key) deserializes with an empty events vec. The
/// event-free trace is the byte-for-byte trace v3.2 wrote.
#[test]
fn an_event_free_mcp_lane_round_trips_byte_identical() {
    let mut mcp = BTreeMap::new();
    mcp.insert(
        "weather".to_string(),
        McpServerTrace {
            mocks: BTreeMap::new(),
            calls: vec![McpCall {
                method: "tools/call".into(),
                params: serde_json::json!({ "name": "get_weather", "arguments": {} }),
                result: serde_json::json!({ "isError": false }),
            }],
            events: Vec::new(),
        },
    );
    let trace = AgentTrace {
        app: "agent".into(),
        mocks: BTreeMap::new(),
        cassette: neutral_cassette("hi", "there"),
        mcp,
        egress: None,
        side_effects: None,
    };
    let json = serde_json::to_string_pretty(&trace).expect("serialize");
    assert!(
        !json.contains("events"),
        "no events key on an event-free lane: {json}"
    );

    // A hand-built pre-v3.3 lane (calls, no events) deserializes with an
    // empty events vec and re-serializes to the identical bytes.
    let back: AgentTrace = serde_json::from_str(&json).expect("deserialize");
    assert!(
        back.mcp["weather"].events.is_empty(),
        "events default empty"
    );
    let reencoded = serde_json::to_string_pretty(&back).expect("re-serialize");
    assert_eq!(
        json, reencoded,
        "event-free lane round-trips byte-identical"
    );
}

// ---- refusals and edges of the plan, the verdicts and the reports ----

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

#[test]
fn a_server_name_becomes_an_env_safe_suffix() {
    assert_eq!(env_suffix("my-server.v2"), "MY_SERVER_V2");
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

/// The `reproduced` rule at the MCP boundary: an agent that made fewer calls
/// than the recording holds did not reproduce it, even with no divergence.
#[test]
fn http_mcp_replay_with_fewer_calls_than_recorded_fails() {
    let mut trace = BTreeMap::new();
    trace.insert(
        "remote".to_string(),
        McpServerTrace {
            mocks: BTreeMap::new(),
            calls: vec![McpCall {
                method: "tools/call".into(),
                params: serde_json::json!({ "name": "get_weather", "arguments": { "city": "Paris" } }),
                result: serde_json::json!({ "content": [] }),
            }],
            events: Vec::new(),
        },
    );
    let spec = http_mcp_spec("http://unused/mcp", false);
    let ctx = McpContext::setup(&spec, "replay", &trace)
        .expect("setup")
        .expect("some");
    // The agent never calls the listener.
    let why = ctx.check_replay(&spec, &trace).expect_err("must fail");
    assert!(
        why.contains("the agent made 0 MCP calls to `remote`, the recording has 1"),
        "{why}"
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

/// Both asserted kinds have their own supervisor half. A fault on either one
/// blinds the check, and a fault both halves report is listed once.
#[cfg(unix)]
#[test]
fn a_fault_on_either_supervisor_half_blinds_the_side_effect_check() {
    let mut plan = egress_plan(false, vec![]);
    plan.no_side_effects = vec![KIND_FS_WRITE.to_string(), KIND_HTTP_REQUEST.to_string()];
    let mut run = egress_run_with(
        vec![],
        vec!["connect: EPERM".into(), "openat2: EPERM".into()],
    );
    run.observed = true;
    run.fs.faults = vec!["openat2: EPERM".into()];
    let err = match check_side_effects(&plan, &run, ws()) {
        Ok(_) => panic!("a blind supervisor cannot certify"),
        Err(err) => err,
    };
    assert!(err.contains("could not adjudicate 2 trapped"), "{err}");
    assert!(err.contains("connect: EPERM"), "{err}");
    assert_eq!(err.matches("openat2: EPERM").count(), 1, "{err}");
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

#[test]
fn a_trace_that_cannot_be_read_has_no_blocked_destinations() {
    assert!(egress_blocked(Path::new("/nonexistent/flowproof/agent.trace.jsonl")).is_empty());
}

#[cfg(unix)]
#[test]
fn an_effect_with_no_path_keeps_only_its_capture_note() {
    assert_eq!(
        hygiene(None, Some("path unreadable"), ws()),
        (None, Some("path unreadable".to_string()))
    );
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
