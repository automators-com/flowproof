//! Reading an expectation out of a recorded check and polling for it: text,
//! url, cookie and page title, plus how a failed reading is tolerated.

use super::*;

/// Extract the text expectation from an `element_state` expect object:
/// `(raw expectation, negated)`. None when it carries no text expectation.
pub(super) fn text_expectation(expect: &serde_json::Value) -> Option<(&str, bool)> {
    // An emptiness check carries no expected text; text_matches reads the
    // `value_empty` flag directly. Return an empty needle so the poll loop
    // still runs.
    if expect.get("value_empty").is_some() {
        return Some(("", false));
    }
    if let Some(e) = expect.get("value_not_contains").and_then(|v| v.as_str()) {
        Some((e, true))
    } else if let Some(e) = expect.get("value_contains").and_then(|v| v.as_str()) {
        Some((e, false))
    } else {
        expect
            .get("value_equals")
            .and_then(|v| v.as_str())
            .map(|e| (e, false))
    }
}

/// The expectations blank text would satisfy on any page: a positive
/// contains (a count rides on `value_contains`) and the non-exact url and
/// title forms.
pub(super) const NEEDLE_KEYS: [&str; 3] = ["value_contains", "url_contains", "title_contains"];

/// [`BlankRefs`](flowproof_trace::secret::BlankRefs) for the first of
/// `keys` whose expected text only its `${VAR}` references made blank. An
/// unset variable is left to the check itself, which names it.
pub(super) fn blank_expectation(
    expect: &serde_json::Value,
    keys: &[&str],
) -> Option<flowproof_trace::secret::BlankRefs> {
    keys.iter().find_map(|key| {
        let raw = expect.get(*key)?.as_str()?;
        let resolved = flowproof_trace::secret::resolve_refs(raw).ok()?;
        flowproof_trace::secret::blank_refs(raw, &resolved)
    })
}

/// Whether `text` satisfies the expectation — one predicate for every
/// provenance (element text, surface text, later OCR text).
///
/// Case-insensitive FALLBACK, mirroring element anchors: an exact match
/// always wins; when it misses, lowercased comparison decides.
///
/// The fallback is deliberately **widening-only**, so it can never turn a
/// passing trace into a failing one. That means the NEGATIVE form does not
/// get it: `page does not show friends` passed against a rendered "FRIENDS"
/// before the fallback existed, and mirroring the positive form there would
/// start failing it. Symmetry is the lesser property - a recorded trace
/// that passed must keep passing. Counts widen the same way: a nonzero
/// case-sensitive count IS the count, and the lowercased count is consulted
/// only when the case-sensitive one found nothing.
/// `ocr` is the driver's [`AppDriver::reads_text_by_ocr`]: recognized text
/// also gets [`flowproof_driver::ocr_text_contains`] for the positive
/// `contains` form, the one `page shows` compiles to. Mirrored by the
/// recorder's `assert_holds`.
pub(super) fn text_matches(
    expect: &serde_json::Value,
    expected: &str,
    negated: bool,
    text: &str,
    ocr: bool,
) -> bool {
    if let Some(want_empty) = expect.get("value_empty").and_then(|v| v.as_bool()) {
        return flowproof_driver::normalize_visible_text(text)
            .trim()
            .is_empty()
            == want_empty;
    }
    let text = flowproof_driver::normalize_visible_text(text);
    let expected = flowproof_driver::normalize_visible_text(expected);
    let (text_ci, expected_ci) = (text.to_lowercase(), expected.to_lowercase());
    if negated {
        !text.contains(&expected)
    } else if let Some(n) = expect.get("count").and_then(|v| v.as_u64()) {
        flowproof_driver::text_occurrences(&expected, &text) as u64 == n
    } else if expect.get("value_contains").is_some() {
        flowproof_driver::text_contains(&text, &expected)
            || (ocr && flowproof_driver::ocr_text_contains(&text, &expected))
    } else if expect.get("normalize").and_then(|v| v.as_str()) == Some("numeric") {
        matches!(
            (numeric_value(&text), expected.parse::<f64>()),
            (Some(actual), Ok(wanted)) if actual == wanted
        )
    } else {
        text == expected || text_ci == expected_ci
    }
}

pub(super) fn check_text_expectation<F>(
    expect: &serde_json::Value,
    deadline: Instant,
    rung: Option<usize>,
    ocr: bool,
    mut read: F,
) -> Result<(Verdict, Option<usize>), ReplayError>
where
    F: FnMut() -> Result<String, flowproof_driver::DriverError>,
{
    let Some((raw, negated)) = text_expectation(expect) else {
        return Ok((
            Err(format!("unsupported element_state expectation: {expect}").into()),
            rung,
        ));
    };
    let expected = match flowproof_trace::secret::resolve_refs(raw) {
        Ok(expected) => expected,
        Err(e) => return Ok((Err(e.to_string().into()), rung)),
    };
    let mut fault: Option<flowproof_driver::DriverError> = None;
    let mut last_text: Option<String> = None;
    loop {
        // A `None` here is a transport fault: the app was never asked, so
        // nothing was learned about it. Keep polling within the budget.
        if let Some(text) = tolerate(read(), &mut fault)? {
            if text_matches(expect, &expected, negated, &text, ocr) {
                return Ok((Ok(()), rung));
            }
            last_text = Some(text);
        }
        if Instant::now() >= deadline {
            let Some(text) = last_text else {
                // The deadline expired without a single successful read:
                // this is an infrastructure failure, not a failed
                // expectation. Reporting it as "expected X, got ''" would
                // send a caller healing a trace that is not broken.
                return Err(exhausted(fault));
            };
            // A count assertion fails on the NUMBER of occurrences, so the
            // number found is the one fact that fixes the step. Dumping the
            // surface text instead buries it in a page-sized haystack, which
            // is exactly what makes an off-by-one count unfixable from CI
            // output alone.
            if let Some(n) = expect.get("count").and_then(|v| v.as_u64()) {
                let found = flowproof_driver::text_occurrences(&expected, &text);
                return Ok((
                    Err(Failure::mismatch(
                        format!("expected text '{raw}' {n} times, found {found}"),
                        format!("text '{raw}' {n} times"),
                        format!("{found} times"),
                    )),
                    rung,
                ));
            }
            let shown = if flowproof_trace::secret::has_refs(raw) {
                "<masked>"
            } else {
                text.as_str()
            };
            if let Some(want_empty) = expect.get("value_empty").and_then(|v| v.as_bool()) {
                let failure = if want_empty {
                    Failure::mismatch(
                        format!("expected the target to be empty, but it shows '{shown}'"),
                        "empty",
                        format!("'{shown}'"),
                    )
                } else {
                    Failure::mismatch(
                        "expected the target to be non-empty, but it is empty".to_string(),
                        "not empty",
                        "empty",
                    )
                };
                return Ok((Err(failure), rung));
            }
            let verb = if negated { "no text" } else { "text" };
            return Ok((
                Err(Failure::mismatch(
                    format!("expected {verb} '{raw}', got '{shown}'"),
                    format!("{verb} '{raw}'"),
                    format!("'{shown}'"),
                )),
                rung,
            ));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// The `page url` expectation carried by an `element_state`, if any:
/// `(expected, exact)` where exact distinguishes `is` from `contains`.
pub(super) fn url_expectation(expect: &serde_json::Value) -> Option<(&str, bool)> {
    expect
        .get("url_equals")
        .and_then(|v| v.as_str())
        .map(|e| (e, true))
        .or_else(|| {
            expect
                .get("url_contains")
                .and_then(|v| v.as_str())
                .map(|e| (e, false))
        })
}

/// Poll the surface's URL until the expectation holds or `deadline` passes.
/// Mirrors [`check_text_expectation`]: transport faults are misses, a
/// budget that expires with no reading at all is a driver error, and the
/// message keeps the RAW expectation so a `${VAR}` never leaks.
/// `{"cookie": "<name>", "cookie_fact": "..."}` - the cookie assertions.
pub(super) fn cookie_expectation(expect: &serde_json::Value) -> Option<(&str, &str)> {
    let name = expect.get("cookie").and_then(|v| v.as_str())?;
    let fact = expect
        .get("cookie_fact")
        .and_then(|v| v.as_str())
        .unwrap_or("exists");
    Some((name, fact))
}

/// Judge a cookie assertion. Auto-waits like the url pair: a cookie lands
/// with a login RESPONSE, which races the navigation that preceded it.
/// Value-free throughout - the probe carries no value to compare or print.
pub(super) fn check_cookie_expectation<D: AppDriver>(
    driver: &mut D,
    name: &str,
    fact: &str,
    deadline: Instant,
) -> Result<(Verdict, Option<usize>), ReplayError> {
    let mut fault: Option<flowproof_driver::DriverError> = None;
    let mut last: Option<String> = None;
    loop {
        if let Some(probe) = tolerate(driver.probe_cookie(name), &mut fault)? {
            match flowproof_driver::cookie_verdict(name, fact, &probe) {
                Ok(()) => {
                    // Passing `is secure` over plain http certifies nothing:
                    // browsers exempt localhost. The step passes, and the run
                    // says why it may not mean what it looks like.
                    if let Some(url) = tolerate(driver.current_url(), &mut fault)? {
                        if let Some(warning) =
                            flowproof_driver::secure_over_http_warning(fact, &url)
                        {
                            eprintln!("{warning}");
                        }
                    }
                    return Ok((Ok(()), None));
                }
                Err(reason) => last = Some(reason),
            }
        }
        if Instant::now() >= deadline {
            let Some(reason) = last else {
                return Err(exhausted(fault));
            };
            return Ok((Err(reason.into()), None));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// `title_equals` / `title_contains`, the document-title siblings of the url
/// pair. `true` means exact.
pub(super) fn title_expectation(expect: &serde_json::Value) -> Option<(&str, bool)> {
    expect
        .get("title_equals")
        .and_then(|v| v.as_str())
        .map(|e| (e, true))
        .or_else(|| {
            expect
                .get("title_contains")
                .and_then(|v| v.as_str())
                .map(|e| (e, false))
        })
}

/// Judge a page-title assertion. Auto-waits like the url pair, and for the
/// same reason: an SPA sets `document.title` after the route commits, so a
/// single read would be racy by construction. An empty title is reported as
/// empty rather than as a bare '' the reader has to decode.
pub(super) fn check_title_expectation<F>(
    raw: &str,
    exact: bool,
    deadline: Instant,
    mut read: F,
) -> Result<(Verdict, Option<usize>), ReplayError>
where
    F: FnMut() -> Result<String, flowproof_driver::DriverError>,
{
    let expected = match flowproof_trace::secret::resolve_refs(raw) {
        Ok(expected) => expected,
        Err(e) => return Ok((Err(e.to_string().into()), None)),
    };
    let mut fault: Option<flowproof_driver::DriverError> = None;
    let mut last: Option<String> = None;
    loop {
        if let Some(title) = tolerate(read(), &mut fault)? {
            let hit = if exact {
                flowproof_driver::normalize_visible_text(&title).trim()
                    == flowproof_driver::normalize_visible_text(&expected).trim()
            } else {
                flowproof_driver::text_contains(&title, &expected)
            };
            if hit {
                return Ok((Ok(()), None));
            }
            last = Some(title);
        }
        if Instant::now() >= deadline {
            let Some(title) = last else {
                return Err(exhausted(fault));
            };
            let verb = if exact {
                "page title"
            } else {
                "page title containing"
            };
            if title.trim().is_empty() {
                return Ok((
                    Err(Failure::mismatch(
                        format!("expected {verb} '{raw}', but the page title is empty"),
                        format!("{verb} '{raw}'"),
                        "an empty page title",
                    )),
                    None,
                ));
            }
            let shown = if flowproof_trace::secret::has_refs(raw) {
                "<masked>".to_string()
            } else {
                title
            };
            return Ok((
                Err(Failure::mismatch(
                    format!("expected {verb} '{raw}', got '{shown}'"),
                    format!("{verb} '{raw}'"),
                    format!("'{shown}'"),
                )),
                None,
            ));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

pub(super) fn check_url_expectation<F>(
    expect: &serde_json::Value,
    raw: &str,
    exact: bool,
    deadline: Instant,
    mut read: F,
) -> Result<(Verdict, Option<usize>), ReplayError>
where
    F: FnMut() -> Result<String, flowproof_driver::DriverError>,
{
    let _ = expect;
    let expected = match flowproof_trace::secret::resolve_refs(raw) {
        Ok(expected) => expected,
        Err(e) => return Ok((Err(e.to_string().into()), None)),
    };
    let mut fault: Option<flowproof_driver::DriverError> = None;
    let mut last: Option<String> = None;
    loop {
        if let Some(url) = tolerate(read(), &mut fault)? {
            if flowproof_driver::url_matches(&expected, exact, &url) {
                return Ok((Ok(()), None));
            }
            last = Some(url);
        }
        if Instant::now() >= deadline {
            let Some(url) = last else {
                return Err(exhausted(fault));
            };
            let shown = if flowproof_trace::secret::has_refs(raw) {
                "<masked>".to_string()
            } else {
                url
            };
            let verb = if exact { "url" } else { "url containing" };
            return Ok((
                Err(Failure::mismatch(
                    format!("expected {verb} '{raw}', got '{shown}'"),
                    format!("{verb} '{raw}'"),
                    format!("'{shown}'"),
                )),
                None,
            ));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// One reading inside an auto-wait poll loop. A [`DriverError::Transport`]
/// fault is a MISS (`Ok(None)`) rather than an error: the assertion's
/// contract is "this holds within N seconds", and a dead socket on one
/// poll is an observation about the harness, not about the app. Every
/// other driver error still propagates and fails the step.
pub(super) fn tolerate<T>(
    result: Result<T, flowproof_driver::DriverError>,
    fault: &mut Option<flowproof_driver::DriverError>,
) -> Result<Option<T>, ReplayError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.is_transient() => {
            *fault = Some(e);
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

/// The wait budget expired with no successful reading at all - surface the
/// transport fault that kept eating the polls.
pub(super) fn exhausted(fault: Option<flowproof_driver::DriverError>) -> ReplayError {
    match fault {
        Some(e) => ReplayError::Driver(e),
        // Unreachable in practice: a loop only ends with no reading when a
        // fault was tolerated. Kept total rather than panicking.
        None => ReplayError::Driver(flowproof_driver::DriverError::Transport(
            "the assertion never completed a reading".into(),
        )),
    }
}

// These tests live in `tests/unit/expectations.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/expectations.rs"]
mod tests;
