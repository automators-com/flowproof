//! Unit tests for `src/author.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn frames_dir_reads_only_files_inside_its_folder() {
    let dir = std::env::temp_dir().join(format!("flowproof-frames-dir-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(
        dir.join("manifest.json"),
        r#"{"duration_ms": 1000, "frames": [{"file": "../secret.jpg", "at_ms": 0}]}"#,
    )
    .expect("manifest");
    let err = cmd_author_from_frames_dir(
        &dir,
        Some("web".into()),
        Some("n".into()),
        None,
        Some(dir.join("n.flow.yaml")),
        false,
    )
    .expect_err("refused");
    assert!(err.contains("not a file in that folder"), "{err}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn frames_out_refuses_a_folder_that_already_holds_files() {
    let dir = std::env::temp_dir().join(format!("flowproof-frames-out-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(dir.join("001.jpg"), b"old").expect("file");
    let err = cmd_video_frames_out(Path::new("missing.mp4"), &dir, false).expect_err("refused");
    assert!(err.contains("not empty"), "{err}");
    std::fs::remove_dir_all(&dir).ok();
}
