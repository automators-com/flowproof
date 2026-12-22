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
