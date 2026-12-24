//! Checking one recorded assertion: element state on the page, and the
//! checks made outside the app (database, request, spreadsheet).

use super::*;

/// `kept` receives what a passing `assert_api` step's `capture:` read.
pub(super) fn check_assertion<D: AppDriver>(
    driver: &mut D,
    assertion: &Assertion,
    selectors: &[Selector],
    captures: &std::collections::HashMap<String, String>,
    api_corpus: &mut Vec<(String, String)>,
    kept: &mut Vec<(String, String)>,
) -> Result<(Verdict, Option<usize>), ReplayError> {
    match assertion {
        Assertion::ElementState {
            expect,
            selector_ref,
        } => {
            if let Some(blank) = blank_expectation(expect, &NEEDLE_KEYS) {
                return Ok((Err(blank.to_string().into()), None));
            }
            // A text assertion immediately after navigation can otherwise
            // spend its whole recorded poll budget reading a real but
            // transitional shell state. Web's `scene` is network-aware and
            // returns only after the current page has settled; drivers that
            // cannot provide a scene keep their previous behavior. This is
            // best-effort because losing diagnostics/authoring inventory
            // must not turn a readable assertion into a driver failure.
            if text_expectation(expect).is_some() || title_expectation(expect).is_some() {
                let _ = driver.scene();
            }
            let primary = selector_ref.unwrap_or(0);
            // Prefer the recorded rung, then fall through the rest of the
            // ladder — same degradation semantics as action targets. The
            // resolver runs INSIDE the poll loop: the target element may
            // legitimately still be appearing (a toast, a modal).
            let resolve = |driver: &mut D,
                           fault: &mut Option<flowproof_driver::DriverError>|
             -> Result<Option<(UiaSelector, usize)>, ReplayError> {
                let order =
                    std::iter::once(primary).chain((0..selectors.len()).filter(|&i| i != primary));
                for rung in order {
                    let Some(uia) = selectors.get(rung).and_then(selector_to_uia) else {
                        continue;
                    };
                    // A transport fault here is a miss, not an answer: the
                    // rung was never actually tested against the app.
                    if tolerate(driver.element_exists(&uia), fault)?.unwrap_or(false) {
                        return Ok(Some((uia, rung)));
                    }
                }
                Ok(None)
            };
            // Assertions auto-wait: poll until the expectation holds or the
            // RECORDED timeout elapses — deterministic (bounded, and the
            // bound travels in the trace), no sleeps in specs.
            let timeout_ms = expect
                .get("timeout_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(DEFAULT_ASSERT_TIMEOUT_MS);
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);

            // Surface-scoped: no selector to resolve — every adapter
            // answers `surface_text` its own way (page / window subtree /
            // OCR frame).
            // `page url is|contains` reads the surface's LOCATION rather
            // than its text. Same poll, same recorded bound: an SPA
            // redirect lands asynchronously, so this must auto-wait like
            // everything else.
            if let Some((raw, exact)) = url_expectation(expect) {
                return check_url_expectation(expect, raw, exact, deadline, || {
                    driver.current_url()
                });
            }
            // A cookie is a fact about the surface, not a reading of its
            // text: same poll, same recorded bound.
            if let Some((name, fact)) = cookie_expectation(expect) {
                let (name, fact) = (name.to_string(), fact.to_string());
                return check_cookie_expectation(driver, &name, &fact, deadline);
            }
            // The title is another reading of the same surface, on the same
            // poll and the same recorded bound.
            if let Some((raw, exact)) = title_expectation(expect) {
                return check_title_expectation(raw, exact, deadline, || driver.page_title());
            }
            if expect.get("scope").and_then(|v| v.as_str()) == Some("surface") {
                let ocr = driver.reads_text_by_ocr()?;
                return check_text_expectation(expect, deadline, None, ocr, || {
                    driver.surface_text()
                });
            }

            // Framed: the target lives in a same-origin iframe, which is a
            // separate document. It gets its own reader rather than the
            // ordinary ladder, and the frame is a HARD FENCE - a miss
            // inside the frame never falls back to a same-named element on
            // the page outside it.
            if let Some(query) = selectors
                .get(primary)
                .and_then(selector_to_uia)
                .and_then(|uia| uia.frame.clone())
            {
                return check_framed_expectation(driver, expect, &query, deadline, primary);
            }

            // Count expectations: how MANY match, which the ordinal every
            // adapter already implements can answer without a new driver
            // capability. `wanted + 1` questions decide it; counting
            // further is paid only to describe a failure.
            if let Some(wanted) = expect.get("element_count").and_then(|v| v.as_u64()) {
                let wanted = wanted as usize;
                let count_failure = |found: String| {
                    Failure::mismatch(
                        format!("expected {wanted} matching elements, found {found}"),
                        format!("{wanted} matching elements"),
                        found,
                    )
                };
                let mut last: Verdict = Err(String::new().into());
                // Did the app ever actually answer? If every poll was a
                // transport fault, nothing was learned and the run errors
                // rather than reporting a count it never saw.
                let mut read_ok = false;
                loop {
                    let mut fault: Option<flowproof_driver::DriverError> = None;
                    let uia = selectors
                        .get(primary)
                        .and_then(selector_to_uia)
                        .ok_or_else(|| {
                            ReplayError::UnknownApp("count without a selector".into())
                        })?;
                    match tolerate(
                        flowproof_driver::count_matching(driver, &uia, wanted + 1),
                        &mut fault,
                    )? {
                        Some(found) if found == wanted => {
                            return Ok((Ok(()), Some(primary)));
                        }
                        Some(found) => {
                            read_ok = true;
                            last = Err(count_failure(found.to_string()));
                        }
                        // A transport fault says nothing about the app, so
                        // it is a miss inside the budget, not an answer.
                        None => {}
                    }
                    if Instant::now() >= deadline {
                        if !read_ok {
                            return Err(exhausted(fault));
                        }
                        // Count further now, so the failure names what was
                        // there rather than only what was not.
                        let mut ignored = None;
                        if let Some(actual) = tolerate(
                            flowproof_driver::count_matching(
                                driver,
                                &uia,
                                flowproof_driver::COUNT_DIAGNOSTIC_CAP,
                            ),
                            &mut ignored,
                        )? {
                            let actual = if actual >= flowproof_driver::COUNT_DIAGNOSTIC_CAP {
                                format!("{actual} or more")
                            } else {
                                actual.to_string()
                            };
                            last = Err(count_failure(actual));
                        }
                        return Ok((last, Some(primary)));
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
            }

            // A reveal click's guard: the click that opened a menu while
            // recording runs only while its target still cannot be clicked.
            // One reading, like every guard. A target that cannot be read
            // counts as not clickable, so the recorded click runs, as it did.
            if let Some(wanted) = expect
                .get("element_receives_events")
                .and_then(|v| v.as_bool())
            {
                let receives = match selectors.get(primary).and_then(selector_to_uia) {
                    Some(uia) if driver.element_exists(&uia).unwrap_or(false) => driver
                        .element_reachable(&uia)
                        .map(|answer| answer.unwrap_or(true))
                        .unwrap_or(false),
                    _ => false,
                };
                let verdict = if receives == wanted {
                    Ok(())
                } else {
                    let (seen, wanted) = if receives {
                        ("clickable", "not clickable yet")
                    } else {
                        ("not clickable", "clickable")
                    };
                    Err(Failure::mismatch(
                        format!("expected the element to be {wanted}, it is {seen}"),
                        wanted,
                        seen,
                    ))
                };
                return Ok((verdict, Some(primary)));
            }

            // Presence expectations: the element being there (or gone) IS
            // the assertion — no text involved.
            if let Some(wanted_present) = expect.get("element_present").and_then(|v| v.as_bool()) {
                let mut read_ok = false;
                // Whether the last completed poll found the element in the
                // DOM but not rendered - the difference between "your
                // selector is wrong" and "your app never showed it".
                let mut hidden = false;
                loop {
                    // Scoped per iteration: only THIS poll's fault decides
                    // whether "gone" was actually observed.
                    let mut fault: Option<flowproof_driver::DriverError> = None;
                    let resolved = resolve(driver, &mut fault)?;
                    // Resolving is only half of `is visible`: a hidden
                    // element answers every selector, so a presence-only
                    // check makes the assertion unfailable. A surface with
                    // no notion of rendered-ness keeps the presence answer.
                    let visible = match &resolved {
                        Some((uia, _)) => tolerate(driver.element_visible(uia), &mut fault)?
                            .map(|v| v.unwrap_or(true)),
                        None => Some(false),
                    };
                    read_ok |= fault.is_none();
                    if fault.is_none() {
                        hidden = resolved.is_some() && visible == Some(false);
                    }
                    match (&resolved, visible, wanted_present) {
                        (Some((_, rung)), Some(true), true) => {
                            return Ok((Ok(()), Some(*rung)));
                        }
                        // "gone" must be proven by a reading that happened,
                        // not by a fault that prevented one. Rendered-ness
                        // counts: a `display:none` element IS gone to the
                        // user, which is what the assertion is about.
                        (_, Some(false), false) if fault.is_none() => {
                            return Ok((Ok(()), resolved.map(|(_, rung)| rung)));
                        }
                        _ => {}
                    }
                    if Instant::now() >= deadline {
                        if !read_ok {
                            return Err(exhausted(fault));
                        }
                        let (reason, wanted, seen) = if wanted_present && hidden {
                            (
                                "expected element to be visible, but it is present and not rendered",
                                "visible",
                                "present, not rendered",
                            )
                        } else if wanted_present {
                            (
                                "expected element to be visible, but it never appeared",
                                "visible",
                                "never appeared",
                            )
                        } else {
                            (
                                "expected element to be gone, but it is still on screen",
                                "gone",
                                "still on screen",
                            )
                        };
                        let failure = Failure::mismatch(reason.to_string(), wanted, seen);
                        return Ok((Err(failure), resolved.map(|(_, rung)| rung)));
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
            }

            // Computed assertion: compare against a value captured earlier
            // in THIS flow. The captured value lives only in memory - the
            // trace stores the name, never the number.
            if let Some(name) = expect.get("capture").and_then(|v| v.as_str()) {
                let offset = expect.get("offset").and_then(|v| v.as_f64());
                let Some(captured) = captures.get(name) else {
                    let mut names: Vec<&str> = captures.keys().map(String::as_str).collect();
                    names.sort_unstable();
                    let scope = if names.is_empty() {
                        "no captures in scope".to_string()
                    } else {
                        format!("in scope: {}", names.join(", "))
                    };
                    // An unknown capture is a spec error, not an app
                    // failure: the flow cannot be judged at all.
                    return Err(ReplayError::Driver(flowproof_driver::DriverError::Browser(
                        format!("capture '{name}' was never remembered ({scope})"),
                    )));
                };
                let mut last: Option<String> = None;
                let mut fault: Option<flowproof_driver::DriverError> = None;
                loop {
                    if let Some((uia, rung)) = resolve(driver, &mut fault)? {
                        if let Some(text) = tolerate(driver.read_text(&uia), &mut fault)? {
                            match flowproof_driver::capture_matches(captured, offset, &text) {
                                Ok(true) => return Ok((Ok(()), Some(rung))),
                                Ok(false) => last = Some(text),
                                // A non-numeric side cannot become numeric
                                // by waiting: fail now, saying which side.
                                Err(why) => return Ok((Err(why.into()), Some(rung))),
                            }
                        }
                    }
                    if Instant::now() >= deadline {
                        if last.is_none() && fault.is_some() {
                            return Err(exhausted(fault));
                        }
                        let wanted = match offset {
                            None => format!("capture '{name}' ('{captured}')"),
                            Some(o) => format!(
                                "capture '{name}' ('{captured}') {} {}",
                                if o < 0.0 { "-" } else { "+" },
                                o.abs()
                            ),
                        };
                        let shown = last.unwrap_or_else(|| "<element not found>".to_string());
                        return Ok((
                            Err(Failure::mismatch(
                                format!("expected {wanted}, got '{shown}'"),
                                wanted,
                                format!("'{shown}'"),
                            )),
                            None,
                        ));
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
            }

            // Checkbox state: same poll shape as enabled/disabled, but a
            // driver answer of None means "not a checkbox", which is a
            // different failure from "checked when it should not be" and
            // must be reported as such.
            if let Some(wanted) = expect.get("checked").and_then(|v| v.as_bool()) {
                let mut last: Option<Option<bool>> = None;
                let mut fault: Option<flowproof_driver::DriverError> = None;
                loop {
                    if let Some((uia, rung)) = resolve(driver, &mut fault)? {
                        if let Some(seen) = tolerate(driver.element_checked(&uia), &mut fault)? {
                            if seen == Some(wanted) {
                                return Ok((Ok(()), Some(rung)));
                            }
                            last = Some(seen);
                        }
                    }
                    if Instant::now() >= deadline {
                        if last.is_none() && fault.is_some() {
                            return Err(exhausted(fault));
                        }
                        let state = |c: bool| if c { "checked" } else { "not checked" };
                        let shown = match last {
                            Some(Some(c)) => state(c).to_string(),
                            Some(None) => "not a checkbox".to_string(),
                            None => "<element not found>".to_string(),
                        };
                        return Ok((
                            Err(Failure::mismatch(
                                format!("expected checkbox {}, got {shown}", state(wanted)),
                                state(wanted),
                                shown,
                            )),
                            None,
                        ));
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
            }

            // Enabled/disabled expectations: resolve the element, ask the
            // driver for its interactive state, poll until it matches.
            if let Some(wanted_enabled) = expect.get("enabled").and_then(|v| v.as_bool()) {
                let mut last: Option<bool> = None;
                let mut fault: Option<flowproof_driver::DriverError> = None;
                loop {
                    if let Some((uia, rung)) = resolve(driver, &mut fault)? {
                        if let Some(enabled) = tolerate(driver.element_enabled(&uia), &mut fault)? {
                            if enabled == wanted_enabled {
                                return Ok((Ok(()), Some(rung)));
                            }
                            last = Some(enabled);
                        }
                    }
                    if Instant::now() >= deadline {
                        if last.is_none() && fault.is_some() {
                            return Err(exhausted(fault));
                        }
                        let state = |e: bool| if e { "enabled" } else { "disabled" };
                        let shown = match last {
                            Some(e) => state(e).to_string(),
                            None => "<element not found>".to_string(),
                        };
                        return Ok((
                            Err(Failure::mismatch(
                                format!(
                                    "expected element to be {}, got {shown}",
                                    state(wanted_enabled)
                                ),
                                state(wanted_enabled),
                                shown,
                            )),
                            None,
                        ));
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
            }

            // Attribute assertion: EXACT, case-sensitive value comparison
            // (no text ladder) or presence. Web-only at execution; a non-web
            // adapter's `element_attribute` refuses with a reason. Checked
            // before the text branch because it also uses `value_equals`.
            if let Some(name) = expect.get("attribute").and_then(|v| v.as_str()) {
                let present = expect.get("present").and_then(|v| v.as_bool());
                let value_raw = expect.get("value_equals").and_then(|v| v.as_str());
                let negate = expect.get("negate").and_then(|v| v.as_bool()) == Some(true);
                // A value form may carry a `${VAR}` secret: resolve for the
                // comparison only, keep the raw reference in messages.
                let wanted = match value_raw {
                    Some(raw) => match flowproof_trace::secret::resolve_refs(raw) {
                        Ok(v) => Some(v),
                        Err(e) => return Ok((Err(e.to_string().into()), None)),
                    },
                    None => None,
                };
                let mut last: Option<Option<String>> = None;
                let mut fault: Option<flowproof_driver::DriverError> = None;
                loop {
                    if let Some((uia, rung)) = resolve(driver, &mut fault)? {
                        if let Some(attr) =
                            tolerate(driver.element_attribute(&uia, name), &mut fault)?
                        {
                            let holds = match present {
                                Some(want) => attr.is_some() == want,
                                None => flowproof_driver::attribute_value_matches(
                                    wanted.as_deref().unwrap_or_default(),
                                    negate,
                                    attr.as_deref(),
                                ),
                            };
                            if holds {
                                return Ok((Ok(()), Some(rung)));
                            }
                            last = Some(attr);
                        }
                    }
                    if Instant::now() >= deadline {
                        if last.is_none() && fault.is_some() {
                            return Err(exhausted(fault));
                        }
                        let word = |p: bool| if p { "present" } else { "absent" };
                        let failure = match (present, &last) {
                            (Some(want), Some(attr)) => Failure::mismatch(
                                format!(
                                    "expected attribute `{name}` {}, got {}",
                                    word(want),
                                    word(attr.is_some())
                                ),
                                format!("attribute `{name}` {}", word(want)),
                                format!("attribute `{name}` {}", word(attr.is_some())),
                            ),
                            (None, Some(attr)) => {
                                let raw = value_raw.unwrap_or_default();
                                let want_phrase = if negate {
                                    format!("attribute `{name}` not '{raw}'")
                                } else {
                                    format!("attribute `{name}` = '{raw}'")
                                };
                                let got = match attr {
                                    None => format!("the element has no `{name}` attribute"),
                                    Some(v) => {
                                        let shown = if flowproof_trace::secret::has_refs(raw) {
                                            "<masked>".to_string()
                                        } else {
                                            format!("'{v}'")
                                        };
                                        format!("attribute `{name}` = {shown}")
                                    }
                                };
                                Failure::mismatch(
                                    format!("expected {want_phrase}, got {got}"),
                                    want_phrase,
                                    got,
                                )
                            }
                            (_, None) => format!(
                                "expected attribute `{name}`, but the element was not found"
                            )
                            .into(),
                        };
                        return Ok((Err(failure), None));
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
            }

            // Computed-style assertion: colors compare canonically, keywords
            // case-insensitively (see `style_matches`, shared with record).
            // Web-only at execution.
            if let Some(prop) = expect.get("style").and_then(|v| v.as_str()) {
                let raw = expect
                    .get("value_equals")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let negate = expect.get("negate").and_then(|v| v.as_bool()) == Some(true);
                let wanted = match flowproof_trace::secret::resolve_refs(raw) {
                    Ok(v) => v,
                    Err(e) => return Ok((Err(e.to_string().into()), None)),
                };
                let mut last: Option<String> = None;
                let mut fault: Option<flowproof_driver::DriverError> = None;
                loop {
                    if let Some((uia, rung)) = resolve(driver, &mut fault)? {
                        if let Some(actual) =
                            tolerate(driver.element_computed_style(&uia, prop), &mut fault)?
                        {
                            match flowproof_driver::style_matches(prop, &wanted, negate, &actual) {
                                Ok(true) => return Ok((Ok(()), Some(rung))),
                                Ok(false) => last = Some(actual),
                                // Unparseable computed / non-color expected:
                                // waiting cannot fix it, so fail now.
                                Err(why) => return Ok((Err(why.into()), Some(rung))),
                            }
                        }
                    }
                    if Instant::now() >= deadline {
                        if last.is_none() && fault.is_some() {
                            return Err(exhausted(fault));
                        }
                        let want = if negate {
                            format!("style {prop} is not '{raw}'")
                        } else {
                            format!("style {prop} is '{raw}'")
                        };
                        let shown = last
                            .map(|s| format!("computed {prop} '{s}'"))
                            .unwrap_or_else(|| "<element not found>".to_string());
                        return Ok((
                            Err(Failure::mismatch(
                                format!("expected {want}, got {shown}"),
                                want,
                                shown,
                            )),
                            None,
                        ));
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
            }

            let Some((raw, negated)) = text_expectation(expect) else {
                return Ok((
                    Err(format!("unsupported element_state expectation: {expect}").into()),
                    None,
                ));
            };
            // Expectations may reference `${VAR}` secrets: resolve for the
            // comparison only — messages keep the raw reference, and the
            // live text is masked too, so a failure never leaks the value.
            let expected = match flowproof_trace::secret::resolve_refs(raw) {
                Ok(expected) => expected,
                Err(e) => return Ok((Err(e.to_string().into()), None)),
            };
            let mut last: Option<(String, usize)> = None;
            let mut fault: Option<flowproof_driver::DriverError> = None;
            loop {
                if let Some((uia, rung)) = resolve(driver, &mut fault)? {
                    if let Some(text) = tolerate(driver.read_text(&uia), &mut fault)? {
                        if text_matches(
                            expect,
                            &expected,
                            negated,
                            &text,
                            driver.reads_text_by_ocr()?,
                        ) {
                            return Ok((Ok(()), Some(rung)));
                        }
                        last = Some((text, rung));
                    }
                }
                if Instant::now() >= deadline {
                    if last.is_none() && fault.is_some() {
                        return Err(exhausted(fault));
                    }
                    let (rung, shown) = match &last {
                        Some((text, rung)) => {
                            let shown = if flowproof_trace::secret::has_refs(raw) {
                                "<masked>"
                            } else {
                                text.as_str()
                            };
                            (Some(*rung), shown)
                        }
                        None => (None, "<element not found>"),
                    };
                    let verb = if negated {
                        "no element text"
                    } else {
                        "element text"
                    };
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
        // Out-of-band: the posted record / the API response, not the pixel.
        // The trace stores the connection NAME and raw `${VAR}`-bearing
        // query/url; both resolve here, at the moment of use.
        Assertion::Sql {
            connection,
            query,
            expect,
        } => {
            let equals = expect
                .as_ref()
                .and_then(|e| e.get("equals"))
                .and_then(|v| v.as_str());
            let probe = flowproof_driver::oob::OobProbe::Sql {
                connection: connection.clone(),
                query: flowproof_trace::secret::resolve_refs(query)?,
                equals: match equals {
                    Some(e) => Some(flowproof_trace::secret::resolve_refs(e)?),
                    None => None,
                },
            };
            let (verdict, rung, _) = poll_oob(&probe, oob_timeout(expect.as_ref()), assertion)?;
            Ok((verdict, rung))
        }
        Assertion::Api {
            request,
            status,
            expect,
        } => {
            // Captures from earlier steps and `${VAR}`s resolve in one
            // pass, the same as `TypeText`: a captured value is never read
            // for references. An unknown capture fails the step.
            let sub = |text: &str| flowproof_trace::captures::resolve(text, captures);
            let resolved = (|| {
                let headers: std::collections::BTreeMap<_, _> = request
                    .headers
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), sub(v)?)))
                    .collect::<Result<_, flowproof_trace::captures::Unresolved>>()?;
                let body = request
                    .body
                    .as_ref()
                    .map(|b| flowproof_trace::captures::resolve_json(b, captures))
                    .transpose()?;
                Ok::<_, flowproof_trace::captures::Unresolved>((sub(&request.url)?, body, headers))
            })();
            let (url, body, headers) = match resolved {
                Ok(parts) => parts,
                Err(flowproof_trace::captures::Unresolved::Capture(reason)) => {
                    return Ok((Err(reason.into()), None))
                }
                Err(flowproof_trace::captures::Unresolved::Secret(missing)) => {
                    return Err(missing.into())
                }
            };
            // A substring check against blank text holds on any response,
            // leaving only the status to fail the step.
            if let Some(blank) = expect
                .as_ref()
                .and_then(|e| blank_expectation(e, &["body_contains", "header_contains"]))
            {
                return Ok((Err(blank.to_string().into()), None));
            }
            let probe = flowproof_driver::oob::OobProbe::Api {
                count: expect
                    .as_ref()
                    .and_then(|e| e.get("count"))
                    .and_then(|v| v.as_u64())
                    .map(flowproof_driver::oob::ArrayCount::Exactly)
                    .or_else(|| {
                        expect
                            .as_ref()
                            .and_then(|e| e.get("count_at_least"))
                            .and_then(|v| v.as_u64())
                            .map(flowproof_driver::oob::ArrayCount::AtLeast)
                    }),
                retry: expect
                    .as_ref()
                    .and_then(|e| e.get("retry"))
                    .and_then(|v| v.as_bool()),
                method: request.method.clone(),
                // Trace carries raw ${VAR} refs in the url, body leaves and
                // header values; the probe gets the resolved data.
                url,
                body,
                headers,
                status: *status,
                // Resolved like `equals` above: the trace carries the raw
                // ${VAR}; only the live probe sees the value.
                body_contains: match expect
                    .as_ref()
                    .and_then(|e| e.get("body_contains"))
                    .and_then(|v| v.as_str())
                {
                    Some(needle) => Some(flowproof_trace::secret::resolve_refs(needle)?),
                    None => None,
                },
                body_json: expect
                    .as_ref()
                    .and_then(|e| e.get("body_json"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                // A `${VAR}` in `equals` resolves here at probe time, exactly
                // like `body_contains`: the trace carries only the raw ref.
                equals: match expect.as_ref().and_then(|e| e.get("equals")) {
                    Some(serde_json::Value::String(s)) => Some(serde_json::Value::String(
                        flowproof_trace::secret::resolve_refs(s)?,
                    )),
                    Some(other) => Some(other.clone()),
                    None => None,
                },
                // The header name is literal; a `${VAR}` in the value predicate
                // resolves here at probe time, exactly like `body_contains`.
                header: expect
                    .as_ref()
                    .and_then(|e| e.get("header"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                header_equals: match expect
                    .as_ref()
                    .and_then(|e| e.get("header_equals"))
                    .and_then(|v| v.as_str())
                {
                    Some(want) => Some(flowproof_trace::secret::resolve_refs(want)?),
                    None => None,
                },
                header_contains: match expect
                    .as_ref()
                    .and_then(|e| e.get("header_contains"))
                    .and_then(|v| v.as_str())
                {
                    Some(want) => Some(flowproof_trace::secret::resolve_refs(want)?),
                    None => None,
                },
            };
            let (mut verdict, rung, body) =
                poll_oob(&probe, oob_timeout(expect.as_ref()), assertion)?;
            if verdict.is_ok() {
                let capture = flowproof_driver::oob::capture_paths(expect.as_ref());
                match flowproof_driver::oob::capture_json(
                    body.as_deref().unwrap_or_default(),
                    &capture,
                ) {
                    Ok(values) => kept.extend(values),
                    Err(reason) => verdict = Err(reason.into()),
                }
            }
            // The response body joins the corpus a secret-leak scan reads, held
            // in memory for this run only and re-observed identically at record.
            if let Some(text) = body {
                api_corpus.push(("an assert_api response body".to_string(), text));
            }
            Ok((verdict, rung))
        }
        Assertion::Spreadsheet {
            path,
            sheet,
            at,
            column,
            row_contains,
            expect,
        } => {
            // The trace stores references, never values: `${captured.x}`
            // (the export this checks is often itself a captured download
            // path) resolves from this run's captures, then `${VAR}` from
            // the environment, in one pass like `TypeText`.
            let path = match flowproof_trace::captures::resolve(path, captures) {
                Ok(text) => text,
                Err(flowproof_trace::captures::Unresolved::Capture(reason)) => {
                    return Ok((Err(reason.into()), None))
                }
                Err(flowproof_trace::captures::Unresolved::Secret(missing)) => {
                    return Err(missing.into())
                }
            };
            let probe = flowproof_driver::oob::OobProbe::Spreadsheet {
                path,
                sheet: sheet.clone(),
                at: at.clone(),
                column: column.clone(),
                row_contains: row_contains.clone(),
                equals: expect
                    .as_ref()
                    .and_then(|e| e.get("equals"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                contains: expect
                    .as_ref()
                    .and_then(|e| e.get("contains"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
            };
            let (verdict, rung, _) = poll_oob(&probe, oob_timeout(expect.as_ref()), assertion)?;
            Ok((verdict, rung))
        }
        other => Ok((
            Err(format!("assertion kind not supported in this slice: {other:?}").into()),
            None,
        )),
    }
}

pub(super) fn oob_timeout(expect: Option<&serde_json::Value>) -> u64 {
    expect
        .and_then(|e| e.get("timeout_ms"))
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_ASSERT_TIMEOUT_MS)
}

/// An out-of-band probe's outcome: the assertion verdict, the selector rung
/// it matched (always `None` for OOB probes), and the probe's response body
/// (an `Api` probe's response text, the corpus a secret-leak scan reads;
/// `None` otherwise).
pub(super) type ProbeOutcome = (Verdict, Option<usize>, Option<String>);

/// Auto-wait an out-of-band probe like any other assertion.
///
/// The probe only ever holds resolved values, so its reasons quote them: an
/// `equals` it compared, a needle it looked for, a url a transport error
/// names. Each reason is masked against `assertion` - the trace's own form,
/// which holds every `${VAR}` the probe resolved - before it leaves here.
pub(super) fn poll_oob(
    probe: &flowproof_driver::oob::OobProbe,
    timeout_ms: u64,
    assertion: &Assertion,
) -> Result<ProbeOutcome, ReplayError> {
    // A mutation is sent ONCE: re-firing it to wait for convergence would
    // deliver the write again on every tick (see oob::is_retryable).
    let retryable = flowproof_driver::oob::is_retryable(probe);
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let templates = serde_json::to_string(assertion).unwrap_or_default();
    loop {
        match flowproof_driver::oob::check(probe)? {
            Ok(body) => return Ok((Ok(()), None, body)),
            Err(reason) => {
                let reason = flowproof_trace::secret::mask_values(&reason, &[&templates]);
                if !retryable {
                    let reason = format!("{reason} ({})", flowproof_driver::oob::RETRY_HINT);
                    return Ok((Err(reason.into()), None, None));
                }
                if Instant::now() >= deadline {
                    return Ok((Err(reason.into()), None, None));
                }
                std::thread::sleep(POLL_INTERVAL);
            }
        }
    }
}
