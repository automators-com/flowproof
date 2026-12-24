//! Unit tests for `src/waits.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

/// Plan 15: a vision target below the fold timed out in this wait
/// before its action's scroll search ran. The wait reveals once before
/// polling and once before giving up - never per poll.
#[test]
fn the_existence_wait_reveals_before_polling_and_before_giving_up() {
    let mut driver = flowproof_driver::mock::MockAppDriver::new(&[]);
    let selector: Selector = serde_json::from_value(serde_json::json!({
        "tier": "text_anchor", "provenance": "vision", "payload": { "text": "Submit" }
    }))
    .expect("selector");
    let wait: Condition =
        serde_json::from_value(serde_json::json!({ "kind": "element_exists", "timeout_ms": 30 }))
            .expect("condition");
    let verdict = wait_for_condition(&mut driver, &wait, &[selector]).expect("runs");
    assert!(verdict.is_err(), "never appeared");
    assert_eq!(driver.revealed, vec!["Submit".to_string(); 2]);
}
