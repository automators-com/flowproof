//! Unit tests for `src/heal.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn heal_step_keeps_only_the_repairs_the_reviewer_accepted() {
    let fallbacks = || {
        ["s0002", "s0005"]
            .map(|step| flowproof_agent::Fallback {
                step: step.into(),
                tier: "native_id".into(),
            })
            .to_vec()
    };
    let kept = only_steps(fallbacks(), &["s0005".into()]).expect("s0005 fell back");
    assert_eq!(
        kept.iter().map(|f| f.step.as_str()).collect::<Vec<_>>(),
        ["s0005"]
    );
    assert_eq!(only_steps(fallbacks(), &[]).expect("no filter").len(), 2);
    let err = only_steps(fallbacks(), &["s0003".into()]).expect_err("s0003 passed first time");
    assert!(err.contains("s0003 did not pass through a fallback"));
}
