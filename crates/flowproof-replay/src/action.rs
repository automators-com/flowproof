//! Carrying out one recorded action, with the dialog a step declares and
//! the pointer checkpoints taken along the way.

use super::*;

/// Build the execution-time dialog arm from a recorded trace dialog,
/// resolving any `${VAR}` in the prompt reply NOW (record and replay alike,
/// exactly like `TypeText.text`), so only the reference ever lived in the
/// trace. Mirrors the record-side `flowproof_agent::rules::dialog_arm`.
pub(super) fn dialog_arm(
    dialog: &flowproof_trace::format::Dialog,
) -> Result<flowproof_driver::DialogArm, flowproof_trace::secret::MissingSecret> {
    use flowproof_trace::format::DialogDisposition as D;
    let reply = match &dialog.reply {
        Some(reply) => Some(flowproof_trace::secret::resolve_refs(reply)?),
        None => None,
    };
    Ok(flowproof_driver::DialogArm {
        disposition: match dialog.disposition {
            D::Accept => flowproof_driver::DialogDisposition::Accept,
            D::Dismiss => flowproof_driver::DialogDisposition::Dismiss,
        },
        message: dialog.message.clone(),
        reply,
    })
}

/// Decode a folded-in dialog out of a trigger action's params bag. A bag
/// with no `dialog` key yields `None` - the common case, and what keeps an
/// old trace replaying unchanged.
pub(super) fn dialog_from_params(
    params: &flowproof_trace::format::Params,
) -> Option<flowproof_trace::format::Dialog> {
    params
        .get("dialog")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
}

/// Arm a folded-in dialog, dispatch the trigger, then verify the DECLARED
/// dialog fired as recorded - the replay-side mirror of the record path. An
/// unresolved `${VAR}` in the reply, or a declared dialog that did not open
/// or was handled differently, is a step FAILURE (`Ok(Err(reason))`), not a
/// hard error. With no dialog this is a plain dispatch.
pub(super) fn dispatch_with_dialog<D: AppDriver>(
    driver: &mut D,
    dialog: Option<&flowproof_trace::format::Dialog>,
    dispatch: impl FnOnce(&mut D) -> Result<(), flowproof_driver::DriverError>,
) -> Result<Result<(), String>, ReplayError> {
    let arm = match dialog {
        Some(dialog) => match dialog_arm(dialog) {
            Ok(arm) => {
                driver.arm_dialog(arm.clone())?;
                Some(arm)
            }
            Err(missing) => return Ok(Err(missing.to_string())),
        },
        None => None,
    };
    dispatch(driver)?;
    if let Some(arm) = arm {
        let fired = driver.take_fired_dialog();
        if let Err(reason) = flowproof_driver::verify_dialog(&arm, fired.as_ref()) {
            return Ok(Err(reason));
        }
    }
    Ok(Ok(()))
}

/// Perform a step's action. Only assertions compare a reading against the
/// flow, so an action's failure is a reason alone.
pub(super) fn act<D: AppDriver>(
    driver: &mut D,
    step: &Step,
    base_url: &str,
    visual_paths: &VisualPaths,
    captures: &mut std::collections::HashMap<String, String>,
    mut recorder: Option<&mut flowproof_driver::RunRecorder>,
) -> Result<(Result<(), String>, StepMatch), ReplayError> {
    Ok(match &step.action {
        // Mid-flow navigation: `url` (relative paths resolve against the
        // flow's origin; `${VAR}` refs resolve now) or `reload: true`.
        Action::AgentRun(params) => (
            driver
                .agent_segment(&params.steps, Some(&params.cassette), captures)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            StepMatch::default(),
        ),
        Action::Launch(params) => {
            if params.get("reload").and_then(|v| v.as_bool()) == Some(true) {
                driver.reload()?;
                (Ok(()), StepMatch::default())
            } else if let Some(url) = params.get("url").and_then(|v| v.as_str()) {
                match flowproof_trace::secret::resolve_refs(url) {
                    Ok(path) => {
                        driver.navigate(&flowproof_driver::absolute_url(&path, base_url))?;
                        (Ok(()), StepMatch::default())
                    }
                    Err(e) => (Err(e.to_string()), StepMatch::default()),
                }
            } else {
                (
                    Err("launch step without url or reload".to_string()),
                    StepMatch::default(),
                )
            }
        }
        Action::Click(params) => match resolve_target(driver, &step.selectors)? {
            Some((target, rung)) => {
                let matched = StepMatch::from_rung(&step.selectors, Some(rung), 0);
                match wait_actionable(driver, &target, actionable_timeout(step))? {
                    Ok(()) => {
                        let dialog = dialog_from_params(params);
                        // An offset click carries where inside the box to
                        // hit; without it, the midpoint, as before.
                        let at = params
                            .get("x_pct")
                            .and_then(|v| v.as_f64())
                            .zip(params.get("y_pct").and_then(|v| v.as_f64()));
                        let (x_pct, y_pct) = at.unwrap_or((50.0, 50.0));
                        pointer_checkpoint(&mut recorder, driver, &target, x_pct, y_pct);
                        let outcome =
                            dispatch_with_dialog(driver, dialog.as_ref(), |d| match at {
                                Some((x, y)) => d.click_at(&target, x, y),
                                None => d.invoke(&target),
                            })?;
                        (outcome, matched)
                    }
                    Err(reason) => (Err(reason), matched),
                }
            }
            None => (
                Err("no selector rung resolved to a live element".to_string()),
                StepMatch::default(),
            ),
        },
        Action::Capture(params) => match resolve_target(driver, &step.selectors)? {
            Some((target, rung)) => {
                let matched = StepMatch::from_rung(&step.selectors, Some(rung), 0);
                let Some(name) = params.get("name").and_then(|v| v.as_str()) else {
                    return Ok((Err("capture step has no name".into()), matched));
                };
                // Read at execution time, on replay exactly as on record -
                // which is why the value never needs to be in the trace.
                // `count` picks the reading; the indirection is the same.
                let value = if params.get("count").and_then(|v| v.as_bool()) == Some(true) {
                    let found = flowproof_driver::count_matching(
                        driver,
                        &target,
                        flowproof_driver::COUNT_DIAGNOSTIC_CAP,
                    )?;
                    // Unreachable while the target resolved, since a
                    // resolved element is a first match - but stated
                    // rather than assumed, because "0" is the one value
                    // this capture must never quietly hand on.
                    if found == 0 {
                        return Ok((
                            Err(
                                "nothing matched, so the count would be a guess - to assert \
                                 emptiness use 'the \"<target>\" appears 0 times'"
                                    .to_string(),
                            ),
                            matched,
                        ));
                    }
                    found.to_string()
                } else {
                    driver.read_text(&target)?
                };
                captures.insert(name.to_string(), value);
                (Ok(()), matched)
            }
            None => (
                Err("no selector rung resolved to a live element".to_string()),
                StepMatch::default(),
            ),
        },
        // No target — a download belongs to the surface, not an element,
        // read the same way on replay as on record: at execution time,
        // never from the trace.
        Action::CaptureDownload(params) => {
            let Some(name) = params.get("name").and_then(|v| v.as_str()) else {
                return Ok((
                    Err("capture-download step has no name".into()),
                    StepMatch::default(),
                ));
            };
            let timeout_ms = params
                .get("timeout_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(60_000);
            match driver.wait_for_download(std::time::Duration::from_millis(timeout_ms)) {
                Ok(path) => {
                    captures.insert(name.to_string(), path.display().to_string());
                    (Ok(()), StepMatch::default())
                }
                Err(e) => (Err(e.to_string()), StepMatch::default()),
            }
        }
        Action::SetChecked(params) => match resolve_target(driver, &step.selectors)? {
            Some((target, rung)) => {
                let matched = StepMatch::from_rung(&step.selectors, Some(rung), 0);
                if let Err(reason) = wait_actionable(driver, &target, actionable_timeout(step))? {
                    return Ok((Err(reason), matched));
                }
                let checked = params
                    .get("checked")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                // Set-state: the driver no-ops when the control already
                // reads the wanted value, and verifies that it took.
                match driver.set_checked(&target, checked) {
                    Ok(()) => (Ok(()), matched),
                    Err(e) => (Err(e.to_string()), matched),
                }
            }
            None => (
                Err("no selector rung resolved to a live element".to_string()),
                StepMatch::default(),
            ),
        },
        // An empty selector list means "type into the focused element".
        Action::TypeText(params) if step.selectors.is_empty() => {
            match flowproof_trace::secret::resolve_refs(&params.text) {
                Ok(value) => {
                    driver.type_focused(&value)?;
                    // Read back unless the value came from a reference: a
                    // masked password field never shows it.
                    if !params.text.contains("${")
                        && driver.typed_value_arrived(&value)? == Some(false)
                    {
                        return Ok((
                            Err(format!(
                                "typed '{value}' but it never appeared on screen - nothing had focus, or the keystrokes went to something else"
                            )),
                            StepMatch::default(),
                        ));
                    }
                    (Ok(()), StepMatch::default())
                }
                Err(e) => (Err(e.to_string()), StepMatch::default()),
            }
        }
        Action::TypeText(params) => match resolve_target(driver, &step.selectors)? {
            Some((target, rung)) => {
                let matched = StepMatch::from_rung(&step.selectors, Some(rung), 0);
                if let Err(reason) = wait_actionable(driver, &target, actionable_timeout(step))? {
                    return Ok((Err(reason), matched));
                }
                // A multi-selection is one commit of a whole set, so it is
                // decided before the single-value path: `values` is
                // authoritative wherever it is present, and `text` carries
                // only the first option for a reader that shows text.
                if let Some(values) = params.extra.get("values").and_then(|v| v.as_array()) {
                    let wanted: Vec<String> = values
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect();
                    return Ok((
                        match driver.select_options(&target, &wanted) {
                            Ok(()) => Ok(()),
                            Err(e) => Err(e.to_string()),
                        },
                        matched,
                    ));
                }
                // The trace stores references, never values. A
                // `${captured.x}` resolves from this run's captures and a
                // `${VAR}` from the environment, both at the moment of
                // typing, in one pass: a captured value is text the app
                // showed and is never read for `${VAR}` references.
                match flowproof_trace::captures::resolve(&params.text, captures) {
                    Ok(value) => {
                        // `replace: true` marks fill semantics: clear the
                        // current value first (`Clear the … field` records
                        // this with an empty text).
                        let replace =
                            params.extra.get("replace").and_then(|v| v.as_bool()) == Some(true);
                        if replace {
                            driver.clear_text(&target)?;
                        }
                        if !value.is_empty() {
                            driver.type_text(&target, &value)?;
                            // Read back unless the value came from a `${VAR}`
                            // reference: a masked password field never shows
                            // it. A captured value is read back like any other.
                            if !flowproof_trace::secret::has_refs(&params.text)
                                && driver.typed_value_arrived(&value)? == Some(false)
                            {
                                return Ok((
                                    Err(format!(
                                        "typed '{value}' but it never appeared on screen - the click missed the field, or the keystrokes went to something else"
                                    )),
                                    matched,
                                ));
                            }
                        }
                        (Ok(()), matched)
                    }
                    Err(e) => (Err(e.to_string()), matched),
                }
            }
            None => (
                Err("no selector rung resolved to a live element".to_string()),
                StepMatch::default(),
            ),
        },
        Action::PressKey(params) => {
            let mods: Vec<flowproof_driver::KeyMod> = params
                .modifiers
                .iter()
                .map(|m| match m {
                    flowproof_trace::format::KeyModifier::Ctrl => flowproof_driver::KeyMod::Ctrl,
                    flowproof_trace::format::KeyModifier::Alt => flowproof_driver::KeyMod::Alt,
                    flowproof_trace::format::KeyModifier::Shift => flowproof_driver::KeyMod::Shift,
                    flowproof_trace::format::KeyModifier::Win => flowproof_driver::KeyMod::Meta,
                    // Portable primary modifier: the same trace presses
                    // Meta on macOS and Ctrl everywhere else.
                    flowproof_trace::format::KeyModifier::Mod => {
                        if cfg!(target_os = "macos") {
                            flowproof_driver::KeyMod::Meta
                        } else {
                            flowproof_driver::KeyMod::Ctrl
                        }
                    }
                })
                .collect();
            driver.press_key(&params.key, &mods)?;
            (Ok(()), StepMatch::default())
        }
        Action::Upload(params) => match resolve_target(driver, &step.selectors)? {
            Some((target, rung)) => {
                let matched = StepMatch::from_rung(&step.selectors, Some(rung), 0);
                // No actionability gate: file inputs are conventionally
                // hidden behind styled buttons (Playwright's setInputFiles
                // does not require visibility either).
                driver.set_files(&target, std::slice::from_ref(&params.path))?;
                (Ok(()), matched)
            }
            None => (
                Err("no selector rung resolved to a live element".to_string()),
                StepMatch::default(),
            ),
        },
        Action::RightClick(params) => match resolve_target(driver, &step.selectors)? {
            Some((target, rung)) => {
                let matched = StepMatch::from_rung(&step.selectors, Some(rung), 0);
                match wait_actionable(driver, &target, actionable_timeout(step))? {
                    Ok(()) => {
                        pointer_checkpoint(&mut recorder, driver, &target, 50.0, 50.0);
                        let dialog = dialog_from_params(params);
                        let outcome = dispatch_with_dialog(driver, dialog.as_ref(), |d| {
                            d.context_click(&target)
                        })?;
                        (outcome, matched)
                    }
                    Err(reason) => (Err(reason), matched),
                }
            }
            None => (
                Err("no selector rung resolved to a live element".to_string()),
                StepMatch::default(),
            ),
        },
        Action::DoubleClick(params) => match resolve_target(driver, &step.selectors)? {
            Some((target, rung)) => {
                let matched = StepMatch::from_rung(&step.selectors, Some(rung), 0);
                match wait_actionable(driver, &target, actionable_timeout(step))? {
                    Ok(()) => {
                        pointer_checkpoint(&mut recorder, driver, &target, 50.0, 50.0);
                        let dialog = dialog_from_params(params);
                        let outcome = dispatch_with_dialog(driver, dialog.as_ref(), |d| {
                            d.double_click(&target)
                        })?;
                        (outcome, matched)
                    }
                    Err(reason) => (Err(reason), matched),
                }
            }
            None => (
                Err("no selector rung resolved to a live element".to_string()),
                StepMatch::default(),
            ),
        },
        // Hover: the driver moves the pointer onto the element ONCE; the
        // engine synthesizes no pointer movement between steps, so the
        // hover state persists until the author's next explicit pointer
        // action.
        Action::Hover(params) => match resolve_target(driver, &step.selectors)? {
            Some((target, rung)) => {
                let matched = StepMatch::from_rung(&step.selectors, Some(rung), 0);
                match wait_actionable(driver, &target, actionable_timeout(step))? {
                    Ok(()) => {
                        pointer_checkpoint(&mut recorder, driver, &target, 50.0, 50.0);
                        let dialog = dialog_from_params(params);
                        let outcome =
                            dispatch_with_dialog(driver, dialog.as_ref(), |d| d.hover(&target))?;
                        (outcome, matched)
                    }
                    Err(reason) => (Err(reason), matched),
                }
            }
            None => (
                Err("no selector rung resolved to a live element".to_string()),
                StepMatch::default(),
            ),
        },
        // Drag: BOTH ends resolve through the ordinary ladder, and the drop
        // target gets the same actionability wait the source does. A drag
        // onto something not yet actionable is the flake this mechanism was
        // deferred over; waiting for it is cheaper than re-running.
        Action::Drag(params) => {
            let onto: Vec<flowproof_trace::format::Selector> = params
                .get("onto")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            match (
                resolve_target(driver, &step.selectors)?,
                resolve_target(driver, &onto)?,
            ) {
                (Some((from, rung)), Some((to, _))) => {
                    let matched = StepMatch::from_rung(&step.selectors, Some(rung), 0);
                    let timeout = actionable_timeout(step);
                    match (
                        wait_actionable(driver, &from, timeout)?,
                        wait_actionable(driver, &to, timeout)?,
                    ) {
                        (Ok(()), Ok(())) => {
                            pointer_checkpoint(&mut recorder, driver, &from, 50.0, 50.0);
                            let outcome = driver.drag(&from, &to);
                            if outcome.is_ok() {
                                pointer_checkpoint(&mut recorder, driver, &to, 50.0, 50.0);
                            }
                            (outcome.map_err(|e| e.to_string()), matched)
                        }
                        (Err(reason), _) | (_, Err(reason)) => (Err(reason), matched),
                    }
                }
                (None, _) => (
                    Err("no selector rung resolved the drag source".to_string()),
                    StepMatch::default(),
                ),
                (_, None) => (
                    Err("no selector rung resolved the drop target".to_string()),
                    StepMatch::default(),
                ),
            }
        }
        // Scroll a container/element/page. An empty selector list is a page
        // scroll (`Scroll to the bottom`); otherwise the target scrolls (as a
        // container for top/bottom, or into the viewport). Instant, no
        // settle-wait: the driver verifies it took, and the next assertion
        // auto-waits.
        Action::Scroll(params) => {
            let to = if params.get("into_view").and_then(|v| v.as_bool()) == Some(true) {
                Some(flowproof_driver::ScrollTo::IntoView)
            } else if let Some(px) = params.get("to_px").and_then(|v| v.as_u64()) {
                Some(flowproof_driver::ScrollTo::Offset(px as u32))
            } else {
                match params.get("to").and_then(|v| v.as_str()) {
                    Some("bottom") => Some(flowproof_driver::ScrollTo::Bottom),
                    Some("top") => Some(flowproof_driver::ScrollTo::Top),
                    _ => None,
                }
            };
            match to {
                None => (
                    Err("scroll step has neither `to` nor `into_view`".to_string()),
                    StepMatch::default(),
                ),
                Some(to) if step.selectors.is_empty() => {
                    driver.scroll(None, to)?;
                    (Ok(()), StepMatch::default())
                }
                Some(to) => match resolve_target(driver, &step.selectors)? {
                    Some((target, rung)) => {
                        let matched = StepMatch::from_rung(&step.selectors, Some(rung), 0);
                        match driver.scroll(Some(&target), to) {
                            Ok(()) => (Ok(()), matched),
                            Err(e) => (Err(e.to_string()), matched),
                        }
                    }
                    None => (
                        Err("no selector rung resolved to a live element".to_string()),
                        StepMatch::default(),
                    ),
                },
            }
        }
        // Visual assertions need filesystem context the generic checker
        // doesn't have (baselines + run artifacts) — handled here.
        Action::Assert(Assertion::VisualDiff {
            baseline,
            threshold,
            masks,
            region: _,
        }) => (
            check_visual(driver, baseline, *threshold, masks, visual_paths)?,
            StepMatch::default(),
        ),
        other => (
            Err(format!("action not supported in this slice: {other:?}")),
            StepMatch::default(),
        ),
    })
}

pub(super) fn pointer_checkpoint<D: AppDriver>(
    recorder: &mut Option<&mut flowproof_driver::RunRecorder>,
    driver: &mut D,
    selector: &flowproof_driver::UiaSelector,
    x_pct: f64,
    y_pct: f64,
) {
    if let Some(recorder) = recorder.as_deref_mut() {
        recorder.pointer_event(driver, selector, x_pct, y_pct);
    }
}
