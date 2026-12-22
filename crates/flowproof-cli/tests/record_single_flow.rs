//! `flowproof record <one flow>`: the options that change how a recording
//! starts (`--resume`, `--note`, `--reuse`, `--verify`,
//! `--agent-conversation`), what each refuses, and that the rest still record.
//!
//! Every flow here is `app: api` against a local HTTP server, so nothing needs
//! a browser. Unix-only, like the other suite tests.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

fn work_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "flowproof-record-single-{name}-{}",
        std::process::id()
    ));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

/// A local HTTP server answering 200 to everything.
fn serve_ok() -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}");
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn flowproof(dir: &Path, base: &str, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_flowproof"))
        .args(args)
        .current_dir(dir)
        .env("RCF_BASE", base)
        .env("FLOWPROOF_NO_UPDATE_CHECK", "1")
        .output()
        .expect("run flowproof")
}

/// A folder holding a flow of two checks, each one request that must answer
/// 200, and the address of a server that answers them.
fn two_checks(name: &str) -> (PathBuf, String) {
    let dir = work_dir(name);
    std::fs::write(
        dir.join("two.flow.yaml"),
        "name: two checks\napp: api\nsteps:\n  - assert_api:\n      request: GET ${RCF_BASE}/a\n      status: 200\n  - assert_api:\n      request: GET ${RCF_BASE}/b\n      status: 200\n",
    )
    .expect("spec");
    (dir, serve_ok())
}

fn stdout(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A note is about the step an earlier recording stopped at. With no such
/// recording there is no step for it, and it is refused, not dropped.
#[test]
fn a_note_with_no_stopped_recording_is_refused() {
    let (dir, base) = two_checks("note");

    let out = flowproof(
        &dir,
        &base,
        &[
            "record",
            "--resume",
            "--note",
            "the banner is green",
            "two.flow.yaml",
        ],
    );

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = stderr(&out);
    assert!(
        stderr.contains("--note is for a recording that stopped at a step"),
        "{stderr}"
    );
    assert!(!dir.join("two.trace.jsonl").exists(), "nothing is recorded");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn resume_with_nothing_to_resume_records_from_the_start() {
    let (dir, base) = two_checks("resume");

    let out = flowproof(&dir, &base, &["record", "--resume", "two.flow.yaml"]);

    assert!(out.status.success(), "{out:?}");
    assert!(
        stdout(&out).contains("Recorded 'two checks': 2 steps"),
        "{}",
        stdout(&out)
    );
    assert!(dir.join("two.trace.jsonl").exists());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn reuse_needs_a_trace_to_reuse() {
    let (dir, base) = two_checks("reuse-none");

    let out = flowproof(&dir, &base, &["record", "--reuse", "two.flow.yaml"]);

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = stderr(&out);
    assert!(
        stderr.contains("--reuse needs an existing trace"),
        "{stderr}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn reuse_records_again_over_the_trace_it_reads() {
    let (dir, base) = two_checks("reuse");
    let first = flowproof(&dir, &base, &["record", "two.flow.yaml"]);
    assert!(first.status.success(), "{first:?}");

    let out = flowproof(&dir, &base, &["record", "--reuse", "two.flow.yaml"]);

    assert!(out.status.success(), "{out:?}");
    assert!(
        stdout(&out).contains("Recorded 'two checks': 2 steps"),
        "{}",
        stdout(&out)
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn verify_replays_the_recording_it_just_made() {
    let (dir, base) = two_checks("verify");

    let out = flowproof(&dir, &base, &["record", "--verify", "two.flow.yaml"]);

    assert!(out.status.success(), "{out:?}");
    assert!(dir.join("two.trace.jsonl").exists());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_typed_conversation_is_only_for_agent_flows() {
    let (dir, base) = two_checks("conversation");

    let out = flowproof(
        &dir,
        &base,
        &["record", "--agent-conversation", "two.flow.yaml"],
    );

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = stderr(&out);
    assert!(
        stderr.contains("--agent-conversation is only for app: agent flows"),
        "{stderr}"
    );
    assert!(!dir.join("two.trace.jsonl").exists(), "nothing is recorded");
    std::fs::remove_dir_all(&dir).ok();
}

// ---- a recording that fails: stopping, resuming, and the repair loop ----

use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::Arc;

/// Read one HTTP/1.1 request to the end of its declared body.
fn read_request(stream: &mut std::net::TcpStream) -> String {
    use std::io::{BufRead, Read};
    let mut reader = std::io::BufReader::new(stream);
    let mut head = String::new();
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = v.trim().parse().unwrap_or(0);
        }
        let done = line == "\r\n" || line == "\n";
        head.push_str(&line);
        if done {
            break;
        }
    }
    let mut body = vec![0u8; length];
    let _ = reader.read_exact(&mut body);
    head + &String::from_utf8_lossy(&body)
}

fn respond(stream: &mut std::net::TcpStream, code: u16, body: &str) {
    use std::io::Write;
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 {code} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

/// The app the two-check flow talks to: `/a` always answers 200, `/b` answers
/// whatever `b_status` holds at that moment.
fn serve_app(b_status: Arc<AtomicU16>) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let request = read_request(&mut stream);
            let first_line = request.lines().next().unwrap_or_default();
            let code = if first_line.contains("/b") {
                b_status.load(Ordering::SeqCst)
            } else {
                200
            };
            respond(&mut stream, code, "{}");
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// A model that has no fix to offer: it answers every request with a sentence
/// that is not a patch. `asked` counts the requests. When `mend` is given, the
/// app's `/b` starts answering 200 from the first time the model is asked, so
/// the run the repair loop makes next passes on its own.
fn serve_model(asked: Arc<AtomicUsize>, mend: Option<Arc<AtomicU16>>) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let _ = read_request(&mut stream);
            asked.fetch_add(1, Ordering::SeqCst);
            if let Some(b_status) = &mend {
                b_status.store(200, Ordering::SeqCst);
            }
            let body = serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": "I have no fix for this."}}]
            })
            .to_string();
            respond(&mut stream, 200, &body);
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// `flowproof` with its own home folder, so no config of the machine's decides
/// whether a model is there: `model` is the only one it can have.
fn flowproof_with_model(
    dir: &Path,
    base: &str,
    model: Option<&str>,
    args: &[&str],
) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_flowproof"));
    command
        .args(args)
        .current_dir(dir)
        .env("RCF_BASE", base)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("FLOWPROOF_NO_UPDATE_CHECK", "1")
        .env_remove("FLOWPROOF_AI_PROVIDER")
        .env_remove("FLOWPROOF_AI_BASE_URL")
        .env_remove("FLOWPROOF_AI_MODEL")
        .env_remove("FLOWPROOF_AI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY");
    if let Some(model) = model {
        command
            .env("FLOWPROOF_AI_PROVIDER", "openai-compatible")
            .env("FLOWPROOF_AI_BASE_URL", model)
            .env("FLOWPROOF_AI_MODEL", "fake");
    }
    command.output().expect("run flowproof")
}

/// The two-check flow in a fresh folder, against an app whose second check
/// fails until `b_status` is set to 200.
fn second_check_failing(name: &str) -> (PathBuf, String, Arc<AtomicU16>) {
    let dir = work_dir(name);
    std::fs::write(
        dir.join("two.flow.yaml"),
        "name: two checks\napp: api\nsteps:\n  - assert_api:\n      request: GET ${RCF_BASE}/a\n      status: 200\n  - assert_api:\n      request: GET ${RCF_BASE}/b\n      status: 200\n",
    )
    .expect("spec");
    let b_status = Arc::new(AtomicU16::new(500));
    let base = serve_app(b_status.clone());
    (dir, base, b_status)
}

/// A recording that stops at its second step writes no trace. Resumed with a
/// note once the app answers, it carries on from where it stopped and says so.
#[test]
fn a_recording_that_stopped_is_resumed_with_a_note() {
    let (dir, base, b_status) = second_check_failing("stopped");

    let stopped = flowproof_with_model(
        &dir,
        &base,
        None,
        &["record", "--no-repair", "two.flow.yaml"],
    );
    assert_eq!(stopped.status.code(), Some(2), "{stopped:?}");
    assert!(
        !dir.join("two.trace.jsonl").exists(),
        "a recording that stopped writes no trace"
    );

    b_status.store(200, Ordering::SeqCst);
    let resumed = flowproof_with_model(
        &dir,
        &base,
        None,
        &[
            "record",
            "--resume",
            "--note",
            "the second address answers now",
            "--json",
            "two.flow.yaml",
        ],
    );

    assert!(resumed.status.success(), "{resumed:?}");
    let result: serde_json::Value =
        serde_json::from_str(&stdout(&resumed)).expect("stdout is one JSON document");
    assert_eq!(result["steps"], 2, "{result}");
    assert!(
        result.get("resumed_from").is_some(),
        "says what it resumed from: {result}"
    );
    assert!(dir.join("two.trace.jsonl").exists());
    std::fs::remove_dir_all(&dir).ok();
}

/// The repair loop asks the model after a failure. A model with no fix does
/// not end it: the flow is run again as it is. Here the app has recovered by
/// then, so that run passes and the recording is kept.
#[test]
fn the_repair_loop_runs_the_flow_again_and_keeps_a_recording_that_then_passes() {
    let (dir, base, b_status) = second_check_failing("repaired");
    let asked = Arc::new(AtomicUsize::new(0));
    let model = serve_model(asked.clone(), Some(b_status));

    let out = flowproof_with_model(
        &dir,
        &base,
        Some(&model),
        &["record", "--repair-attempts", "2", "two.flow.yaml"],
    );

    assert!(out.status.success(), "{out:?}");
    assert!(
        asked.load(Ordering::SeqCst) >= 1,
        "the model was asked about the failure"
    );
    assert!(
        stdout(&out).contains("Recorded 'two checks': 2 steps"),
        "{}",
        stdout(&out)
    );
    assert!(dir.join("two.trace.jsonl").exists());
    std::fs::remove_dir_all(&dir).ok();
}

/// When every attempt is spent and the flow still fails, the recording is
/// given up: no trace, and the JSON result carries what the loop tried.
#[test]
fn the_repair_loop_gives_up_when_its_attempts_are_spent() {
    let (dir, base, _b_status) = second_check_failing("gave-up");
    let asked = Arc::new(AtomicUsize::new(0));
    let model = serve_model(asked.clone(), None);

    let out = flowproof_with_model(
        &dir,
        &base,
        Some(&model),
        &[
            "record",
            "--repair-attempts",
            "1",
            "--json",
            "two.flow.yaml",
        ],
    );

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        asked.load(Ordering::SeqCst) >= 1,
        "the model was asked about the failure"
    );
    let result: serde_json::Value =
        serde_json::from_str(&stdout(&out)).expect("stdout is one JSON document");
    assert!(
        result.get("repair").is_some(),
        "carries the loop's report: {result}"
    );
    assert!(!dir.join("two.trace.jsonl").exists(), "no trace is kept");
    std::fs::remove_dir_all(&dir).ok();
}
