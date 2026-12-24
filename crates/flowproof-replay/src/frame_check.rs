//! Judging a check whose target sits inside a same-origin iframe.

use super::*;

/// Poll `read` until the text expectation in `expect` holds or `deadline`
/// passes. Provenance-agnostic: the caller decides what "read the text"
/// means (an element, the whole surface).
/// Judge an assertion whose target sits inside a same-origin iframe.
///
/// The three probe states stay distinct all the way to the verdict:
/// a frame that has not rendered yet keeps polling (it may still appear), a
/// cross-origin frame stops immediately with its own message (waiting cannot
/// fix a same-origin-policy wall, and reporting it as "absent" would be a
/// lie that passes a `does not show` assertion), and a reached frame is
/// judged on what is actually inside it.
pub(super) fn check_framed_expectation<D: AppDriver>(
    driver: &mut D,
    expect: &serde_json::Value,
    query: &flowproof_driver::FrameQuery,
    deadline: Instant,
    rung: usize,
) -> Result<(Verdict, Option<usize>), ReplayError> {
    use flowproof_driver::FrameProbe;
    let inner = query
        .inner_css
        .as_deref()
        .or(query.inner_id.as_deref())
        .or(query.inner_text.as_deref())
        .unwrap_or("the target");
    let wanted_present = expect.get("element_present").and_then(|v| v.as_bool());
    let text_want = text_expectation(expect);
    let expected = match text_want {
        Some((raw, _)) => match flowproof_trace::secret::resolve_refs(raw) {
            Ok(resolved) => Some(resolved),
            Err(e) => return Ok((Err(e.to_string().into()), Some(rung))),
        },
        None => None,
    };
    let ocr = driver.reads_text_by_ocr()?;
    let mut fault: Option<flowproof_driver::DriverError> = None;
    let mut last: Option<String> = None;
    let mut missing_frame: Option<Vec<String>> = None;
    let mut read_ok = false;
    loop {
        match tolerate(driver.probe_frame(query), &mut fault)? {
            // A cross-origin frame is a hard stop, not a failed
            // expectation: the flow asked for something this engine
            // cannot honestly answer.
            Some(FrameProbe::CrossOrigin) => {
                return Err(ReplayError::Driver(flowproof_driver::DriverError::Browser(
                    flowproof_driver::frame_miss(&query.frame, &FrameProbe::CrossOrigin),
                )));
            }
            Some(FrameProbe::NoFrame { available }) => {
                read_ok = true;
                missing_frame = Some(available);
            }
            Some(FrameProbe::Ready { present, text }) => {
                read_ok = true;
                missing_frame = None;
                if let Some(want) = wanted_present {
                    if present == want {
                        return Ok((Ok(()), Some(rung)));
                    }
                } else if let (Some((_, negated)), Some(expected)) = (text_want, expected.as_ref())
                {
                    // A target that is not in the frame has no text to
                    // judge: an absent element must not satisfy a `does
                    // not show` assertion by accident.
                    if present && text_matches(expect, expected, negated, &text, ocr) {
                        return Ok((Ok(()), Some(rung)));
                    }
                    last = present.then_some(text);
                } else {
                    return Ok((
                        Err(format!("unsupported iframe expectation: {expect}").into()),
                        Some(rung),
                    ));
                }
            }
            None => {}
        }
        if Instant::now() >= deadline {
            if !read_ok {
                return Err(exhausted(fault));
            }
            if let Some(available) = missing_frame {
                return Ok((
                    Err(flowproof_driver::frame_miss(
                        &query.frame,
                        &FrameProbe::NoFrame { available },
                    )
                    .into()),
                    Some(rung),
                ));
            }
            let frame = &query.frame;
            let failure = match (wanted_present, text_want) {
                (Some(true), _) => Failure::mismatch(
                    format!("expected '{inner}' inside iframe '{frame}', but it never appeared there"),
                    format!("'{inner}' inside iframe '{frame}'"),
                    "never appeared",
                ),
                (Some(false), _) => Failure::mismatch(
                    format!("expected '{inner}' to be gone from iframe '{frame}', but it is still there"),
                    format!("'{inner}' gone from iframe '{frame}'"),
                    "still there",
                ),
                (None, Some((raw, negated))) => {
                    let verb = if negated { "no text" } else { "text" };
                    let wanted = format!("{verb} '{raw}' inside iframe '{frame}'");
                    match &last {
                        // Named as INSIDE the frame, so a passing-looking
                        // page element outside it cannot be mistaken for
                        // the thing that was read.
                        Some(text) => {
                            let shown = if flowproof_trace::secret::has_refs(raw) {
                                "<masked>"
                            } else {
                                text.as_str()
                            };
                            Failure::mismatch(
                                format!("expected {wanted}, got '{shown}'"),
                                wanted,
                                format!("'{shown}'"),
                            )
                        }
                        None => Failure::mismatch(
                            format!("'{inner}' was never found inside iframe '{frame}'"),
                            wanted,
                            format!("'{inner}' not found"),
                        ),
                    }
                }
                (None, None) => format!("unsupported iframe expectation: {expect}").into(),
            };
            return Ok((Err(failure), Some(rung)));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}
