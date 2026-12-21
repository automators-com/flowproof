//! The checks a recording makes against the live app, one function per kind
//! of `assert:` step. Each polls until the app is in the state the step names
//! or `timeout_ms` is up, and a check that never held is an
//! [`RecordError::AssertMismatch`] carrying the step's `intent`, what it
//! expected and what it found. Nothing here touches the trace: the recorder
//! writes the step once its check has passed.

use std::collections::HashMap;
use std::time::Duration;

use flowproof_driver::{AppDriver, UiaSelector};
use flowproof_trace::format::FoundIn;

use super::{
    assert_holds, describe_attribute, describe_capture, describe_style, frame_miss_detail,
    in_scope, is_needle, page_check_found_in, refuse_blank, RecordError, ASSERT_POLL_INTERVAL,
};
use crate::rules::{AttrCheck, TextMatch};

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

/// `shows` / `does not show` / `is` / `is empty`, and the url, title and
/// cookie checks: one poll over whichever reading of the surface the matcher
/// names. `selector` is `None` for a check on the whole page. Returns where on
/// the page the text was found, for a whole-page `shows` that held.
pub(super) fn text<D: AppDriver>(
    driver: &mut D,
    selector: Option<&UiaSelector>,
    expected: &str,
    matcher: TextMatch,
    timeout_ms: u64,
    intent: &str,
) -> Result<Option<FoundIn>, RecordError> {
    let targeted = || selector.expect("targeted action has a selector");
    let mut found_in = None;
    // Assertions auto-wait while recording too: the flow is
    // being performed for real, so a slow backend operation
    // takes just as long here as it will at replay. The
    // element itself may also still be appearing (a toast),
    // so existence is part of the same poll. A surface-
    // scoped assert (no selector) reads the whole surface.
    let wanted = flowproof_trace::secret::resolve_refs(expected)?;
    if is_needle(matcher) {
        refuse_blank(intent, expected, &wanted)?;
    }
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        // ONE chain over every surface reading the grammar
        // has: a cookie fact, the url, the title, the whole
        // surface, or a resolved element.
        let actual = if let TextMatch::Cookie(fact) = matcher {
            // A cookie is not text: probe the jar, judge with
            // the shared verdict, and keep polling while it is
            // still landing.
            let fact = match fact {
                crate::rules::CookieFact::Exists => "exists",
                crate::rules::CookieFact::HttpOnly => "http_only",
                crate::rules::CookieFact::Secure => "secure",
                crate::rules::CookieFact::Persistent => "persistent",
            };
            let probe = driver.probe_cookie(&wanted)?;
            match flowproof_driver::cookie_verdict(&wanted, fact, &probe) {
                Ok(()) => {
                    if let Some(warning) = flowproof_driver::secure_over_http_warning(
                        fact,
                        &driver.current_url().unwrap_or_default(),
                    ) {
                        eprintln!("{warning}");
                    }
                    break;
                }
                Err(reason) => {
                    if std::time::Instant::now() >= deadline {
                        return Err(RecordError::AssertMismatch {
                            intent: intent.to_string(),
                            expected: format!("cookie '{wanted}'"),
                            actual: reason,
                        });
                    }
                    std::thread::sleep(ASSERT_POLL_INTERVAL);
                    continue;
                }
            }
        } else if matches!(matcher, TextMatch::UrlEquals | TextMatch::UrlContains) {
            // The URL is a different reading of the surface,
            // not a different target: same poll, same bound.
            Some(driver.current_url()?)
        } else if matches!(matcher, TextMatch::TitleEquals | TextMatch::TitleContains) {
            // The title is another reading of the same surface,
            // on the same poll and bound.
            Some(driver.page_title()?)
        } else if selector.is_none() {
            Some(driver.surface_text()?)
        } else if driver.element_exists(targeted())? {
            Some(driver.read_text(targeted())?)
        } else {
            None
        };
        if let Some(actual) = &actual {
            let ocr = driver.reads_text_by_ocr()?;
            if assert_holds(actual, &wanted, matcher, ocr) {
                if selector.is_none() && matches!(matcher, TextMatch::Contains) {
                    found_in = page_check_found_in(driver, &wanted, ocr);
                }
                break;
            }
        }
        if std::time::Instant::now() >= deadline {
            // Error messages carry the RAW expectation — a
            // resolved secret must not leak through a failure.
            let subject = if selector.is_none() {
                "page"
            } else {
                "element"
            };
            let (expected, actual) = match (matcher, actual) {
                // A count assertion fails on the NUMBER of
                // occurrences, so the number found is the one
                // fact that fixes the step. The surface text
                // buries it.
                (TextMatch::CountEquals(n), Some(text)) => (
                    format!("'{expected}' {n} times"),
                    format!(
                        "found {}",
                        flowproof_driver::text_occurrences(&wanted, &text)
                    ),
                ),
                (_, Some(text)) => (format!("'{expected}'"), format!("{subject} shows '{text}'")),
                // A framed target that was never read says
                // WHY - the frame was absent, walled off by
                // the same-origin policy, or reached without
                // the element inside it. A bare "not found"
                // would send someone hunting the page for an
                // element that was never meant to be there.
                (_, None) => (
                    format!("'{expected}'"),
                    frame_miss_detail(driver, targeted()),
                ),
            };
            return Err(RecordError::AssertMismatch {
                intent: intent.to_string(),
                expected,
                actual,
            });
        }
        std::thread::sleep(ASSERT_POLL_INTERVAL);
    }
    Ok(found_in)
}

/// The file a spreadsheet check reads, with its references filled in.
///
/// The trace stores references, never values: a
/// `${captured.x}` (the downloaded export's own path is
/// the common case) resolves from this run's captures,
/// and a `${VAR}` from the environment, in one pass like
/// `TypeText`.
pub(super) fn spreadsheet_path(
    path: &str,
    captures: &HashMap<String, String>,
    intent: &str,
) -> Result<String, RecordError> {
    match flowproof_trace::captures::resolve(path, captures) {
        Ok(resolved) => Ok(resolved),
        Err(flowproof_trace::captures::Unresolved::Capture(reason)) => {
            Err(RecordError::AssertMismatch {
                intent: intent.to_string(),
                expected: "a remembered capture in the spreadsheet path".to_string(),
                actual: reason,
            })
        }
        Err(flowproof_trace::captures::Unresolved::Secret(missing)) => Err(missing.into()),
    }
}
