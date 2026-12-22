//! `flowproof run <folder>` when something around a flow is broken: nothing
//! to run, a suite file that will not read, a hook that fails, a trace that
//! will not load, a values file that is not there, and a flow whose
//! prerequisite failed. One broken flow is reported as that flow; the suite
//! still finishes and still writes its report.
//!
//! Every flow here is `app: api` against a local HTTP server, so nothing needs
//! a browser. Unix-only, like the other suite tests (hooks run through `sh`).
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;

fn work_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "flowproof-suite-faults-{name}-{}",
        std::process::id()
    ));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

/// A local HTTP server that answers every request with the status `status`
/// holds at that moment.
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
        .env("SFF_BASE", base)
        .env("FLOWPROOF_NO_UPDATE_CHECK", "1")
        .env_remove("FLOWPROOF_ALLOW_EXEC")
        .output()
        .expect("run flowproof")
}

/// Writes a one-check flow called `name` and records it against `base`.
fn record_flow(dir: &Path, base: &str, name: &str) {
    std::fs::write(
        dir.join(format!("{name}.flow.yaml")),
        format!(
            "name: {name}\napp: api\nsteps:\n  - assert_api:\n      request: GET ${{SFF_BASE}}/{name}\n      status: 200\n"
        ),
    )
    .expect("spec");
    let out = flowproof(dir, base, &["record", &format!("{name}.flow.yaml")]);
    assert!(out.status.success(), "{name} records: {out:?}");
}

/// A folder with one recorded flow, `only`, and a server answering 200.
fn one_recorded_flow(name: &str) -> (PathBuf, String, Arc<AtomicU16>) {
    let dir = work_dir(name);
    let status = Arc::new(AtomicU16::new(200));
    let base = serve(status.clone());
    record_flow(&dir, &base, "only");
    (dir, base, status)
}

fn stdout(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn junit(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(".flowproof").join("suite-junit.xml"))
        .expect("the suite report is written")
}

#[test]
fn a_folder_with_no_flows_is_an_error() {
    let dir = work_dir("empty");

    let out = flowproof(&dir, "http://127.0.0.1:9", &["run", "."]);

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        stderr(&out).contains("no *.flow.yaml specs under"),
        "{}",
        stderr(&out)
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_suite_file_that_will_not_read_stops_the_run_before_any_flow() {
    let (dir, base, _status) = one_recorded_flow("bad-suite");
    std::fs::write(dir.join("suite.yaml"), "flows: {\n").expect("suite");

    let out = flowproof(&dir, &base, &["run", "."]);

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        !dir.join(".flowproof").join("suite-junit.xml").exists(),
        "no flow ran, so there is no report"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A hook that fails is a fault around the flow, not a verdict on it: the
/// flow is reported as errored and the suite's report is still written.
#[test]
fn a_failing_before_each_hook_errors_the_flow_not_the_run() {
    let (dir, base, _status) = one_recorded_flow("hook");
    std::fs::write(dir.join("suite.yaml"), "before_each: exit 3\n").expect("suite");

    let out = flowproof(&dir, &base, &["run", "--allow-exec", "."]);

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(stdout(&out).contains("1 errored"), "{}", stdout(&out));
    assert!(junit(&dir).contains("<error message="), "{}", junit(&dir));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_trace_that_will_not_load_errors_the_flow_not_the_run() {
    let (dir, base, _status) = one_recorded_flow("bad-trace");
    std::fs::write(dir.join("only.trace.jsonl"), "this is not a trace\n").expect("trace");

    let out = flowproof(&dir, &base, &["run", "."]);

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(stdout(&out).contains("1 errored"), "{}", stdout(&out));
    assert!(junit(&dir).contains("<error message="), "{}", junit(&dir));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_values_file_that_is_not_there_errors_the_flow_not_the_run() {
    let (dir, base, _status) = one_recorded_flow("no-values");

    let out = flowproof(&dir, &base, &["run", "--vars", "not-here.yaml", "."]);

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(stdout(&out).contains("1 errored"), "{}", stdout(&out));
    assert!(junit(&dir).contains("<error message="), "{}", junit(&dir));
    std::fs::remove_dir_all(&dir).ok();
}

/// `depends_on` in the suite file: a flow whose prerequisite failed is not
/// run, and says so. The failed flow lists the step that failed.
#[test]
fn a_flow_whose_prerequisite_failed_is_skipped_with_the_reason() {
    let dir = work_dir("blocked");
    let status = Arc::new(AtomicU16::new(200));
    let base = serve(status.clone());
    record_flow(&dir, &base, "first");
    record_flow(&dir, &base, "second");
    std::fs::write(
        dir.join("suite.yaml"),
        "flows: [first.flow.yaml, second.flow.yaml]\ndepends_on:\n  second.flow.yaml: [first.flow.yaml]\n",
    )
    .expect("suite");
    status.store(500, Ordering::SeqCst);

    let out = flowproof(&dir, &base, &["run", "."]);

    assert_eq!(out.status.code(), Some(1), "a failed suite: {out:?}");
    let stdout = stdout(&out);
    assert!(stdout.contains("[FAIL] first"), "{stdout}");
    assert!(stdout.contains("[SKIP]"), "the dependent flow: {stdout}");
    assert!(stdout.contains("FAIL: 0/"), "the summary: {stdout}");
    std::fs::remove_dir_all(&dir).ok();
}
