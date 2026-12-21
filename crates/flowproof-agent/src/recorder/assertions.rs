//! The checks a recording makes against the live app, one function per kind
//! of `assert:` step. Each polls until the app is in the state the step names
//! or `timeout_ms` is up, and a check that never held is an
//! [`RecordError::AssertMismatch`] carrying the step's `intent`, what it
//! expected and what it found. Nothing here touches the trace: the recorder
//! writes the step once its check has passed.

use std::time::Duration;

use flowproof_driver::{AppDriver, UiaSelector};

use super::{RecordError, ASSERT_POLL_INTERVAL};

/// `is visible` / `is not visible`: waits until the element is rendered, or is
/// gone.
pub(super) fn presence<D: AppDriver + ?Sized>(
    driver: &mut D,
    selector: &UiaSelector,
    present: bool,
    timeout_ms: u64,
    intent: &str,
) -> Result<(), RecordError> {
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        let (resolved, visible) = flowproof_driver::visible_now(driver, selector)?;
        if visible == present {
            break;
        }
        if std::time::Instant::now() >= deadline {
            return Err(RecordError::AssertMismatch {
                intent: intent.to_string(),
                expected: if present {
                    "element visible".to_string()
                } else {
                    "element not visible".to_string()
                },
                // Resolved-but-hidden is its own answer:
                // "never appeared" would send the reader
                // hunting for a selector bug that is not
                // there.
                actual: if present && resolved {
                    "element is present but not rendered".to_string()
                } else if present {
                    "element never appeared".to_string()
                } else {
                    "element still on screen".to_string()
                },
            });
        }
        std::thread::sleep(ASSERT_POLL_INTERVAL);
    }
    Ok(())
}

/// `appears <N> times`: waits until exactly `count` elements match.
pub(super) fn count<D: AppDriver + ?Sized>(
    driver: &mut D,
    selector: &UiaSelector,
    count: u64,
    timeout_ms: u64,
    intent: &str,
) -> Result<(), RecordError> {
    let wanted = count as usize;
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        // `wanted + 1` questions decide it: the Nth must be
        // there and the N+1th must not.
        let found = flowproof_driver::count_matching(driver, selector, wanted + 1)?;
        if found == wanted {
            break;
        }
        if std::time::Instant::now() >= deadline {
            // Only now is it worth counting further, to say
            // what was actually there instead of "not N".
            let actual = flowproof_driver::count_matching(
                driver,
                selector,
                flowproof_driver::COUNT_DIAGNOSTIC_CAP,
            )?;
            return Err(RecordError::AssertMismatch {
                intent: intent.to_string(),
                expected: format!("{wanted} matching elements"),
                actual: if actual >= flowproof_driver::COUNT_DIAGNOSTIC_CAP {
                    format!("{actual} or more")
                } else {
                    format!("{actual}")
                },
            });
        }
        std::thread::sleep(ASSERT_POLL_INTERVAL);
    }
    Ok(())
}

/// `checkbox is checked` / `is not checked`: waits until the checkbox is in
/// that state.
pub(super) fn checked<D: AppDriver + ?Sized>(
    driver: &mut D,
    selector: &UiaSelector,
    checked: bool,
    timeout_ms: u64,
    intent: &str,
) -> Result<(), RecordError> {
    let state = |c: bool| if c { "checked" } else { "unchecked" };
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        // Absent and present-but-not-a-checkbox are DIFFERENT
        // diagnoses (a drifted anchor versus a mislabelled
        // target), so they are read separately and reported
        // separately - one message covering both sends the
        // reader looking in the wrong place.
        let exists = driver.element_exists(selector)?;
        let seen = if exists {
            driver.element_checked(selector)?
        } else {
            None
        };
        if seen == Some(checked) {
            break;
        }
        if std::time::Instant::now() >= deadline {
            return Err(RecordError::AssertMismatch {
                intent: intent.to_string(),
                expected: format!("checkbox {}", state(checked)),
                actual: match (exists, seen) {
                    (_, Some(c)) => format!("checkbox {}", state(c)),
                    (true, None) => format!("[{selector}] is not a checkbox"),
                    (false, None) => format!("no element matched [{selector}]"),
                },
            });
        }
        std::thread::sleep(ASSERT_POLL_INTERVAL);
    }
    Ok(())
}

/// `is enabled` / `is disabled`: waits until the control is in that state.
pub(super) fn enabled<D: AppDriver + ?Sized>(
    driver: &mut D,
    selector: &UiaSelector,
    enabled: bool,
    timeout_ms: u64,
    intent: &str,
) -> Result<(), RecordError> {
    let state = |e: bool| if e { "enabled" } else { "disabled" };
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if driver.element_exists(selector)? && driver.element_enabled(selector)? == enabled {
            break;
        }
        if std::time::Instant::now() >= deadline {
            return Err(RecordError::AssertMismatch {
                intent: intent.to_string(),
                expected: format!("element {}", state(enabled)),
                actual: format!("element {}", state(!enabled)),
            });
        }
        std::thread::sleep(ASSERT_POLL_INTERVAL);
    }
    Ok(())
}
