//! Unit tests for `src/agent_flow/mcp.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;
use std::io::{BufRead, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};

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

#[test]
fn a_server_name_becomes_an_env_safe_suffix() {
    assert_eq!(env_suffix("my-server.v2"), "MY_SERVER_V2");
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
