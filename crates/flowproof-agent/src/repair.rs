//! Plan 007's autonomous repair loop: given a `record` failure, ask the
//! configured authoring model for a minimal `.flow.yaml` edit, apply it, and
//! let the caller rerun. This module is deliberately driver-agnostic — it
//! never runs a flow itself, only diagnoses a [`RecordError`] and proposes or
//! applies a single-step YAML patch. The caller (the CLI, today) owns the
//! rerun loop because rebuilding a live driver is app/surface plumbing this
//! crate does not otherwise touch.
//!
//! What this module will never do: edit anything other than the `steps:`
//! entry it was asked to patch, or touch a file that is not the flow spec
//! itself. There is no code-editing capability here, by construction.
//!
//! Two apply paths exist deliberately: [`apply_patch`] can rewrite a whole
//! step, while [`widen_timeout`] can only change a step's `within Ns` wait
//! window. The narrower one exists so a load-timing race — the target was
//! right, the page just hadn't settled — gets fixed without giving the
//! model a chance to also change what the step is waiting for.

use crate::llm::ModelClient;
use crate::recorder::RecordError;
use crate::spec::SpecStep;
use crate::AgentError;

/// Bounds on the repair loop: `max_attempts` runs after the first failure,
/// each after one model call. The caller stops sooner only when a run passes
/// or fails on something no run can change; the model's answer never ends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepairOptions {
    pub max_attempts: usize,
}

impl Default for RepairOptions {
    fn default() -> Self {
        Self { max_attempts: 3 }
    }
}

/// A best-effort classification of a [`RecordError`] into plan 007's
/// diagnosis taxonomy, plus whatever the error can name about which step
/// failed. `failing_intent` is `None` for errors that are not about one
/// specific step (e.g. a bad spec), in which case repair cannot proceed.
#[derive(Debug, Clone)]
pub struct FailureContext {
    pub category: &'static str,
    pub failing_intent: Option<String>,
    pub detail: String,
}

/// Classify a [`RecordError`] for the repair loop. This mirrors the
/// taxonomy in plan 007 as closely as the current error shapes allow — most
/// `RecordError` variants do not carry a step index today, only the intent
/// text, so matching a step back to the spec is done by intent text
/// (see [`find_step_path`]).
pub fn diagnose(err: &RecordError) -> FailureContext {
    match err {
        RecordError::ElementNotFound {
            intent, selector, ..
        } => FailureContext {
            category: "missing-target",
            failing_intent: Some(intent.clone()),
            detail: format!("element for step '{intent}' not found: [{selector}]"),
        },
        RecordError::AssertMismatch {
            intent,
            expected,
            actual,
        } => FailureContext {
            category: "wrong-wait-signal",
            failing_intent: Some(intent.clone()),
            detail: format!("assertion '{intent}' does not hold: expected {expected}, {actual}"),
        },
        RecordError::Dialog { intent, reason } => FailureContext {
            category: "occluded-target",
            failing_intent: Some(intent.clone()),
            detail: format!("step '{intent}': {reason}"),
        },
        RecordError::NeedsClarification(clarification) => FailureContext {
            category: "ambiguous-step",
            failing_intent: Some(clarification.step.clone()),
            detail: clarification.reason.clone(),
        },
        RecordError::Driver(driver_err) => FailureContext {
            category: "page-not-ready",
            failing_intent: None,
            detail: driver_err.to_string(),
        },
        // The previous step's target hadn't actually settled when the next
        // step already moved on — a load-timing race, not a wrong text
        // target. Distinct from the generic engine-gap bucket so the loop
        // can offer "widen the timeout" instead of guessing new step text.
        RecordError::Agent(AgentError::PreviousStepIncomplete { step, evidence }) => {
            FailureContext {
                category: "page-not-ready-transient",
                failing_intent: Some(step.clone()),
                detail: evidence.clone(),
            }
        }
        other => FailureContext {
            category: "engine-gap",
            failing_intent: None,
            detail: other.to_string(),
        },
    }
}

/// A model-proposed edit to exactly one `steps:` entry.
///
/// Exactly one of `step_yaml`, `widen_timeout_seconds`, or `engine_gap`
/// should be set. `widen_timeout_seconds` is the case where the model judges
/// the step's target correct but the page hadn't settled yet — a load-timing
/// race rather than a wrong-text problem — so the fix is a longer wait on
/// the same step, not different wording.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct ProposedPatch {
    /// `None` means either an engine gap or a timeout-widen — see the other
    /// two fields.
    pub step_yaml: Option<String>,
    pub rationale: String,
    #[serde(default)]
    pub engine_gap: Option<String>,
    #[serde(default)]
    pub widen_timeout_seconds: Option<u64>,
}

#[derive(Debug, thiserror::Error)]
pub enum RepairError {
    #[error("repair needs a specific failing step, but this failure does not name one: {0}")]
    NoFailingStep(String),
    #[error("no step in the flow matches the failing intent '{0}'")]
    StepNotFound(String),
    #[error("model did not return a usable patch: {0}")]
    BadModelOutput(String),
    #[error(transparent)]
    Model(#[from] AgentError),
    #[error("flow yaml error: {0}")]
    Yaml(#[from] serde_yaml::Error),
    #[error(
        "repair may not change what an assertion expects - '{0}' is left as written;          if it is wrong, a person changes it"
    )]
    AssertionProtected(String),
}

/// Whether the step that failed is a check, read from the flow file. The
/// error kind cannot say: a click whose target never appears fails as an
/// unmet assertion too (`assertion 'Click "Export"' does not hold`).
fn is_check_step(flow_yaml: &str, failing_intent: &str) -> bool {
    fn find(steps: &serde_yaml::Value, intent: &str) -> Option<bool> {
        steps.as_sequence()?.iter().find_map(|step| {
            let matches = serde_yaml::from_value::<SpecStep>(step.clone())
                .is_ok_and(|s| s.intent() == intent);
            if matches {
                return Some(is_assertion(step));
            }
            let map = step.as_mapping()?;
            let inner = map
                .get("steps")
                .or_else(|| map.get("repeat")?.get("steps"))?;
            find(inner, intent)
        })
    }
    serde_yaml::from_str::<serde_yaml::Value>(flow_yaml)
        .ok()
        .and_then(|doc| find(doc.get("steps")?, failing_intent))
        .unwrap_or(false)
}

/// An `assert...:` step - `assert:`, `assert_sql:`, `assert_api:` and the rest.
fn is_assertion(step: &serde_yaml::Value) -> bool {
    step.as_mapping().is_some_and(|m| {
        m.keys()
            .any(|k| k.as_str().is_some_and(|k| k.starts_with("assert")))
    })
}

/// Ask the model for a minimal fix to the failing step. `flow_yaml` is the
/// spec's raw source, sent whole: it holds `${VAR}` references, never their
/// values. No screenshot is sent. `ctx.detail` is sent as it is and is NOT
/// redacted: for a failed check it quotes what the page showed, which can
/// be a screen of the application's own text, names and figures included.
/// The same text goes into the repair report (`<flow>.repair.json`).
pub fn propose_patch<C: ModelClient + ?Sized>(
    client: &mut C,
    flow_yaml: &str,
    ctx: &FailureContext,
    completed_steps: &[String],
    attempt: usize,
    previous_attempts: &[String],
) -> Result<ProposedPatch, RepairError> {
    let failing_intent = ctx
        .failing_intent
        .as_ref()
        .ok_or_else(|| RepairError::NoFailingStep(ctx.detail.clone()))?;

    let system = "You are a cautious support engineer repairing a Flowproof \
        .flow.yaml test file after a failed live recording. You may propose \
        an edit to exactly ONE step of the `steps:` list — the one that \
        failed. You must never remove or weaken a business-outcome assertion \
        just to make the step pass. Never write a step that accepts cookies, \
        consent or tracking: Flowproof rejects known cookie-consent dialogs \
        itself, so a consent dialog that still blocks the flow is an \
        engine_gap naming that dialog. If the failure looks like a Flowproof \
        engine limitation rather than something a flow edit can fix, say so \
        instead of proposing a patch. Reply with ONLY a JSON object, no \
        markdown fences, no prose: \
        {\"step_yaml\": string or null, \"rationale\": string, \"engine_gap\": string or null, \
        \"widen_timeout_seconds\": number or null}. \
        Exactly ONE of step_yaml, engine_gap, or widen_timeout_seconds should be \
        non-null. \
        step_yaml must be exactly the VALUE of one `steps:` list item (either \
        a bare string step or a single-key mapping) — do NOT include the \
        leading `- ` list marker itself, only what would follow it. \
        widen_timeout_seconds: if the error shows the step's target text or \
        condition is CORRECT but the page simply hadn't finished loading or \
        settling yet (e.g. the error says a previous step's result was \
        'still loading', or the expected text appears in the DOM but the \
        step's wait window was too short) — this is a load-timing race, not \
        a wrong target — set widen_timeout_seconds to a larger number of \
        seconds for the SAME wait condition, and leave step_yaml null. Only \
        use this when the target itself is confirmed correct; if the target \
        text genuinely never appears anywhere in the captured DOM, that is a \
        wrong-target problem — use step_yaml instead. Set step_yaml and \
        widen_timeout_seconds to null and engine_gap to a short explanation \
        if this is not fixable by editing the flow.";

    let mut user = format!(
        "Flow file:\n```yaml\n{flow_yaml}\n```\n\n\
         Failing step: {failing_intent}\n\
         Diagnosis category: {}\n\
         Error detail: {}\n\
         Steps completed before the failure: {:?}\n\
         Repair attempt: {} of budget\n",
        ctx.category, ctx.detail, completed_steps, attempt
    );
    // Told only that a check's expectation is protected, the model kept
    // rewriting it anyway, and the refused edit ended repair with no retry.
    // Saying so up front leaves it the two answers that can be applied.
    if is_check_step(flow_yaml, failing_intent) {
        user.push_str(
            "The failing step is a check. What it expects is the test itself and is never \
             changed: a step_yaml that alters it is refused. If the expected result may only \
             have appeared late, set widen_timeout_seconds; otherwise set engine_gap.\n",
        );
    }
    if !previous_attempts.is_empty() {
        user.push_str(&format!(
            "Previous attempts on this same failure that did NOT fix it: {:?}\n\
             Propose something materially different, or set engine_gap if \
             no edit to this step can fix it.\n",
            previous_attempts
        ));
    }
    // The loop runs the flow again on every attempt, whatever the answer.
    // Told nothing, the model wrote "Stopping the retries here" into an
    // engine_gap reason, and the log then showed the flow running again.
    user.push_str(
        "Whatever you answer, Flowproof runs the flow again afterwards, until it passes \
         or the attempts run out. An engine_gap reason explains why no edit to this step \
         can fix it; it does not stop the retries, so do not say it does.\n",
    );

    let raw = client.complete(system, &user).map_err(RepairError::Model)?;
    let mut patch = parse_patch(&raw)?;
    // The prompt says so; this makes it hold. Asked to repair a step that
    // kept only the necessary cookies, the loop twice wrote "if no reject
    // option is visible, click Alle akzeptieren" into the flow (#815).
    if patch.step_yaml.as_deref().is_some_and(accepts_consent) {
        patch.engine_gap = Some(format!(
            "the repair proposed accepting a consent dialog, which a test must not do \
             (proposed: {}); a dialog Flowproof does not reject by itself needs \
             support for its consent manager",
            patch.step_yaml.take().unwrap_or_default().trim()
        ));
        patch.widen_timeout_seconds = None;
    }
    Ok(patch)
}

/// A step that agrees to cookies or tracking, in English or German. Only the
/// pairing counts: accepting terms, or rejecting cookies, is not this.
fn accepts_consent(step: &str) -> bool {
    let step = step.to_lowercase();
    let about = ["cookie", "consent", "einwillig", "tracking", "datenschutz"]
        .iter()
        .any(|w| step.contains(w));
    let agrees = [
        "accept",
        "akzeptier",
        "allow all",
        "alle zulassen",
        "agree",
        "zustimm",
        "einverstanden",
    ]
    .iter()
    .any(|w| step.contains(w));
    about && agrees
}

fn parse_patch(raw: &str) -> Result<ProposedPatch, RepairError> {
    let trimmed = strip_code_fence(raw.trim());
    serde_json::from_str(trimmed)
        .map_err(|e| RepairError::BadModelOutput(format!("{e}: {trimmed}")))
}

fn strip_code_fence(s: &str) -> &str {
    let s = s
        .strip_prefix("```json")
        .or_else(|| s.strip_prefix("```"))
        .unwrap_or(s);
    s.strip_suffix("```").unwrap_or(s).trim()
}

/// Find the step in the flow file whose rendered intent matches
/// `failing_intent`: its index in each `steps:` list on the way down,
/// outermost first. Steps inside `when:`, `in:` and `repeat:` blocks are
/// searched too, since a recording fails on them under their own intent. It
/// searches the file as written, not the loaded [`crate::FlowSpec`], whose
/// expanded `foreach:` entries have no single place in the file to patch.
pub fn find_step_path(flow_yaml: &str, failing_intent: &str) -> Option<Vec<usize>> {
    fn walk(steps: &serde_yaml::Value, intent: &str, path: &mut Vec<usize>) -> bool {
        let Some(steps) = steps.as_sequence() else {
            return false;
        };
        for (i, step) in steps.iter().enumerate() {
            path.push(i);
            let matches = serde_yaml::from_value::<SpecStep>(step.clone())
                .is_ok_and(|s| s.intent() == intent);
            if matches || block_steps(step).is_some_and(|inner| walk(inner, intent, path)) {
                return true;
            }
            path.pop();
        }
        false
    }
    let doc: serde_yaml::Value = serde_yaml::from_str(flow_yaml).ok()?;
    let mut path = Vec::new();
    walk(doc.get("steps")?, failing_intent, &mut path).then_some(path)
}

/// The `steps:` list nested in a `when:`, `in:` or `repeat:` step.
fn block_steps(step: &serde_yaml::Value) -> Option<&serde_yaml::Value> {
    let map = step.as_mapping()?;
    map.get("steps").or_else(|| map.get("repeat")?.get("steps"))
}

fn block_steps_mut(step: &mut serde_yaml::Value) -> Option<&mut serde_yaml::Value> {
    let map = step.as_mapping_mut()?;
    if map.contains_key("steps") {
        return map.get_mut("steps");
    }
    map.get_mut("repeat")?.get_mut("steps")
}

/// The step at `path` (see [`find_step_path`]) in a parsed flow file.
fn step_at<'a>(
    doc: &'a mut serde_yaml::Value,
    path: &[usize],
) -> Result<&'a mut serde_yaml::Value, RepairError> {
    let out_of_range = || RepairError::StepNotFound(format!("no step at {path:?}"));
    let (&last, outer) = path.split_last().ok_or_else(out_of_range)?;
    let mut list = doc
        .get_mut("steps")
        .and_then(|v| v.as_sequence_mut())
        .ok_or_else(|| {
            RepairError::BadModelOutput("flow yaml has no `steps:` sequence".to_string())
        })?;
    for &i in outer {
        let here = list;
        list = here
            .get_mut(i)
            .and_then(block_steps_mut)
            .and_then(|v| v.as_sequence_mut())
            .ok_or_else(out_of_range)?;
    }
    list.get_mut(last).ok_or_else(out_of_range)
}

/// The flow file's text with the step at `step_path` taken from `doc`, the
/// parsed flow that already holds the repaired step. Only the step's own
/// lines change (#939); where they can't be found for certain (a flow-style
/// list) the whole document is written from `doc`, which drops comments.
fn written_back(
    flow_yaml: &str,
    step_path: &[usize],
    mut doc: serde_yaml::Value,
) -> Result<String, RepairError> {
    let step = step_at(&mut doc, step_path)?.clone();
    match crate::flow_text::replace_step(flow_yaml, step_path, &step, &doc) {
        Some(text) => Ok(text),
        None => serde_yaml::to_string(&doc).map_err(RepairError::Yaml),
    }
}

/// Apply a proposed patch to the flow's raw YAML source, replacing the
/// step at `step_path` (see [`find_step_path`]) with `patch.step_yaml`.
/// Returns the new full document text, in which only that step's lines
/// differ from `flow_yaml` (see [`written_back`]).
pub fn apply_patch(
    flow_yaml: &str,
    step_path: &[usize],
    step_yaml: &str,
) -> Result<String, RepairError> {
    let mut doc: serde_yaml::Value = serde_yaml::from_str(flow_yaml)?;
    let mut replacement: serde_yaml::Value = serde_yaml::from_str(step_yaml)?;
    // A model occasionally includes the leading `- ` list marker in its
    // answer despite being asked for the bare item — that parses as a
    // one-element sequence rather than the step itself, which would nest a
    // list inside `steps:` instead of replacing an entry. Unwrap it rather
    // than trust prompt wording alone to prevent it.
    if let serde_yaml::Value::Sequence(items) = &replacement {
        if items.len() == 1 {
            replacement = items[0].clone();
        }
    }
    let step = step_at(&mut doc, step_path)?;
    // What a check expects is the test. Told never to weaken an assertion,
    // the model still rewrote `page shows Hello, Ada` - correct - to
    // `Hello Ada!` from an OCR misread of the page (plan 15, finding 8):
    // a repair that edits an expectation until it matches is the exact
    // failure a test exists to catch. Waiting longer stays allowed
    // (`widen_timeout`); changing the expectation does not.
    if is_assertion(step) && *step != replacement {
        let written = serde_yaml::to_string(step).unwrap_or_default();
        return Err(RepairError::AssertionProtected(written.trim().to_string()));
    }
    *step = replacement;
    written_back(flow_yaml, step_path, doc)
}

/// Hard ceiling on a model-widened timeout. Without this, a model that
/// mistakes a genuinely broken target for a timing race could quietly turn
/// a flaky test into one with a multi-minute wait rather than a real fix.
const MAX_WIDENED_TIMEOUT_SECONDS: u64 = 120;

fn timeout_pattern() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"within \d+s").expect("static regex is valid"))
}

/// Widen the `within Ns` wait window on the step at `step_path`, leaving
/// every other word of the step untouched. This is deliberately narrower
/// than [`apply_patch`]: a timing-race fix should not be able to change
/// *what* the step waits for, only *how long*.
pub fn widen_timeout(
    flow_yaml: &str,
    step_path: &[usize],
    new_timeout_secs: u64,
) -> Result<String, RepairError> {
    let capped = new_timeout_secs.min(MAX_WIDENED_TIMEOUT_SECONDS);
    let mut doc: serde_yaml::Value = serde_yaml::from_str(flow_yaml)?;
    let rewrite = |s: &mut String| {
        if timeout_pattern().is_match(s) {
            *s = timeout_pattern()
                .replace(s, format!("within {capped}s"))
                .into_owned();
            true
        } else {
            false
        }
    };
    let widened = match step_at(&mut doc, step_path)? {
        serde_yaml::Value::String(s) => rewrite(s),
        serde_yaml::Value::Mapping(map) => {
            let mut any = false;
            for (_, v) in map.iter_mut() {
                if let serde_yaml::Value::String(s) = v {
                    any |= rewrite(s);
                }
            }
            // A check with no window of its own waits the default. Every
            // `assert:` form takes a trailing `within Ns`, which changes how
            // long it waits and nothing it expects.
            if !any {
                if let Some(serde_yaml::Value::String(s)) = map.get_mut("assert") {
                    *s = format!("{} within {capped}s", s.trim_end());
                    any = true;
                }
            }
            any
        }
        _ => false,
    };
    if !widened {
        return Err(RepairError::BadModelOutput(
            "step has no `within Ns` wait window to widen".to_string(),
        ));
    }
    written_back(flow_yaml, step_path, doc)
}

/// One iteration of the repair loop, for reporting purposes.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RepairAttempt {
    pub attempt: usize,
    pub category: String,
    pub failing_intent: Option<String>,
    pub error_detail: String,
    pub rationale: Option<String>,
    pub applied: bool,
}

/// Why the repair loop stopped.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum RepairOutcome {
    Passed,
    EngineGap { reason: String },
    BudgetExhausted { last_error: String },
    NotApplicable { reason: String },
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct RepairReport {
    pub attempts: Vec<RepairAttempt>,
    pub outcome: RepairOutcome,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_patch_json_with_code_fence() {
        let raw = "```json\n{\"step_yaml\": \"Click \\\"Submit\\\"\", \"rationale\": \"use the visible label\", \"engine_gap\": null}\n```";
        let patch = parse_patch(raw).expect("patch parses");
        assert_eq!(patch.step_yaml.as_deref(), Some("Click \"Submit\""));
        assert!(patch.engine_gap.is_none());
    }

    #[test]
    fn parses_engine_gap_patch() {
        let raw = r#"{"step_yaml": null, "rationale": "no fix", "engine_gap": "split buttons unsupported"}"#;
        let patch = parse_patch(raw).expect("patch parses");
        assert!(patch.step_yaml.is_none());
        assert_eq!(
            patch.engine_gap.as_deref(),
            Some("split buttons unsupported")
        );
    }

    #[test]
    fn accepting_cookies_is_told_apart_from_rejecting_them_or_accepting_terms() {
        // What the loop actually wrote on stadtwerke-flensburg.de (#815).
        assert!(accepts_consent(
            "Dismiss the cookie consent banner by clicking its button that allows only \
             necessary cookies; if no such reject option is visible, click the banner's \
             accept button (e.g. 'Alle akzeptieren' or 'Akzeptieren') instead"
        ));
        assert!(accepts_consent("Click \"Alle Cookies akzeptieren\""));
        assert!(accepts_consent("Accept all cookies"));
        assert!(!accepts_consent(
            "Click \"Alle ablehnen\" in the cookie banner"
        ));
        assert!(!accepts_consent("Accept the terms and conditions"));
        assert!(!accepts_consent("Press the \"Weiter\" button"));
    }

    /// Scripted to propose accepting cookies, the way the live loop did.
    struct AcceptingModel;

    impl crate::ModelClient for AcceptingModel {
        fn complete(&mut self, _system: &str, _user: &str) -> Result<String, crate::AgentError> {
            Ok(r#"{"step_yaml": "Click \"Alle akzeptieren\" in the cookie banner", "rationale": "the banner blocks the form"}"#.into())
        }
        fn identity(&self) -> (String, String) {
            ("scripted".into(), "scripted".into())
        }
    }

    #[test]
    fn a_repair_that_accepts_cookies_is_turned_into_an_engine_gap() {
        let ctx = FailureContext {
            category: "ambiguous-step",
            failing_intent: Some("Close the cookie banner".into()),
            detail: "reply authored no action".into(),
        };
        let flow = "name: x\napp: web\nsteps:\n  - Close the cookie banner\n";
        let patch = propose_patch(&mut AcceptingModel, flow, &ctx, &[], 1, &[])
            .expect("a proposal comes back");
        assert!(patch.step_yaml.is_none(), "{patch:?}");
        let gap = patch.engine_gap.expect("reported as an engine gap");
        assert!(gap.contains("Alle akzeptieren"), "{gap}");
    }

    #[test]
    fn bad_model_output_is_reported_not_panicked() {
        let err = parse_patch("not json at all").expect_err("bad json is rejected");
        assert!(matches!(err, RepairError::BadModelOutput(_)));
    }

    #[test]
    fn apply_patch_replaces_only_the_named_step() {
        let flow = "name: demo\napp: web\nurl: https://example.com\nsteps:\n  - Click \"Old\"\n  - Click \"Keep\"\n";
        let patched = apply_patch(flow, &[0], "Click \"New\"").expect("patch applies");
        let doc: serde_yaml::Value = serde_yaml::from_str(&patched).expect("patched yaml parses");
        let steps = doc["steps"].as_sequence().expect("steps is a sequence");
        assert_eq!(steps[0].as_str(), Some("Click \"New\""));
        assert_eq!(steps[1].as_str(), Some("Click \"Keep\""));
    }

    /// Plan 15, finding 8: the model "corrected" a right expectation to an
    /// OCR misread and the flow file was rewritten.
    #[test]
    fn apply_patch_refuses_to_change_what_an_assertion_expects() {
        let yaml = "name: x
app: vision
steps:
  - Type Ada into the name field
  - assert: page shows Hello, Ada
";
        let err = apply_patch(yaml, &[1], "assert: page shows Hello Ada!").expect_err("protected");
        assert!(matches!(err, RepairError::AssertionProtected(_)), "{err}");
        assert!(err.to_string().contains("Hello, Ada"), "{err}");
        // An action step is still repairable.
        let patched =
            apply_patch(yaml, &[0], "Type Ada into the \"Your name\" field").expect("patched");
        assert!(patched.contains("Your name"));
    }

    #[test]
    fn apply_patch_unwraps_an_accidental_leading_list_marker() {
        // A model sometimes answers with `- Click "New"` (including the `- `
        // marker) despite being told not to; that parses as a one-element
        // sequence rather than the step itself. It must be unwrapped, not
        // nested into the flow's `steps:` list.
        let flow = "name: demo\napp: web\nurl: https://example.com\nsteps:\n  - Click \"Old\"\n";
        let patched = apply_patch(flow, &[0], "- Click \"New\"").expect("patch applies");
        let doc: serde_yaml::Value = serde_yaml::from_str(&patched).expect("patched yaml parses");
        let steps = doc["steps"].as_sequence().expect("steps is a sequence");
        assert_eq!(steps[0].as_str(), Some("Click \"New\""));
    }

    #[test]
    fn apply_patch_out_of_range_errors() {
        let flow = "name: demo\napp: web\nurl: https://example.com\nsteps:\n  - Click \"Only\"\n";
        let err =
            apply_patch(flow, &[5], "Click \"New\"").expect_err("out of range index is rejected");
        assert!(matches!(err, RepairError::StepNotFound(_)));
    }

    const NESTED: &str = "name: demo
app: web
url: https://example.com
steps:
  - Open the orders page
  - when: page shows Cookie banner
    steps:
      - Click \"Accept\"
  - repeat:
      until: page shows No more orders
      max: 5
      steps:
        - Click \"Delete\" on the first order
        - Wait until page shows Deleted within 10s
  - assert: page shows Orders
";

    /// A recording fails on a step inside a block under that step's own
    /// intent; repair has to find it there, not only among the top-level steps.
    #[test]
    fn find_step_path_looks_inside_when_and_repeat_blocks() {
        assert_eq!(
            find_step_path(NESTED, "Open the orders page"),
            Some(vec![0])
        );
        assert_eq!(find_step_path(NESTED, "Click \"Accept\""), Some(vec![1, 0]));
        assert_eq!(
            find_step_path(NESTED, "Wait until page shows Deleted within 10s"),
            Some(vec![2, 1])
        );
        assert_eq!(find_step_path(NESTED, "page shows Orders"), Some(vec![3]));
        assert_eq!(find_step_path(NESTED, "Click \"Missing\""), None);
    }

    #[test]
    fn find_step_path_looks_inside_in_blocks() {
        let flow = "name: demo
apps:
  shop:
    app: web
    url: https://example.com
  erp:
    app: web
    url: https://erp.example.com
steps:
  - in: shop
    steps:
      - Click \"Buy\"
  - in: erp
    steps:
      - Open the invoice list
      - Click \"Post\"
";
        assert_eq!(find_step_path(flow, "Click \"Post\""), Some(vec![1, 1]));
    }

    /// `foreach:` expands into several steps when the flow loads, so indices
    /// in the loaded flow run ahead of the file; the path is into the file.
    #[test]
    fn find_step_path_counts_a_foreach_as_the_one_entry_it_is_in_the_file() {
        let flow = "name: demo
app: web
url: https://example.com
steps:
  - foreach:
      values: [a, b, c]
      steps:
        - Type ${each} into the search field
  - Click \"Done\"
";
        assert_eq!(find_step_path(flow, "Click \"Done\""), Some(vec![1]));
    }

    /// Issue #939: a one-step repair wrote the whole flow back from parsed
    /// YAML, which deleted every comment in the file, re-indented every
    /// step and dropped the quotes round a timestamp. Both apply paths now
    /// change the step's own lines and nothing else.
    #[test]
    fn a_repair_leaves_the_rest_of_the_flow_file_as_written() {
        let flow = "name: Insurance
app: web
browser:
  clock:
    at: \"2026-08-04T12:00:00Z\"
url: https://example.com
steps:
  # Open the Truck application.
  - rules: Click the 1st \"id:nav_truck\"

  # Enter Vehicle Data.
  - rules: Select BMW from the \"id:makee\" field
  - assert: page shows Sent within 5s   # the mail is slow
";
        let patched = apply_patch(flow, &[1], "rules: Select BMW from the \"id:make\" field")
            .expect("patch applies");
        assert_eq!(patched, flow.replace("id:makee", "id:make"));
        let widened = widen_timeout(flow, &[2], 30).expect("widen applies");
        assert_eq!(widened, flow.replace("within 5s", "within 30s"));
    }

    /// A flow whose step list isn't laid out one item per line can't be
    /// edited in place; it is still repaired, by writing the parsed flow.
    #[test]
    fn a_flow_style_step_list_is_still_patched() {
        let flow = "name: demo\napp: web\nsteps: [Click \"Old\", Click \"Keep\"]\n";
        let patched = apply_patch(flow, &[0], "Click \"New\"").expect("patch applies");
        let doc: serde_yaml::Value = serde_yaml::from_str(&patched).expect("patched yaml parses");
        assert_eq!(doc["steps"][0].as_str(), Some("Click \"New\""));
        assert_eq!(doc["steps"][1].as_str(), Some("Click \"Keep\""));
    }

    #[test]
    fn apply_patch_replaces_a_step_inside_a_block() {
        let patched = apply_patch(NESTED, &[1, 0], "Click \"Accept all\"").expect("patch applies");
        let doc: serde_yaml::Value = serde_yaml::from_str(&patched).expect("patched yaml parses");
        assert_eq!(
            doc["steps"][1]["steps"][0].as_str(),
            Some("Click \"Accept all\"")
        );
        assert_eq!(
            doc["steps"][1]["when"].as_str(),
            Some("page shows Cookie banner")
        );
        assert_eq!(doc["steps"][0].as_str(), Some("Open the orders page"));
    }

    #[test]
    fn widen_timeout_reaches_a_step_inside_a_repeat() {
        let patched = widen_timeout(NESTED, &[2, 1], 30).expect("widen applies");
        let doc: serde_yaml::Value = serde_yaml::from_str(&patched).expect("patched yaml parses");
        assert_eq!(
            doc["steps"][2]["repeat"]["steps"][1].as_str(),
            Some("Wait until page shows Deleted within 30s")
        );
    }

    #[test]
    fn apply_patch_still_protects_an_assertion_inside_a_block() {
        let flow = "name: demo
app: web
url: https://example.com
steps:
  - when: page shows Summary
    steps:
      - assert: page shows Total 10
";
        let err = apply_patch(flow, &[0, 0], "assert: page shows Total 11").expect_err("protected");
        assert!(matches!(err, RepairError::AssertionProtected(_)), "{err}");
    }

    #[test]
    fn apply_patch_refuses_a_path_through_a_plain_step() {
        let err = apply_patch(NESTED, &[0, 0], "Click \"New\"").expect_err("no block there");
        assert!(matches!(err, RepairError::StepNotFound(_)), "{err}");
    }

    #[test]
    fn widen_timeout_replaces_only_the_wait_window() {
        let flow = "name: demo\napp: web\nurl: https://example.com\nsteps:\n  - Wait until page shows Home within 30s\n";
        let patched = widen_timeout(flow, &[0], 60).expect("widen applies");
        let doc: serde_yaml::Value = serde_yaml::from_str(&patched).expect("patched yaml parses");
        let steps = doc["steps"].as_sequence().expect("steps is a sequence");
        assert_eq!(
            steps[0].as_str(),
            Some("Wait until page shows Home within 60s")
        );
    }

    #[test]
    fn widen_timeout_is_capped() {
        let flow = "name: demo\napp: web\nurl: https://example.com\nsteps:\n  - Wait until page shows Home within 30s\n";
        let patched = widen_timeout(flow, &[0], 99_999).expect("widen applies");
        assert!(patched.contains("within 120s"), "got: {patched}");
    }

    #[test]
    fn widen_timeout_gives_a_check_without_a_window_one() {
        let flow = "name: demo\napp: web\nurl: https://example.com\nsteps:\n  - assert: page shows Order placed\n";
        let patched = widen_timeout(flow, &[0], 30).expect("widen applies");
        let doc: serde_yaml::Value = serde_yaml::from_str(&patched).expect("patched yaml parses");
        assert_eq!(
            doc["steps"][0]["assert"].as_str(),
            Some("page shows Order placed within 30s")
        );
    }

    /// Records the prompt it was sent and declines to patch.
    #[derive(Default)]
    struct ListeningModel {
        user: String,
    }

    impl crate::ModelClient for ListeningModel {
        fn complete(&mut self, _system: &str, user: &str) -> Result<String, crate::AgentError> {
            self.user = user.to_string();
            Ok(r#"{"engine_gap": "nothing to try", "rationale": "-"}"#.into())
        }
        fn identity(&self) -> (String, String) {
            ("scripted".into(), "scripted".into())
        }
    }

    #[test]
    fn the_model_is_told_the_flow_runs_again_whatever_it_answers() {
        let flow = "name: x\napp: web\nsteps:\n  - Click \"Export to PDF\"\n";
        let ctx = diagnose(&RecordError::ElementNotFound {
            intent: "Click \"Export to PDF\"".into(),
            selector: "text=Export to PDF".into(),
            hint: None,
        });
        let mut model = ListeningModel::default();
        propose_patch(&mut model, flow, &ctx, &[], 1, &[]).expect("a proposal comes back");
        assert!(
            model.user.contains("it does not stop the retries"),
            "{}",
            model.user
        );
    }

    #[test]
    fn the_model_is_told_up_front_that_a_check_keeps_its_expectation() {
        let flow = "name: x\napp: web\nsteps:\n  - assert: page shows Total 10\n";
        let check = diagnose(&RecordError::AssertMismatch {
            intent: "page shows Total 10".into(),
            expected: "the page to show 'Total 10'".into(),
            actual: "it never did".into(),
        });
        let mut model = ListeningModel::default();
        propose_patch(&mut model, flow, &check, &[], 1, &[]).expect("a proposal comes back");
        assert!(
            model.user.contains("The failing step is a check"),
            "{}",
            model.user
        );

        // A click whose target never appears fails as an unmet assertion
        // too; it is still not a check.
        let flow = "name: x\napp: web\nsteps:\n  - Click \"Export to PDF\"\n";
        let click = diagnose(&RecordError::AssertMismatch {
            intent: "Click \"Export to PDF\"".into(),
            expected: "'Export to PDF'".into(),
            actual: "page shows 'Greeter Greet'".into(),
        });
        propose_patch(&mut model, flow, &click, &[], 1, &[]).expect("a proposal comes back");
        assert!(
            !model.user.contains("The failing step is a check"),
            "{}",
            model.user
        );

        // A check inside a block is found there.
        let flow = "name: x\napp: web\nsteps:\n  - when: page shows Summary\n    steps:\n      - assert: page shows Total 10\n";
        propose_patch(&mut model, flow, &check, &[], 1, &[]).expect("a proposal comes back");
        assert!(
            model.user.contains("The failing step is a check"),
            "{}",
            model.user
        );
    }

    #[test]
    fn widen_timeout_errors_when_step_has_no_wait_window() {
        let flow = "name: demo\napp: web\nurl: https://example.com\nsteps:\n  - Click \"Save\"\n";
        let err = widen_timeout(flow, &[0], 60).expect_err("no timeout to widen");
        assert!(matches!(err, RepairError::BadModelOutput(_)));
    }

    #[test]
    fn diagnose_maps_previous_step_incomplete_to_transient_page_not_ready() {
        let err = RecordError::Agent(AgentError::PreviousStepIncomplete {
            step: "Wait until page shows Purchasing Organization within 30s".to_string(),
            evidence: "still loading".to_string(),
        });
        let ctx = diagnose(&err);
        assert_eq!(ctx.category, "page-not-ready-transient");
        assert_eq!(
            ctx.failing_intent.as_deref(),
            Some("Wait until page shows Purchasing Organization within 30s")
        );
    }

    #[test]
    fn diagnose_maps_element_not_found_to_missing_target() {
        let err = RecordError::ElementNotFound {
            intent: "Click \"Submit\"".to_string(),
            selector: "text=Submit".to_string(),
            hint: None,
        };
        let ctx = diagnose(&err);
        assert_eq!(ctx.category, "missing-target");
        assert_eq!(ctx.failing_intent.as_deref(), Some("Click \"Submit\""));
    }
}
