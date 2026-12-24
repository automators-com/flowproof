//! The waits around a step: for its element to exist, and for that element
//! to be able to take the action.

use super::*;

pub(super) fn wait_for_condition<D: AppDriver>(
    driver: &mut D,
    condition: &Condition,
    selectors: &[Selector],
) -> Result<Result<(), String>, ReplayError> {
    match condition {
        Condition::ElementExists {
            timeout_ms,
            selector_ref,
        } => {
            let targets: Vec<&Selector> = match selector_ref {
                Some(i) => selectors.get(*i).into_iter().collect(),
                None => selectors.iter().collect(),
            };
            // A targetless step (key press, focused typing) has nothing to
            // wait for.
            if targets.is_empty() {
                return Ok(Ok(()));
            }
            // A driver that sees only part of the surface at once (vision:
            // one window of pixels) brings the target into view before the
            // poll, and once more before giving up - for a target that
            // rendered below the fold during the wait. Never per poll: the
            // poll is a pure read. Plan 15: without this, every off-screen
            // target timed out here before its action's own search ran.
            let reveal = |driver: &mut D| {
                if let Some(uia) = targets.iter().find_map(|s| selector_to_uia(s)) {
                    let _ = driver.reveal(&uia);
                }
            };
            reveal(driver);
            let started = Instant::now();
            let deadline = started + Duration::from_millis(*timeout_ms);
            let patience = started + Duration::from_millis((*timeout_ms).max(LOADING_PATIENCE_MS));
            let mut last_look = false;
            let mut kept_loading = false;
            loop {
                for selector in &targets {
                    if let Some(uia) = selector_to_uia(selector) {
                        if driver.element_exists(&uia)? {
                            return Ok(Ok(()));
                        }
                    }
                }
                if last_look {
                    let waited = started.elapsed().as_millis();
                    return Ok(Err(if kept_loading {
                        format!(
                            "element did not appear within {timeout_ms}ms, nor in the \
                             {waited}ms the page kept loading"
                        )
                    } else {
                        format!("element did not appear within {timeout_ms}ms")
                    }));
                }
                let now = Instant::now();
                if now >= deadline {
                    // Past the step's own time: a page still loading is
                    // waited for, up to the patience; a quiet one is not.
                    // Once caught loading it stays waited for, since a page
                    // can pause between requests with its content not yet in.
                    if now < patience && (kept_loading || driver.page_loading().unwrap_or(false)) {
                        kept_loading = true;
                        std::thread::sleep(POLL_INTERVAL);
                        continue;
                    }
                    reveal(driver);
                    last_look = true;
                    continue;
                }
                std::thread::sleep(POLL_INTERVAL);
            }
        }
        // Other condition kinds are recorded but not yet evaluated in this
        // slice; treat them as satisfied rather than silently failing runs.
        _ => Ok(Ok(())),
    }
}

/// An element can exist and still not be actionable: disabled while a
/// mutation is in flight, mid-animation, or under a toast/modal backdrop.
/// Gate element actions on enabled → stable → receives-events, polling to
/// the deadline — the flakiness class auto-waiting eliminates (issue #42).
/// Unknown answers (driver can't tell) satisfy the gate; the failure
/// message names the specific gate, which is what makes a flake
/// debuggable instead of mysterious. The pass itself is the driver's
/// [`AppDriver::actionability_gate`], so a driver that answers all three
/// questions in one round trip can.
/// How long replay will wait for something that is merely IN THE WAY.
///
/// Longer than the step's own budget, and deliberately so. A page clears an
/// occluder on its own schedule, not on ours: a carousel returns to the slide
/// carrying the button once a cycle, a toast expires, a backdrop fades. Five
/// seconds is a fraction of a rotation, so replay gave up mid-cycle on a
/// button the page would have handed back.
///
/// Waiting LONGER here than recording did is the safe direction. Recording
/// refuses at its own budget, so a step only exists in a trace because the
/// click landed; replay being more patient can therefore accept things
/// recording accepted, and never accept anything recording refused. The
/// invariant that matters — recording must not accept what replay rejects —
/// is untouched, because it is the other direction.
pub(super) const OCCLUSION_PATIENCE_MS: u64 = 30_000;

pub(super) fn wait_actionable<D: AppDriver>(
    driver: &mut D,
    target: &UiaSelector,
    timeout_ms: u64,
) -> Result<Result<(), String>, ReplayError> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    // The occluder gate gets its own, longer deadline.
    //
    // Only spending it on an occluder observed to MOVE was the obvious
    // refinement, and it was measured and thrown away: a carousel's occluder
    // keeps the same identity for longer than the short deadline, so the
    // "is it moving?" question cannot be answered before the moment it would
    // have saved. Five replays went from 5/5 green to 1/5. The cost of the
    // simple rule is that a step blocked by something permanent takes the
    // long deadline to fail, which is a price paid once per genuinely broken
    // step - against a suite that flakes, that is the better trade.
    let obscured_deadline =
        Instant::now() + Duration::from_millis(timeout_ms.max(OCCLUSION_PATIENCE_MS));
    loop {
        let gate = driver.actionability_gate(target)?;
        match gate {
            None => return Ok(Ok(())),
            Some(name) => {
                let obscured = name.starts_with("obscured");
                let due = if obscured {
                    obscured_deadline
                } else {
                    deadline
                };
                if Instant::now() >= due {
                    return Ok(Err(format!(
                        "element exists but is {name} after {waited}ms{covered}",
                        waited = if obscured {
                            timeout_ms.max(OCCLUSION_PATIENCE_MS)
                        } else {
                            timeout_ms
                        },
                        covered = driver
                            .occluding_element(target)
                            .ok()
                            .flatten()
                            .map(|what| format!(" — a {what} would receive the click"))
                            .unwrap_or_default()
                    )));
                }
                std::thread::sleep(POLL_INTERVAL);
            }
        }
    }
}

/// The auto-wait bound for the actionability gate: the step's recorded
/// existence precondition timeout when present, else the assert default.
pub(super) fn actionable_timeout(step: &Step) -> u64 {
    step.sync
        .pre
        .iter()
        .find_map(|c| match c {
            Condition::ElementExists { timeout_ms, .. } => Some(*timeout_ms),
            _ => None,
        })
        .unwrap_or(DEFAULT_ASSERT_TIMEOUT_MS)
}

// These tests live in `tests/unit/waits.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/waits.rs"]
mod tests;
