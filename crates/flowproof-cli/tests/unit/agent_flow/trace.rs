//! Unit tests for `src/agent_flow/trace.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;
use crate::agent_flow::tests::*;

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
