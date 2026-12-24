//! Deterministic replay of recorded traces. No LLM calls happen here, ever:
//! replay walks the selector ladder recorded in the trace and fails with a
//! structured report when a step cannot be resolved. Healing (which may call
//! a model) is a separate, explicit workflow that produces a reviewable diff.

pub mod report;
pub mod runrecord;

use std::path::Path;
use std::time::{Duration, Instant};

use flowproof_driver::{numeric_value, resolve_app, AppDriver, UiaSelector};
use flowproof_trace::format::{Action, Assertion, Condition, Header, Selector, Step};
use flowproof_trace::{SelectorTier, TraceLine};

mod assertion;
use assertion::*;

mod frame_check;
use frame_check::*;

mod expectations;
use expectations::*;

mod waits;
use waits::*;

mod target;
use target::*;

mod failure;
use failure::*;

pub use report::{RunReport, Selection, StepResult, StepStatus};
pub use runrecord::{
    ControlRecord, ControlVerdict, Evidence, FlowRecord, FlowStatus, RunDiff, RunEnv, RunRecord,
};

const LAUNCH_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(200);

/// How long a step's element is waited for past its own time while the page
/// is visibly still loading (a request in flight, a document not complete).
/// A page caught loading earns the patience; a quiet page that lacks the
/// element fails at the step's own time, as it always did. Stadtwerke
/// Flensburg's order portal showed a spinner for longer than the 5 s its
/// email field was recorded with, and went quiet for a moment (no request in
/// flight, document complete) while the spinner was still up: once a page is
/// caught loading, the patience runs to its end.
const LOADING_PATIENCE_MS: u64 = 30_000;
/// Auto-wait bound for asserts in traces recorded before timeouts existed.
const DEFAULT_ASSERT_TIMEOUT_MS: u64 = 10_000;

/// The `assert_no_secret_leak` scan to run on this replay, derived from the
/// SPEC (the trace stores no secret-leak steps; the feature is additive). A
/// replay re-observes the same corpus as record and scans it by the same
/// shared mechanism, so an unchanged system replays the same verdict. Empty
/// `assertions` means the flow does not use the feature: no corpus is
/// captured and replay behaves exactly as it always has.
#[derive(Debug, Clone, Default)]
pub struct SecretScan {
    pub assertions: Vec<flowproof_trace::secret_scan::LeakAssertion>,
}

impl SecretScan {
    /// A flow that does not assert `assert_no_secret_leak`: no capture, no
    /// scan, behaviour identical to before the feature existed.
    pub fn disabled() -> Self {
        Self::default()
    }

    fn enabled(&self) -> bool {
        !self.assertions.is_empty()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    #[error("cannot read trace {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("invalid trace: {0}")]
    Trace(#[from] flowproof_trace::TraceError),
    #[error("trace has no header line")]
    MissingHeader,
    #[error("unknown app '{0}' in trace header")]
    UnknownApp(String),
    #[error("driver error: {0}")]
    Driver(#[from] flowproof_driver::DriverError),
    #[error(transparent)]
    Secret(#[from] flowproof_trace::secret::MissingSecret),
    /// A condition whose `${VAR}` arrived blank: it would decide its branch
    /// or loop without reading the app at all.
    #[error("condition: {0}")]
    BlankRefs(#[from] flowproof_trace::secret::BlankRefs),
    #[error("{0}")]
    Selection(String),
}

/// Parse a trace file into its header and steps.
pub fn load_trace(path: &Path) -> Result<(Header, Vec<Step>), ReplayError> {
    let contents = std::fs::read_to_string(path).map_err(|source| ReplayError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let mut lines = contents.lines().filter(|l| !l.trim().is_empty());
    let header = match lines.next() {
        Some(line) => match TraceLine::parse(line)? {
            TraceLine::Header(header) => header,
            TraceLine::Step(_) => return Err(ReplayError::MissingHeader),
        },
        None => return Err(ReplayError::MissingHeader),
    };
    let mut steps = Vec::new();
    for line in lines {
        match TraceLine::parse(line)? {
            TraceLine::Step(step) => steps.push(step),
            TraceLine::Header(_) => return Err(ReplayError::MissingHeader),
        }
    }
    Ok((header, steps))
}

/// How a step's target was found: which ladder tier matched, and whether
/// that was a fallback below the recorded primary rung (drift signal).
#[derive(Debug, Clone, Copy, Default)]
struct StepMatch {
    tier: Option<SelectorTier>,
    degraded: bool,
}

impl StepMatch {
    fn from_rung(selectors: &[Selector], rung: Option<usize>, primary: usize) -> Self {
        Self {
            tier: rung.and_then(|r| selectors.get(r)).map(|s| s.tier),
            degraded: rung.is_some_and(|r| r != primary),
        }
    }
}

/// Filesystem context for `assert_screenshot`: where baselines live
/// (next to the trace) and where failure artifacts go (the run dir).
struct VisualPaths {
    baselines: std::path::PathBuf,
    run_dir: std::path::PathBuf,
}

/// Compare the live (masked) surface against the recorded baseline.
/// Outer Err = execution failure; inner Err = the assertion verdict.
fn check_visual<D: AppDriver>(
    driver: &mut D,
    baseline_file: &str,
    threshold: Option<f64>,
    masks: &[String],
    paths: &VisualPaths,
) -> Result<Result<(), String>, ReplayError> {
    use flowproof_driver::visual;
    let Some(mut frame) = driver.capture()? else {
        return Ok(Err(
            "assert_screenshot needs a driver that can capture frames".into(),
        ));
    };
    let mut rects = Vec::with_capacity(masks.len());
    for mask in masks {
        match driver.element_rect(&visual::mask_selector(mask))? {
            Some(rect) => rects.push(rect),
            None => {
                return Ok(Err(format!(
                    "assert_screenshot mask '{mask}' does not resolve to an element"
                )))
            }
        }
    }
    visual::apply_masks(&mut frame, &rects);
    let name = baseline_file
        .strip_suffix(".png")
        .unwrap_or(baseline_file)
        .to_string();
    let baseline = match visual::load_baseline(&paths.baselines, &name) {
        Ok(b) => b,
        Err(e) => return Ok(Err(e)),
    };
    let Some(result) = visual::compare(&baseline, &frame) else {
        return Ok(Err(format!(
            "screenshot is {}x{} but baseline '{name}' is {}x{} — \
             viewport changed? re-record to refresh the baseline",
            frame.width(),
            frame.height(),
            baseline.width(),
            baseline.height(),
        )));
    };
    let allowed = threshold.unwrap_or(0.0);
    if result.differing_fraction() <= allowed {
        return Ok(Ok(()));
    }
    // Reviewable failure artifacts beside the report: what we saw, and
    // where it differs.
    let dir = paths.run_dir.join("visual");
    let _ = visual::save_png(&dir.join(format!("{name}.actual.png")), &frame);
    let _ = visual::save_png(
        &dir.join(format!("{name}.diff.png")),
        &visual::diff_image(&baseline, &frame),
    );
    Ok(Err(format!(
        "visual diff {:.3}% exceeds allowed {:.3}% for baseline '{name}' \
         (see visual/{name}.diff.png)",
        result.differing_fraction() * 100.0,
        allowed * 100.0,
    )))
}

/// Build the execution-time dialog arm from a recorded trace dialog,
/// resolving any `${VAR}` in the prompt reply NOW (record and replay alike,
/// exactly like `TypeText.text`), so only the reference ever lived in the
/// trace. Mirrors the record-side `flowproof_agent::rules::dialog_arm`.
fn dialog_arm(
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
fn dialog_from_params(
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
fn dispatch_with_dialog<D: AppDriver>(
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

fn execute_step<D: AppDriver>(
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

/// Perform a step's action. Only assertions compare a reading against the
/// flow, so an action's failure is a reason alone.
fn act<D: AppDriver>(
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

/// The first of `step.guards` that does not hold, by its condition text: an
/// ordinary `element_state` check with a zero auto-wait. Each guard id is
/// read ONCE per run and the verdict kept, because the block's own steps
/// usually change the state its condition read.
fn failed_guard<D: AppDriver>(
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
fn reading_holds<D: AppDriver>(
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
enum Work {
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

fn pointer_checkpoint<D: AppDriver>(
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

/// Replay the trace at `path` against the live application. Deterministic:
/// walks recorded selectors only, stops at the first failing step. Creates
/// the run's self-contained artifact directory up front so the recording
/// bundle and the reports land together; returns it alongside the report.
pub fn run_trace<D: AppDriver>(
    path: &Path,
    driver: &mut D,
) -> Result<(RunReport, std::path::PathBuf), ReplayError> {
    run_trace_with_options(path, driver, flowproof_driver::RecordingOptions::default())
}

/// Replay with explicit visual-recording controls.
pub fn run_trace_with_options<D: AppDriver>(
    path: &Path,
    driver: &mut D,
    recording: flowproof_driver::RecordingOptions,
) -> Result<(RunReport, std::path::PathBuf), ReplayError> {
    run_trace_with_secret_scan_and_options(path, driver, &SecretScan::disabled(), recording)
}

/// Replay the trace, additionally running the flow's `assert_no_secret_leak`
/// scan against the corpus this replay re-observes (web surface text at each
/// step boundary + every `assert_api` response body). Identical to
/// [`run_trace`] when `scan` is disabled. A leak (or a corpus-less flow kind,
/// or a too-short secret) fails the run with a value-free message, exactly as
/// the record-time store-guard does.
pub fn run_trace_with_secret_scan<D: AppDriver>(
    path: &Path,
    driver: &mut D,
    scan: &SecretScan,
) -> Result<(RunReport, std::path::PathBuf), ReplayError> {
    run_trace_with_secret_scan_and_options(
        path,
        driver,
        scan,
        flowproof_driver::RecordingOptions::default(),
    )
}

/// Replay with both secret-scanning and visual-recording controls.
pub fn run_trace_with_secret_scan_and_options<D: AppDriver>(
    path: &Path,
    driver: &mut D,
    scan: &SecretScan,
    recording: flowproof_driver::RecordingOptions,
) -> Result<(RunReport, std::path::PathBuf), ReplayError> {
    run_trace_with_exports(path, driver, scan, recording, &Default::default())
        .map(|(report, run_dir, _)| (report, run_dir))
}

/// `NAME -> value` pairs an exporting replay resolved, in name order.
/// Empty unless the run passed and the spec declared `exports:`.
pub type ResolvedExports = Vec<(String, String)>;

/// Replay, additionally resolving the spec's `exports:` — the values this
/// flow hands to the flows that run after it in a suite. Each template
/// resolves its `${captured.<name>}` references from THIS run's captures
/// once every step has passed, then plain `${VAR}` refs from the
/// environment (the same resolution suite `env` gets). The resolved pairs
/// are RETURNED, never persisted by the replay engine. Ordinary runs keep
/// them in memory; an opt-in CLI suite checkpoint may persist them privately.
/// The suite runner turns
/// the pairs into env vars for the remaining flows. An export that cannot
/// resolve fails this run with its own result entry (the same shape the
/// secret-leak scan uses), because a flow whose contract to its successors
/// cannot be met has not passed — and the alternative is a downstream flow
/// failing over a variable nobody visibly set. A failed or leaking flow
/// exports nothing.
pub fn run_trace_with_exports<D: AppDriver>(
    path: &Path,
    driver: &mut D,
    scan: &SecretScan,
    recording: flowproof_driver::RecordingOptions,
    exports: &std::collections::BTreeMap<String, String>,
) -> Result<(RunReport, std::path::PathBuf, ResolvedExports), ReplayError> {
    run_trace_with_progress(path, driver, scan, recording, exports, |_| {})
}

/// [`run_trace_with_exports`] that also reports each step's result the
/// moment it is known, before the run report exists. A replay is silent
/// until it finishes otherwise, which is fine for CI and useless for a
/// person watching a 40-step SAP flow. The callback sees the same
/// `StepResult` the report will hold, skipped steps included; it must not
/// touch the driver.
pub fn run_trace_with_progress<D: AppDriver, F: FnMut(&StepResult)>(
    path: &Path,
    driver: &mut D,
    scan: &SecretScan,
    recording: flowproof_driver::RecordingOptions,
    exports: &std::collections::BTreeMap<String, String>,
    on_step: F,
) -> Result<(RunReport, std::path::PathBuf, ResolvedExports), ReplayError> {
    run_trace_selected(path, driver, scan, recording, exports, None, on_step)
}

/// Part of a trace to replay (`run --from/--until`): the spec steps asked
/// for, and one flag per trace step saying whether it is among them.
#[derive(Debug, Clone)]
pub struct TraceSelection {
    pub range: Selection,
    pub steps: Vec<bool>,
}

/// [`run_trace_with_progress`] over part of the trace. Unselected steps are
/// reported as skipped, `not selected`, never run; the report carries the
/// range so no reader takes it for a full pass. A partial run resolves no
/// `exports:`: its captures are only the selected steps'.
pub fn run_trace_selected<D: AppDriver, F: FnMut(&StepResult)>(
    path: &Path,
    driver: &mut D,
    scan: &SecretScan,
    recording: flowproof_driver::RecordingOptions,
    exports: &std::collections::BTreeMap<String, String>,
    selection: Option<&TraceSelection>,
    mut on_step: F,
) -> Result<(RunReport, std::path::PathBuf, ResolvedExports), ReplayError> {
    let (header, steps) = load_trace(path)?;
    if let Some(selection) = selection {
        if selection.steps.len() != steps.len() {
            return Err(ReplayError::Selection(
                "the trace changed after its steps were selected".into(),
            ));
        }
    }
    let selected = |index: usize| selection.is_none_or(|s| s.steps[index]);

    let base = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let run_id = chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ").to_string();
    let run_dir = base.join(".flowproof").join("runs").join(run_id);
    std::fs::create_dir_all(&run_dir).map_err(|source| ReplayError::Io {
        path: run_dir.display().to_string(),
        source,
    })?;

    // Redaction rules travel in the trace; replays mask identically without
    // the spec. Fail closed: if any recorded rule cannot be understood, no
    // frames are captured at all rather than risking an unmasked frame.
    let rules: Option<Vec<flowproof_driver::RedactionRule>> = header
        .redaction
        .iter()
        .map(|value| serde_json::from_value(value.clone()).ok())
        .collect();
    let mut recorder = recording
        .enabled()
        .then_some(rules)
        .flatten()
        .and_then(|rules| {
            flowproof_driver::RunRecorder::with_options(&run_dir, rules, recording).ok()
        });
    let target =
        if header.app.name == "web" {
            let raw = header
                .app
                .url
                .clone()
                .ok_or_else(|| ReplayError::UnknownApp("web trace without url".into()))?;
            flowproof_driver::AppTarget {
                // `${VAR}` refs in the recorded URL resolve at every replay.
                command: flowproof_trace::secret::resolve_refs(&raw)?,
                window_name: String::new(),
            }
        } else if header.app.name == "sap" {
            // The header's `url` carries the SAP Logon connection description
            // (may be a `${VAR}` ref); absent = attach to the running session.
            let raw = header.app.url.clone().unwrap_or_default();
            flowproof_driver::AppTarget {
                command: flowproof_trace::secret::resolve_refs(&raw)?,
                window_name: "SAP".into(),
            }
        } else if header.app.name == "vision" {
            // Pixels mode re-attaches to the window recorded in the header.
            let raw = header.app.window_title.clone().ok_or_else(|| {
                ReplayError::UnknownApp("vision trace without window title".into())
            })?;
            flowproof_driver::AppTarget {
                command: String::new(),
                window_name: flowproof_trace::secret::resolve_refs(&raw)?,
            }
        } else if header.app.name == "windows" {
            // An arbitrary Windows app: unlike `calc` or `notepad` there is no
            // registry entry to look up, because the SPEC supplied the command
            // line and window title. They travel in the header, raw, so a
            // `${VAR}` in either resolves fresh at every replay.
            let command =
                header.app.command.clone().ok_or_else(|| {
                    ReplayError::UnknownApp("windows trace without a command".into())
                })?;
            let window = header.app.window_title.clone().ok_or_else(|| {
                ReplayError::UnknownApp("windows trace without a window title".into())
            })?;
            flowproof_driver::AppTarget {
                command: flowproof_trace::secret::resolve_refs(&command)?,
                window_name: flowproof_trace::secret::resolve_refs(&window)?,
            }
        } else if header.app.name == "api" {
            // Out-of-band only: NoOpDriver::launch ignores this.
            flowproof_driver::AppTarget {
                command: String::new(),
                window_name: String::new(),
            }
        } else if header.app.name == "multi" {
            // A multi-surface trace: each surface launches from its own
            // target at its first activation, so the sentinel has nothing
            // to launch here. The caller supplied a surface registry (any
            // other driver's `activate_surface` refuses at the first step).
            flowproof_driver::AppTarget {
                command: String::new(),
                window_name: String::new(),
            }
        } else {
            resolve_app(&header.app.name)
                .ok_or_else(|| ReplayError::UnknownApp(header.app.name.clone()))?
        };
    // Session state travels in the header (values may be `${VAR}` refs):
    // stage it so the driver applies it before the page loads — replays
    // authenticate exactly like the recording did.
    if let Some(setup) = &header.session {
        let (cookies, local_storage) = setup.resolved()?;
        driver.stage_session(flowproof_driver::WebSession {
            cookies,
            local_storage,
        })?;
    }
    // Mock rules travel in the header: replays intercept exactly what the
    // recording intercepted, or the two executions test different things.
    if !header.mock.is_empty() {
        driver.stage_mocks(
            header
                .mock
                .iter()
                .map(|m| {
                    flowproof_driver::WebMock::from_rule_parts(
                        &m.url_contains,
                        m.method.as_deref(),
                        m.status,
                        m.content_type.as_deref(),
                        m.body.as_ref(),
                    )
                })
                .collect(),
        )?;
    }
    // The browser shape travels in the header too: a flow recorded on an
    // emulated phone viewport must not replay on a desktop one.
    if let Some(browser) = &header.browser {
        if !browser.is_empty() {
            // `downloads_dir` is the one field here resolved from `${VAR}` —
            // see `secret::resolve_downloads_dir`.
            let downloads_dir =
                flowproof_trace::secret::resolve_downloads_dir(&browser.downloads_dir)?;
            let mut config = flowproof_driver::WebBrowserConfig::from_setup_parts(
                browser
                    .viewport
                    .as_ref()
                    .map(|v| (v.width, v.height, v.device_scale_factor, v.mobile, v.touch)),
                browser.user_agent.as_deref(),
                &browser.args,
                browser.clock.as_ref().map(|c| flowproof_driver::WebClock {
                    at: c.at.clone(),
                    timezone: c.timezone.clone(),
                }),
                browser
                    .random
                    .as_ref()
                    .map(|r| flowproof_driver::WebRandom { seed: r.seed }),
                downloads_dir,
            );
            // Rejected consent dialogs at record, rejected again now; a
            // trace with no `consent` predates it and replays as recorded.
            config.reject_consent =
                browser.consent == Some(flowproof_trace::format::Consent::Reject);
            driver.stage_browser(config)?;
        }
    }
    let visual_paths = VisualPaths {
        baselines: flowproof_driver::visual::baselines_dir(path),
        run_dir: run_dir.clone(),
    };
    let started = Instant::now();
    let multi = header.app.name == "multi";
    // The header's raw `url` / `command` / `window_title`: what a driver
    // error quoting the resolved address is masked against.
    let app_templates = serde_json::to_string(&header.app).unwrap_or_default();
    if !multi {
        driver
            .launch(&target.command, &target.window_name, LAUNCH_TIMEOUT)
            .map_err(|e| e.masked(&[&app_templates]))?;
    }
    // Reproduce the recording's window shape before the first step. The
    // header stores what was APPLIED then, including a position the spec
    // never asked for, so replay reproduces it exactly rather than
    // re-deriving it.
    if let Some(g) = &header.app.geometry {
        driver.set_window_geometry(g.width, g.height, Some((g.x, g.y)))?;
    }

    let name = header
        .spec
        .as_ref()
        .map(|s| s.name.clone())
        .unwrap_or_else(|| header.app.name.clone());
    let mut results = Vec::with_capacity(steps.len());
    let mut failed = false;
    // Flow-scoped captures: read at execution time, never persisted. The
    // trace holds the NAME only, which is what keeps a captured balance or
    // order number out of a reviewable artifact.
    let mut captures: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    // The secret-leak corpus, re-observed exactly as at record and held in
    // memory only: web surface text at each step boundary + every `assert_api`
    // response body. Populated only when the flow asserts the control.
    let mut secret_corpus: Vec<(String, String)> = Vec::new();
    let scan_secrets = scan.enabled();
    let scan_web = scan_secrets && header.app.name == "web";
    // The surface the replay is currently driving (multi-surface traces):
    // each step recorded a surface, and a change of surface is an
    // activation — the same lazy-launch/re-foreground boundary record
    // performed, replayed deterministically from the trace alone. A step
    // with NO surface (an out-of-band assert) keeps the current one.
    let mut active_surface: Option<String> = None;
    let mut configured_surfaces: std::collections::BTreeSet<String> = Default::default();
    // `when:` verdicts by guard id, each read once per run.
    let mut verdicts: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
    // A pass beyond the first re-runs the same recorded ids; the suffix
    // keeps the report's ids distinct.
    let stamp = |mut result: StepResult, pass: u32| {
        if pass > 1 {
            result.id = format!("{}.{pass}", result.id);
        }
        result
    };
    let mut work: std::collections::VecDeque<Work> = (0..steps.len())
        .map(|index| Work::Step { index, pass: 1 })
        .collect();
    let mut seen_loops: std::collections::BTreeSet<String> = Default::default();
    while let Some(item) = work.pop_front() {
        let (step, pass) = match item {
            Work::Step { index, .. } if !selected(index) => {
                let step = &steps[index];
                let skipped =
                    StepResult::skipped_with_reason(&step.id, &step.intent, "`not selected`");
                on_step(&skipped);
                results.push(skipped);
                continue;
            }
            Work::Step { index, pass } => (&steps[index], pass),
            Work::Loop {
                first,
                body,
                passes,
            } => {
                if failed {
                    continue;
                }
                let Some(repeat) = &steps[first].repeat else {
                    continue;
                };
                let holds = reading_holds(
                    driver,
                    &repeat.expect,
                    &repeat.selectors,
                    &captures,
                    &mut secret_corpus,
                )?;
                if holds {
                    // Settled before any pass: the body is reported as
                    // skipped, by name, so a zero-pass run reads as one.
                    for &i in body.iter().filter(|_| passes == 0) {
                        let why = format!("`repeat until {}` already held", repeat.condition);
                        let skipped =
                            StepResult::skipped_with_reason(&steps[i].id, &steps[i].intent, &why);
                        on_step(&skipped);
                        results.push(skipped);
                    }
                    continue;
                }
                if passes >= repeat.max {
                    failed = true;
                    let mut result = StepResult::failed(
                        &steps[first],
                        started.elapsed().as_millis() as u64,
                        0,
                        format!(
                            "`{}` did not hold within {} passes",
                            repeat.condition, repeat.max
                        ),
                    );
                    result.intent = format!("repeat until {}", repeat.condition);
                    on_step(&result);
                    results.push(result);
                    continue;
                }
                // A fresh pass: the body's own `when:` guards are read again.
                for &i in &body {
                    for guard in &steps[i].guards {
                        verdicts.remove(&guard.id);
                    }
                }
                let mut at = 0;
                for &index in &body {
                    work.insert(
                        at,
                        Work::Step {
                            index,
                            pass: passes + 1,
                        },
                    );
                    at += 1;
                }
                work.insert(
                    at,
                    Work::Loop {
                        first,
                        body,
                        passes: passes + 1,
                    },
                );
                continue;
            }
        };
        // First sight of a recorded loop: every recorded pass of it sits at
        // the front of the worklist. Replace them all with the loop check,
        // whose body is the recorded pass that took the most branches: a
        // `when:` recovery inside the loop is only recorded in the passes
        // that needed it, and a body without it could not recover.
        if let Some(repeat) = step
            .repeat
            .as_ref()
            .filter(|r| seen_loops.insert(r.id.clone()))
        {
            let first = steps
                .iter()
                .position(|s| std::ptr::eq(s, step))
                .unwrap_or(0);
            let in_loop = |i: usize| steps[i].repeat.as_ref().map(|r| &r.id) == Some(&repeat.id);
            let mut by_pass: std::collections::BTreeMap<u32, Vec<usize>> = Default::default();
            for i in (first..steps.len()).take_while(|&i| in_loop(i)) {
                let pass = steps[i].repeat.as_ref().map(|r| r.pass).unwrap_or(1);
                by_pass.entry(pass).or_default().push(i);
            }
            // The earliest of the longest passes, so a tie keeps pass 1.
            let body: Vec<usize> = by_pass
                .values()
                .rev()
                .max_by_key(|indices| indices.len())
                .cloned()
                .unwrap_or_default();
            while matches!(work.front(), Some(Work::Step { index, .. }) if in_loop(*index)) {
                work.pop_front();
            }
            work.push_front(Work::Loop {
                first,
                body,
                passes: 0,
            });
            continue;
        }
        if failed {
            let skipped = stamp(StepResult::skipped(step), pass);
            on_step(&skipped);
            results.push(skipped);
            continue;
        }
        if let Some(surface) = &step.surface {
            if active_surface.as_deref() != Some(surface.as_str()) {
                driver.activate_surface(surface, &captures)?;
                // First visit: reproduce the geometry the recording APPLIED
                // to this surface, exactly as the single-surface path does
                // with the header's one `app.geometry`.
                if configured_surfaces.insert(surface.clone()) {
                    if let Some(g) = header.apps.get(surface).and_then(|i| i.geometry.as_ref()) {
                        driver.set_window_geometry(g.width, g.height, Some((g.x, g.y)))?;
                    }
                }
                active_surface = Some(surface.clone());
            }
        }
        // A `when:` that does not hold this run skips its steps, not passes
        // them, and the report names the condition.
        if let Some(condition) =
            failed_guard(driver, step, &mut verdicts, &captures, &mut secret_corpus)?
        {
            let skipped = StepResult::skipped_with_reason(
                &step.id,
                &step.intent,
                &format!("`when: {condition}` did not hold"),
            );
            let skipped = stamp(skipped, pass);
            on_step(&skipped);
            results.push(skipped);
            continue;
        }
        if let Some(rec) = recorder.as_mut() {
            rec.step_started(driver, &step.id);
        }
        let step_started = Instant::now();
        let started_ms = started.elapsed().as_millis() as u64;
        let (outcome, matched) = execute_step(
            driver,
            step,
            &target.command,
            &visual_paths,
            &mut captures,
            &mut secret_corpus,
            recorder.as_mut(),
        )
        .map_err(|e| match e {
            // A `url:` step navigates to its resolved address, joined to
            // the flow's own: mask against both templates.
            ReplayError::Driver(e) => {
                let step_templates = serde_json::to_string(step).unwrap_or_default();
                ReplayError::Driver(e.masked(&[&app_templates, &step_templates]))
            }
            e => e,
        })?;
        let duration_ms = step_started.elapsed().as_millis() as u64;
        if let Some(rec) = recorder.as_mut() {
            rec.step_finished(driver);
        }
        // Step boundary: sample the web surface text (the same text `page
        // shows` reads, not the page source), per-step, not continuous.
        if scan_web && outcome.is_ok() {
            secret_corpus.push((
                "the surface text at a step boundary".to_string(),
                driver.surface_text()?,
            ));
        }
        let mut result = match outcome {
            Ok(()) => StepResult::passed(step, started_ms, duration_ms),
            Err(failure) => {
                failed = true;
                // First failure: capture what the app actually looked like
                // (DOM + console into the run bundle) and suggest nearest
                // text anchors — the questions a human asks first, answered
                // without a re-run. Best-effort by design.
                let failure = augment_failure(driver, step, &run_dir, failure);
                let mut result = StepResult::failed(step, started_ms, duration_ms, failure.reason);
                result.expected = failure.expected;
                result.found = failure.found;
                result
            }
        };
        result.selector_tier = matched.tier.map(|t| t.name().to_string());
        result.degraded = matched.degraded;
        let result = stamp(result, pass);
        on_step(&result);
        results.push(result);
    }

    // The secret-leak scan, by the SAME shared mechanism as the record-time
    // store-guard, over the corpus this replay re-observed. Runs only when the
    // flow asserts the control and the earlier steps all passed (a flow that
    // already failed has its verdict; the scan does not overrule it). A
    // corpus-less flow kind is a capability error, never a vacuous pass, but
    // record's store-guard would have refused to mint such a trace, so this is
    // the honest guard, not the common path.
    if scan_secrets && !failed {
        let verdict = if flowproof_trace::secret_scan::has_readable_corpus(&header.app.name) {
            flowproof_trace::secret_scan::scan_corpus(&scan.assertions, &secret_corpus)
        } else {
            Err(flowproof_trace::secret_scan::capability_error(
                &header.app.name,
            ))
        };
        if let Err(message) = verdict {
            failed = true;
            // The leak is a whole-run verdict, not a single recorded step:
            // surface it as its own failed result so the report and every CLI
            // reader (audit included) see the value-free reason.
            results.push(StepResult {
                id: "secret-leak-scan".to_string(),
                intent: "assert_no_secret_leak".to_string(),
                status: StepStatus::Failed,
                detail: Some(message),
                expected: None,
                found: None,
                started_ms: started.elapsed().as_millis() as u64,
                duration_ms: 0,
                selector_tier: None,
                degraded: false,
            });
        }
    }

    // `exports:` resolve last, and only from a run that passed: a failed
    // flow has no contract to hand on. Resolution reads the same in-memory
    // captures the steps populated; an export that cannot resolve is its
    // own failed result (mirroring the secret-leak scan), because "the
    // flow passed but downstream flows hold a variable nobody set" is the
    // confusing failure this ordering exists to prevent. The error text is
    // value-free — it names the capture and what was in scope, never what
    // any capture held.
    let mut resolved_exports: ResolvedExports = Vec::new();
    if !exports.is_empty() && !failed && selection.is_none() {
        for (export_name, template) in exports {
            let resolved =
                flowproof_trace::captures::resolve(template, &captures).map_err(|e| e.to_string());
            match resolved {
                Ok(value) => resolved_exports.push((export_name.clone(), value)),
                Err(why) => {
                    failed = true;
                    results.push(StepResult {
                        id: "exports".to_string(),
                        intent: format!("export {export_name}"),
                        status: StepStatus::Failed,
                        detail: Some(why),
                        expected: None,
                        found: None,
                        started_ms: started.elapsed().as_millis() as u64,
                        duration_ms: 0,
                        selector_tier: None,
                        degraded: false,
                    });
                }
            }
        }
        if failed {
            // No partial contract: either every export resolves or none ship.
            resolved_exports.clear();
        }
    }

    let degraded = results.iter().any(|s| s.degraded);
    let duration_ms = started.elapsed().as_millis() as u64;
    let recording = recorder.and_then(|recorder| recorder.finish_with_driver(driver));
    // A partial run passes only if a selected step actually ran and passed.
    let ran = match selection {
        Some(_) => results.iter().any(|r| r.status == StepStatus::Passed),
        None => !results.is_empty(),
    };
    let report = RunReport {
        name,
        trace_id: header.trace_id.clone(),
        passed: !failed && ran,
        degraded,
        steps: results,
        duration_ms,
        recording,
        selection: selection.map(|s| s.range),
    };
    Ok((report, run_dir, resolved_exports))
}

// These tests live in `tests/unit/lib.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/lib.rs"]
mod failure_hint_tests;
