//! Talking to the browser over the DevTools protocol: the two accessibility
//! calls decoded loosely, turning a failure into a driver error, the per-call
//! timeout, and the retry after a dropped connection.

use super::*;

/// `Accessibility.getAXNodeAndAncestors`, decoded loosely (see the call
/// site's comment on why the crate's own typed `AXNode` can't be used here).
/// Same method name and params shape as the generated
/// `Accessibility::GetAXNodeAndAncestors` - this only changes how the
/// RESPONSE is decoded.
#[derive(Debug, Clone, serde::Serialize)]
pub(super) struct GetAxNodeAndAncestorsRaw {
    #[serde(rename = "backendNodeId")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) backend_node_id: Option<headless_chrome::protocol::cdp::DOM::BackendNodeId>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub(super) struct GetAxNodeAndAncestorsRawReturnObject {
    pub(super) nodes: Vec<serde_json::Value>,
}

impl headless_chrome::protocol::cdp::types::Method for GetAxNodeAndAncestorsRaw {
    const NAME: &'static str = "Accessibility.getAXNodeAndAncestors";
    type ReturnObject = GetAxNodeAndAncestorsRawReturnObject;
}

pub(super) fn ax_node_value_string(node: &serde_json::Value, field: &str) -> Option<String> {
    node.get(field)?.get("value")?.as_str().map(str::to_string)
}

/// `Accessibility.getFullAXTree`, decoded loosely - the replay-side mirror
/// of `GetAxNodeAndAncestorsRaw`, same reason (the crate's typed `AXNode`
/// fails on a real `AXPropertyName` value Chrome sends).
#[derive(Debug, Clone, serde::Serialize)]
pub(super) struct GetFullAxTreeRaw {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) depth: Option<i64>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub(super) struct GetFullAxTreeRawReturnObject {
    pub(super) nodes: Vec<serde_json::Value>,
}

impl headless_chrome::protocol::cdp::types::Method for GetFullAxTreeRaw {
    const NAME: &'static str = "Accessibility.getFullAXTree";
    type ReturnObject = GetFullAxTreeRawReturnObject;
}

pub(super) fn web_err(context: &str, err: impl std::fmt::Display) -> DriverError {
    let message = format!("{context}: {err}");
    if is_transport_fault(&message) {
        DriverError::Transport(message)
    } else {
        DriverError::Browser(message)
    }
}

/// Faults of the CDP transport itself (dead websocket, dropped event) —
/// distinct from "element not found": worth one retry with a fresh handle.
pub(super) fn is_transport_fault(message: &str) -> bool {
    let m = message.to_lowercase();
    m.contains("connection is closed")
        || m.contains("the event waited for never came")
        || m.contains("unable to make method calls")
}

/// How long a single CDP call is allowed to wait for a response before this
/// side gives up on it (issue #616). The vendored `headless_chrome` fork
/// bounds that wait with `idle_browser_timeout` - but that same field also
/// sets the reader thread's own shutdown-poll interval and a separate
/// browser-level idle-connection timer (three different jobs, one shared
/// knob), and flowproof sets it to 300s for those other purposes. Lowering
/// it directly would risk shortening the other two as a side effect.
/// Wrapping the call from this side instead - the same fix browser-use
/// applied for the identical failure shape in `_cdp_timeout.py` - needs no
/// change to the vendored fork at all. 30s is well above every attempt's
/// normal total duration observed live (~35-50s for an entire multi-step
/// flow, not one call) and far below the 300s a stuck call currently costs.
pub(super) const CDP_CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// Waits at most [`CDP_CALL_TIMEOUT`] for `f`, running it on its own thread
/// since Rust has no way to cancel a blocking call already in flight (`f`
/// itself is still bound by the vendored fork's much longer wait and keeps
/// running to completion on that thread regardless - this only stops THIS
/// caller from waiting on it). Confirmed live: about a third of attempts on
/// one spec spent 3-10 minutes on a single stuck call instead of the normal
/// ~35-50s for the whole flow; retrying immediately instead of waiting out
/// that stall gives a fresh attempt a chance to land well within the same
/// wall-clock budget a client would tolerate.
///
/// The timeout's own error text matches `is_transport_fault`, so a caller
/// that already retries on transport faults (`frame_act`, `probe_frame`)
/// treats a fast timeout exactly like the slow error it now stands in for -
/// no separate handling needed at the call site.
pub(super) fn with_cdp_timeout<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    with_cdp_timeout_after(CDP_CALL_TIMEOUT, f)
}

/// The actual wait, with the deadline injectable so tests can prove the
/// timeout fires (and what it produces) in milliseconds instead of at the
/// real 30s production value.
pub(super) fn with_cdp_timeout_after<T: Send + 'static>(
    deadline: Duration,
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(deadline)
        .unwrap_or_else(|_| Err("the event waited for never came".to_string()))
}

/// Attempts allowed beyond the first for a transport-faulting operation.
/// Was 1 (a single fixed ~300ms retry) until issue #608: a clean live
/// re-verification of `medium-02-change-info-record-readonly.flow.yaml`
/// still hit "underlying connection is closed" 3 of 6 runs, including
/// `frame_act` failing *twice in a row* even though it already had that one
/// retry - proof a single ~300ms retry does not reliably bridge a real CDP
/// outage.
pub(super) const TRANSPORT_FAULT_RETRIES: u32 = 3;

/// Backoff base: the wait before retry N is `N * TRANSPORT_FAULT_BACKOFF`
/// (300ms, 600ms, 900ms), so the delay grows instead of hammering a
/// connection that needs a moment to recover.
pub(super) const TRANSPORT_FAULT_BACKOFF: Duration = Duration::from_millis(300);

/// Retry a fallible operation on a transient CDP transport fault, backing
/// off a little more between each attempt - the same recovery
/// `with_element` gives element-scoped calls (re-finding the element and
/// retrying its own op), generalized here for a call that talks to the tab
/// directly and has nothing to re-resolve. Pure control flow, no CDP calls
/// of its own, so it is unit-testable with a mock closure rather than only
/// provable against a real, flaky browser.
pub(super) fn retry_on_transport_fault<T>(
    mut attempt: impl FnMut() -> Result<T, String>,
) -> Result<T, String> {
    retry_on_transport_fault_with(TRANSPORT_FAULT_RETRIES, &mut attempt, |backoff| {
        std::thread::sleep(backoff)
    })
}

/// The retry loop itself, with the attempt budget and the sleep both
/// injectable: production always calls it via [`retry_on_transport_fault`]
/// with the real constants and a real sleep; tests inject a smaller budget
/// and a no-op sleep so the backoff schedule is provable without paying
/// seconds of real wall-clock time per test.
pub(super) fn retry_on_transport_fault_with<T>(
    max_retries: u32,
    attempt: &mut impl FnMut() -> Result<T, String>,
    mut sleep: impl FnMut(Duration),
) -> Result<T, String> {
    let mut retries = 0;
    loop {
        match attempt() {
            Ok(value) => return Ok(value),
            Err(e) if retries < max_retries && is_transport_fault(&e) => {
                retries += 1;
                sleep(TRANSPORT_FAULT_BACKOFF * retries);
            }
            Err(e) => return Err(e),
        }
    }
}

// These tests live in `tests/unit/web/cdp.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/web/cdp.rs"]
mod tests;
