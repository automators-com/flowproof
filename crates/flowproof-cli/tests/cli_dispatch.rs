//! The command line's own decisions, before any command's work starts: which
//! option combinations `run` refuses, and that `session close`,
//! `author-from-doc`, `author-from-video`, `heal --from-run` and
//! `mcp install` each reach their command and answer for a missing input.
//!
//! Nothing here needs a browser, a model or a recorded flow. Unix-only, like
//! the other CLI tests.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

fn work_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "flowproof-cli-dispatch-{name}-{}",
        std::process::id()
    ));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

/// `flowproof` in `dir`, with `dir` as its home folder so nothing it reads or
/// writes per user touches the machine's own.
fn flowproof(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_flowproof"))
        .args(args)
        .current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("CODEX_HOME", dir.join("codex"))
        .env("FLOWPROOF_NO_UPDATE_CHECK", "1")
        .env_remove("FLOWPROOF_AI_PROVIDER")
        .env_remove("FLOWPROOF_AI_BASE_URL")
        .env_remove("FLOWPROOF_AI_MODEL")
        .env_remove("FLOWPROOF_AI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run flowproof")
}

fn stdout(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Runs `flowproof` with `args` and asserts it is refused (exit 2) with
/// `message` on stderr.
fn refused(dir: &Path, args: &[&str], message: &str) {
    let out = flowproof(dir, args);
    assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
    let stderr = stderr(&out);
    assert!(stderr.contains(message), "{args:?}: {stderr}");
}

/// Options that are about one flow are refused for a folder, and the ones
/// that inspect a single run are refused together with `--retries`. All of it
/// is decided from the arguments alone: the flow file named here is not there.
#[test]
fn run_refuses_option_combinations_that_cannot_work() {
    let dir = work_dir("run-options");

    refused(
        &dir,
        &["run", "--from", "1", "."],
        "--from/--until select steps of one flow, not a suite directory",
    );
    refused(
        &dir,
        &["run", "--from", "1", "--retries", "1", "one.flow.yaml"],
        "--from/--until cannot be combined with --retries",
    );
    refused(
        &dir,
        &["run", "--leave-open", "kept.json", "."],
        "--leave-open/--attach keep one flow's browser, not a suite's",
    );
    refused(
        &dir,
        &[
            "run",
            "--leave-open",
            "kept.json",
            "--retries",
            "1",
            "one.flow.yaml",
        ],
        "--leave-open/--attach cannot be combined with --retries",
    );
    refused(
        &dir,
        &["run", "--keep-open", "."],
        "--keep-open accepts one flow, not a suite directory",
    );
    refused(
        &dir,
        &["run", "--keep-open", "--retries", "1", "one.flow.yaml"],
        "--keep-open cannot be combined with --retries",
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Closing a kept browser that is not there is not an error, and leaves
/// nothing behind.
#[test]
fn session_close_with_nothing_to_close_succeeds() {
    let dir = work_dir("session");

    let out = flowproof(&dir, &["session", "close", "kept.json"]);

    assert!(out.status.success(), "{out:?}");
    assert!(!dir.join("kept.json").exists());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn author_from_doc_answers_for_a_document_that_is_not_there() {
    let dir = work_dir("doc");

    let out = flowproof(&dir, &["author-from-doc", "not-here.pdf"]);

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(!stderr(&out).is_empty(), "says what went wrong");
    let drafts = std::fs::read_dir(&dir)
        .expect("dir")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".flow.yaml"))
        .count();
    assert_eq!(drafts, 0, "no draft is written");
    std::fs::remove_dir_all(&dir).ok();
}

/// `author-from-video` has three ways in: a video, a video with
/// `--frames-out`, and `--frames-dir`. Each is reached and answers for an
/// input that is not there; with none of them it says what to give it.
#[test]
fn author_from_video_answers_for_each_way_in() {
    let dir = work_dir("video");

    refused(
        &dir,
        &["author-from-video"],
        "name a video, or --frames-dir",
    );
    for args in [
        &["author-from-video", "not-here.mp4"][..],
        &[
            "author-from-video",
            "not-here.mp4",
            "--frames-out",
            "frames",
        ][..],
        &["author-from-video", "--frames-dir", "not-here"][..],
    ] {
        let out = flowproof(&dir, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(!stderr(&out).is_empty(), "{args:?}: says what went wrong");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn heal_from_a_run_answers_for_a_flow_that_is_not_there() {
    let dir = work_dir("heal");

    let out = flowproof(&dir, &["heal", "one.flow.yaml", "--from-run", "latest"]);

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(!stderr(&out).is_empty(), "says what went wrong");
    std::fs::remove_dir_all(&dir).ok();
}

/// `mcp install --print` shows the entry and writes nothing. `--claude` writes
/// the project's `.mcp.json`, and `--remove` takes the entry out again.
#[test]
fn mcp_install_prints_writes_and_removes_the_project_entry() {
    let dir = work_dir("mcp-install");
    let project_file = dir.join(".mcp.json");

    let printed = flowproof(&dir, &["mcp", "install", "--print"]);
    assert!(printed.status.success(), "{printed:?}");
    assert!(
        stdout(&printed).contains("flowproof"),
        "{}",
        stdout(&printed)
    );
    assert!(!project_file.exists(), "--print writes nothing");

    let installed = flowproof(&dir, &["mcp", "install", "--claude"]);
    assert!(installed.status.success(), "{installed:?}");
    let written = std::fs::read_to_string(&project_file).expect(".mcp.json is written");
    assert!(written.contains("flowproof"), "{written}");

    let removed = flowproof(&dir, &["mcp", "install", "--claude", "--remove"]);
    assert!(removed.status.success(), "{removed:?}");
    let left = std::fs::read_to_string(&project_file).unwrap_or_default();
    assert!(!left.contains("flowproof"), "the entry is gone: {left}");
    std::fs::remove_dir_all(&dir).ok();
}
