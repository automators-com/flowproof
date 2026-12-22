//! Unit tests for `src/web.rs`. Compiled as that file's `shared_browser_guard_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::{SharedBrowserGuard, GUARD_COUNT};
use std::sync::atomic::Ordering;

/// The race this reference count exists to prevent, reproduced live the
/// first time `SharedBrowserGuard` existed without it: two concurrent
/// `cargo test` threads share the one process-global browser
/// (`network_idle_e2e`'s two tests, run together - one guard's
/// unconditional drop killed the shared browser mid-launch on the
/// other, "Unable to make method calls because underlying connection is
/// closed"). A held sibling guard must keep the count above zero, so a
/// guard going out of scope while another is still alive must NOT be
/// the one that triggers a shutdown.
#[test]
fn a_held_sibling_guard_keeps_the_count_above_zero() {
    let before = GUARD_COUNT.load(Ordering::SeqCst);
    let first = SharedBrowserGuard::new();
    assert_eq!(GUARD_COUNT.load(Ordering::SeqCst), before + 1);
    {
        let _second = SharedBrowserGuard::new();
        assert_eq!(
            GUARD_COUNT.load(Ordering::SeqCst),
            before + 2,
            "two live guards must both be counted"
        );
    }
    // The second guard is gone, but `first` is still held - the count
    // must reflect exactly that, not have raced to zero.
    assert_eq!(
        GUARD_COUNT.load(Ordering::SeqCst),
        before + 1,
        "one guard still alive must leave the count above zero"
    );
    drop(first);
    assert_eq!(
        GUARD_COUNT.load(Ordering::SeqCst),
        before,
        "the last guard dropping must return the count to its starting point"
    );
}
