//! Running one step: its waits, its action or assertion, and the `when`
//! and repeat conditions that decide whether it runs at all.

use super::*;

/// How a step's target was found: which ladder tier matched, and whether
/// that was a fallback below the recorded primary rung (drift signal).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct StepMatch {
    pub(super) tier: Option<SelectorTier>,
    pub(super) degraded: bool,
}

impl StepMatch {
    pub(super) fn from_rung(selectors: &[Selector], rung: Option<usize>, primary: usize) -> Self {
        Self {
            tier: rung.and_then(|r| selectors.get(r)).map(|s| s.tier),
            degraded: rung.is_some_and(|r| r != primary),
        }
    }
}

pub(super) fn execute_step<D: AppDriver>(
    driver: &mut D,
    step: &Step,
    base_url: &str,
    visual_paths: &VisualPaths,
    captures: &mut std::collections::HashMap<String, String>,
    api_corpus: &mut Vec<(String, String)>,
    recorder: Option<&mut flowproof_driver::RunRecorder>,
) -> Result<(Verdict, StepMatch), ReplayError> {
    for condition in &step.sync.pre {
        if let Err(reason) = wait_for_condition(driver, condition, &step.selectors)? {
            return Ok((
                Err(format!("precondition failed: {reason}").into()),
                StepMatch::default(),
            ));
        }
    }

    let (outcome, matched) = match &step.action {
        // Visual assertions are judged with the actions, which have the
        // filesystem context they need.
        Action::Assert(assertion) if !matches!(assertion, Assertion::VisualDiff { .. }) => {
            let mut kept = Vec::new();
            let (outcome, rung) = check_assertion(
                driver,
                assertion,
                &step.selectors,
                captures,
                api_corpus,
                &mut kept,
            )?;
            captures.extend(kept);
            let primary = match assertion {
                Assertion::ElementState { selector_ref, .. } => selector_ref.unwrap_or(0),
                _ => 0,
            };
            (
                outcome,
                StepMatch::from_rung(&step.selectors, rung, primary),
            )
        }
        _ => {
            let (outcome, matched) = act(driver, step, base_url, visual_paths, captures, recorder)?;
            (outcome.map_err(Failure::from), matched)
        }
    };
    // Safety net: an UNDECLARED dialog was dismissed by the flow-wide
    // listener and fails this step deterministically, rather than hanging on
    // an unanswered dialog. A step that already failed keeps its own reason.
    if outcome.is_ok() {
        if let Some(unexpected) = driver.take_unexpected_dialog() {
            return Ok((
                Err(format!("an unexpected dialog opened: {}", unexpected.message).into()),
                matched,
            ));
        }
    }
    if outcome.is_err() {
        return Ok((outcome, matched));
    }

    for condition in &step.sync.post {
        if let Err(reason) = wait_for_condition(driver, condition, &step.selectors)? {
            return Ok((
                Err(format!("postcondition failed: {reason}").into()),
                matched,
            ));
        }
    }
    Ok((Ok(()), matched))
}

/// The first of `step.guards` that does not hold, by its condition text: an
/// ordinary `element_state` check with a zero auto-wait. Each guard id is
/// read ONCE per run and the verdict kept, because the block's own steps
/// usually change the state its condition read.
pub(super) fn failed_guard<D: AppDriver>(
    driver: &mut D,
    step: &Step,
    verdicts: &mut std::collections::HashMap<String, bool>,
    captures: &std::collections::HashMap<String, String>,
    api_corpus: &mut Vec<(String, String)>,
) -> Result<Option<String>, ReplayError> {
    for guard in &step.guards {
        let holds = match verdicts.get(&guard.id) {
            Some(holds) => *holds,
            None => {
                let holds = reading_holds(
                    driver,
                    &guard.expect,
                    &guard.selectors,
                    captures,
                    api_corpus,
                )?;
                verdicts.insert(guard.id.clone(), holds);
                holds
            }
        };
        if !holds {
            return Ok(Some(guard.condition.clone()));
        }
    }
    Ok(None)
}

/// Does a recorded condition hold RIGHT NOW? The reading a guard or a loop
/// carries: an `element_state` check whose recorded `timeout_ms` is zero.
pub(super) fn reading_holds<D: AppDriver>(
    driver: &mut D,
    expect: &serde_json::Value,
    selectors: &[Selector],
    captures: &std::collections::HashMap<String, String>,
    api_corpus: &mut Vec<(String, String)>,
) -> Result<bool, ReplayError> {
    // An unset variable stops the run by name. The check itself reports
    // it as a failed verdict, which a condition reads as "does not hold":
    // a `when:` block would be skipped with its checks unrun, and a
    // `repeat:` would run every pass before blaming the app.
    for key in [
        "value_contains",
        "value_not_contains",
        "value_equals",
        "url_contains",
        "url_equals",
        "title_contains",
        "title_equals",
    ] {
        if let Some(raw) = expect.get(key).and_then(|v| v.as_str()) {
            flowproof_trace::secret::resolve_refs(raw)?;
        }
    }
    // Either polarity: `page does not show` blank text never holds, so a
    // blank reference would skip its branch as silently as the positive
    // form takes it.
    let keys = [&NEEDLE_KEYS[..], &["value_not_contains"][..]].concat();
    if let Some(blank) = blank_expectation(expect, &keys) {
        return Err(blank.into());
    }
    let assertion = Assertion::ElementState {
        expect: expect.clone(),
        selector_ref: (!selectors.is_empty()).then_some(0),
    };
    let (outcome, _) = check_assertion(
        driver,
        &assertion,
        selectors,
        captures,
        api_corpus,
        &mut Vec::new(),
    )?;
    Ok(outcome.is_ok())
}

/// One item of replay work: a recorded step, with the loop pass it runs in
/// (1 outside any loop), or the check between two passes of a `repeat:`.
/// The trace holds every pass the recording took; replay keeps the FIRST
/// as the body and decides the count itself, against the app as it is now.
pub(super) enum Work {
    Step {
        index: usize,
        pass: u32,
    },
    Loop {
        first: usize,
        body: Vec<usize>,
        passes: u32,
    },
}
