//! `flowproof run <one flow>`: what it refuses before anything runs, and what
//! it reports for a run of part of a flow, a failing flow and a flow run with
//! a kept-browser flag it has no browser for.
//!
//! Every flow here is `app: api` against a local HTTP server, so nothing needs
//! a browser. Unix-only, like the other suite tests.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;

fn work_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "flowproof-run-single-{name}-{}",
        std::process::id()
    ));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

/// A local HTTP server that answers every request with the status `status`
/// holds at that moment, so a test can change what a recorded flow finds.
fn serve(status: Arc<AtomicU16>) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let code = status.load(Ordering::SeqCst);
            let _ = stream.write_all(
                format!("HTTP/1.1 {code} X\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}")
                    .as_bytes(),
            );
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn flowproof(dir: &Path, base: &str, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_flowproof"))
        .args(args)
        .current_dir(dir)
        .env("RSF_BASE", base)
        .env("FLOWPROOF_NO_UPDATE_CHECK", "1")
        .output()
        .expect("run flowproof")
}

/// A flow of two checks, each one request that must answer 200.
fn write_two_checks(dir: &Path) {
    std::fs::write(
        dir.join("two.flow.yaml"),
        "name: two checks\napp: api\nsteps:\n  - assert_api:\n      request: GET ${RSF_BASE}/a\n      status: 200\n  - assert_api:\n      request: GET ${RSF_BASE}/b\n      status: 200\n",
    )
    .expect("spec");
}

/// The two-check flow, recorded against a server that answers 200. Returns the
/// folder, the server's address and the handle that changes its answer.
fn recorded(name: &str) -> (PathBuf, String, Arc<AtomicU16>) {
    let dir = work_dir(name);
    let status = Arc::new(AtomicU16::new(200));
    let base = serve(status.clone());
    write_two_checks(&dir);
    let out = flowproof(&dir, &base, &["record", "two.flow.yaml"]);
    assert!(out.status.success(), "the flow records: {out:?}");
    (dir, base, status)
}

fn stdout(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_flow_with_no_trace_says_to_record_it_first() {
    let dir = work_dir("no-trace");
    write_two_checks(&dir);

    let out = flowproof(&dir, "http://127.0.0.1:9", &["run", "two.flow.yaml"]);

    assert_eq!(out.status.code(), Some(2), "an error, not a failed flow");
    let stderr = stderr(&out);
    assert!(stderr.contains("not found"), "names the trace: {stderr}");
    assert!(
        stderr.contains("flowproof record two.flow.yaml"),
        "says how to make one: {stderr}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn checkpoint_options_are_refused_for_one_flow() {
    let dir = work_dir("checkpoint");
    write_two_checks(&dir);

    let out = flowproof(
        &dir,
        "http://127.0.0.1:9",
        &["run", "--checkpoint", "cp.json", "two.flow.yaml"],
    );

    assert_eq!(out.status.code(), Some(2));
    let stderr = stderr(&out);
    assert!(
        stderr.contains("checkpoint options require a suite directory"),
        "{stderr}"
    );
    assert!(!dir.join("cp.json").exists(), "no checkpoint is written");
    std::fs::remove_dir_all(&dir).ok();
}

/// `foreach:` is expanded when the flow is read, so the file's steps and the
/// recorded ones no longer line up and a range has nothing to count against.
#[test]
fn part_of_a_foreach_flow_is_refused() {
    let dir = work_dir("foreach");
    std::fs::write(
        dir.join("each.flow.yaml"),
        "name: each\napp: api\nsteps:\n  - foreach:\n      values:\n        - {path: a, status: 200}\n        - {path: b, status: 200}\n      steps:\n        - assert_api:\n            request: GET ${RSF_BASE}/${each.path}\n            status: ${each.status}\n",
    )
    .expect("spec");

    let out = flowproof(
        &dir,
        "http://127.0.0.1:9",
        &["run", "--from", "1", "each.flow.yaml"],
    );

    assert_eq!(out.status.code(), Some(2));
    let stderr = stderr(&out);
    assert!(stderr.contains("cannot be run in part"), "{stderr}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn part_of_a_flow_runs_and_says_it_was_only_part() {
    let (dir, base, _status) = recorded("partial");

    let out = flowproof(
        &dir,
        &base,
        &["run", "--from", "1", "--until", "1", "two.flow.yaml"],
    );

    assert!(out.status.success(), "{out:?}");
    let stdout = stdout(&out);
    assert!(stdout.contains("PARTIAL:"), "says so: {stdout}");
    assert!(
        stdout.contains("the rest of the flow was not run"),
        "{stdout}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_range_the_flow_does_not_have_is_refused() {
    let (dir, base, _status) = recorded("range");

    let out = flowproof(&dir, &base, &["run", "--from", "7", "two.flow.yaml"]);

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_check_that_no_longer_holds_fails_the_flow() {
    let (dir, base, status) = recorded("fails");
    status.store(500, Ordering::SeqCst);

    let out = flowproof(&dir, &base, &["run", "two.flow.yaml"]);

    assert_eq!(out.status.code(), Some(1), "a failed flow, not an error");
    let stdout = stdout(&out);
    assert!(stdout.contains("[FAIL]"), "marks the step: {stdout}");
    assert!(stdout.contains("FAIL: two checks"), "{stdout}");
    std::fs::remove_dir_all(&dir).ok();
}

/// `--leave-open` keeps a web flow's browser. A flow with no browser still
/// runs, and is told the flag changed nothing.
#[test]
fn a_kept_browser_flag_on_a_flow_with_no_browser_is_noted_and_the_flow_runs() {
    let (dir, base, _status) = recorded("kept");

    let out = flowproof(
        &dir,
        &base,
        &["run", "--leave-open", "kept.json", "two.flow.yaml"],
    );

    assert!(out.status.success(), "{out:?}");
    let stderr = stderr(&out);
    assert!(stderr.contains("only change web flows"), "{stderr}");
    assert!(stdout(&out).contains("PASS: two checks"));
    std::fs::remove_dir_all(&dir).ok();
}

/// `--leave-open` keeps one browser. A flow recorded across several apps has
/// more than one surface, so the flag is refused before anything runs. The
/// trace here is a recorded one whose header is given a second surface by
/// hand: recording a real multi-surface flow needs the apps themselves.
#[test]
fn a_kept_browser_flag_is_refused_for_a_flow_recorded_across_several_apps() {
    let (dir, base, _status) = recorded("kept-multi");
    let trace_path = dir.join("two.trace.jsonl");
    let trace = std::fs::read_to_string(&trace_path).expect("trace");
    let (header, steps) = trace.split_once('\n').expect("a header line, then steps");
    let mut header: serde_json::Value = serde_json::from_str(header).expect("header is JSON");
    header["apps"] = serde_json::json!({ "portal": header["app"].clone() });
    std::fs::write(&trace_path, format!("{header}\n{steps}")).expect("trace");

    let out = flowproof(
        &dir,
        &base,
        &["run", "--leave-open", "kept.json", "two.flow.yaml"],
    );

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = stderr(&out);
    assert!(
        stderr.contains("keep a single web flow's browser, not a multi-surface"),
        "{stderr}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// With `--json` the note about a flow with no browser is left out, so that
/// stdout stays one JSON document and stderr stays quiet for the caller.
#[test]
fn a_kept_browser_flag_with_json_prints_only_the_report() {
    let (dir, base, _status) = recorded("kept-json");

    let out = flowproof(
        &dir,
        &base,
        &[
            "run",
            "--json",
            "--leave-open",
            "kept.json",
            "two.flow.yaml",
        ],
    );

    assert!(out.status.success(), "{out:?}");
    let report: serde_json::Value =
        serde_json::from_str(&stdout(&out)).expect("stdout is one JSON document");
    assert_eq!(report["report"]["passed"], true, "{report}");
    assert!(
        !stderr(&out).contains("only change web flows"),
        "{}",
        stderr(&out)
    );
    std::fs::remove_dir_all(&dir).ok();
}
