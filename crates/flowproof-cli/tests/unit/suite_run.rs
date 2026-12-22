//! Unit tests for `src/suite_run.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn order_specs_honors_the_manifest_then_falls_back_to_sorted() {
    let dir = Path::new("/suite");
    let mut specs = vec![
        PathBuf::from("/suite/z/last.flow.yaml"),
        PathBuf::from("/suite/a/unlisted.flow.yaml"),
        PathBuf::from("/suite/smoke/login.flow.yaml"),
    ];
    order_specs(
        &mut specs,
        dir,
        &[
            "smoke/login.flow.yaml".to_string(),
            "z/last.flow.yaml".to_string(),
        ],
    );
    assert_eq!(
        specs,
        vec![
            PathBuf::from("/suite/smoke/login.flow.yaml"), // listed 1st
            PathBuf::from("/suite/z/last.flow.yaml"),      // listed 2nd
            PathBuf::from("/suite/a/unlisted.flow.yaml"),  // unlisted, sorted after
        ]
    );
}

#[test]
fn order_specs_is_a_noop_without_an_order() {
    let mut specs = vec![
        PathBuf::from("/s/b.flow.yaml"),
        PathBuf::from("/s/a.flow.yaml"),
    ];
    let before = specs.clone();
    order_specs(&mut specs, Path::new("/s"), &[]);
    assert_eq!(specs, before);
}
