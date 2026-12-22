//! Unit tests for `src/web.rs`. Compiled as that file's `cdp_timeout_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::with_cdp_timeout_after;
use std::time::Duration;

/// The common case: a call that returns well within the deadline is
/// unaffected by the wrapper.
#[test]
fn a_fast_call_returns_its_own_result() {
    let result = with_cdp_timeout_after(Duration::from_millis(200), || Ok::<_, String>(42));
    assert_eq!(result, Ok(42));
}

/// issue #616: a call still stuck past the deadline must not block the
/// caller - the timeout fires and hands back control, even though the
/// spawned thread (standing in for the real CDP wait) is still running.
#[test]
fn a_call_still_stuck_past_the_deadline_times_out_instead_of_blocking() {
    let result = with_cdp_timeout_after(Duration::from_millis(50), || {
        std::thread::sleep(Duration::from_secs(5));
        Ok::<_, String>(())
    });
    assert_eq!(result, Err("the event waited for never came".to_string()));
}

/// The timeout's own error text must match `is_transport_fault`, so a
/// caller that already retries on transport faults treats a fast
/// timeout exactly like the slow error it now stands in for, with no
/// separate handling needed at the call site.
#[test]
fn the_timeout_error_is_itself_a_recognized_transport_fault() {
    let result: Result<(), String> = with_cdp_timeout_after(Duration::from_millis(50), || {
        std::thread::sleep(Duration::from_secs(5));
        Ok(())
    });
    match result {
        Err(e) => assert!(super::is_transport_fault(&e)),
        Ok(()) => panic!("expected a timeout error"),
    }
}

/// A genuine error from `f` (not a timeout) passes through unchanged -
/// the wrapper must not turn every real failure into "timed out".
#[test]
fn a_real_error_from_f_is_not_reported_as_a_timeout() {
    let result: Result<(), String> =
        with_cdp_timeout_after(Duration::from_millis(200), || Err("no_element".to_string()));
    assert_eq!(result, Err("no_element".to_string()));
}
