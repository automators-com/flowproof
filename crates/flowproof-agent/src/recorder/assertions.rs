//! The checks a recording makes against the live app, one function per kind
//! of `assert:` step. Each polls until the app is in the state the step names
//! or `timeout_ms` is up, and a check that never held is an
//! [`RecordError::AssertMismatch`] carrying the step's `intent`, what it
//! expected and what it found. Nothing here touches the trace: the recorder
//! writes the step once its check has passed.

use std::collections::HashMap;
use std::time::Duration;

use flowproof_driver::{AppDriver, UiaSelector};

use super::{
    describe_attribute, describe_capture, describe_style, in_scope, RecordError,
    ASSERT_POLL_INTERVAL,
};
use crate::rules::AttrCheck;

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

/// `shows ${captured.<name>}`, with or without `+ <number>`: waits until the
/// element's text matches the value an earlier step remembered.
pub(super) fn captured<D: AppDriver + ?Sized>(
    driver: &mut D,
    selector: &UiaSelector,
    name: &str,
    offset: Option<f64>,
    timeout_ms: u64,
    captures: &HashMap<String, String>,
    intent: &str,
) -> Result<(), RecordError> {
    let Some(captured) = captures.get(name).cloned() else {
        return Err(RecordError::AssertMismatch {
            intent: intent.to_string(),
            expected: format!("capture '{name}' to have been remembered"),
            actual: if captures.is_empty() {
                "no captures in scope".to_string()
            } else {
                format!("in scope: {}", in_scope(captures))
            },
        });
    };
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        // The element may not have rendered yet (the value
        // this compares against usually arrives with an
        // async fetch), so absence is a reason to keep
        // polling, not to read a missing element.
        let Some(actual) = driver
            .element_exists(selector)?
            .then(|| driver.read_text(selector))
            .transpose()?
        else {
            if std::time::Instant::now() >= deadline {
                return Err(RecordError::AssertMismatch {
                    intent: intent.to_string(),
                    expected: describe_capture(name, &captured, offset),
                    actual: format!("no element matched [{selector}]"),
                });
            }
            std::thread::sleep(ASSERT_POLL_INTERVAL);
            continue;
        };
        match flowproof_driver::capture_matches(&captured, offset, &actual) {
            Ok(true) => break,
            Ok(false) => {
                if std::time::Instant::now() >= deadline {
                    return Err(RecordError::AssertMismatch {
                        intent: intent.to_string(),
                        expected: describe_capture(name, &captured, offset),
                        // Both halves are complete PHRASES:
                        // the template names no subject, so
                        // a bare value would read as a
                        // sentence fragment.
                        actual: format!("element shows '{actual}'"),
                    });
                }
            }
            // A non-numeric side is a spec problem, not a
            // slow UI: fail immediately rather than waiting
            // out the bound for something that cannot change.
            Err(why) => {
                return Err(RecordError::AssertMismatch {
                    intent: intent.to_string(),
                    expected: describe_capture(name, &captured, offset),
                    actual: why,
                })
            }
        }
        std::thread::sleep(ASSERT_POLL_INTERVAL);
    }
    Ok(())
}

/// `attribute <name> is <value>` and `has attribute <name>`, with their
/// negations: waits until the element's attribute is as the step says.
pub(super) fn attribute<D: AppDriver + ?Sized>(
    driver: &mut D,
    selector: &UiaSelector,
    name: &str,
    check: &AttrCheck,
    timeout_ms: u64,
    intent: &str,
) -> Result<(), RecordError> {
    // Resolve any ${VAR} in a value form once; the message
    // keeps the raw reference.
    let wanted = match check {
        AttrCheck::Value { value, .. } => Some(flowproof_trace::secret::resolve_refs(value)?),
        AttrCheck::Present(_) => None,
    };
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        let exists = driver.element_exists(selector)?;
        let actual = if exists {
            driver.element_attribute(selector, name)?
        } else {
            None
        };
        let holds = exists
            && match check {
                AttrCheck::Value { negate, .. } => flowproof_driver::attribute_value_matches(
                    wanted.as_deref().unwrap_or_default(),
                    *negate,
                    actual.as_deref(),
                ),
                AttrCheck::Present(present) => actual.is_some() == *present,
            };
        if holds {
            break;
        }
        if std::time::Instant::now() >= deadline {
            let (expected, actual) = describe_attribute(name, check, exists, actual.as_deref());
            return Err(RecordError::AssertMismatch {
                intent: intent.to_string(),
                expected,
                actual,
            });
        }
        std::thread::sleep(ASSERT_POLL_INTERVAL);
    }
    Ok(())
}

/// `style <prop> is <value>` / `is not <value>`: waits until the element's
/// computed style is as the step says.
pub(super) fn style<D: AppDriver + ?Sized>(
    driver: &mut D,
    selector: &UiaSelector,
    prop: &str,
    value: &str,
    negate: bool,
    timeout_ms: u64,
    intent: &str,
) -> Result<(), RecordError> {
    let wanted = flowproof_trace::secret::resolve_refs(value)?;
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    let mut last: Option<String> = None;
    loop {
        if driver.element_exists(selector)? {
            let actual = driver.element_computed_style(selector, prop)?;
            match flowproof_driver::style_matches(prop, &wanted, negate, &actual) {
                Ok(true) => break,
                Ok(false) => last = Some(actual),
                // An unparseable computed value (or a non-color
                // expected) cannot resolve by waiting.
                Err(why) => {
                    return Err(RecordError::AssertMismatch {
                        intent: intent.to_string(),
                        expected: describe_style(prop, value, negate),
                        actual: why,
                    })
                }
            }
        }
        if std::time::Instant::now() >= deadline {
            return Err(RecordError::AssertMismatch {
                intent: intent.to_string(),
                expected: describe_style(prop, value, negate),
                actual: match last {
                    Some(seen) => format!("computed {prop} is '{seen}'"),
                    None => "element not found".to_string(),
                },
            });
        }
        std::thread::sleep(ASSERT_POLL_INTERVAL);
    }
    Ok(())
}
