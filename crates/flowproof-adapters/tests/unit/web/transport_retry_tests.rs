//! Unit tests for `src/web.rs`. Compiled as that file's `transport_retry_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::{retry_on_transport_fault, retry_on_transport_fault_with};
use std::cell::{Cell, RefCell};
use std::time::Duration;

/// docs/fiori-reliability/FINDINGS.md:
/// medium-02-change-info-record-readonly.flow.yaml failed live with
/// "probing an iframe: Unable to make method calls because underlying
/// connection is closed" - `probe_frame`'s CDP call had no retry at all,
/// unlike every `with_element`-routed call, so a single transient CDP
/// hiccup killed the whole flow with zero chance to recover.
#[test]
fn a_transport_fault_recovers_on_the_second_attempt() {
    let calls = Cell::new(0);
    let result = retry_on_transport_fault(|| {
        calls.set(calls.get() + 1);
        if calls.get() == 1 {
            Err("Unable to make method calls because underlying connection is closed".into())
        } else {
            Ok("recovered")
        }
    });
    assert_eq!(result, Ok("recovered"));
    assert_eq!(calls.get(), 2);
}

/// issue #608: a live run saw `frame_act` fail twice in a row on the
/// same connection-closed fault even though it already had one retry -
/// this proves the policy now survives that exact shape of failure by
/// recovering on the third attempt (second retry).
#[test]
fn a_transport_fault_recovers_on_the_third_attempt() {
    let calls = Cell::new(0);
    let result = retry_on_transport_fault_with(
        3,
        &mut || {
            calls.set(calls.get() + 1);
            if calls.get() < 3 {
                Err("Unable to make method calls because underlying connection is closed".into())
            } else {
                Ok("recovered")
            }
        },
        |_| {},
    );
    assert_eq!(result, Ok("recovered"));
    assert_eq!(calls.get(), 3, "must survive two consecutive faults");
}

#[test]
fn a_transport_fault_that_never_clears_still_fails_after_all_retries() {
    let calls = Cell::new(0);
    let result: Result<(), String> = retry_on_transport_fault_with(
        3,
        &mut || {
            calls.set(calls.get() + 1);
            Err("the event waited for never came".into())
        },
        |_| {},
    );
    assert_eq!(result, Err("the event waited for never came".to_string()));
    assert_eq!(
        calls.get(),
        4,
        "one first attempt plus three retries, then give up - not an infinite loop"
    );
}

/// A non-transport error (element genuinely missing, a real assertion
/// mismatch) must propagate immediately - this retry exists for a
/// flaky CONNECTION, not as a generic "try again" for any failure.
#[test]
fn a_non_transport_error_is_never_retried() {
    let calls = Cell::new(0);
    let result: Result<(), String> = retry_on_transport_fault(|| {
        calls.set(calls.get() + 1);
        Err("element not found".into())
    });
    assert_eq!(result, Err("element not found".to_string()));
    assert_eq!(calls.get(), 1, "a non-transport error must not be retried");
}

/// The wait between attempts grows (300ms, 600ms, 900ms) instead of
/// staying fixed - issue #608's "and/or backoff that scales" direction.
#[test]
fn backoff_grows_with_each_retry() {
    let waits = RefCell::new(Vec::new());
    let result: Result<(), String> =
        retry_on_transport_fault_with(3, &mut || Err("connection is closed".into()), |backoff| {
            waits.borrow_mut().push(backoff)
        });
    assert!(result.is_err());
    assert_eq!(
        waits.into_inner(),
        vec![
            Duration::from_millis(300),
            Duration::from_millis(600),
            Duration::from_millis(900),
        ]
    );
}
