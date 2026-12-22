//! Rule-based recording: perform each resolved step's existence check
//! against the live application and write a v1 trace.

use std::path::Path;
use std::time::Duration;

use flowproof_driver::{resolve_app, AppDriver, UiaSelector};
use flowproof_trace::format::{
    Action, AppInfo, Artifacts, Assertion, Condition, EnvInfo, Guard, Header, Repeat, Selector,
    Step, Sync, TypeTextParams,
};
use flowproof_trace::{SelectorTier, FORMAT_NAME, FORMAT_VERSION};

use crate::author::AuthorContext;
use crate::llm::{ConfiguredModel, ModelClient};
use crate::rules::{
    resolve_step, AttrCheck, ResolvedAction, ScrollTo, Target, TextMatch, NOTEPAD_EDITOR_ID,
};
use crate::spec::FlowSpec;

mod assertions;
mod finish;

/// Which authoring backend records a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Author {
    /// Bare natural-language steps use the model when configured. Structured
    /// and `rules:` steps stay deterministic; unsupported check prose uses the
    /// model for read-only assertions. Without a model, natural steps use
    /// a visible rules fallback.
    #[default]
    Auto,
    /// Deterministic rules for every plain UI step.
    Rules,
    /// Model for every plain UI step; explicit/structured forms keep their semantics.
    Llm,
}

// CI Windows runners can take well over 15s to surface a window when they're
// the third test in a row spawning/killing Notepad; the flow itself never
// waits this long, only recording against a real app does.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);
const STEP_TIMEOUT_MS: u64 = 5000;
/// Poll cadence while an auto-waiting assertion is pending.
const ASSERT_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// How long recording waits for an occluder to clear.
///
/// Not a constant, because the budget it must match is not one. Recording
/// bakes `step_timeout_ms()` into every targeted step's existence
/// precondition, and replay waits exactly that recorded value on the same
/// gate (`actionable_timeout`). Deriving both from the one number — including
/// its `FLOWPROOF_STEP_TIMEOUT_MS` override — is what makes them agree.
///
/// Measured as WALL CLOCK, because that is how replay measures it. A count of
/// polls silently omits the probe round-trips between them: on a slow
/// transport, twenty pauses plus twenty-one probes runs well past replay's
/// five seconds, and an occluder clearing in the difference is accepted here
/// and refused on the very first replay. Recording must never accept a click
/// replay would reject — out-waiting replay is the one error that cannot be
/// tolerated. Being equal is correct; being shorter is merely pessimistic.
fn occlusion_budget() -> Duration {
    Duration::from_millis(step_timeout_ms())
}

/// Wait for a transient occluder to clear.
///
/// A carousel mid-rotation, a toast on its way out, and a modal backdrop
/// fading all report the same thing the instant they are asked: something
/// else would receive this click. Replay polls that gate to a deadline
/// (`wait_actionable`); recording used to ask once and abort, so a page whose
/// overlay cleared 200ms later could not be recorded at all — while the trace
/// it refused to write would have replayed perfectly.
///
/// `None` from the probe means the driver cannot tell, which satisfies the
/// gate exactly as it does at replay: unknown is not an accusation.
fn wait_until_receives_events(
    mut probe: impl FnMut() -> Result<Option<bool>, flowproof_driver::DriverError>,
    mut pause: impl FnMut(),
    mut elapsed: impl FnMut() -> Duration,
    budget: Duration,
) -> Result<bool, flowproof_driver::DriverError> {
    loop {
        if probe()? != Some(false) {
            return Ok(true);
        }
        if elapsed() >= budget {
            return Ok(false);
        }
        pause();
    }
}

/// The precondition wait baked into every targeted step at record time.
/// `STEP_TIMEOUT_MS` stays the default for everyone - override only when
/// recording somewhere with real reason to expect more latency (e.g. a
/// self-hosted CI runner reaching its app over a slower network hop than a
/// developer's own machine). The replayed value lives in the trace, not
/// this constant, so this only matters at record time.
fn step_timeout_ms() -> u64 {
    std::env::var("FLOWPROOF_STEP_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(STEP_TIMEOUT_MS)
}

#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error(transparent)]
    Rules(#[from] crate::rules::RulesError),
    #[error("unknown app '{0}' (supports: calc, notepad, web, sap, vision, api)")]
    UnknownApp(String),
    #[error("app 'web' requires a `url:` field in the spec")]
    MissingUrl,
    #[error("app 'vision' requires a `window:` field in the spec (title of the window to drive)")]
    MissingWindow,
    #[error(
        "step '{intent}' has no page to work on: the flow has no `url:`, so the browser \
         opened blank. Start with `Go to https://…` (a full address), or set the flow's `url:`"
    )]
    BlankStart { intent: String },
    /// `hint` says why, when the driver knows: Calculator's `=` key, drawn
    /// only as strokes, is not text to OCR and is never found by vision.
    #[error("element for step '{intent}' not found: [{selector}]{}", .hint.as_deref().map(|h| format!(". {h}")).unwrap_or_default())]
    ElementNotFound {
        intent: String,
        selector: String,
        hint: Option<String>,
    },
    /// `expected` and `actual` are complete phrases, not bare values: the
    /// subject differs per assertion (an element, the whole surface, a
    /// checkbox, an occurrence count) and a template that names one of them
    /// mislabels all the others - "element shows 'element never appeared'".
    #[error("assertion '{intent}' does not hold while recording: expected {expected}, {actual}")]
    AssertMismatch {
        intent: String,
        expected: String,
        actual: String,
    },
    #[error("driver error: {0}")]
    Driver(#[from] flowproof_driver::DriverError),
    /// A declared dialog did not fire as recorded, or an UNDECLARED dialog
    /// opened (the safety net's "an unexpected dialog opened: …"). `reason`
    /// is a complete phrase.
    #[error("step '{intent}': {reason}")]
    Dialog { intent: String, reason: String },
    #[error(transparent)]
    Secret(#[from] flowproof_trace::secret::MissingSecret),
    /// A check or condition whose `${VAR}` arrived blank, which would hold
    /// (or fail) without reading the app. Names the variables.
    #[error("step '{intent}': {blank}")]
    BlankRefs {
        intent: String,
        blank: flowproof_trace::secret::BlankRefs,
    },
    /// A declared secret leaked into the run's observable corpus, or the
    /// corpus could not be scanned (a too-short secret, a corpus-less flow
    /// kind). Names variables and the corpus element, never the value.
    #[error("{0}")]
    SecretLeak(String),
    #[error("cannot write trace {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("serialization error: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error(transparent)]
    Agent(#[from] crate::AgentError),
    #[error(
        "cannot resolve step '{step}' with rules and no model backend is configured \
         (run `flowproof config ai` or set FLOWPROOF_AI_PROVIDER / FLOWPROOF_AI_API_KEY to enable LLM authoring): {rules_error}"
    )]
    NoAuthor { step: String, rules_error: String },
    #[error("driver cannot describe its scene; LLM authoring is unavailable for app '{0}'")]
    NoScene(String),
    #[error(
        "cannot author step '{}' ({}): {} — a structured clarification payload with the \
         live-screen inventory is available via `record --json` or the MCP record tool",
        .0.step, .0.stage, .0.reason
    )]
    NeedsClarification(Box<crate::clarify::Clarification>),
}

impl RecordError {
    /// The flow cannot run as configured: a `${VAR}` with no value (or a
    /// blank one a check or condition cannot use), no app
    /// to drive, or a model key the provider refuses. Rewording a step or starting over cannot change that, so
    /// the repair loop and its fresh retry must not spend a second run on it.
    pub fn is_setup_error(&self) -> bool {
        matches!(
            self,
            Self::Secret(_)
                | Self::BlankRefs { .. }
                | Self::UnknownApp(_)
                | Self::MissingUrl
                | Self::MissingWindow
                | Self::Agent(crate::AgentError::ModelRefusedKey { .. })
        )
    }

    /// What kind of failure this is, in the words `record --json` reports
    /// as `failure.kind`. Exhaustive on purpose: a new variant must choose.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::ElementNotFound { .. } => "element_not_found",
            Self::AssertMismatch { .. } => "assertion_failed",
            Self::Dialog { .. } => "unexpected_dialog",
            Self::NeedsClarification(_) => "needs_clarification",
            Self::Driver(_) => "app_error",
            Self::Agent(crate::AgentError::PreviousStepIncomplete { .. }) => "page_not_ready",
            Self::Agent(crate::AgentError::ModelRefusedKey { .. }) => "model_auth",
            Self::Rules(_) | Self::Agent(_) | Self::NoAuthor { .. } | Self::NoScene(_) => {
                "authoring"
            }
            Self::Secret(_) | Self::BlankRefs { .. } => "missing_value",
            Self::SecretLeak(_) => "secret_leak",
            Self::UnknownApp(_)
            | Self::MissingUrl
            | Self::MissingWindow
            | Self::BlankStart { .. } => "flow_setup",
            Self::Io { .. } | Self::Serialize(_) => "engine",
        }
    }
}

/// Outcome of a recording session.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RecordSummary {
    pub trace_path: std::path::PathBuf,
    pub steps: usize,
    /// Steps reused verbatim from the previous trace (`record --reuse`);
    /// 0 on a fresh recording.
    pub reused_steps: usize,
    /// One routing decision per executable spec step, in execution order.
    /// A single spec step may mint several trace actions, so this is kept
    /// separate from `steps` rather than pretending the two indexes align.
    pub routing: Vec<StepAuthoringDiagnostic>,
}

/// The backend that supplied one executable spec step's actions.
///
/// These serialized spellings are a small public contract consumed by the
/// CLI and JSON output. `Fallback` is deliberately distinct from `Rules`:
/// in `Author::Auto` it means ordinary prose reached deterministic grammar
/// only because no model was configured, a decision that must stay visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepAuthoringRoute {
    Reused,
    Rules,
    Llm,
    Fallback,
}

impl std::fmt::Display for StepAuthoringRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Reused => "reused",
            Self::Rules => "rules",
            Self::Llm => "llm",
            Self::Fallback => "fallback",
        })
    }
}

/// Machine-readable routing evidence for one executable spec step.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StepAuthoringDiagnostic {
    /// One-based executable-spec-step index, after `when` / `repeat`
    /// expansion. This is not a trace-action index.
    pub step: usize,
    pub intent: String,
    pub route: StepAuthoringRoute,
    /// Present for a visible but non-fatal routing caveat. Today that is the
    /// no-model Auto fallback; failed authoring remains a `RecordError` and
    /// therefore cannot appear in a successful `RecordSummary`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

fn native_selector(payload: serde_json::Map<String, serde_json::Value>) -> Selector {
    Selector {
        tier: SelectorTier::NativeId,
        provenance: flowproof_trace::format::Adapter::Uia,
        confidence: Some(1.0),
        payload,
    }
}

fn fallback_selector(
    tier: SelectorTier,
    confidence: f64,
    payload: serde_json::Map<String, serde_json::Value>,
) -> Selector {
    Selector {
        tier,
        provenance: flowproof_trace::format::Adapter::Uia,
        confidence: Some(confidence),
        payload,
    }
}

/// The recorded selector ladder for an action target. The primary rung is
/// always the native id; UIA targets with a known label also get structural
/// (control type + name) and text-anchor rungs, so replay survives an id
/// rename by degrading down the ladder (and reporting that it did).
fn selectors_for(app: &str, target: &Target, label: Option<&str>) -> Vec<Selector> {
    match target {
        // A SAP scripting id is that provenance's native rung. Payload key
        // `id` per the trace format; a text-anchor fallback (the element's
        // accessible name) survives id drift across transactions/releases.
        Target::AutomationId(automation_id) if app == "sap" => {
            let mut payload = serde_json::Map::new();
            payload.insert("id".into(), automation_id.as_str().into());
            let mut ladder = vec![Selector {
                tier: SelectorTier::NativeId,
                provenance: flowproof_trace::format::Adapter::SapCom,
                confidence: Some(1.0),
                payload,
            }];
            if let Some(label) = label {
                let mut anchor = serde_json::Map::new();
                anchor.insert("text".into(), label.into());
                ladder.push(Selector {
                    tier: SelectorTier::TextAnchor,
                    provenance: flowproof_trace::format::Adapter::SapCom,
                    confidence: Some(0.5),
                    payload: anchor,
                });
            }
            ladder
        }
        Target::AutomationId(automation_id) => {
            let mut payload = serde_json::Map::new();
            payload.insert("automation_id".into(), automation_id.as_str().into());
            if let Some(label) = label {
                payload.insert("name".into(), label.into());
            }
            let mut ladder = vec![native_selector(payload)];
            if app == "notepad" && automation_id == NOTEPAD_EDITOR_ID {
                // The Win32 control id `15` varies across Notepad
                // generations — the editor's structural identity does not.
                let mut fallback = serde_json::Map::new();
                fallback.insert("control_type".into(), "Edit".into());
                fallback.insert("name".into(), "Text Editor".into());
                ladder.push(fallback_selector(SelectorTier::Structural, 0.7, fallback));
            }
            if let Some(label) = label {
                // A labelled press target is a button; its accessible name
                // outlives automation-id refactors.
                let mut structural = serde_json::Map::new();
                structural.insert("control_type".into(), "Button".into());
                structural.insert("name".into(), label.into());
                ladder.push(fallback_selector(SelectorTier::Structural, 0.7, structural));
                let mut anchor = serde_json::Map::new();
                anchor.insert("text".into(), label.into());
                ladder.push(fallback_selector(SelectorTier::TextAnchor, 0.5, anchor));
            }
            ladder
        }
        Target::Css(css) => {
            let mut payload = serde_json::Map::new();
            payload.insert("css".into(), css.as_str().into());
            vec![Selector {
                tier: SelectorTier::NativeId,
                provenance: flowproof_trace::format::Adapter::Web,
                confidence: Some(1.0),
                payload,
            }]
        }
        // A table cell is a STRUCTURAL rung (Fable: no new tier), addressed
        // by header text + row anchor. The `kind: "cell"` payload is
        // self-describing; the adapter enriches it with column_field/row_id
        // hints at record time, and a text-only payload stays valid.
        Target::Cell {
            column,
            anchor,
            also,
        } => {
            let mut payload = serde_json::Map::new();
            payload.insert("kind".into(), "cell".into());
            payload.insert("column_text".into(), column.as_str().into());
            payload.insert("row_anchor".into(), anchor.as_str().into());
            // A new key beside the primary anchor, so a reader that only
            // knows one anchor still reads the payload it expects.
            if !also.is_empty() {
                payload.insert("row_anchor_also".into(), serde_json::json!(also));
            }
            vec![Selector {
                tier: SelectorTier::Structural,
                provenance: if app == "vision" {
                    flowproof_trace::format::Adapter::Vision
                } else {
                    flowproof_trace::format::Adapter::Web
                },
                confidence: Some(0.9),
                payload,
            }]
        }
        // A scoped-container target is a STRUCTURAL rung too, addressed by
        // the container's identity plus the ordinary inner target. The
        // inner keys are PREFIXED (`inner_text`/`inner_css`/`inner_id`) and
        // that is load-bearing: an older engine reads bare `css`/`text` off
        // any structural rung, and bare keys here would make it resolve the
        // inner target PAGE-WIDE - a silent wrong-element pass. Prefixed,
        // the old decode yields an empty selector, the rung is skipped, and
        // the run fails loudly instead.
        //
        // There is deliberately NO text-anchor fallback rung: an unscoped
        // "Amount" would match any "Amount" on the page and pass
        // green-degraded on a lie.
        Target::Scoped {
            container,
            anchor,
            also,
            inner,
        } => {
            let mut payload = serde_json::Map::new();
            payload.insert("kind".into(), "scoped".into());
            payload.insert("container".into(), container.as_str().into());
            if !also.is_empty() {
                payload.insert("anchor_also".into(), serde_json::json!(also));
            }
            payload.insert("container_anchor".into(), anchor.as_str().into());
            match inner.as_ref() {
                Target::Css(css) => payload.insert("inner_css".into(), css.as_str().into()),
                Target::AutomationId(id) => payload.insert("inner_id".into(), id.as_str().into()),
                Target::Text(text) => payload.insert("inner_text".into(), text.as_str().into()),
                // The parser only ever builds those three inners (nesting
                // is a parse error), so nothing else can appear here.
                _ => None,
            };
            vec![Selector {
                tier: SelectorTier::Structural,
                provenance: flowproof_trace::format::Adapter::Web,
                confidence: Some(0.9),
                payload,
            }]
        }
        // A framed target is structural too: the frame's own identity plus
        // the ordinary inner target. The inner keys are PREFIXED for the
        // same reason the scoped rung prefixes them - an engine that
        // predates this rung must see an EMPTY selector and fail loudly,
        // never resolve `inner_text` against the MAIN document and pass on
        // an element that was never in the frame at all.
        Target::Framed { frame, inner } => {
            let mut payload = serde_json::Map::new();
            payload.insert("kind".into(), "framed".into());
            payload.insert("frame".into(), frame.as_str().into());
            match inner.as_ref() {
                Target::Css(css) => payload.insert("inner_css".into(), css.as_str().into()),
                Target::AutomationId(id) => payload.insert("inner_id".into(), id.as_str().into()),
                Target::Text(text) => payload.insert("inner_text".into(), text.as_str().into()),
                // The parser builds only those three inners for a frame.
                _ => None,
            };
            vec![Selector {
                tier: SelectorTier::Structural,
                provenance: flowproof_trace::format::Adapter::Web,
                confidence: Some(0.9),
                payload,
            }]
        }
        // A text anchor IS the primary selector here: the element is
        // addressed the way a user sees it (visible text / placeholder).
        Target::Text(text) => {
            let mut payload = serde_json::Map::new();
            payload.insert("text".into(), text.as_str().into());
            vec![Selector {
                tier: SelectorTier::TextAnchor,
                provenance: match app {
                    "api" => flowproof_trace::format::Adapter::Api,
                    "agent" => flowproof_trace::format::Adapter::Agent,
                    "web" => flowproof_trace::format::Adapter::Web,
                    "sap" => flowproof_trace::format::Adapter::SapCom,
                    "vision" => flowproof_trace::format::Adapter::Vision,
                    _ => flowproof_trace::format::Adapter::Uia,
                },
                confidence: Some(1.0),
                payload,
            }]
        }
        // The surface has no selector — the assertion's `scope` key IS the
        // encoding (see step_for); every adapter answers `surface_text`.
        Target::Surface => Vec::new(),
        // An ordinal narrows every rung of the inner ladder to the nth match.
        Target::Nth(n, inner) => {
            let mut ladder = selectors_for(app, inner, label);
            for selector in &mut ladder {
                selector.payload.insert("nth".into(), (*n).into());
            }
            ladder
        }
    }
}

/// Pixels-only steps record WHERE the action lands relative to the matched
/// text: typing targets the input field beside its label; everything else
/// acts on the text itself. The vision driver applies the same defaults —
/// stamping the relation keeps the trace self-describing (and matches the
/// schema's spatial text_anchor form).
fn stamp_vision_relation(selectors: &mut [Selector], action: &ResolvedAction) {
    let relation = match action {
        ResolvedAction::TypeText { .. } | ResolvedAction::Clear { .. } => "right_of",
        _ => "inside",
    };
    for selector in selectors {
        if selector.tier == SelectorTier::TextAnchor {
            selector
                .payload
                .entry("relation".to_string())
                .or_insert_with(|| relation.into());
        }
    }
}

/// Merge record-time cell hints into a step's cell selector payload, so
/// replay carries the column field and row id as fallbacks (#58).
fn enrich_cell_hints(step: &mut Step, hints: &flowproof_driver::CellHints) {
    for selector in &mut step.selectors {
        if selector.payload.get("kind").and_then(|v| v.as_str()) != Some("cell") {
            continue;
        }
        if let Some(field) = &hints.column_field {
            selector
                .payload
                .insert("column_field".into(), field.as_str().into());
        }
        if let Some(id) = &hints.row_id {
            selector.payload.insert("row_id".into(), id.as_str().into());
        }
    }
}

/// Merge the record-time container id into a step's scoped selector
/// payload - the `row_id` analog, so replay can still find the container
/// when the anchor text has since been reworded.
fn enrich_scope_hints(step: &mut Step, hints: &flowproof_driver::ScopeHints) {
    for selector in &mut step.selectors {
        if selector.payload.get("kind").and_then(|v| v.as_str()) != Some("scoped") {
            continue;
        }
        if let Some(id) = &hints.container_id {
            selector
                .payload
                .insert("container_id".into(), id.as_str().into());
        }
    }
}

/// Prepend an `a11y` selector built from record-time accessibility hints
/// (docs/fiori-reliability/FINDINGS.md's design note). Prepended, not
/// pushed: `SelectorTier::A11y` is tier 0, and replay tries `step.selectors`
/// in STORED order (`flowproof-replay::resolve_target`), not sorted by
/// tier - the ordering decision only takes effect if the array itself
/// reflects it.
fn enrich_a11y_hint(step: &mut Step, hints: &flowproof_driver::A11yHints) {
    let mut payload = serde_json::Map::new();
    payload.insert("role".into(), hints.role.as_str().into());
    payload.insert("name".into(), hints.name.as_str().into());
    if let Some(role) = &hints.ancestor_role {
        payload.insert("ancestor_role".into(), role.as_str().into());
    }
    if let Some(name) = &hints.ancestor_name {
        payload.insert("ancestor_name".into(), name.as_str().into());
    }
    step.selectors.insert(
        0,
        Selector {
            tier: SelectorTier::A11y,
            provenance: flowproof_trace::format::Adapter::Web,
            confidence: Some(1.0),
            payload,
        },
    );
}

/// Append the element's native CSS (its DOM id, else its name) as the LAST
/// rung of a ladder that has no native rung yet (#907). Replay walks the
/// ladder in order, so every rung recorded before it keeps deciding as it
/// did; this one is reached only when all of them miss, and then the run is
/// degraded as for any later rung. Reuse reads the first non-a11y rung, so
/// it is unaffected too. A value carrying a resolved secret is not stored.
fn enrich_native_hint(step: &mut Step, native: &str, secrets: &[String]) {
    if step
        .selectors
        .iter()
        .any(|s| s.tier == SelectorTier::NativeId)
        || secrets.iter().any(|s| native.contains(s.as_str()))
    {
        return;
    }
    // On SAP GUI the hint is the control's scripting id, the native rung a
    // step given by id records (`selectors_for`); elsewhere it is CSS.
    let sap = step
        .selectors
        .iter()
        .any(|s| s.provenance == flowproof_trace::format::Adapter::SapCom);
    let mut payload = serde_json::Map::new();
    payload.insert((if sap { "id" } else { "css" }).into(), native.into());
    step.selectors.push(Selector {
        tier: SelectorTier::NativeId,
        provenance: if sap {
            flowproof_trace::format::Adapter::SapCom
        } else {
            flowproof_trace::format::Adapter::Web
        },
        confidence: Some(0.9),
        payload,
    });
}

/// Every value a `${VAR}` in this flow resolves to, long enough to scan for.
/// The spec is where every reference the recorder resolves comes from (steps,
/// url, login, connection), so reading them here covers all of them without
/// threading a collector through each call site.
fn resolved_values(spec: &FlowSpec) -> Vec<String> {
    let text = serde_json::to_string(spec).unwrap_or_default();
    let mut values: Vec<String> = flowproof_trace::secret::ref_names(&text)
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .filter(|v| v.chars().count() >= flowproof_trace::secret_scan::MIN_SECRET_LEN)
        .collect();
    values.sort();
    values.dedup();
    values
}

/// The longest label or title kept; past it a string is description, not
/// identity.
const FINGERPRINT_MAX_CHARS: usize = 80;

/// Labels, never values: a field containing a resolved secret is dropped,
/// not stored, and the rest are capped. `None` when nothing is left.
fn observed(
    mut fingerprint: flowproof_trace::format::Fingerprint,
    secrets: &[String],
) -> Option<flowproof_trace::format::Observed> {
    let fields = [
        &mut fingerprint.kind,
        &mut fingerprint.name,
        &mut fingerprint.label,
        &mut fingerprint.title,
        &mut fingerprint.app,
        &mut fingerprint.ui5_type,
    ];
    for field in fields {
        let leaks = field
            .as_deref()
            .is_some_and(|v| secrets.iter().any(|s| v.contains(s.as_str())));
        if leaks {
            *field = None;
        } else if let Some(value) = field {
            *value = value.chars().take(FINGERPRINT_MAX_CHARS).collect();
        }
    }
    (fingerprint != Default::default()).then_some(flowproof_trace::format::Observed {
        fingerprint: Some(fingerprint),
        ..Default::default()
    })
}

/// Encode a trigger action's optional folded-in dialog into its params bag.
/// STRICTLY ADDITIVE: with no dialog the bag stays empty, so the action
/// serializes byte-identically to before the feature (the `dialog` key never
/// appears). The reply travels VALUE-FREE - a `${VAR}` reference is stored as
/// written and resolved only at execution.
fn dialog_params(
    dialog: &Option<flowproof_trace::format::Dialog>,
) -> flowproof_trace::format::Params {
    let mut params = serde_json::Map::new();
    if let Some(dialog) = dialog {
        params.insert(
            "dialog".to_string(),
            serde_json::to_value(dialog).expect("dialog serializes"),
        );
    }
    params
}

/// Decode a folded-in dialog back out of a trigger action's params bag.
/// A bag without a `dialog` key yields `None` - the common case, and what
/// keeps an old trace byte-identical.
fn dialog_from_params(
    params: &flowproof_trace::format::Params,
) -> Option<flowproof_trace::format::Dialog> {
    params
        .get("dialog")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
}

fn selector_label(label: &str) -> Option<&str> {
    let label = label.trim();
    (!label.is_empty() && !label.starts_with("css:") && !label.starts_with("id:")).then_some(label)
}

fn step_for(id: usize, intent: &str, app: &str, action: &ResolvedAction) -> Step {
    let (mut selectors, trace_action) = match action {
        ResolvedAction::Press {
            target,
            label,
            dialog,
        } => (
            selectors_for(app, target, selector_label(label)),
            Action::Click(dialog_params(dialog)),
        ),
        ResolvedAction::TypeText { target, text } => (
            selectors_for(app, target, None),
            Action::TypeText(TypeTextParams {
                text: text.clone(),
                submit: None,
                extra: serde_json::Map::new(),
            }),
        ),
        // Focused typing has no target: an empty selector list IS the
        // "type where the focus is" encoding.
        ResolvedAction::TypeFocused { text } => (
            Vec::new(),
            Action::TypeText(TypeTextParams {
                text: text.clone(),
                submit: None,
                extra: serde_json::Map::new(),
            }),
        ),
        // Clear is a replace-with-nothing TypeText, flagged via `replace`.
        ResolvedAction::SetChecked { target, checked } => {
            let mut params = serde_json::Map::new();
            params.insert("checked".into(), (*checked).into());
            (selectors_for(app, target, None), Action::SetChecked(params))
        }
        ResolvedAction::Clear { target } => {
            let mut extra = serde_json::Map::new();
            extra.insert("replace".into(), true.into());
            (
                selectors_for(app, target, None),
                Action::TypeText(TypeTextParams {
                    text: String::new(),
                    submit: None,
                    extra,
                }),
            )
        }
        ResolvedAction::PressKey { key, modifiers } => (
            Vec::new(),
            Action::PressKey(flowproof_trace::format::PressKeyParams {
                key: key.clone(),
                modifiers: modifiers.clone(),
                extra: serde_json::Map::new(),
            }),
        ),
        ResolvedAction::Upload { target, path } => (
            selectors_for(app, target, None),
            Action::Upload(flowproof_trace::format::UploadParams {
                path: path.clone(),
                extra: serde_json::Map::new(),
            }),
        ),
        ResolvedAction::ContextClick {
            target,
            label,
            dialog,
        } => (
            selectors_for(app, target, selector_label(label)),
            Action::RightClick(dialog_params(dialog)),
        ),
        ResolvedAction::DoubleClick {
            target,
            label,
            dialog,
        } => (
            selectors_for(app, target, selector_label(label)),
            Action::DoubleClick(dialog_params(dialog)),
        ),
        ResolvedAction::Hover {
            target,
            label,
            dialog,
        } => (
            selectors_for(app, target, selector_label(label)),
            Action::Hover(dialog_params(dialog)),
        ),
        // The drop target rides in the params as its own selector LADDER,
        // not as a bare string: it has to survive the same drift the source
        // does, and a drag whose second end is brittle is a drag that lands
        // somewhere else.
        ResolvedAction::Drag {
            target,
            label,
            onto,
            onto_label,
        } => {
            let mut params = serde_json::Map::new();
            params.insert(
                "onto".into(),
                serde_json::to_value(selectors_for(app, onto, selector_label(onto_label)))
                    .unwrap_or(serde_json::Value::Null),
            );
            (
                selectors_for(app, target, selector_label(label)),
                Action::Drag(params),
            )
        }
        // Whole-surface capture: no selectors; masks travel as raw
        // selector strings so replay blanks the SAME regions.
        ResolvedAction::AssertScreenshot {
            name,
            masks,
            threshold,
        } => (
            Vec::new(),
            Action::Assert(flowproof_trace::format::Assertion::VisualDiff {
                baseline: format!("{name}.png"),
                region: None,
                threshold: *threshold,
                masks: masks.clone(),
            }),
        ),
        // Mid-flow navigation reuses the launch action kind: `url` (raw,
        // refs unresolved) or `reload: true`.
        ResolvedAction::Navigate { path } => {
            let mut params = serde_json::Map::new();
            params.insert("url".into(), path.as_str().into());
            (Vec::new(), Action::Launch(params))
        }
        ResolvedAction::Reload => {
            let mut params = serde_json::Map::new();
            params.insert("reload".into(), true.into());
            (Vec::new(), Action::Launch(params))
        }
        ResolvedAction::AssertText {
            target,
            expected,
            matcher,
            timeout_ms,
        } => {
            let mut expect = match matcher {
                TextMatch::Contains => serde_json::json!({ "value_contains": expected }),
                TextMatch::NotContains => serde_json::json!({ "value_not_contains": expected }),
                TextMatch::CountEquals(n) => {
                    serde_json::json!({ "value_contains": expected, "count": n })
                }
                TextMatch::Equals => serde_json::json!({ "value_equals": expected }),
                TextMatch::NumericEquals => {
                    serde_json::json!({ "value_equals": expected, "normalize": "numeric" })
                }
                TextMatch::UrlEquals => serde_json::json!({ "url_equals": expected }),
                TextMatch::UrlContains => serde_json::json!({ "url_contains": expected }),
                // The cookie NAME travels, and which FACT was asserted.
                // The value does not exist here by construction.
                TextMatch::Cookie(fact) => serde_json::json!({
                    "cookie": expected,
                    "cookie_fact": match fact {
                        crate::rules::CookieFact::Exists => "exists",
                        crate::rules::CookieFact::HttpOnly => "http_only",
                        crate::rules::CookieFact::Secure => "secure",
                        crate::rules::CookieFact::Persistent => "persistent",
                    },
                }),
                TextMatch::TitleEquals => serde_json::json!({ "title_equals": expected }),
                TextMatch::TitleContains => serde_json::json!({ "title_contains": expected }),
                TextMatch::Empty(want_empty) => serde_json::json!({ "value_empty": want_empty }),
            };
            expect["timeout_ms"] = serde_json::json!(timeout_ms);
            let selectors = selectors_for(app, target, None);
            // Surface-scoped asserts carry no selector: the explicit
            // `scope` key is the encoding every adapter resolves its own
            // way (page text / window subtree / OCR frame).
            let selector_ref = if matches!(target, Target::Surface) {
                expect["scope"] = serde_json::json!("surface");
                None
            } else {
                Some(0)
            };
            (
                selectors,
                Action::Assert(Assertion::ElementState {
                    expect,
                    selector_ref,
                }),
            )
        }
        ResolvedAction::AssertPresence {
            target,
            present,
            timeout_ms,
        } => (
            selectors_for(app, target, None),
            Action::Assert(Assertion::ElementState {
                expect: serde_json::json!({
                    "element_present": present,
                    "timeout_ms": timeout_ms,
                }),
                selector_ref: Some(0),
            }),
        ),
        ResolvedAction::AssertCount {
            target,
            count,
            timeout_ms,
        } => (
            selectors_for(app, target, None),
            Action::Assert(Assertion::ElementState {
                // A new `expect` KEY, not a new variant: the payload is
                // free-form, so old traces keep loading and an old reader
                // that meets this simply does not understand the step.
                expect: serde_json::json!({
                    "element_count": count,
                    "timeout_ms": timeout_ms,
                }),
                selector_ref: Some(0),
            }),
        ),
        ResolvedAction::ClickAt {
            target,
            x_pct,
            y_pct,
        } => {
            let mut params = serde_json::Map::new();
            // Percentages of the element's own box, so the point means the
            // same thing at a different viewport or font size.
            params.insert("x_pct".into(), serde_json::json!(x_pct));
            params.insert("y_pct".into(), serde_json::json!(y_pct));
            (selectors_for(app, target, None), Action::Click(params))
        }
        ResolvedAction::SelectOptions { target, values } => {
            let mut params = flowproof_trace::format::TypeTextParams {
                // `text` keeps the FIRST option so the step still names
                // something concrete in a reader that shows only text.
                // `values` is authoritative wherever it is present - see
                // docs/trace-format.md.
                text: values.first().cloned().unwrap_or_default(),
                submit: None,
                extra: Default::default(),
            };
            params
                .extra
                .insert("values".into(), serde_json::json!(values));
            (selectors_for(app, target, None), Action::TypeText(params))
        }
        ResolvedAction::Capture {
            target,
            name,
            count,
        } => {
            let mut params = serde_json::Map::new();
            params.insert("name".into(), name.clone().into());
            // A new PARAM KEY, not a new action: the payload is free-form,
            // so a trace written before counting existed still loads, and
            // an old reader meeting this simply does not understand the
            // step rather than misreading it as a text capture.
            if *count {
                params.insert("count".into(), true.into());
            }
            (selectors_for(app, target, None), Action::Capture(params))
        }
        // No target — a download belongs to the surface, not an element,
        // exactly like `TypeFocused`'s empty selector list.
        ResolvedAction::CaptureDownload { name, timeout_ms } => {
            let mut params = serde_json::Map::new();
            params.insert("name".into(), name.clone().into());
            params.insert("timeout_ms".into(), (*timeout_ms).into());
            (Vec::new(), Action::CaptureDownload(params))
        }
        ResolvedAction::AssertCaptured {
            target,
            name,
            offset,
            timeout_ms,
        } => {
            let mut expect = serde_json::json!({
                "capture": name,
                "timeout_ms": timeout_ms,
            });
            if let Some(offset) = offset {
                expect["offset"] = serde_json::json!(offset);
            }
            (
                selectors_for(app, target, None),
                Action::Assert(Assertion::ElementState {
                    expect,
                    selector_ref: Some(0),
                }),
            )
        }
        ResolvedAction::AssertChecked {
            target,
            checked,
            timeout_ms,
        } => (
            selectors_for(app, target, None),
            Action::Assert(Assertion::ElementState {
                expect: serde_json::json!({
                    "checked": checked,
                    "timeout_ms": timeout_ms,
                }),
                selector_ref: Some(0),
            }),
        ),
        ResolvedAction::AssertEnabled {
            target,
            enabled,
            timeout_ms,
        } => (
            selectors_for(app, target, None),
            Action::Assert(Assertion::ElementState {
                expect: serde_json::json!({
                    "enabled": enabled,
                    "timeout_ms": timeout_ms,
                }),
                selector_ref: Some(0),
            }),
        ),
        // Attribute assertion: new `expect` KEYS ride the open object, no
        // schema change. `{"attribute": name, "value_equals": v[, "negate"]}`
        // or `{"attribute": name, "present": bool}`.
        ResolvedAction::AssertAttribute {
            target,
            name,
            check,
            timeout_ms,
        } => {
            let mut expect = match check {
                AttrCheck::Value { value, negate } => {
                    let mut e = serde_json::json!({ "attribute": name, "value_equals": value });
                    if *negate {
                        e["negate"] = serde_json::json!(true);
                    }
                    e
                }
                AttrCheck::Present(present) => {
                    serde_json::json!({ "attribute": name, "present": present })
                }
            };
            expect["timeout_ms"] = serde_json::json!(timeout_ms);
            (
                selectors_for(app, target, None),
                Action::Assert(Assertion::ElementState {
                    expect,
                    selector_ref: Some(0),
                }),
            )
        }
        // Computed-style assertion: `{"style": prop, "value_equals": v[,
        // "negate"]}`.
        ResolvedAction::AssertStyle {
            target,
            prop,
            value,
            negate,
            timeout_ms,
        } => {
            let mut expect = serde_json::json!({ "style": prop, "value_equals": value });
            if *negate {
                expect["negate"] = serde_json::json!(true);
            }
            expect["timeout_ms"] = serde_json::json!(timeout_ms);
            (
                selectors_for(app, target, None),
                Action::Assert(Assertion::ElementState {
                    expect,
                    selector_ref: Some(0),
                }),
            )
        }
        // Scroll reuses the pre-existing `Action::Scroll` (no schema change).
        // A page scroll (target None) has empty selectors, like a key press.
        ResolvedAction::Scroll { target, to } => {
            let mut params = serde_json::Map::new();
            match to {
                ScrollTo::IntoView => {
                    params.insert("into_view".into(), true.into());
                }
                ScrollTo::Top => {
                    params.insert("to".into(), "top".into());
                }
                ScrollTo::Bottom => {
                    params.insert("to".into(), "bottom".into());
                }
                // An exact offset: a new KEY on the existing scroll params,
                // so a trace written before offsets still loads.
                ScrollTo::Offset(px) => {
                    params.insert("to_px".into(), serde_json::json!(px));
                }
            }
            let selectors = match target {
                Some(target) => selectors_for(app, target, None),
                None => Vec::new(),
            };
            (selectors, Action::Scroll(params))
        }
        // Out-of-band assertions: the connection NAME and the raw (ref-
        // bearing) query/url travel in the trace; credentials never do.
        ResolvedAction::AssertSql {
            connection,
            query,
            equals,
            timeout_ms,
        } => {
            let mut expect = serde_json::Map::new();
            if let Some(equals) = equals {
                expect.insert("equals".into(), equals.as_str().into());
            }
            expect.insert("timeout_ms".into(), (*timeout_ms).into());
            (
                Vec::new(),
                Action::Assert(Assertion::Sql {
                    connection: connection.clone(),
                    query: query.clone(),
                    expect: Some(serde_json::Value::Object(expect)),
                }),
            )
        }
        ResolvedAction::AssertApi {
            method,
            url,
            headers,
            body,
            status,
            body_contains,
            body_json,
            equals,
            header,
            header_equals,
            header_contains,
            count,
            count_at_least,
            retry,
            capture,
            timeout_ms,
        } => {
            let mut expect = serde_json::Map::new();
            // Capture names and paths only: values are never stored.
            if !capture.is_empty() {
                expect.insert("capture".into(), serde_json::json!(capture));
            }
            if let Some(needle) = body_contains {
                expect.insert("body_contains".into(), needle.as_str().into());
            }
            if let Some(path) = body_json {
                expect.insert("body_json".into(), path.as_str().into());
            }
            // The RAW `equals` (a `${VAR}` string stays a ref): the extracted
            // response value is compared only inside the live probe, never stored.
            if let Some(value) = equals {
                expect.insert("equals".into(), value.clone());
            }
            // Header name plus its RAW predicate (a `${VAR}` stays a ref): the
            // live header value is matched only inside the probe, never stored.
            if let Some(name) = header {
                expect.insert("header".into(), name.as_str().into());
            }
            if let Some(want) = header_equals {
                expect.insert("header_equals".into(), want.as_str().into());
            }
            if let Some(want) = header_contains {
                expect.insert("header_contains".into(), want.as_str().into());
            }
            if let Some(n) = count {
                expect.insert("count".into(), (*n).into());
            }
            if let Some(n) = count_at_least {
                expect.insert("count_at_least".into(), (*n).into());
            }
            // Only written when the author overrode the method-derived
            // policy, so a trace without an override is byte-identical.
            if let Some(retry) = retry {
                expect.insert("retry".into(), (*retry).into());
            }
            expect.insert("timeout_ms".into(), (*timeout_ms).into());
            (
                Vec::new(),
                Action::Assert(Assertion::Api {
                    // Raw clones: body string leaves and header values keep
                    // their ${VAR} refs — tokens never enter the trace.
                    request: flowproof_trace::format::ApiRequest {
                        method: method.clone(),
                        url: url.clone(),
                        body: body.clone(),
                        headers: headers.clone(),
                    },
                    status: *status,
                    expect: Some(serde_json::Value::Object(expect)),
                }),
            )
        }
        ResolvedAction::AssertSpreadsheet {
            path,
            sheet,
            at,
            column,
            row_contains,
            equals,
            contains,
            timeout_ms,
        } => {
            let mut expect = serde_json::Map::new();
            if let Some(value) = equals {
                expect.insert("equals".into(), value.as_str().into());
            }
            if let Some(needle) = contains {
                expect.insert("contains".into(), needle.as_str().into());
            }
            expect.insert("timeout_ms".into(), (*timeout_ms).into());
            (
                Vec::new(),
                Action::Assert(Assertion::Spreadsheet {
                    path: path.clone(),
                    sheet: sheet.clone(),
                    at: at.clone(),
                    column: column.clone(),
                    row_contains: row_contains.clone(),
                    expect: Some(serde_json::Value::Object(expect)),
                }),
            )
        }
    };
    if app == "vision" {
        stamp_vision_relation(&mut selectors, action);
    }
    let is_assert = matches!(trace_action, Action::Assert(_));
    // Targetless actions (key press, focused typing) have nothing to wait
    // for, and assertions do their OWN waiting — a presence-absence assert
    // must not be gated on the element existing first. Targeted actions
    // wait for any rung of the ladder.
    let pre = if selectors.is_empty() || is_assert {
        vec![]
    } else {
        vec![Condition::ElementExists {
            timeout_ms: step_timeout_ms(),
            selector_ref: None,
        }]
    };
    Step {
        id: format!("s{id:04}"),
        intent: intent.to_string(),
        // Single-surface recording: the header's one app is the surface.
        surface: None,
        action: trace_action,
        selectors,
        sync: Sync { pre, post: vec![] },
        artifacts: Artifacts::default(),
        guards: Vec::new(),
        repeat: None,
        observed: None,
        spec_step: None,
    }
}

/// Why a target was never read. For a framed target this asks the driver
/// what it actually saw, so record-time failures carry the same reason
/// replay reports; anything else keeps the ordinary wording.
/// Why a target an OCR driver could not find may never be found: a control
/// that shows only a symbol - Calculator's `=` - is not text to OCR. `None`
/// for any other driver or target.
fn ocr_symbol_hint<D: AppDriver + ?Sized>(
    driver: &mut D,
    selector: &UiaSelector,
) -> Result<Option<String>, RecordError> {
    let symbol_only = selector
        .name
        .as_deref()
        .is_some_and(|name| !name.trim().is_empty() && !name.chars().any(char::is_alphanumeric));
    Ok((symbol_only && driver.reads_text_by_ocr()?).then(|| {
        "OCR often cannot read a control that shows only a symbol; if the app takes \
         keyboard input, a bare `Type <symbol>` presses that key instead"
            .to_string()
    }))
}

fn frame_miss_detail<D: AppDriver + ?Sized>(driver: &mut D, selector: &UiaSelector) -> String {
    let Some(query) = &selector.frame else {
        return "element not found".to_string();
    };
    match driver.probe_frame(query) {
        Ok(probe) => flowproof_driver::frame_miss(&query.frame, &probe),
        // The probe itself failing says nothing new: keep the plain answer
        // rather than dressing an unknown up as a diagnosis.
        Err(_) => "element not found".to_string(),
    }
}

fn target_selector(target: &Target) -> Option<UiaSelector> {
    match target {
        Target::AutomationId(id) => Some(UiaSelector::automation_id(id.clone())),
        Target::Css(css) => Some(UiaSelector::css(css.clone())),
        Target::Text(text) => Some(UiaSelector {
            name: Some(text.clone()),
            ..UiaSelector::default()
        }),
        // The surface is not an element — it resolves via `surface_text`.
        Target::Surface => None,
        Target::Nth(n, inner) => target_selector(inner).map(|s| s.with_nth(Some(*n))),
        Target::Framed { frame, inner } => {
            let inner_sel = target_selector(inner)?;
            Some(UiaSelector {
                frame: Some(flowproof_driver::FrameQuery {
                    frame: frame.clone(),
                    inner_css: inner_sel.css.clone(),
                    inner_id: inner_sel.automation_id.clone(),
                    inner_text: inner_sel.name.clone(),
                }),
                ..UiaSelector::default()
            })
        }
        Target::Cell {
            column,
            anchor,
            also,
        } => Some(UiaSelector {
            cell: Some(flowproof_driver::CellQuery {
                column: column.clone(),
                anchor: anchor.clone(),
                also: also.clone(),
                ..Default::default()
            }),
            ..UiaSelector::default()
        }),
        Target::Scoped {
            container,
            anchor,
            also,
            inner,
        } => Some(UiaSelector {
            scope: Some(flowproof_driver::ScopeQuery {
                container: container.clone(),
                also: also.clone(),
                anchor: anchor.clone(),
                inner_css: match inner.as_ref() {
                    Target::Css(css) => Some(css.clone()),
                    _ => None,
                },
                inner_id: match inner.as_ref() {
                    Target::AutomationId(id) => Some(id.clone()),
                    _ => None,
                },
                inner_text: match inner.as_ref() {
                    Target::Text(text) => Some(text.clone()),
                    _ => None,
                },
                container_id: None,
            }),
            ..UiaSelector::default()
        }),
    }
}

/// The live-driver selector for an action's target; None for targetless
/// actions (key press, focused typing) and surface-scoped assertions.
fn action_selector(action: &ResolvedAction) -> Option<UiaSelector> {
    let target = match action {
        ResolvedAction::Press { target, .. }
        | ResolvedAction::TypeText { target, .. }
        | ResolvedAction::SelectOptions { target, .. }
        | ResolvedAction::ClickAt { target, .. }
        | ResolvedAction::Upload { target, .. }
        | ResolvedAction::ContextClick { target, .. }
        | ResolvedAction::DoubleClick { target, .. }
        | ResolvedAction::Hover { target, .. }
        | ResolvedAction::Drag { target, .. }
        | ResolvedAction::Clear { target }
        | ResolvedAction::SetChecked { target, .. }
        | ResolvedAction::AssertText { target, .. }
        | ResolvedAction::AssertPresence { target, .. }
        | ResolvedAction::AssertCount { target, .. }
        | ResolvedAction::Capture { target, .. }
        | ResolvedAction::AssertCaptured { target, .. }
        | ResolvedAction::AssertChecked { target, .. }
        | ResolvedAction::AssertAttribute { target, .. }
        | ResolvedAction::AssertStyle { target, .. }
        | ResolvedAction::AssertEnabled { target, .. } => target,
        // A page scroll (target None) has no selector; a container/into-view
        // scroll targets its element.
        ResolvedAction::Scroll { target, .. } => return target.as_ref().and_then(target_selector),
        ResolvedAction::TypeFocused { .. }
        | ResolvedAction::PressKey { .. }
        | ResolvedAction::Navigate { .. }
        | ResolvedAction::Reload
        | ResolvedAction::AssertSql { .. }
        | ResolvedAction::AssertApi { .. }
        | ResolvedAction::AssertSpreadsheet { .. }
        | ResolvedAction::AssertScreenshot { .. }
        | ResolvedAction::CaptureDownload { .. } => return None,
    };
    target_selector(target)
}

/// Resolve where to launch: registry apps by id, `web` from the spec URL
/// (`${VAR}` references resolve from the environment; relative paths become
/// absolute `file://` URLs).
/// One surface's header entry, config stored as WRITTEN: a `${VAR}` url or
/// connection keeps its reference, so it resolves fresh at every replay —
/// the same discipline every single-surface header field follows.
fn surface_app_info(surface: &crate::spec::SurfaceSpec) -> AppInfo {
    let id = surface.app.id();
    let (command, window_title) = match surface.app.launch_parts() {
        Some((c, w)) => (Some(c.to_string()), Some(w.to_string())),
        // A vision surface's ATTACH title fills THE window-title slot,
        // stored RAW so a `${VAR}` resolves again at every replay.
        None => (
            None,
            surface
                .window
                .as_ref()
                .and_then(|w| w.title())
                .map(str::to_string),
        ),
    };
    AppInfo {
        name: if id.is_empty() {
            "windows".into()
        } else {
            id.to_string()
        },
        adapter: match id {
            "web" => flowproof_trace::format::Adapter::Web,
            "sap" => flowproof_trace::format::Adapter::SapCom,
            "vision" => flowproof_trace::format::Adapter::Vision,
            _ => flowproof_trace::format::Adapter::Uia,
        },
        window_title,
        command,
        geometry: None,
        url: match id {
            "web" => surface.url.clone(),
            "sap" => surface.connection.clone(),
            _ => None,
        },
        // A web surface's launch/emulation shape travels with the surface,
        // so record and every replay stage it before THIS surface launches.
        browser: surface.browser.clone(),
        login_user: surface.login.as_ref().map(|login| login.user.clone()),
        version: None,
    }
}

/// Each surface's launch target, `${VAR}` refs resolved — what the CLI
/// hands a `SurfaceRegistry` so activation can launch. Validation already
/// pinned the shapes (a web surface has `url:`, `agent`/`api`/`vision` are
/// not surfaces), so the arms here mirror `launch_target` minus those.
pub fn surface_targets(
    spec: &FlowSpec,
) -> Result<Vec<(String, flowproof_driver::AppTarget)>, RecordError> {
    spec.apps
        .iter()
        .map(|(name, surface)| {
            let target = match surface.app.id() {
                "api" | "agent" => flowproof_driver::AppTarget {
                    command: String::new(),
                    window_name: String::new(),
                },
                "web" => {
                    let url = surface.url.as_deref().ok_or(RecordError::MissingUrl)?;
                    let url = flowproof_trace::secret::resolve_refs(url)?;
                    let url = if url.contains("://") {
                        url
                    } else {
                        let absolute =
                            std::fs::canonicalize(&url).map_err(|source| RecordError::Io {
                                path: url.to_string(),
                                source,
                            })?;
                        format!("file://{}", absolute.display())
                    };
                    flowproof_driver::AppTarget {
                        command: url,
                        window_name: String::new(),
                    }
                }
                "sap" => flowproof_driver::AppTarget {
                    command: flowproof_trace::secret::resolve_refs(
                        surface.connection.as_deref().unwrap_or_default(),
                    )?,
                    window_name: "SAP".into(),
                },
                // Pixels mode attaches to a window by title; validation
                // required it, so absence here would be a bug, not input.
                "vision" => flowproof_driver::AppTarget {
                    command: String::new(),
                    window_name: flowproof_trace::secret::resolve_refs(
                        surface
                            .window
                            .as_ref()
                            .and_then(|w| w.title())
                            .ok_or(RecordError::MissingWindow)?,
                    )?,
                },
                // Left RAW, unlike every other arm here: a `${captured.x}`
                // in a windows-mapping surface's command can only resolve
                // once the block that captures it has run, so
                // `SurfaceRegistry::activate` resolves it (and any `${VAR}`
                // alongside it) at the surface's actual activation instead
                // of here, before any step has run.
                id => match surface.app.launch_parts() {
                    Some((command, window_title)) => flowproof_driver::AppTarget {
                        command: command.to_string(),
                        window_name: window_title.to_string(),
                    },
                    None => flowproof_driver::resolve_app(id)
                        .ok_or_else(|| RecordError::UnknownApp(id.to_string()))?,
                },
            };
            Ok((name.clone(), target))
        })
        .collect()
}

/// Where a web flow with no `url:` starts: its own steps navigate, so the
/// first one is usually `Go to https://…`, and a flow can visit several sites.
pub(crate) const BLANK_START: &str = "about:blank";

/// A `Go to` target that is a full address, or a `${VAR}` that stands for one
/// (resolved at each launch, never rewritten).
fn names_an_address(text: &str) -> bool {
    text.contains("://") || flowproof_trace::secret::has_refs(text)
}

/// The spec as text: every `${VAR}` its `url`, `connection` and steps
/// reference, for masking a driver error that quotes a resolved address.
fn spec_templates(spec: &FlowSpec) -> String {
    serde_json::to_string(spec).unwrap_or_default()
}

fn launch_target(spec: &FlowSpec) -> Result<flowproof_driver::AppTarget, RecordError> {
    if spec.app.id() == "web" {
        let Some(url) = spec.url.as_deref() else {
            return Ok(flowproof_driver::AppTarget {
                command: BLANK_START.to_string(),
                window_name: String::new(),
            });
        };
        let url = flowproof_trace::secret::resolve_refs(url)?;
        let url = if url.contains("://") {
            url.to_string()
        } else {
            let absolute = std::fs::canonicalize(&url).map_err(|source| RecordError::Io {
                path: url.to_string(),
                source,
            })?;
            format!("file://{}", absolute.display())
        };
        return Ok(flowproof_driver::AppTarget {
            command: url,
            window_name: String::new(),
        });
    }
    if spec.app.id() == "sap" {
        // `command` carries the SAP Logon connection description (empty =
        // attach to whatever logged-in session exists). Like the web URL it
        // may hold `${VAR}` references, resolved here and at every launch.
        let connection = spec.connection.as_deref().unwrap_or_default();
        let connection = flowproof_trace::secret::resolve_refs(connection)?;
        return Ok(flowproof_driver::AppTarget {
            command: connection,
            window_name: "SAP".into(),
        });
    }
    if spec.app.id() == "vision" {
        // Pixels mode attaches to a window by title — nothing is spawned.
        let window = spec
            .window
            .as_ref()
            .and_then(|w| w.title())
            .ok_or(RecordError::MissingWindow)?;
        let window = flowproof_trace::secret::resolve_refs(window)?;
        return Ok(flowproof_driver::AppTarget {
            command: String::new(),
            window_name: window,
        });
    }
    if spec.app.id() == "api" {
        // Out-of-band only: nothing to launch. NoOpDriver::launch ignores
        // this empty target.
        return Ok(flowproof_driver::AppTarget {
            command: String::new(),
            window_name: String::new(),
        });
    }
    // `app: {command, window_title}` - an arbitrary Windows program. Both
    // fields resolve their `${VAR}` refs HERE, at launch time, so the trace
    // can keep storing the raw reference.
    if let Some((command, window_title)) = spec.app.launch_parts() {
        let command = flowproof_trace::secret::resolve_refs(command)?;
        let window_name = flowproof_trace::secret::resolve_refs(window_title)?;
        if command.trim().is_empty() {
            return Err(RecordError::UnknownApp(
                "app.command is empty: name the program to launch".into(),
            ));
        }
        if window_name.trim().is_empty() {
            return Err(RecordError::UnknownApp(
                "app.window_title is empty: name the window to attach to".into(),
            ));
        }
        return Ok(flowproof_driver::AppTarget {
            command,
            window_name,
        });
    }
    resolve_app(spec.app.id()).ok_or_else(|| RecordError::UnknownApp(spec.app.id().to_string()))
}

fn driver_key_mod(m: &flowproof_trace::format::KeyModifier) -> flowproof_driver::KeyMod {
    match m {
        flowproof_trace::format::KeyModifier::Ctrl => flowproof_driver::KeyMod::Ctrl,
        flowproof_trace::format::KeyModifier::Alt => flowproof_driver::KeyMod::Alt,
        flowproof_trace::format::KeyModifier::Shift => flowproof_driver::KeyMod::Shift,
        flowproof_trace::format::KeyModifier::Win => flowproof_driver::KeyMod::Meta,
        // Portable primary modifier, resolved by the OS running the flow.
        flowproof_trace::format::KeyModifier::Mod => {
            if cfg!(target_os = "macos") {
                flowproof_driver::KeyMod::Meta
            } else {
                flowproof_driver::KeyMod::Ctrl
            }
        }
    }
}

/// Reconstruct the recorder's `Target` from a step's PRIMARY selector —
/// the inverse of `selectors_for` for the shapes the recorder itself
/// emits. `None` = not reconstructable (reuse falls back to fresh
/// authoring, never to a guess).
///
/// An `a11y` selector is not the target the step was recorded with: it is a
/// hint [`enrich_a11y_hint`] prepends afterwards so replay tries it first,
/// and it carries a role and name, not a target. Read past it, or every web
/// step with an accessible name is authored again on reuse.
fn target_from_selector(selectors: &[Selector]) -> Option<Target> {
    let primary = selectors.iter().find(|s| s.tier != SelectorTier::A11y)?;
    let get = |key: &str| primary.payload.get(key).and_then(|v| v.as_str());
    let base = if let Some(css) = get("css") {
        Target::css(css)
    } else if let Some(id) = get("automation_id").or_else(|| get("id")) {
        Target::id(id)
    } else if primary.tier == SelectorTier::TextAnchor {
        Target::text(get("text")?)
    } else {
        return None;
    };
    match primary.payload.get("nth").and_then(|v| v.as_u64()) {
        Some(n) => Some(Target::Nth(n as u32, Box::new(base))),
        None => Some(base),
    }
}

/// Decode one recorded step back into the `ResolvedAction` that produced
/// it — the inverse of `step_for`, for incremental re-record: a decoded
/// action re-executes and re-encodes IDENTICALLY (same target → same
/// ladder), with zero rules or model involvement. `None` = this step kind
/// is not safely reconstructable; the caller authors fresh instead.
fn decode_step(step: &Step) -> Option<ResolvedAction> {
    use flowproof_trace::format::Assertion;
    match &step.action {
        Action::Click(params) => Some(ResolvedAction::Press {
            target: target_from_selector(&step.selectors)?,
            label: step.intent.clone(),
            dialog: dialog_from_params(params),
        }),
        Action::TypeText(params) => {
            let replace = params.extra.get("replace").and_then(|v| v.as_bool()) == Some(true);
            if step.selectors.is_empty() {
                (!replace).then(|| ResolvedAction::TypeFocused {
                    text: params.text.clone(),
                })
            } else if replace && params.text.is_empty() {
                Some(ResolvedAction::Clear {
                    target: target_from_selector(&step.selectors)?,
                })
            } else if replace {
                // Replace-with-text is a compound the rules encode as two
                // steps; a single step with both flags isn't ours to guess.
                None
            } else {
                Some(ResolvedAction::TypeText {
                    target: target_from_selector(&step.selectors)?,
                    text: params.text.clone(),
                })
            }
        }
        Action::PressKey(params) => Some(ResolvedAction::PressKey {
            key: params.key.clone(),
            modifiers: params.modifiers.clone(),
        }),
        Action::Upload(params) => Some(ResolvedAction::Upload {
            target: target_from_selector(&step.selectors)?,
            path: params.path.clone(),
        }),
        Action::RightClick(params) => Some(ResolvedAction::ContextClick {
            target: target_from_selector(&step.selectors)?,
            label: step.intent.clone(),
            dialog: dialog_from_params(params),
        }),
        Action::DoubleClick(params) => Some(ResolvedAction::DoubleClick {
            target: target_from_selector(&step.selectors)?,
            label: step.intent.clone(),
            dialog: dialog_from_params(params),
        }),
        Action::Hover(params) => Some(ResolvedAction::Hover {
            target: target_from_selector(&step.selectors)?,
            label: step.intent.clone(),
            dialog: dialog_from_params(params),
        }),
        Action::Assert(Assertion::VisualDiff {
            baseline,
            region: _,
            threshold,
            masks,
        }) => Some(ResolvedAction::AssertScreenshot {
            name: baseline.strip_suffix(".png")?.to_string(),
            masks: masks.clone(),
            threshold: *threshold,
        }),
        Action::Launch(params) => {
            if params.get("reload").and_then(|v| v.as_bool()) == Some(true) {
                Some(ResolvedAction::Reload)
            } else {
                Some(ResolvedAction::Navigate {
                    path: params.get("url")?.as_str()?.to_string(),
                })
            }
        }
        Action::Scroll(params) => {
            let to = if params.get("into_view").and_then(|v| v.as_bool()) == Some(true) {
                ScrollTo::IntoView
            } else {
                match params.get("to").and_then(|v| v.as_str()) {
                    Some("bottom") => ScrollTo::Bottom,
                    Some("top") => ScrollTo::Top,
                    _ => return None,
                }
            };
            let target = if step.selectors.is_empty() {
                None
            } else {
                Some(target_from_selector(&step.selectors)?)
            };
            // Into-view is meaningless without an element.
            if matches!(to, ScrollTo::IntoView) && target.is_none() {
                return None;
            }
            Some(ResolvedAction::Scroll { target, to })
        }
        Action::Assert(Assertion::ElementState {
            expect,
            selector_ref: _,
        }) => {
            let timeout_ms = expect
                .get("timeout_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(10_000);
            let target = if expect.get("scope").and_then(|v| v.as_str()) == Some("surface") {
                Target::Surface
            } else {
                target_from_selector(&step.selectors)?
            };
            if let Some(present) = expect.get("element_present").and_then(|v| v.as_bool()) {
                return Some(ResolvedAction::AssertPresence {
                    target,
                    present,
                    timeout_ms,
                });
            }
            if let Some(enabled) = expect.get("enabled").and_then(|v| v.as_bool()) {
                return Some(ResolvedAction::AssertEnabled {
                    target,
                    enabled,
                    timeout_ms,
                });
            }
            // Attribute / style ride the same open object and also use
            // `value_equals`, so they MUST decode before the text branch.
            if let Some(name) = expect.get("attribute").and_then(|v| v.as_str()) {
                let check = if let Some(present) = expect.get("present").and_then(|v| v.as_bool()) {
                    AttrCheck::Present(present)
                } else {
                    let value = expect.get("value_equals").and_then(|v| v.as_str())?;
                    let negate = expect.get("negate").and_then(|v| v.as_bool()) == Some(true);
                    AttrCheck::Value {
                        value: value.to_string(),
                        negate,
                    }
                };
                return Some(ResolvedAction::AssertAttribute {
                    target,
                    name: name.to_string(),
                    check,
                    timeout_ms,
                });
            }
            if let Some(prop) = expect.get("style").and_then(|v| v.as_str()) {
                let value = expect.get("value_equals").and_then(|v| v.as_str())?;
                let negate = expect.get("negate").and_then(|v| v.as_bool()) == Some(true);
                return Some(ResolvedAction::AssertStyle {
                    target,
                    prop: prop.to_string(),
                    value: value.to_string(),
                    negate,
                    timeout_ms,
                });
            }
            let (expected, matcher) =
                if let Some(e) = expect.get("value_not_contains").and_then(|v| v.as_str()) {
                    (e, TextMatch::NotContains)
                } else if let Some(e) = expect.get("value_contains").and_then(|v| v.as_str()) {
                    match expect.get("count").and_then(|v| v.as_u64()) {
                        Some(n) => (e, TextMatch::CountEquals(n)),
                        None => (e, TextMatch::Contains),
                    }
                } else {
                    let e = expect.get("value_equals").and_then(|v| v.as_str())?;
                    if expect.get("normalize").and_then(|v| v.as_str()) == Some("numeric") {
                        (e, TextMatch::NumericEquals)
                    } else {
                        (e, TextMatch::Equals)
                    }
                };
            Some(ResolvedAction::AssertText {
                target,
                expected: expected.to_string(),
                matcher,
                timeout_ms,
            })
        }
        Action::Assert(Assertion::Sql {
            connection,
            query,
            expect,
        }) => Some(ResolvedAction::AssertSql {
            connection: connection.clone(),
            query: query.clone(),
            equals: expect
                .as_ref()
                .and_then(|e| e.get("equals"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            timeout_ms: oob_timeout_from(expect.as_ref()),
        }),
        Action::Assert(Assertion::Api {
            request,
            status,
            expect,
        }) => Some(ResolvedAction::AssertApi {
            count: expect
                .as_ref()
                .and_then(|e| e.get("count"))
                .and_then(|v| v.as_u64()),
            count_at_least: expect
                .as_ref()
                .and_then(|e| e.get("count_at_least"))
                .and_then(|v| v.as_u64()),
            retry: expect
                .as_ref()
                .and_then(|e| e.get("retry"))
                .and_then(|v| v.as_bool()),
            method: request.method.clone(),
            url: request.url.clone(),
            headers: request.headers.clone(),
            body: request.body.clone(),
            status: *status,
            body_contains: expect
                .as_ref()
                .and_then(|e| e.get("body_contains"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            body_json: expect
                .as_ref()
                .and_then(|e| e.get("body_json"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            equals: expect.as_ref().and_then(|e| e.get("equals")).cloned(),
            header: expect
                .as_ref()
                .and_then(|e| e.get("header"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            header_equals: expect
                .as_ref()
                .and_then(|e| e.get("header_equals"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            header_contains: expect
                .as_ref()
                .and_then(|e| e.get("header_contains"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            capture: flowproof_driver::oob::capture_paths(expect.as_ref()),
            timeout_ms: oob_timeout_from(expect.as_ref()),
        }),
        _ => None,
    }
}

fn oob_timeout_from(expect: Option<&serde_json::Value>) -> u64 {
    expect
        .and_then(|e| e.get("timeout_ms"))
        .and_then(|v| v.as_u64())
        .unwrap_or(10_000)
}

/// Old-trace reuse state for incremental re-record (`record --reuse`):
/// consecutive old steps grouped by intent (one group per original spec
/// step), consumed in order as spec steps match. Skipped-over groups are
/// deleted spec steps; a spec step with no matching group is new.
pub struct ReuseCursor {
    groups: Vec<(String, Vec<Step>)>,
    next: usize,
    /// Trace steps reused verbatim (for the summary).
    pub reused_steps: usize,
}

impl ReuseCursor {
    pub fn new(old_steps: &[Step]) -> Self {
        let mut groups: Vec<(String, Vec<Step>)> = Vec::new();
        for step in old_steps {
            match groups.last_mut() {
                Some((intent, group)) if *intent == step.intent => group.push(step.clone()),
                _ => groups.push((step.intent.clone(), vec![step.clone()])),
            }
        }
        Self {
            groups,
            next: 0,
            reused_steps: 0,
        }
    }

    /// The old actions for `intent`, iff every step of the matching group
    /// decodes AND its target still resolves on the live app. Anything
    /// less → `None`, and the caller authors fresh (the incremental heal).
    fn take_matching<D: AppDriver>(
        &mut self,
        driver: &mut D,
        intent: &str,
    ) -> Result<Option<Vec<ResolvedAction>>, RecordError> {
        let Some(pos) = (self.next..self.groups.len()).find(|&i| self.groups[i].0 == intent) else {
            return Ok(None);
        };
        let mut actions = Vec::new();
        for step in &self.groups[pos].1 {
            let Some(action) = decode_step(step) else {
                return Ok(None);
            };
            let is_assert = matches!(
                &action,
                ResolvedAction::AssertText { .. }
                    | ResolvedAction::AssertPresence { .. }
                    | ResolvedAction::AssertCount { .. }
                    | ResolvedAction::AssertEnabled { .. }
                    | ResolvedAction::AssertAttribute { .. }
                    | ResolvedAction::AssertStyle { .. }
                    | ResolvedAction::AssertChecked { .. }
                    | ResolvedAction::AssertCaptured { .. }
                    | ResolvedAction::AssertSql { .. }
                    | ResolvedAction::AssertApi { .. }
                    | ResolvedAction::AssertSpreadsheet { .. }
            );
            if !is_assert {
                if let Some(selector) = action_selector(&action) {
                    if !driver.element_exists(&selector)? {
                        return Ok(None); // drifted — re-author this step
                    }
                }
            }
            actions.push(action);
        }
        self.reused_steps += self.groups[pos].1.len();
        self.next = pos + 1;
        Ok(Some(actions))
    }
}

/// Trace mock rule → the driver's fully-resolved form (one conversion,
/// shared shape with replay via `WebMock::from_rule_parts`).
fn web_mock_from_rule(rule: &flowproof_trace::format::MockRule) -> flowproof_driver::WebMock {
    flowproof_driver::WebMock::from_rule_parts(
        &rule.url_contains,
        rule.method.as_deref(),
        rule.status,
        rule.content_type.as_deref(),
        rule.body.as_ref(),
    )
}

/// Capture the live surface, blank the mask rects, write the baseline
/// PNG next to the trace. Every mask must resolve to a live element — a
/// silently-unmasked volatile region would mint a flaky baseline.
fn mint_baseline<D: AppDriver>(
    driver: &mut D,
    out: &Path,
    name: &str,
    masks: &[String],
) -> Result<(), RecordError> {
    let mut frame = driver.capture()?.ok_or_else(|| {
        flowproof_driver::DriverError::Uia(
            "assert_screenshot needs a driver that can capture frames".into(),
        )
    })?;
    let mut rects = Vec::with_capacity(masks.len());
    for mask in masks {
        let selector = flowproof_driver::visual::mask_selector(mask);
        let rect = driver.element_rect(&selector)?.ok_or_else(|| {
            flowproof_driver::DriverError::Uia(format!(
                "assert_screenshot mask '{mask}' does not resolve to an element"
            ))
        })?;
        rects.push(rect);
    }
    flowproof_driver::visual::apply_masks(&mut frame, &rects);
    let dir = flowproof_driver::visual::baselines_dir(out);
    flowproof_driver::visual::save_baseline(&dir, name, &frame)
        .map_err(flowproof_driver::DriverError::Uia)?;
    Ok(())
}

/// Trace browser setup → the driver's fully-resolved form (defaults live
/// in `WebBrowserConfig::from_setup_parts`, shared with replay).
///
/// `downloads_dir` is the one field here that resolves `${VAR}` (a runner's
/// temp/download path is exactly the kind of thing that differs per
/// environment) — see `secret::resolve_downloads_dir`.
/// The browser setup a flow records with, and writes into its trace: its
/// own, plus `consent: reject` for a single-surface web flow that does not
/// say otherwise (#815). Written down rather than implied, so a trace
/// recorded before consent handling existed replays exactly as it did.
fn recorded_browser(spec: &FlowSpec) -> Option<flowproof_trace::format::BrowserSetup> {
    let mut browser = spec.browser.clone();
    if spec.apps.is_empty() && spec.app.id() == "web" {
        browser
            .get_or_insert_with(Default::default)
            .consent
            .get_or_insert(flowproof_trace::format::Consent::Reject);
    }
    browser
}

/// The recorded setup plus the size the page was recorded at, for a
/// single-surface web flow that pins no viewport. Recording runs in a window
/// sized by the desktop (headed) or Chrome's small default (headless), and a
/// site lays out by width: Stadtwerke Flensburg recorded full screen showed
/// its "Produkte" menu bar, and replayed headless showed a phone layout with
/// the menu folded away. Written down, replay lays the page out the same way.
fn with_recorded_page_size<D: AppDriver>(
    browser: Option<flowproof_trace::format::BrowserSetup>,
    spec: &FlowSpec,
    driver: &mut D,
) -> Option<flowproof_trace::format::BrowserSetup> {
    let pinned = browser.as_ref().is_some_and(|b| b.viewport.is_some());
    if pinned || !spec.apps.is_empty() || spec.app.id() != "web" {
        return browser;
    }
    let Ok(Some((width, height, ratio))) = driver.page_size() else {
        return browser;
    };
    let mut browser = browser.unwrap_or_default();
    browser.viewport = Some(flowproof_trace::format::ViewportSetup {
        width,
        height,
        // Pixel ratio matters to screenshots, not layout; 1.0 is the default.
        device_scale_factor: (ratio != 1.0).then_some(ratio),
        mobile: None,
        touch: None,
    });
    Some(browser)
}

fn web_browser_from_setup(
    setup: &flowproof_trace::format::BrowserSetup,
) -> Result<flowproof_driver::WebBrowserConfig, RecordError> {
    let downloads_dir = flowproof_trace::secret::resolve_downloads_dir(&setup.downloads_dir)?;
    let mut config = flowproof_driver::WebBrowserConfig::from_setup_parts(
        setup
            .viewport
            .as_ref()
            .map(|v| (v.width, v.height, v.device_scale_factor, v.mobile, v.touch)),
        setup.user_agent.as_deref(),
        &setup.args,
        setup.clock.as_ref().map(|c| flowproof_driver::WebClock {
            at: c.at.clone(),
            timezone: c.timezone.clone(),
        }),
        setup
            .random
            .as_ref()
            .map(|r| flowproof_driver::WebRandom { seed: r.seed }),
        downloads_dir,
    );
    config.reject_consent = setup.consent == Some(flowproof_trace::format::Consent::Reject);
    Ok(config)
}

/// Poll an out-of-band probe until it holds or the bound elapses — the row
/// may still be committing, the API still converging. Configuration errors
/// (missing connection env) fail immediately.
/// Returns the probe's response body (an `Api` probe's response text, the
/// corpus a secret-leak scan reads; `None` for `Sql`) once the expectation
/// holds. The probe holds only resolved values, so a reason is masked
/// against `templates` - the step's raw `${VAR}`-bearing fields - first.
fn poll_oob(
    probe: &flowproof_driver::oob::OobProbe,
    timeout_ms: u64,
    intent: &str,
    templates: &[&str],
) -> Result<Option<String>, RecordError> {
    // A mutation is sent ONCE: re-firing it to wait for convergence would
    // deliver the write again on every tick (see oob::is_retryable).
    let retryable = flowproof_driver::oob::is_retryable(probe);
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        match flowproof_driver::oob::check(probe)? {
            Ok(body) => return Ok(body),
            Err(reason) => {
                if !retryable || std::time::Instant::now() >= deadline {
                    let reason = flowproof_trace::secret::mask_values(&reason, templates);
                    let actual = if retryable {
                        reason
                    } else {
                        format!("{reason} ({})", flowproof_driver::oob::RETRY_HINT)
                    };
                    return Err(RecordError::AssertMismatch {
                        intent: intent.to_string(),
                        expected: intent.to_string(),
                        actual,
                    });
                }
                std::thread::sleep(ASSERT_POLL_INTERVAL);
            }
        }
    }
}

/// Build the probe's count from the two spec keys. Parse rejects setting
/// both, so at most one is Some here.
fn array_count(
    count: Option<u64>,
    count_at_least: Option<u64>,
) -> Option<flowproof_driver::oob::ArrayCount> {
    count
        .map(flowproof_driver::oob::ArrayCount::Exactly)
        .or_else(|| count_at_least.map(flowproof_driver::oob::ArrayCount::AtLeast))
}

/// Capture names currently in scope, sorted, for a "you meant one of these"
/// failure message.
fn in_scope(captures: &std::collections::HashMap<String, String>) -> String {
    let mut names: Vec<&str> = captures.keys().map(String::as_str).collect();
    names.sort_unstable();
    names.join(", ")
}

/// Render a computed expectation for a failure message. The CAPTURED VALUE
/// is included because it was read from the app under test, not from a
/// secret: without it "expected balance - 100" is unactionable.
fn describe_capture(name: &str, captured: &str, offset: Option<f64>) -> String {
    match offset {
        None => format!("text matching capture '{name}' ('{captured}')"),
        Some(o) => format!(
            "capture '{name}' ('{captured}') {} {}",
            if o < 0.0 { "-" } else { "+" },
            o.abs()
        ),
    }
}

/// Map the rules-level `ScrollTo` onto the driver's, so the recorder is the
/// one place the two enums meet (rules never depend on the driver crate).
fn driver_scroll_to(to: ScrollTo) -> flowproof_driver::ScrollTo {
    match to {
        ScrollTo::Top => flowproof_driver::ScrollTo::Top,
        ScrollTo::Bottom => flowproof_driver::ScrollTo::Bottom,
        ScrollTo::IntoView => flowproof_driver::ScrollTo::IntoView,
        ScrollTo::Offset(px) => flowproof_driver::ScrollTo::Offset(px),
    }
}

/// `(expected, actual)` phrases for a failed attribute assertion. Both are
/// complete phrases (the template names no subject), and the value form
/// against a missing attribute says exactly that.
fn describe_attribute(
    name: &str,
    check: &AttrCheck,
    exists: bool,
    actual: Option<&str>,
) -> (String, String) {
    if !exists {
        return (
            format!("attribute `{name}` to be checked"),
            "element not found".to_string(),
        );
    }
    match check {
        AttrCheck::Value { value, negate } => {
            let expected = if *negate {
                format!("attribute `{name}` not '{value}'")
            } else {
                format!("attribute `{name}` = '{value}'")
            };
            let actual = match actual {
                None => format!("the element has no `{name}` attribute"),
                Some(v) => format!("attribute `{name}` = '{v}'"),
            };
            (expected, actual)
        }
        AttrCheck::Present(present) => {
            let word = |p: bool| if p { "present" } else { "absent" };
            (
                format!("attribute `{name}` {}", word(*present)),
                format!("attribute `{name}` {}", word(actual.is_some())),
            )
        }
    }
}

/// The `expected` phrase for a failed style assertion.
fn describe_style(prop: &str, value: &str, negate: bool) -> String {
    if negate {
        format!("style {prop} is not '{value}'")
    } else {
        format!("style {prop} is '{value}'")
    }
}

/// `ocr` is the driver's `reads_text_by_ocr`; see replay's `text_matches`,
/// which takes the same extra rung for the same form.
fn assert_holds(actual: &str, expected: &str, matcher: TextMatch, ocr: bool) -> bool {
    // Case-insensitive FALLBACK, mirroring element anchors: an exact
    // match always wins; when it misses, lowercased comparison decides
    // ("page shows Close Account" against a page reading "Close
    // account"). Soft hyphens are layout hints in browser text, so text
    // matchers compare the human-visible text.
    //
    // Widening-only, and it must stay byte-identical to replay's
    // `text_matches`: if record and replay disagree about a single
    // assertion, record mints a trace that cannot replay - the exact
    // failure mode the round-3 field run was built to catch. The negative
    // form therefore does NOT take the fallback (widening it would fail
    // traces that used to pass), and a nonzero case-sensitive count is
    // the count.
    match matcher {
        TextMatch::Contains => {
            flowproof_driver::text_contains(actual, expected)
                || (ocr && flowproof_driver::ocr_text_contains(actual, expected))
        }
        TextMatch::NotContains => {
            let actual = flowproof_driver::normalize_visible_text(actual);
            let expected = flowproof_driver::normalize_visible_text(expected);
            !actual.contains(&expected)
        }
        TextMatch::CountEquals(n) => {
            flowproof_driver::text_occurrences(expected, actual) as u64 == n
        }
        TextMatch::Equals => {
            let actual = flowproof_driver::normalize_visible_text(actual);
            let expected = flowproof_driver::normalize_visible_text(expected);
            actual == expected || actual.to_lowercase() == expected.to_lowercase()
        }
        TextMatch::NumericEquals => matches!(
            (flowproof_driver::numeric_value(actual), expected.parse::<f64>()),
            (Some(a), Ok(e)) if a == e
        ),
        // Shared with replay so record and replay cannot drift: a URL
        // assertion that holds while recording must hold when replayed.
        TextMatch::UrlEquals => flowproof_driver::url_matches(expected, true, actual),
        TextMatch::UrlContains => flowproof_driver::url_matches(expected, false, actual),
        // A cookie fact is not a reading of any text, so it never reaches
        // the text comparison: the recorder probes the cookie jar directly.
        TextMatch::Cookie(_) => false,
        // A title is compared as plain text, not with the url's path/query
        // rules: it is a human-facing string, not a structured locator.
        TextMatch::TitleEquals => {
            flowproof_driver::normalize_visible_text(actual).trim()
                == flowproof_driver::normalize_visible_text(expected).trim()
        }
        TextMatch::TitleContains => flowproof_driver::text_contains(actual, expected),
        TextMatch::Empty(want_empty) => {
            flowproof_driver::normalize_visible_text(actual)
                .trim()
                .is_empty()
                == want_empty
        }
    }
}
/// Does this condition hold RIGHT NOW?
///
/// The predicate language of `repeat.until` and `when` is a deliberate
/// SUBSET of the assertion grammar: the forms that read state without
/// waiting for it. An auto-waiting predicate would turn a branch into a
/// race - `when` would sit for ten seconds deciding whether to take a
/// branch, and `until` could not tell "not yet" from "never".
///
/// Anything outside the subset is refused at parse time by name, rather
/// than silently evaluating to false and taking the wrong branch.
/// Resolve the `the "<target>"` phrase on one side of a comparison, by
/// putting it through the ordinary assert resolver - so a condition
/// addresses an element exactly the way every other step does.
fn condition_selector<D: AppDriver>(
    driver: &mut D,
    app: &str,
    side: &str,
) -> Result<UiaSelector, RecordError> {
    let _ = driver;
    let probe = crate::spec::SpecStep::Assert {
        assert: format!("{} shows _", side.trim()),
    };
    crate::rules::resolve_step(app, &probe)?
        .first()
        .and_then(action_selector)
        .ok_or_else(|| RecordError::AssertMismatch {
            intent: side.trim().to_string(),
            expected: "one side of the comparison to name an element".to_string(),
            actual: "it names nothing that can be read".to_string(),
        })
}

/// The matchers blank expected text would satisfy on any page, the
/// recorder's side of replay's `NEEDLE_KEYS`.
fn is_needle(matcher: TextMatch) -> bool {
    matches!(
        matcher,
        TextMatch::Contains
            | TextMatch::CountEquals(_)
            | TextMatch::UrlContains
            | TextMatch::TitleContains
    )
}

/// Refuse expected text that only its `${VAR}` references made blank.
fn refuse_blank(intent: &str, raw: &str, resolved: &str) -> Result<(), RecordError> {
    match flowproof_trace::secret::blank_refs(raw, resolved) {
        Some(blank) => Err(RecordError::BlankRefs {
            intent: intent.to_string(),
            blank,
        }),
        None => Ok(()),
    }
}

fn condition_holds<D: AppDriver>(
    driver: &mut D,
    app: &str,
    condition: &str,
) -> Result<bool, RecordError> {
    let text = condition.trim();
    // `page [does not] show <text>` - the whole surface.
    for (prefix, positive) in [
        ("page shows ", true),
        ("the page shows ", true),
        ("page does not show ", false),
        ("the page does not show ", false),
    ] {
        if let Some(rest) = text.strip_prefix(prefix) {
            // `${VAR}` resolves for the comparison only, as replay's
            // `check_assertion` does: the guard keeps the reference.
            let expected = flowproof_trace::secret::resolve_refs(rest.trim())?;
            refuse_blank(text, rest.trim(), &expected)?;
            let surface = driver.surface_text()?;
            return Ok(flowproof_driver::text_contains(&surface, &expected) == positive);
        }
    }
    // `the "<a>" is greater/less than the "<b>"` - the one condition that
    // compares two readings rather than a reading against a literal. It is
    // numeric on purpose: string ordering of "9" and "10" is a trap, and a
    // condition that silently answered the wrong question would be worse
    // than one that refuses.
    for (op, greater) in [(" is greater than ", true), (" is less than ", false)] {
        let Some((lhs, rhs)) = text.split_once(op) else {
            continue;
        };
        let mut read = |side: &str| -> Result<f64, RecordError> {
            let selector = condition_selector(driver, app, side)?;
            let raw = driver.read_text(&selector)?;
            raw.trim()
                .parse::<f64>()
                .map_err(|_| RecordError::AssertMismatch {
                    intent: text.to_string(),
                    expected: format!("`{side}` to read as a number"),
                    actual: format!("it reads {raw:?}, which cannot be compared numerically"),
                })
        };
        let (a, b) = (read(lhs)?, read(rhs)?);
        return Ok(if greater { a > b } else { a < b });
    }
    // Element forms go through the ordinary resolver, so a condition
    // addresses an element exactly the way every other step does.
    let resolved = crate::rules::resolve_step(
        app,
        &crate::spec::SpecStep::Assert {
            assert: text.to_string(),
        },
    )?;
    let Some(action) = resolved.first() else {
        return Ok(false);
    };
    match action {
        ResolvedAction::AssertText {
            target,
            expected,
            matcher,
            ..
        } => {
            let Some(selector) = action_selector(action) else {
                return Ok(false);
            };
            let _ = target;
            // Resolved before the element is looked for, so an unset
            // variable fails the recording whether or not it is there.
            let resolved = flowproof_trace::secret::resolve_refs(expected)?;
            if matches!(matcher, TextMatch::NotContains) || is_needle(*matcher) {
                refuse_blank(text, expected, &resolved)?;
            }
            let expected = resolved;
            if !driver.element_exists(&selector)? {
                // A missing element makes a positive `shows` false and a
                // negative one true - the same reading replay takes.
                return Ok(matches!(matcher, TextMatch::NotContains));
            }
            let actual = driver.read_text(&selector)?;
            Ok(assert_holds(
                &actual,
                &expected,
                *matcher,
                driver.reads_text_by_ocr()?,
            ))
        }
        ResolvedAction::AssertPresence { present, .. } => {
            let Some(selector) = action_selector(action) else {
                return Ok(false);
            };
            let (_, visible) = flowproof_driver::visible_now(driver, &selector)?;
            Ok(visible == *present)
        }
        _ => Err(RecordError::AssertMismatch {
            intent: text.to_string(),
            expected: "a condition that reads state without waiting: `page [does not] show \
                       <text>`, `the \"<target>\" shows <text>`, `the \"<target>\" is \
                       [not] visible`, or `the \"<a>\" is greater/less than the \"<b>\"`"
                .to_string(),
            actual: "this assertion form is not usable as a condition".to_string(),
        }),
    }
}

/// The replay-time form of a `when:` condition: the ordinary assert step
/// for the same text with its auto-wait set to zero. `None` for the numeric
/// comparison, which has no `element_state` spelling and stays record-time.
fn guard_for(app: &str, condition: &str, id: u32) -> Option<Guard> {
    let condition = condition.trim().to_string();
    let probe = crate::spec::SpecStep::Assert {
        assert: condition.clone(),
    };
    let resolved = crate::rules::resolve_step(app, &probe).ok()?;
    let action = resolved.first()?;
    use ResolvedAction::{AssertPresence, AssertText};
    if !matches!(action, AssertText { .. } | AssertPresence { .. }) {
        return None;
    }
    let step = step_for(0, &condition, app, action);
    let Action::Assert(Assertion::ElementState { mut expect, .. }) = step.action else {
        return None;
    };
    expect["timeout_ms"] = serde_json::json!(0);
    Some(Guard {
        id: format!("g{id:04}"),
        condition,
        expect,
        selectors: step.selectors,
    })
}

/// The guard a reveal click carries: run only while the action it revealed
/// cannot take a click. On Stadtwerke Flensburg the "Produkte" menu closed
/// while the model authored the next step, so the step reopened it first;
/// replay is fast enough that the menu was still open, and the recorded
/// reopening click closed it, leaving "Haushaltsstrom" under the page.
///
/// `name` is the target's accessible name, read while it is on screen: the
/// trace learns it only after the target's own step runs, and without it a
/// CSS target is named by its whole selector path.
fn reveal_guard(app: &str, revealed: &ResolvedAction, name: Option<&str>, id: usize) -> Guard {
    let next = step_for(0, "", app, revealed);
    // Named as the report will show it: the target's own label where the
    // trace has one, its selector otherwise.
    let label = name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .or_else(|| {
            next.selectors.iter().find_map(|s| {
                ["name", "text", "css"]
                    .iter()
                    .find_map(|key| s.payload.get(*key)?.as_str().map(str::to_string))
            })
        })
        .unwrap_or_else(|| "the next target".to_string());
    Guard {
        id: format!("r{id:04}"),
        condition: format!("\"{label}\" cannot be clicked yet"),
        expect: serde_json::json!({ "element_receives_events": false, "timeout_ms": 0 }),
        selectors: next.selectors,
    }
}

/// The replay-time form of a `repeat:`: its `until:` reading, the loop's
/// id and bound, and which pass this is. Same `None` as [`guard_for`].
fn repeat_for(app: &str, until: &str, id: u32, max: u32, pass: u32) -> Option<Repeat> {
    let reading = guard_for(app, until, id)?;
    Some(Repeat {
        id: format!("l{id:04}"),
        pass,
        max,
        condition: reading.condition,
        expect: reading.expect,
        selectors: reading.selectors,
    })
}

/// One queued spec step with the control flow it sits under.
struct Queued {
    step: crate::spec::SpecStep,
    /// How many passes ITS loop has made (a re-queued `repeat:` entry).
    passes: u32,
    guards: Vec<Guard>,
    /// The outermost `repeat:` this entry is inside, if any.
    repeat: Option<Repeat>,
    /// A re-queued `repeat:` entry's own loop id, fixed on its first pass.
    own_loop: Option<u32>,
    /// The spec step this entry is, or sits inside: see [`spec_step_numbers`].
    number: u32,
}

fn queued(
    step: &crate::spec::SpecStep,
    guards: &[Guard],
    repeat: &Option<Repeat>,
    number: u32,
) -> Queued {
    Queued {
        step: step.clone(),
        passes: 0,
        guards: guards.to_vec(),
        repeat: repeat.clone(),
        own_loop: None,
        number,
    }
}

/// The number each top-level spec step is known by, counted from 1 the way a
/// person reads the file: an `in:` block's steps count one by one (the block
/// itself takes its first step's number), while a `when:` or `repeat:` block
/// counts once. Stamped into the trace as `spec_step`.
pub(crate) fn spec_step_numbers(steps: &[crate::spec::SpecStep]) -> Vec<u32> {
    let mut next = 1u32;
    steps
        .iter()
        .map(|step| {
            let number = next;
            next += match step {
                crate::spec::SpecStep::InSurface { block } => block.steps.len() as u32,
                _ => 1,
            };
            number
        })
        .collect()
}

/// Stamp every trace step written since the last call with the spec step
/// that wrote it.
fn stamp_spec_step(steps: &mut [flowproof_trace::Step], stamped: &mut usize, number: Option<u32>) {
    let from = (*stamped).min(steps.len());
    for step in &mut steps[from..] {
        step.spec_step = number;
    }
    *stamped = steps.len();
}

/// Record `spec` against the live app via `driver`, writing the trace to
/// `out`. Every planned action's target element must exist before it is
/// written — recording is a verification pass, not a transcription.
/// Uses [`Author::Auto`]: natural-language steps use the model when configured;
/// explicit grammar stays deterministic.
pub fn record<D: AppDriver>(
    spec: &FlowSpec,
    driver: &mut D,
    out: &Path,
) -> Result<RecordSummary, RecordError> {
    let mut client = ConfiguredModel::from_env_result()?;
    record_with_client(spec, driver, out, Author::Auto, client.as_mut())
}

/// Record with an explicit authoring mode (the CLI's `--author`).
pub fn record_with_author<D: AppDriver>(
    spec: &FlowSpec,
    driver: &mut D,
    out: &Path,
    author: Author,
) -> Result<RecordSummary, RecordError> {
    record_with_author_and_options(
        spec,
        driver,
        out,
        author,
        flowproof_driver::RecordingOptions::default(),
    )
}

/// Record with an explicit authoring mode and visual-recording controls.
pub fn record_with_author_and_options<D: AppDriver>(
    spec: &FlowSpec,
    driver: &mut D,
    out: &Path,
    author: Author,
    recording: flowproof_driver::RecordingOptions,
) -> Result<RecordSummary, RecordError> {
    let mut client = ConfiguredModel::from_env_result()?;
    record_with_client_and_options(spec, driver, out, author, client.as_mut(), recording)
}

/// Incremental re-record (the CLI's `record --reuse`): env-configured
/// model backend, old steps consulted per spec step.
pub fn record_incremental<D: AppDriver>(
    spec: &FlowSpec,
    driver: &mut D,
    out: &Path,
    author: Author,
    old_steps: &[Step],
) -> Result<RecordSummary, RecordError> {
    record_incremental_with_options(
        spec,
        driver,
        out,
        author,
        old_steps,
        flowproof_driver::RecordingOptions::default(),
    )
}

/// Incremental re-record with explicit visual-recording controls.
pub fn record_incremental_with_options<D: AppDriver>(
    spec: &FlowSpec,
    driver: &mut D,
    out: &Path,
    author: Author,
    old_steps: &[Step],
    recording: flowproof_driver::RecordingOptions,
) -> Result<RecordSummary, RecordError> {
    let mut client = ConfiguredModel::from_env_result()?;
    record_with_reuse_and_options(
        spec,
        driver,
        out,
        author,
        client.as_mut(),
        Some(old_steps),
        recording,
    )
}

struct AuthoredActions {
    actions: Vec<ResolvedAction>,
    /// The model said this screen had no more of the step on it. The rest is
    /// authored once the actions here have changed the page.
    continues: bool,
    route: StepAuthoringRoute,
    warning: Option<String>,
}

/// A step's warning with the values the model made up for it, when the
/// person allowed made-up data: a recording says which of its values came
/// from the model, so nobody takes them for supplied ones.
fn made_up_warning(
    intent: &str,
    authored: &AuthoredActions,
    warning: Option<String>,
) -> Option<String> {
    if authored.route != StepAuthoringRoute::Llm {
        return warning;
    }
    let values = crate::author::made_up_values(intent, &authored.actions);
    if values.is_empty() {
        return warning;
    }
    let made_up = format!(
        "the model made up data for this step, which --invent-data allows: {}. The step \
         gives no value for it and none was supplied, so the recording types it as written",
        values
            .iter()
            .map(|value| format!("\"{value}\""))
            .collect::<Vec<_>>()
            .join(", ")
    );
    Some(match warning {
        Some(warning) => format!("{warning} Also: {made_up}"),
        None => made_up,
    })
}

/// What the screen reads, collapsed and bounded, for the authoring prompt.
///
/// A form can accept every keystroke and still refuse to move on, saying so
/// in words no element carries a mark for. Best-effort: a driver that cannot
/// answer contributes nothing, and the bound keeps a long page from crowding
/// out the element inventory, which is still what a target must be grounded
/// against.
/// On `app: vision`, scroll the first quoted label of an action step that is
/// not on screen into view BEFORE the model is shown the scene.
///
/// The vision driver finds off-screen text by scrolling when it ACTS, but
/// the model is asked first, and it is shown only the visible frame: told
/// to type into a "Coupon Code" field it cannot see, it reported the
/// previous step as broken and the recording stopped before the driver was
/// ever asked (plan 15). Revealing the label first gives the model the same
/// screen a person would scroll to. Nothing is recorded for it - replay's
/// action resolves by the same scroll search from the same starting page.
/// A label found nowhere is left for the model to report.
fn reveal_quoted_label<D: AppDriver>(
    driver: &mut D,
    app_id: &str,
    intent: &str,
) -> Result<(), RecordError> {
    if app_id != "vision" {
        return Ok(());
    }
    let visible = driver.surface_text()?;
    for label in intent.split('"').skip(1).step_by(2).map(str::trim) {
        if label.is_empty() || flowproof_driver::text_contains(&visible, label) {
            continue;
        }
        let selector = UiaSelector {
            name: Some(label.to_string()),
            ..UiaSelector::default()
        };
        if driver
            .scroll(Some(&selector), flowproof_driver::ScrollTo::IntoView)
            .is_ok()
        {
            return Ok(());
        }
    }
    Ok(())
}

/// A positive `page shows X` whose text was ALREADY on screen before the run
/// of actions it follows cannot fail if those actions do nothing - it is a
/// check in name only. Found on `app: vision` (plan 15, findings 13 and 18):
/// a type step whose value never reached the field replayed green, because
/// the page printed that same value in a code sample. Pixels give no way to
/// scope the check to the field, so the recorder says so instead.
///
/// A warning, not a refusal: a check that re-confirms a value which should
/// SURVIVE the actions is legitimate, and only the author knows which.
fn vacuous_check(intent: &str, actions: &[ResolvedAction], before: Option<&str>) -> Option<String> {
    let before = before?;
    actions.iter().find_map(|action| match action {
        ResolvedAction::AssertText {
            target: Target::Surface,
            expected,
            matcher: TextMatch::Contains,
            ..
        } if !expected.trim().is_empty() && flowproof_driver::text_contains(before, expected) => {
            Some(format!(
                "'{intent}' already held before the steps it follows - '{expected}' was on \
                 screen before they ran, so this check cannot fail if they do nothing; check \
                 for something only those steps produce"
            ))
        }
        _ => None,
    })
}

/// A check whose target is FOUND by the text it then expects to see: the
/// element is located by "8" and asked whether it shows "8", which it
/// always does - so it passes wherever that text is on screen. Found on
/// `app: vision` Calculator: "Verify that the calculator displays 8" was
/// recorded against the text "8", and replayed green with the display
/// showing 5, on the keypad's 8 key. A model verifying by eye looks at the
/// display; a replayed text anchor cannot tell the display from a key.
///
/// A warning like [`vacuous_check`]'s, since only the author can say which
/// element was meant: check a value no label or key on the screen also
/// shows, or name the element by something other than that value.
fn self_matching_check(intent: &str, actions: &[ResolvedAction]) -> Option<String> {
    fn anchor_text(target: &Target) -> Option<&str> {
        match target {
            Target::Text(text) => Some(text),
            Target::Nth(_, inner) => anchor_text(inner),
            _ => None,
        }
    }
    actions.iter().find_map(|action| match action {
        ResolvedAction::AssertText {
            target,
            expected,
            matcher: TextMatch::Contains | TextMatch::Equals,
            ..
        } => {
            let anchor = anchor_text(target)?;
            let expected = expected.trim();
            (!expected.is_empty()
                && !expected.contains("${")
                && flowproof_driver::text_contains(anchor, expected))
            .then(|| {
                format!(
                    "'{intent}' finds its element by the text '{anchor}' and then expects it \
                     to show '{expected}', which that text always does: it passes wherever \
                     '{anchor}' is on screen (a key or label showing it too), so it cannot \
                     fail; check a value nothing else on the screen shows"
                )
            })
        }
        _ => None,
    })
}

fn surface_words<D: AppDriver>(driver: &mut D) -> Option<String> {
    let text = driver.surface_text().ok()?;
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(collapsed.chars().take(1500).collect())
}

/// Resolve one spec step into actions per the authoring mode.
/// On a screen read only as pixels, a value the model typed one key at a
/// time is typed as text instead. Each key alone is not checked - a key may
/// be a hotkey that shows nothing - so a run of them typed onto a
/// terminal's protected text was dropped and the step still passed, the
/// field empty (#846). Typed as text, the value must appear on screen or
/// the step fails, and replay types it the same way. One key alone stays a
/// key press.
fn keys_typed_as_text(
    actions: Vec<ResolvedAction>,
    vision: bool,
) -> std::collections::VecDeque<ResolvedAction> {
    fn typed_char(action: &ResolvedAction) -> Option<char> {
        let ResolvedAction::PressKey { key, modifiers } = action else {
            return None;
        };
        let mut chars = key.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if modifiers.is_empty() && !c.is_control() => Some(c),
            _ => None,
        }
    }
    if !vision {
        return actions.into();
    }
    let mut out = std::collections::VecDeque::with_capacity(actions.len());
    let mut run: Vec<ResolvedAction> = Vec::new();
    let flush = |run: &mut Vec<ResolvedAction>, out: &mut std::collections::VecDeque<_>| {
        if run.len() >= 2 {
            let text = run.iter().filter_map(typed_char).collect();
            out.push_back(ResolvedAction::TypeFocused { text });
            run.clear();
        } else {
            out.extend(run.drain(..));
        }
    };
    for action in actions {
        if typed_char(&action).is_some() {
            run.push(action);
        } else {
            flush(&mut run, &mut out);
            out.push_back(action);
        }
    }
    flush(&mut run, &mut out);
    out
}

#[allow(clippy::too_many_arguments)] // internal plumbing fn; grouping would obscure it
fn author_actions<D: AppDriver, C: ModelClient>(
    spec: &FlowSpec,
    // The app id this step authors against: the ACTIVE surface's on a
    // multi-surface flow (which rules an adapter performs differs by
    // kind), the flow's own otherwise.
    app_id: &str,
    driver: &mut D,
    author: Author,
    client: &mut Option<&mut C>,
    prior: &[String],
    // What the model is told the earlier steps did - see [`step_history`].
    history: &[String],
    captures: &[String],
    spec_step: &crate::spec::SpecStep,
    llm_used: &mut bool,
    reuse: &mut Option<ReuseCursor>,
    // What a pixels-only screen read around this step - see
    // [`crate::author::ScreenReadings`].
    readings: Option<crate::author::ScreenReadings<'_>>,
    // What an earlier recording left about the step it stopped at.
    guidance: Option<&crate::StepGuidance>,
) -> Result<AuthoredActions, RecordError> {
    let intent = spec_step.intent();
    let intent = intent.as_str();
    let explicit_rules = spec_step.explicit_rules();
    // Incremental re-record: an old step group whose intent matches and
    // whose target still resolves is reused VERBATIM — no rules, no model.
    // A new `rules:` marker is a routing change even when the inner intent
    // is byte-identical, so it must be re-authored to honor the opt-in.
    if explicit_rules.is_none() {
        if let Some(cursor) = reuse {
            if let Some(actions) = cursor.take_matching(driver, intent)? {
                return Ok(AuthoredActions {
                    actions,
                    continues: false,
                    route: StepAuthoringRoute::Reused,
                    warning: None,
                });
            }
        }
    }

    // Structured steps (`assert_api:`, ...) are already explicit
    // grammar. A `rules:` step opts a plain action into the same deterministic
    // path. Only a bare `Plain` step in Auto is natural-language model intent.
    let plain_natural =
        explicit_rules.is_none() && matches!(spec_step, crate::spec::SpecStep::Plain(_));
    let natural_check = matches!(spec_step, crate::spec::SpecStep::Assert { .. })
        && resolve_step(app_id, spec_step).is_err();
    let natural_intent = plain_natural || natural_check;
    let plain_auto = author == Author::Auto && natural_intent;

    let clarify = |stage, reason: String, rules_err: Option<String>, scene: Vec<_>| {
        // A refusal to make up data arrives as its machine-readable reason;
        // the person reads it in words.
        let reason = crate::author::readable_reason(&reason);
        let ambiguity = serde_json::from_str::<crate::author::CaptureAmbiguity>(&reason)
            .ok()
            .filter(|value| value.kind == crate::author::CAPTURE_AMBIGUITY_KIND);
        let (reason, capture_reference, capture_candidates) = match ambiguity {
            Some(value) => (
                format!(
                    "remembered-value reference '{}' is ambiguous; name one of: {}",
                    value.reference,
                    value.candidates.join(", ")
                ),
                Some(value.reference),
                value.candidates,
            ),
            None => (reason, None, Vec::new()),
        };
        RecordError::NeedsClarification(Box::new(crate::clarify::Clarification {
            step: intent.to_string(),
            step_index: prior.len(),
            stage,
            reason,
            capture_reference,
            capture_candidates,
            rules_error: rules_err,
            completed_steps: prior.to_vec(),
            scene,
            hint: crate::clarify::Clarification::HINT.into(),
        }))
    };

    // A per-step `rules:` wrapper carries routing intent, not a new grammar
    // shape. Strip it before calling the existing resolver so the rules crate
    // need not know about authoring policy.
    let explicit_step = explicit_rules.map(|text| crate::spec::SpecStep::Plain(text.to_string()));
    let rules_step = explicit_step.as_ref().unwrap_or(spec_step);

    // A flow with no `url:` starts blank, and a model shown an empty page can
    // read it as a failure. A step the grammar already reads as `Go to <full
    // address>` needs no model, so it is performed as written; a step that
    // names no address has nothing to open, and says so.
    if spec.url.is_none() && driver.current_url().is_ok_and(|url| url == BLANK_START) {
        if !names_an_address(intent) {
            return Err(RecordError::BlankStart {
                intent: intent.to_string(),
            });
        }
        if let Ok(actions) = resolve_step(app_id, rules_step) {
            let opens_a_page = |action: &ResolvedAction| matches!(action, ResolvedAction::Navigate { path } if names_an_address(path));
            if !actions.is_empty() && actions.iter().all(opens_a_page) {
                return Ok(AuthoredActions {
                    actions,
                    continues: false,
                    route: StepAuthoringRoute::Rules,
                    warning: None,
                });
            }
        }
    }

    // On `app: vision` a step the grammar reads completely is performed as
    // the grammar reads it. The model's job is to turn intent into a target
    // the scene lists, and a vision scene lists only OCR'd text - for a quoted
    // label the grammar already produces that exact anchor. What the model
    // added instead was doubt: after a double-click that visibly opened an
    // input it refused a bare `Type` as "the previous step left a problem",
    // and twice refused to type into a field it could see only as its label
    // (plan 15, findings 19 and 21). Other apps keep the model's read of the
    // page, which they can trust; anything the grammar cannot read still
    // goes to the model.
    if plain_auto && app_id == "vision" {
        if let Ok(actions) = resolve_step(app_id, rules_step) {
            if !actions.is_empty() {
                return Ok(AuthoredActions {
                    actions,
                    continues: false,
                    route: StepAuthoringRoute::Rules,
                    warning: None,
                });
            }
        }
    }

    let use_model = natural_intent && (author == Author::Llm || (plain_auto && client.is_some()));
    if use_model {
        let Some(client) = client.as_mut() else {
            // Forced LLM mode never changes meaning because a key is absent.
            let inventory = driver
                .scene()
                .ok()
                .flatten()
                .map(|s| crate::clarify::scene_inventory(&s))
                .unwrap_or_default();
            return Err(clarify(
                crate::clarify::ClarifyStage::NoModel,
                "--author llm was requested, but no model backend is configured (run \
                 `flowproof config ai` or set FLOWPROOF_AI_PROVIDER / FLOWPROOF_AI_API_KEY)"
                    .into(),
                None,
                inventory,
            ));
        };
        if !natural_check {
            reveal_quoted_label(driver, app_id, intent)?;
        }
        let scene = driver
            .scene()?
            .ok_or_else(|| RecordError::NoScene(app_id.to_string()))?;
        let today = driver.today()?;
        let page_text = surface_words(driver);
        let live_url = spec
            .url
            .is_none()
            .then(|| driver.current_url().ok())
            .flatten();
        let ctx = AuthorContext {
            today: today.as_deref(),
            page_text: page_text.as_deref(),
            flow_name: &spec.name,
            app: app_id,
            url: spec.url.as_deref().or(live_url.as_deref()),
            prior_steps: history,
            captures,
            intent,
            scene: &scene,
            readings,
        };
        let mut guided = crate::Guided::new(*client, guidance.and_then(|g| g.for_step(intent)));
        let authored = match model_screenshot(driver, app_id) {
            Some((png, scale)) => {
                let mut seeing = crate::llm::Seeing::new(&mut guided, png, scale);
                if natural_check {
                    crate::author::author_checks(&mut seeing, &ctx)
                } else {
                    crate::author::author_steps_continuable(&mut seeing, &ctx)
                }
            }
            None if natural_check => crate::author::author_checks(&mut guided, &ctx),
            None => crate::author::author_steps_continuable(&mut guided, &ctx),
        };
        return match authored {
            Ok((actions, continues)) => {
                *llm_used = true;
                Ok(AuthoredActions {
                    actions,
                    continues,
                    route: StepAuthoringRoute::Llm,
                    warning: None,
                })
            }
            // Grounding failure after the retry = genuine ambiguity.
            // Config errors (bad key, network) stay plain errors.
            Err(crate::AgentError::Authoring { reason, .. }) => Err(clarify(
                crate::clarify::ClarifyStage::Model,
                reason,
                None,
                crate::clarify::scene_inventory(&scene),
            )),
            Err(other) => Err(other.into()),
        };
    }

    let rules_result = resolve_step(app_id, rules_step);
    match rules_result {
        Ok(actions) => {
            let fallback = plain_auto;
            Ok(AuthoredActions {
                actions,
                continues: false,
                route: if fallback {
                    StepAuthoringRoute::Fallback
                } else {
                    StepAuthoringRoute::Rules
                },
                warning: fallback.then(|| {
                    "no model backend is configured; Author::Auto used deterministic rules for \
                     this plain step. Configure a model for natural-language authoring, use \
                     `rules:` for an intentional per-step rule, or `--author rules` globally"
                        .to_string()
                }),
            })
        }
        Err(rules_error) => {
            // Explicit deterministic authoring preserves the rules error
            // exactly. A plain Auto step reaches this branch only as the
            // visible no-model fallback, so even a deliberate rules refusal
            // is reported as a no-model clarification rather than hiding why
            // ordinary prose was sent to rules at all.
            if author == Author::Rules || explicit_rules.is_some() || !plain_auto {
                return Err(RecordError::Rules(rules_error));
            }

            let inventory = driver
                .scene()
                .ok()
                .flatten()
                .map(|s| crate::clarify::scene_inventory(&s))
                .unwrap_or_default();
            Err(clarify(
                crate::clarify::ClarifyStage::NoModel,
                format!(
                    "no model backend is configured, and the visible deterministic fallback \
                     could not author this step: {rules_error}"
                ),
                Some(rules_error.to_string()),
                inventory,
            ))
        }
    }
}

/// How many times one spec step may be re-authored against a changed page.
///
/// A legitimate step spans two or three screens at most — a form that
/// reveals a section, an overlay that must be dismissed first. A step still
/// arguing with the page after that is one the tool should refuse rather
/// than keep paying for, and the refusal names what it kept failing on.
const MAX_STEP_REPLANS: u32 = 3;

/// One line describing an action already performed, for the continuation
/// prompt. Typed values are included because "typed BMW into make" is what
/// stops a model re-typing it; a captured or environment reference is
/// elided, exactly as it is everywhere else the recorder renders an action.
/// The window as a picture for the authoring model, on a pixels-only
/// surface. Its scene is OCR text, which says nothing of icons, empty
/// fields or which box belongs to which label - the screenshot is how a
/// computer-use model sees those, and the only way this one can. Tree-backed
/// surfaces describe all of it in the scene already, so they send none.
fn model_screenshot<D: AppDriver>(driver: &mut D, app_id: &str) -> Option<(Vec<u8>, f64)> {
    if app_id != "vision" {
        return None;
    }
    let frame = driver.capture().ok().flatten()?;
    flowproof_driver::visual::model_png(&frame)
}

fn action_summary(action: &ResolvedAction) -> String {
    let where_ = |target: &Target| format!("{target:?}");
    match action {
        ResolvedAction::TypeText { target, text } => {
            let shown = if text.contains("${") {
                "<reference>"
            } else {
                text
            };
            format!("typed \"{shown}\" into {}", where_(target))
        }
        ResolvedAction::SelectOptions { target, values, .. } => {
            format!("selected {values:?} in {}", where_(target))
        }
        ResolvedAction::SetChecked {
            target, checked, ..
        } => {
            format!("set {} to checked={checked}", where_(target))
        }
        ResolvedAction::Press { target, .. } => format!("clicked {}", where_(target)),
        ResolvedAction::Capture { target, name, .. } => {
            format!("remembered {} as {name}", where_(target))
        }
        other => format!("performed {other:?}"),
    }
}

/// A finished step as the model is told of it when authoring a later one:
/// its wording, and what it did. A computer-use model keeps the actions it
/// took in its context; told only "Work out 7 plus 8", the model authoring
/// "now multiply it by 3" could not see which keys were pressed, what was
/// typed or what was remembered. Values written as `${...}` stay hidden, as
/// in [`action_summary`]; a check is its wording alone.
fn step_history(intent: &str, done: &[String], is_check: bool) -> String {
    if is_check || done.is_empty() {
        return intent.to_string();
    }
    let shown = done
        .iter()
        .take(HISTORY_ACTIONS_PER_STEP)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let more = done.len().saturating_sub(HISTORY_ACTIONS_PER_STEP);
    if more > 0 {
        format!("{intent} (did: {shown}, and {more} more)")
    } else {
        format!("{intent} (did: {shown})")
    }
}

/// Actions of one earlier step spelled out to the model: enough for a
/// keypad sum or a short form, bounded so a long flow's prompt stays small.
const HISTORY_ACTIONS_PER_STEP: usize = 12;

/// Fields the page has REJECTED, with the rule it stated for each.
///
/// Read from a freshly-captured scene, so it reflects what validation made
/// of the values just typed - which nothing else can see. The authoring
/// scene is captured BEFORE a step runs, when no value has been entered and
/// so nothing is red yet.
/// A field the page currently rejects: its target TOKEN (for matching the
/// writes that produced it) and a human descriptor (for the key and prompt).
struct RejectedField {
    token: String,
    descriptor: String,
}

/// Which control held a page check's text when it passed (#906): the one
/// surface part the same matcher accepts. `None` when the driver cannot
/// attribute text to controls, when the text spans controls, or when more
/// than one control holds it - an exporter needs the control, not a guess.
fn page_check_found_in<D: AppDriver>(
    driver: &mut D,
    wanted: &str,
    ocr: bool,
) -> Option<flowproof_trace::format::FoundIn> {
    let parts = driver.surface_parts().ok()?;
    let mut holding = parts
        .iter()
        .filter(|part| assert_holds(&part.text, wanted, TextMatch::Contains, ocr));
    let first = holding.next()?;
    // One control may contribute its text and its tooltip.
    if holding.any(|part| part.id != first.id) {
        return None;
    }
    Some(flowproof_trace::format::FoundIn {
        id: first.id.clone(),
        kind: first.kind.clone(),
    })
}

/// The longest option text kept. A longer one is dropped rather than cut:
/// an exporter matches the text whole, and a cut text matches nothing.
const SELECTED_OPTION_MAX_CHARS: usize = 200;

/// What a dropdown reads as straight after a step picked from it: the
/// visible text of each selected option. A flow may name an option by its
/// `value` or by the start of its text, and the driver matches either, so
/// what the step wrote is not always what the option shows - and a tool
/// that matches the shown text only (Tosca's ComboBox) needs the latter.
///
/// Best-effort evidence, so every doubt records nothing: a target that is
/// not a dropdown or is already gone, an option with no text, one too long
/// to keep whole, and one holding a value a `${VAR}` of this flow resolves
/// to. The caller does not ask at all for a step that names its option
/// through a `${...}` reference.
fn selected_options_seen<D: AppDriver>(
    driver: &mut D,
    target: &UiaSelector,
    secrets: &[String],
) -> Vec<String> {
    let Ok(Some(selected)) = driver.selected_options(target) else {
        return Vec::new();
    };
    let keep = |text: &String| {
        !text.is_empty()
            && text.chars().count() <= SELECTED_OPTION_MAX_CHARS
            && !secrets.iter().any(|s| text.contains(s.as_str()))
    };
    if selected.iter().all(keep) {
        selected
    } else {
        Vec::new()
    }
}

fn rejected_fields<D: AppDriver>(driver: &mut D) -> Result<Vec<RejectedField>, RecordError> {
    let Some(scene) = driver.scene()? else {
        return Ok(Vec::new());
    };
    let Ok(elements) = serde_json::from_str::<Vec<serde_json::Value>>(&scene) else {
        return Ok(Vec::new());
    };
    Ok(elements
        .iter()
        .filter(|e| e["invalid"].as_bool().unwrap_or(false))
        .filter_map(|e| {
            let target = e["target"].as_str()?;
            // The VALUE belongs in the descriptor, and not only so the model
            // can see what it typed. The caller keys its one-correction-per-
            // problem rule on this string, and a rejection that named only the
            // field read identically however many different values were tried
            // - so the second attempt was refused as a repeat of the first. A
            // person given a form that says "between 1 and 1000" types another
            // number; this is what lets the recorder do the same, while a value
            // tried twice still reads as a decision.
            let held = e["value"].as_str().unwrap_or_default();
            let descriptor = match (held.is_empty(), e["rule"].as_str()) {
                (false, Some(rule)) => format!("{target} holds \"{held}\" ({rule})"),
                (false, None) => format!("{target} holds \"{held}\""),
                (true, Some(rule)) => format!("{target} ({rule})"),
                (true, None) => target.to_string(),
            };
            Some(RejectedField {
                token: target.to_string(),
                descriptor,
            })
        })
        .collect())
}

/// The scene TOKEN a targeted write names, in the form the scene emits it
/// (`css:#payload`, `id:foo`). `None` for shapes the rejected-field scan does
/// not report the same way, which are then simply never pruned - the safe
/// direction: an unmatched write stays in the trace exactly as today.
fn write_token(action: &ResolvedAction) -> Option<String> {
    let target = match action {
        ResolvedAction::TypeText { target, .. } => target,
        ResolvedAction::Clear { target } => target,
        _ => return None,
    };
    match target {
        Target::Css(css) => Some(format!("css:{css}")),
        Target::AutomationId(id) => Some(format!("id:{id}")),
        _ => None,
    }
}

/// Re-author what is left of a step, against the page as it now is.
///
/// This is the difference between a planner that must be right first time
/// and one that can look again. The trace is unaffected: it records the
/// actions that ran, never the deliberation that chose them, so a step
/// authored in two installments replays exactly like one authored in a
/// single reply.
#[allow(clippy::too_many_arguments)] // internal plumbing fn, same shape as author_actions
fn replan_remainder<D: AppDriver, C: ModelClient>(
    spec: &FlowSpec,
    app_id: &str,
    driver: &mut D,
    client: &mut Option<&mut C>,
    prior: &[String],
    captures: &[String],
    intent: &str,
    executed: &[String],
    refusal: &str,
    guidance: Option<&crate::StepGuidance>,
) -> Result<Option<(Vec<ResolvedAction>, bool)>, RecordError> {
    let Some(client) = client.as_mut() else {
        return Ok(None);
    };
    let scene = driver
        .scene()?
        .ok_or_else(|| RecordError::NoScene(app_id.to_string()))?;
    let today = driver.today()?;
    let page_text = surface_words(driver);
    let live_url = spec
        .url
        .is_none()
        .then(|| driver.current_url().ok())
        .flatten();
    let ctx = AuthorContext {
        today: today.as_deref(),
        page_text: page_text.as_deref(),
        flow_name: &spec.name,
        app: app_id,
        url: spec.url.as_deref().or(live_url.as_deref()),
        prior_steps: prior,
        captures,
        intent,
        scene: &scene,
        // A continuation is the same step, not the next one: nothing here is
        // weighed against what the previous step left.
        readings: None,
    };
    // What the page is SAYING, not just what it contains. A wizard that
    // refuses to advance prints the reason - "Please, select a price option"
    // - and a verifier that cannot read it has no evidence to weigh and
    // rubber-stamps whatever it is asked about. This is the same text the
    // spec's own assertions read.
    let page_text = driver.surface_text().unwrap_or_default();
    let page_text: String = page_text.split_whitespace().collect::<Vec<_>>().join(" ");
    let page_text = page_text.chars().take(1500).collect::<String>();
    let progress = crate::author::StepProgress {
        executed,
        refusal,
        page_text: &page_text,
    };
    let mut guided = crate::Guided::new(*client, guidance.and_then(|g| g.for_step(intent)));
    let outcome = match model_screenshot(driver, app_id) {
        Some((png, scale)) => {
            let mut seeing = crate::llm::Seeing::new(&mut guided, png, scale);
            crate::author::author_remainder(&mut seeing, &ctx, &progress)
        }
        None => crate::author::author_remainder(&mut guided, &ctx, &progress),
    };
    let outcome = outcome.map_err(|error| match error {
        crate::AgentError::Authoring { step, reason } => crate::AgentError::Authoring {
            step,
            reason: crate::author::readable_reason(&reason),
        },
        other => other,
    });
    match outcome? {
        crate::author::Remainder::Complete => Ok(None),
        crate::author::Remainder::Actions(actions, continues) => Ok(Some((actions, continues))),
    }
}

/// Record with an injected model client (used by tests; `record` and
/// `record_with_author` build one from the environment).
pub fn record_with_client<D: AppDriver, C: ModelClient>(
    spec: &FlowSpec,
    driver: &mut D,
    out: &Path,
    author: Author,
    client: Option<&mut C>,
) -> Result<RecordSummary, RecordError> {
    record_with_client_and_options(
        spec,
        driver,
        out,
        author,
        client,
        flowproof_driver::RecordingOptions::default(),
    )
}

pub fn record_with_client_and_options<D: AppDriver, C: ModelClient>(
    spec: &FlowSpec,
    driver: &mut D,
    out: &Path,
    author: Author,
    client: Option<&mut C>,
    recording: flowproof_driver::RecordingOptions,
) -> Result<RecordSummary, RecordError> {
    record_with_reuse_and_options(spec, driver, out, author, client, None, recording)
}

/// Incremental re-record: reuse every old step whose intent still matches
/// and whose target still resolves; author fresh only what drifted. Turns
/// "the app changed, re-record the flow" into "re-record the step" — with
/// zero rules/model work for the stable majority.
pub fn record_with_reuse<D: AppDriver, C: ModelClient>(
    spec: &FlowSpec,
    driver: &mut D,
    out: &Path,
    author: Author,
    client: Option<&mut C>,
    old_steps: Option<&[Step]>,
) -> Result<RecordSummary, RecordError> {
    record_with_reuse_and_options(
        spec,
        driver,
        out,
        author,
        client,
        old_steps,
        flowproof_driver::RecordingOptions::default(),
    )
}

/// Live progress for a caller driving `record --json`: one stderr line per
/// finished flow step, in the shape `run --json` prints, so a failure names
/// its step while the recording is still on screen. Opt-in through the
/// `FLOWPROOF_PROGRESS=1` the CLI's stage lines already use; stdout stays the
/// one JSON result. Numbered by flow step as executed (`when:` and `repeat:`
/// expanded), not by trace step: one flow step can mint several.
#[derive(Default)]
struct LiveSteps {
    print: bool,
    finished: usize,
    current: Option<(String, std::time::Instant)>,
    lines: Vec<String>,
    /// The trace steps of every flow step that passed, kept as each one
    /// finishes so a failure can hand them back (see
    /// [`LocatedRecordError::completed`]).
    completed: Vec<Step>,
    /// How far into the recorder's `steps` [`Self::completed`] has read.
    kept_through: usize,
}

impl LiveSteps {
    fn from_env() -> Self {
        Self {
            print: std::env::var("FLOWPROOF_PROGRESS").as_deref() == Ok("1"),
            ..Self::default()
        }
    }

    fn start(&mut self, intent: &str) {
        self.current = Some((intent.to_string(), std::time::Instant::now()));
    }

    /// Keep the trace steps the flow step that just passed added, less the
    /// writes the page refused - the same pruning the trace gets - so what a
    /// failure hands back is exactly what the trace would have held.
    fn keep_passed(&mut self, steps: &[Step], superseded: &std::collections::BTreeSet<usize>) {
        for (index, step) in steps.iter().enumerate().skip(self.kept_through) {
            if !superseded.contains(&index) {
                let mut step = step.clone();
                step.id = format!("s{:04}", self.completed.len() + 1);
                self.completed.push(step);
            }
        }
        self.kept_through = steps.len();
    }

    /// Closes the step in progress, if any: an error raised between steps
    /// (a `when:` condition, a surface switch, writing the trace) names none.
    fn finish(&mut self, mark: &str) {
        let Some((intent, started)) = self.current.take() else {
            return;
        };
        self.finished += 1;
        let line = format!(
            "  [{mark}] s{:04} {intent} ({} ms)",
            self.finished,
            started.elapsed().as_millis()
        );
        if self.print {
            eprintln!("{line}");
        }
        self.lines.push(line);
    }
}

pub fn record_with_reuse_and_options<D: AppDriver, C: ModelClient>(
    spec: &FlowSpec,
    driver: &mut D,
    out: &Path,
    author: Author,
    client: Option<&mut C>,
    old_steps: Option<&[Step]>,
    recording_options: flowproof_driver::RecordingOptions,
) -> Result<RecordSummary, RecordError> {
    record_with_reuse_located(
        spec,
        driver,
        out,
        author,
        client,
        old_steps,
        recording_options,
        None,
    )
    .map_err(|located| located.error)
}

/// Where a recording failed: the step that was running (none when the
/// failure came before the first step or between steps) and what the app
/// was showing. Read straight after the failure, before anything moves on.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct FailurePoint {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<FailedStep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen: Option<flowproof_driver::FailureScreen>,
}

/// The step a recording failed on. `id` is the `sNNNN` the live progress
/// line printed for it, so a reader can match the two.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FailedStep {
    pub number: usize,
    pub id: String,
    pub intent: String,
}

/// A [`RecordError`] with the [`FailurePoint`] it happened at.
#[derive(Debug)]
pub struct LocatedRecordError {
    pub error: RecordError,
    /// Boxed so a `Result` carrying this stays small (clippy::result_large_err).
    pub at: Box<FailurePoint>,
    /// The trace steps of every flow step that passed before the failure,
    /// pruned as the trace would be. Nothing of the step that failed is in
    /// it, even the actions it got through. Held in memory only: a failed
    /// recording writes no trace, and this is not one.
    pub completed: Vec<Step>,
}

impl From<RecordError> for LocatedRecordError {
    fn from(error: RecordError) -> Self {
        Self {
            error,
            at: Box::default(),
            completed: Vec::new(),
        }
    }
}

/// Record with the env-configured model backend, fresh (`old_steps` None)
/// or reusing a previous trace, and say where a failure happened.
pub fn record_located<D: AppDriver>(
    spec: &FlowSpec,
    driver: &mut D,
    out: &Path,
    author: Author,
    old_steps: Option<&[Step]>,
    recording: flowproof_driver::RecordingOptions,
) -> Result<RecordSummary, LocatedRecordError> {
    record_located_guided(spec, driver, out, author, old_steps, recording, None)
}

/// [`record_located`], with what an earlier recording left about the step it
/// stopped at: the model is given it when that step is authored again.
pub fn record_located_guided<D: AppDriver>(
    spec: &FlowSpec,
    driver: &mut D,
    out: &Path,
    author: Author,
    old_steps: Option<&[Step]>,
    recording: flowproof_driver::RecordingOptions,
    guidance: Option<&crate::StepGuidance>,
) -> Result<RecordSummary, LocatedRecordError> {
    let mut client = ConfiguredModel::from_env_result().map_err(RecordError::from)?;
    record_with_reuse_located(
        spec,
        driver,
        out,
        author,
        client.as_mut(),
        old_steps,
        recording,
        guidance,
    )
}

#[allow(clippy::too_many_arguments)] // internal plumbing fn, same shape as record_steps
fn record_with_reuse_located<D: AppDriver, C: ModelClient>(
    spec: &FlowSpec,
    driver: &mut D,
    out: &Path,
    author: Author,
    client: Option<&mut C>,
    old_steps: Option<&[Step]>,
    recording_options: flowproof_driver::RecordingOptions,
    guidance: Option<&crate::StepGuidance>,
) -> Result<RecordSummary, LocatedRecordError> {
    let mut live = LiveSteps::from_env();
    let result = record_steps(
        spec,
        driver,
        out,
        author,
        client,
        old_steps,
        recording_options,
        &mut live,
        guidance,
    );
    result.map_err(|error| {
        let step = live.current.as_ref().map(|(intent, _)| {
            let number = live.finished + 1;
            FailedStep {
                number,
                id: format!("s{number:04}"),
                intent: intent.clone(),
            }
        });
        live.finish("FAIL");
        LocatedRecordError {
            error,
            at: Box::new(FailurePoint {
                step,
                screen: driver.failure_screen(),
            }),
            completed: std::mem::take(&mut live.completed),
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn record_steps<D: AppDriver, C: ModelClient>(
    spec: &FlowSpec,
    driver: &mut D,
    out: &Path,
    author: Author,
    mut client: Option<&mut C>,
    old_steps: Option<&[Step]>,
    recording_options: flowproof_driver::RecordingOptions,
    live: &mut LiveSteps,
    guidance: Option<&crate::StepGuidance>,
) -> Result<RecordSummary, RecordError> {
    // The multi-surface vocabulary parses (so the format is stable and its
    // validation is real) but the engine has not shipped: refuse before
    // launching anything, rather than drive the wrong surface or hand an
    // Multi-surface: steps live in `in:` blocks, and the driver is a
    // surface registry (any other driver's `activate_surface` refuses by
    // name at the first block). Launch happens per surface, at activation.
    let multi = !spec.apps.is_empty();
    let mut reuse = old_steps.map(ReuseCursor::new);
    // `assert_no_secret_leak` selectors, grouped by asserting step. The scan
    // is a whole-run store-guard: it runs on the in-memory corpus BEFORE the
    // trace is minted, so a leak fails the run and NO trace is written. A flow
    // that never uses the feature builds no corpus and behaves byte-for-byte
    // as before.
    let leak_assertions = spec.secret_leak_assertions();
    let scan_secrets = !leak_assertions.is_empty();
    let fingerprint_secrets = resolved_values(spec);
    // Honesty, not a vacuous pass: a flow kind with no readable corpus is
    // refused at execution (the same rule `assert_no_egress` follows), before
    // launching anything, so nothing is minted for a control that cannot be
    // checked. web and api are covered; agent never reaches this recorder.
    if scan_secrets && multi {
        // Which surfaces' output makes up the corpus is undecided design
        // (docs/multi-surface.md) — refused, never a vacuous pass.
        return Err(RecordError::SecretLeak(
            "multi-surface flows have no defined secret-leak corpus yet; assert it in a \
             single-surface flow of the suite"
                .into(),
        ));
    }
    if scan_secrets && !flowproof_trace::secret_scan::has_readable_corpus(spec.app.id()) {
        return Err(RecordError::SecretLeak(
            flowproof_trace::secret_scan::capability_error(spec.app.id()),
        ));
    }
    let target = if multi {
        // Unused: each surface launches from its own target, at activation.
        flowproof_driver::AppTarget {
            command: String::new(),
            window_name: String::new(),
        }
    } else {
        launch_target(spec)?
    };
    // Flow-scoped captures, declared here (rather than beside `steps`
    // below) because the FIRST surface's pre-activation a few lines down
    // needs it too — empty at that point, same as before any step has run.
    let mut captures: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    // The session is an inline mapping by now: a `session: <name>` ref is
    // dereferenced to its identity's inline setup at flow load, so record
    // never sees an unresolved name.
    if let Some(setup) = spec.session.as_ref().and_then(|s| s.inline()) {
        let (cookies, local_storage) = setup.resolved()?;
        driver.stage_session(flowproof_driver::WebSession {
            cookies,
            local_storage,
        })?;
    }
    // Who this flow logs in as. Resolved here and again at every replay, so
    // a `${VAR}` password is never frozen into the recording — and a literal
    // one stays in the spec file, which is the only place it appears.
    if let Some(login) = &spec.login {
        driver.stage_credentials(login.resolved()?)?;
    }
    for (name, surface) in &spec.apps {
        if let Some(login) = &surface.login {
            driver.stage_surface_credentials(name, login.resolved()?)?;
        }
    }
    if !spec.mock.is_empty() {
        driver.stage_mocks(spec.mock.iter().map(web_mock_from_rule).collect())?;
    }
    if let Some(browser) = &recorded_browser(spec) {
        if !browser.is_empty() {
            driver.stage_browser(web_browser_from_setup(browser)?)?;
        }
    }
    if multi {
        // Lazy launch means the FIRST block's surface starts now anyway —
        // activating it here (its block re-activates, an attach) gives env
        // resolution below a real screen to read.
        if let Some(crate::spec::SpecStep::InSurface { block }) = spec.steps.first() {
            driver.activate_surface(&block.surface, &captures)?;
        }
    } else {
        driver
            .launch(&target.command, &target.window_name, LAUNCH_TIMEOUT)
            .map_err(|e| e.masked(&[&spec_templates(spec)]))?;
    }
    let recorded_setup = with_recorded_page_size(recorded_browser(spec), spec, driver);
    // Shape the window BEFORE the first step, so every frame and every
    // visual baseline in this recording sees the same geometry replay will.
    let applied_geometry = match spec.window.as_ref().map(|w| w.config()) {
        Some(config) => match (config.width, config.height) {
            (Some(w), Some(h)) => {
                let position = config.x.zip(config.y);
                let (w, h, x, y) = driver.set_window_geometry(w, h, position)?;
                Some(flowproof_trace::format::WindowGeometry {
                    width: w,
                    height: h,
                    x,
                    y,
                })
            }
            _ => None,
        },
        None => None,
    };
    let (width, height) = driver.screen_size()?;

    // The authoring execution is itself recorded (review surface): frames
    // land in a self-contained bundle keyed by trace_id, referenced from
    // the header. Recording being unavailable never blocks authoring.
    let trace_id = uuid::Uuid::new_v4().to_string();
    let bundle_rel = format!(".flowproof/recordings/{trace_id}");
    let bundle_base = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join(&bundle_rel);
    let mut recorder = recording_options
        .enabled()
        .then(|| {
            flowproof_driver::RunRecorder::with_options(
                &bundle_base,
                spec.redact.clone(),
                recording_options,
            )
            .ok()
        })
        .flatten();

    // Recording PERFORMS the flow once: buttons are really pressed and the
    // assert is checked against the live display, so a trace is only ever
    // written for a flow that actually worked.
    let mut steps = Vec::new();
    // Indices into `steps` whose write the page refused and a later write
    // superseded. Dropped, then the survivors renumbered, just before the
    // trace is written - so a corrected value reaches the trace as the one
    // line a person would have left, not the fumble that got there.
    let mut superseded_steps: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    let mut prior_intents: Vec<String> = Vec::new();
    // The same steps as the model is told of them: each with what it did.
    let mut prior_history: Vec<String> = Vec::new();
    let mut llm_used = false;
    let mut routing = Vec::new();
    // A vision form's field layout, once a typed value has SHOWN it: a
    // field below its label. A `${...}` value cannot be read back (a masked
    // field shows dots), so it follows the layout its form already showed.
    let mut fields_below_labels = false;
    // What a vision surface read before the run of actions the next check
    // follows - see `vacuous_check`.
    let mut before_actions: Option<String> = None;
    let mut actions_since_check = false;
    // What each vision surface read when its latest step began. Carried one
    // step forward, it is what that screen showed before the PREVIOUS step
    // on it ran - see `crate::author::ScreenReadings`. Per surface: in a
    // multi-surface flow the previous step may have run in another window.
    let mut step_start_text: std::collections::HashMap<Option<String>, String> =
        std::collections::HashMap::new();
    // The secret-leak corpus, held in memory for this run only, exactly like a
    // resolved `${VAR}` value: (a) the web surface text read at each step
    // boundary (the same text `page shows` reads, not the page source) and
    // (b) every `assert_api` response body probed. Populated only when the
    // flow asserts `assert_no_secret_leak`.
    let mut secret_corpus: Vec<(String, String)> = Vec::new();
    // `repeat:` and `when:` are expanded HERE, against the live app, into the
    // concrete steps that actually ran - so the trace stays a flat recording.
    // Both keep their condition on every step they produced, so replay reads
    // it again: a `when:` as a guard, the outermost `repeat:` as its loop.
    // `foreach` expands at parse time; it can, because its list is known
    // statically. Ids are per expansion: replay reads each guard once, and
    // re-runs a loop's first recorded pass until its condition holds.
    let mut queue: std::collections::VecDeque<Queued> = spec
        .steps
        .iter()
        .zip(spec_step_numbers(&spec.steps))
        .map(|(s, number)| queued(s, &[], &None, number))
        .collect();
    // Trace steps already stamped with their `spec_step`, and the number the
    // next ones get: whatever the entry being processed writes is its own.
    let mut stamped = 0usize;
    let mut stamp_as: Option<u32> = None;
    let mut guard_ids = 0u32;
    let mut loop_ids = 0u32;
    // The surface the CURRENT step runs on (multi-surface flows): set at
    // each `in:` boundary, stamped into every recorded step, and the app id
    // steps author and record against follows it.
    let mut current_surface: Option<String> = None;
    // First-visit bookkeeping: a surface's `window:` geometry is applied
    // ONCE, at its first block, and what was APPLIED is recorded per
    // surface — a spec that gives only a size still pins the position the
    // window landed on, exactly the single-surface rule.
    let mut configured_surfaces: std::collections::BTreeSet<String> = Default::default();
    let mut surface_geometry: std::collections::BTreeMap<
        String,
        flowproof_trace::format::WindowGeometry,
    > = Default::default();
    let surface_app = |current: &Option<String>| -> String {
        current
            .as_ref()
            .and_then(|name| spec.apps.get(name))
            .map(|s| s.app.id().to_string())
            .unwrap_or_else(|| spec.app.id().to_string())
    };
    while let Some(Queued {
        step: owned_step,
        passes,
        guards,
        repeat: loop_ctx,
        own_loop,
        number,
    }) = queue.pop_front()
    {
        stamp_spec_step(&mut steps, &mut stamped, stamp_as);
        stamp_as = Some(number);
        match &owned_step {
            crate::spec::SpecStep::When { when } => {
                let app = surface_app(&current_surface);
                if condition_holds(driver, &app, &when.when)? {
                    guard_ids += 1;
                    let mut inner_guards = guards.clone();
                    inner_guards.extend(guard_for(&app, &when.when, guard_ids));
                    for (i, inner) in when.steps.iter().enumerate() {
                        queue.insert(i, queued(inner, &inner_guards, &loop_ctx, number));
                    }
                }
                continue;
            }
            crate::spec::SpecStep::Repeat { repeat } => {
                // One pass is queued at a time, with the loop re-queued
                // behind it, so the condition is re-read against the app
                // AFTER each pass rather than against a stale reading.
                let app = surface_app(&current_surface);
                if condition_holds(driver, &app, &repeat.until)? {
                    continue;
                }
                if passes >= repeat.max {
                    return Err(RecordError::AssertMismatch {
                        intent: owned_step.intent().to_string(),
                        expected: format!(
                            "`{}` to hold within {} passes",
                            repeat.until, repeat.max
                        ),
                        actual: format!(
                            "it never did. The bound is the author saying what they believe \
                             about the application - if {} passes is genuinely too few, raise \
                             it; if the condition can never hold, the loop is not the bug",
                            repeat.max
                        ),
                    });
                }
                let own = own_loop.unwrap_or_else(|| {
                    loop_ids += 1;
                    loop_ids
                });
                // Only the outermost `repeat:` carries its condition into the
                // trace; a nested one is settled here, inside the outer body.
                let body_loop = match &loop_ctx {
                    Some(outer) => Some(outer.clone()),
                    None => repeat_for(&app, &repeat.until, own, repeat.max, passes + 1),
                };
                let mut at = 0;
                for inner in &repeat.steps {
                    queue.insert(at, queued(inner, &guards, &body_loop, number));
                    at += 1;
                }
                queue.insert(
                    at,
                    Queued {
                        step: owned_step.clone(),
                        passes: passes + 1,
                        guards: guards.clone(),
                        repeat: loop_ctx.clone(),
                        own_loop: Some(own),
                        number,
                    },
                );
                continue;
            }
            // The block boundary: activate the surface (lazy launch on its
            // first visit, re-foreground after), then queue the block's
            // steps. On a single-surface driver `activate_surface` refuses
            // by name — a smuggled block can never reach the model as
            // prose intent.
            crate::spec::SpecStep::InSurface { block } => {
                driver.activate_surface(&block.surface, &captures)?;
                if configured_surfaces.insert(block.surface.clone()) {
                    let config = spec
                        .apps
                        .get(&block.surface)
                        .and_then(|s| s.window.as_ref())
                        .map(crate::spec::WindowSpec::config);
                    if let Some((w, h)) = config.as_ref().and_then(|c| c.width.zip(c.height)) {
                        let position = config.as_ref().and_then(|c| c.x.zip(c.y));
                        let (w, h, x, y) = driver.set_window_geometry(w, h, position)?;
                        surface_geometry.insert(
                            block.surface.clone(),
                            flowproof_trace::format::WindowGeometry {
                                width: w,
                                height: h,
                                x,
                                y,
                            },
                        );
                    }
                }
                current_surface = Some(block.surface.clone());
                if spec.apps[&block.surface].app.id() == "agent" {
                    let raw_steps = serde_json::to_value(&block.steps).map_err(|e| {
                        RecordError::Driver(flowproof_driver::DriverError::Uia(e.to_string()))
                    })?;
                    let cassette = driver.agent_segment(&raw_steps, None, &captures)?;
                    steps.push(flowproof_trace::Step {
                        id: format!("s{:04}", steps.len() + 1),
                        intent: format!("Run agent {}", block.surface),
                        surface: current_surface.clone(),
                        action: Action::AgentRun(flowproof_trace::format::AgentRunParams {
                            steps: raw_steps,
                            cassette,
                        }),
                        selectors: Vec::new(),
                        sync: flowproof_trace::format::Sync {
                            pre: Vec::new(),
                            post: Vec::new(),
                        },
                        artifacts: Default::default(),
                        guards: guards.clone(),
                        repeat: loop_ctx.clone(),
                        observed: None,
                        spec_step: None,
                    });
                    continue;
                }
                for (i, inner) in block.steps.iter().enumerate() {
                    queue.insert(i, queued(inner, &guards, &loop_ctx, number + i as u32));
                }
                continue;
            }
            _ => {}
        }
        let spec_step = &owned_step;
        let intent = spec_step.intent().to_string();
        live.start(&intent);
        let step_app = surface_app(&current_surface);
        let is_check = matches!(spec_step, crate::spec::SpecStep::Assert { .. });
        if step_app == "vision" && !is_check && !actions_since_check {
            before_actions = driver.surface_text().ok();
        }
        actions_since_check = !is_check;
        let start_text = (step_app == "vision")
            .then(|| driver.surface_text().ok())
            .flatten()
            .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "));
        // The first step on a screen is weighed against the screen as it
        // starts: everything on it predates the flow.
        let before_previous = match &start_text {
            Some(now) => step_start_text
                .insert(current_surface.clone(), now.clone())
                .map(|before| (before, false))
                .or_else(|| Some((now.clone(), true))),
            None => None,
        };
        let readings = start_text.as_deref().zip(before_previous.as_ref()).map(
            |(now, (before, first_step))| crate::author::ScreenReadings {
                before_previous: before,
                now,
                first_step: *first_step,
            },
        );
        let mut capture_names: Vec<String> = captures.keys().cloned().collect();
        capture_names.sort();
        let authored = author_actions(
            spec,
            &step_app,
            driver,
            author,
            &mut client,
            &prior_intents,
            &prior_history,
            &capture_names,
            spec_step,
            &mut llm_used,
            &mut reuse,
            readings,
            guidance,
        )
        .map_err(|err| match err {
            // An empty blank page reads as a broken one to the model.
            RecordError::Agent(crate::AgentError::PreviousStepIncomplete { .. })
                if target.command == BLANK_START
                    && driver.current_url().is_ok_and(|url| url == BLANK_START) =>
            {
                RecordError::BlankStart {
                    intent: intent.clone(),
                }
            }
            other => other,
        })?;
        routing.push(StepAuthoringDiagnostic {
            step: routing.len() + 1,
            intent: intent.clone(),
            route: authored.route,
            warning: made_up_warning(
                &intent,
                &authored,
                authored.warning.clone().or_else(|| {
                    is_check
                        .then(|| {
                            self_matching_check(&intent, &authored.actions).or_else(|| {
                                vacuous_check(&intent, &authored.actions, before_actions.as_deref())
                            })
                        })
                        .flatten()
                }),
            ),
        });
        prior_intents.push(intent);
        // A plan, not a list: when the page changes under it, the remainder
        // is re-authored against the screen as it now is. Rules-authored and
        // reused steps keep the old straight-line behaviour, which is what
        // their existing tests pin.
        // A failed check must stay failed, not replan into actions that change
        // the page or a weaker assertion that happens to pass.
        let closed_loop = authored.route == StepAuthoringRoute::Llm
            && client.is_some()
            && !matches!(spec_step, crate::spec::SpecStep::Assert { .. });
        // `intent` is moved into `prior_intents` above; the cursor needs its
        // own copy to name the step in a continuation prompt.
        let step_intent = spec_step.intent().to_string();
        // Pushed now, as `prior_intents` is, so a step that ends early is
        // still listed; filled in with what it did once it finishes.
        prior_history.push(step_intent.clone());
        let mut plan = keys_typed_as_text(authored.actions, step_app == "vision");
        let mut executed_summaries: Vec<String> = Vec::new();
        let mut replans = 0u32;
        // The model said the rest of this step lives on a screen that did not
        // exist yet when it was authored.
        let mut pending_continuation = authored.continues;
        let mut refused_keys: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        // A targeted write's (index into `steps`, target token), so a value
        // the page later refuses can be traced back to the step that typed it.
        let mut typed_at: Vec<(usize, String)> = Vec::new();
        // Indices of actions that could have OBSERVED a field's intermediate
        // value: captures and asserts read the page at record time, and a
        // click can run any script and land anywhere. A refused write is only
        // pruned when none of these sit between it and the value that stuck -
        // otherwise what the observer saw depended on the fumble, and a trace
        // without the fumble would replay a different observation than the
        // one recording verified. Targeted writes to OTHER fields are not
        // observers: they state their own field's value and read nothing.
        let mut observers: Vec<usize> = Vec::new();
        // Field tokens the rejected-form guard saw refused this step. The
        // superseded writes to them are dropped before the trace is minted.
        let mut superseded: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        // Set when a type queued the pick of its own suggestion (see the
        // TypeText arm); that click is the correction a red field asks for,
        // not a walk away from it.
        let mut suggestion_next = false;
        // A step whose remainder lives on a later screen is authored in
        // installments: perform what could be grounded here, let the page
        // change, then ask for the rest against what it became. Bounded by
        // the same budget as any other replan.
        loop {
            let Some(action) = plan.pop_front() else {
                // A step that has already needed a second look ends only on
                // the model's own `step_complete`: a continuation reply that
                // simply stops is not proof the intent was reached. A retried
                // "Send code" that ended a login step on a page still saying
                // "Sending…" recorded green and never signed in.
                if !pending_continuation && (replans == 0 || replans >= MAX_STEP_REPLANS) {
                    break;
                }
                // The model said the rest of this step lives on a screen it
                // could not see yet, and the budget for looking is spent.
                // Recording the step as complete here would write down a step
                // the model itself said was unfinished, and a trace short of
                // actions replays green for ever while asserting less than it
                // claims to. Refuse, and name what was promised.
                if replans >= MAX_STEP_REPLANS {
                    return Err(RecordError::AssertMismatch {
                        intent: spec_step.intent().to_string(),
                        expected: "the step to finish within                                    its continuations"
                            .to_string(),
                        actual: format!(
                            "it still had more to do after {MAX_STEP_REPLANS} of them;                              the last reply asked for another screen"
                        ),
                    });
                }
                // Not cleared here: the reply this replan returns says
                // whether a screen after this one still holds part of the
                // step, and every call site sets it from that answer.
                replans += 1;
                match replan_remainder(
                    spec,
                    &step_app,
                    driver,
                    &mut client,
                    &prior_history,
                    &capture_names,
                    &step_intent,
                    &executed_summaries,
                    "those actions ran and the screen has changed. Author the rest of \
                     the step against it, or reply step_complete if nothing remains",
                    guidance,
                )? {
                    None => break,
                    Some((rest, continues)) => {
                        pending_continuation = continues;
                        plan = keys_typed_as_text(rest, step_app == "vision");
                        continue;
                    }
                }
            };
            let picking_suggestion = std::mem::take(&mut suggestion_next);
            // With no `url:`, a relative `Go to /path` (a model often
            // shortens an address on the site it can see) resolves against
            // the page the flow is on, and is recorded in full: replay
            // starts blank too, with no origin of its own.
            let action = match action {
                ResolvedAction::Navigate { path }
                    if target.command == BLANK_START && !names_an_address(&path) =>
                {
                    match driver.current_url().ok().filter(|url| url.contains("://")) {
                        Some(current) => ResolvedAction::Navigate {
                            path: flowproof_driver::absolute_url(&path, &current),
                        },
                        None => {
                            return Err(RecordError::BlankStart {
                                intent: spec_step.intent().to_string(),
                            })
                        }
                    }
                }
                other => other,
            };
            // A multi-surface baseline's IDENTITY names its surface —
            // stored and compared as `<name>@<surface>.png` — so two
            // blocks may reuse a spec name and a `gui` baseline can never
            // be compared against a `portal` frame. Qualified once, here:
            // minting, the trace, and replay all follow.
            let action = match action {
                ResolvedAction::AssertScreenshot {
                    name,
                    masks,
                    threshold,
                } if current_surface.is_some() => ResolvedAction::AssertScreenshot {
                    name: format!(
                        "{name}@{}",
                        current_surface.as_deref().expect("guarded above")
                    ),
                    masks,
                    threshold,
                },
                other => other,
            };
            let step_id = format!("s{:04}", steps.len() + 1);
            if let Some(rec) = recorder.as_mut() {
                rec.step_started(driver, &step_id);
            }
            let selector = action_selector(&action);
            // A click on a label whose field a terminal draws under it is a
            // click into that field (#846). The model has no other name for
            // a field without text of its own, and live it clicked the label
            // itself: the cursor sat on protected text, the value typed next
            // went nowhere. The click goes into the field, as a plain click
            // at its first character, and is recorded `below` so replay
            // clicks there too.
            let into_field_below = step_app == "vision"
                && matches!(
                    action,
                    ResolvedAction::Press { .. } | ResolvedAction::ClickAt { .. }
                )
                && match selector.as_ref() {
                    Some(s) if s.relation.is_none() => driver.field_below_label(s)?,
                    _ => false,
                };
            let (action, selector) = if into_field_below {
                let action = match action {
                    ResolvedAction::ClickAt { target, .. } => ResolvedAction::Press {
                        label: selector
                            .as_ref()
                            .and_then(|s| s.name.clone())
                            .unwrap_or_default(),
                        target,
                        dialog: None,
                    },
                    other => other,
                };
                let selector = selector.map(|s| s.with_relation(Some("below".into())));
                (action, selector)
            } else {
                (action, selector)
            };
            fields_below_labels |= into_field_below;
            // Set when a vision field took its value BELOW its label rather
            // than beside it; stamped into the step's selector below.
            let mut landed_below = into_field_below;
            // Assertions do their own waiting (an element may legitimately
            // not exist yet — a toast — or be expected to be gone); every
            // other targeted action requires its element up front.
            let is_assert = matches!(
                &action,
                ResolvedAction::AssertText { .. }
                    | ResolvedAction::AssertPresence { .. }
                    | ResolvedAction::AssertEnabled { .. }
                    | ResolvedAction::AssertAttribute { .. }
                    | ResolvedAction::AssertStyle { .. }
                    | ResolvedAction::AssertCount { .. }
                    | ResolvedAction::AssertChecked { .. }
                    | ResolvedAction::AssertCaptured { .. }
            );
            // A COUNTING capture asks "how many", which is a question with
            // a valid answer of none. The generic precheck would answer it
            // with `ElementNotFound` - true, but it names a selector rather
            // than the step that means zero, and this reading has its own
            // account of why zero is refused. A TEXT capture keeps the
            // precheck: it must read some element.
            let is_counting_capture =
                matches!(&action, ResolvedAction::Capture { count: true, .. });
            if !is_assert && !is_counting_capture {
                if let Some(selector) = &selector {
                    // Existence is a pure read of what a driver can see; a
                    // pixels-only driver sees one window of the page, so it
                    // brings the target into view first - as replay's wait
                    // does. Without it, every off-screen vision target the
                    // grammar authored was "not found" before the driver
                    // looked (plan 15). A no-op for every other driver.
                    driver.reveal(selector)?;
                    if !driver.element_exists(selector)? {
                        let refusal = format!(
                            "click on {selector} - that element is not on the current screen"
                        );
                        if closed_loop
                            && replans < MAX_STEP_REPLANS
                            && refused_keys.insert(format!("missing:{selector}"))
                        {
                            replans += 1;
                            match replan_remainder(
                                spec,
                                &step_app,
                                driver,
                                &mut client,
                                &prior_history,
                                &capture_names,
                                &step_intent,
                                &executed_summaries,
                                &refusal,
                                guidance,
                            )? {
                                None => break,
                                Some((rest, continues)) => {
                                    pending_continuation = continues;
                                    plan = keys_typed_as_text(rest, step_app == "vision");
                                    continue;
                                }
                            }
                        }
                        if target.command == BLANK_START
                            && driver.current_url().is_ok_and(|url| url == BLANK_START)
                        {
                            return Err(RecordError::BlankStart {
                                intent: spec_step.intent().to_string(),
                            });
                        }
                        return Err(RecordError::ElementNotFound {
                            intent: spec_step.intent().to_string(),
                            selector: selector.to_string(),
                            hint: ocr_symbol_hint(driver, selector)?,
                        });
                    }
                }
            }
            // Do not walk away from a form the page has just rejected.
            //
            // The authoring scene was captured BEFORE this step typed
            // anything, so it could not know which values validation would
            // refuse. It knows now, and only until the click lands: the
            // wizard advances regardless, leaving the section flagged behind
            // it and the offending field on a screen nothing will inventory
            // again. This is the last moment it is repairable.
            if closed_loop && !picking_suggestion && matches!(action, ResolvedAction::Press { .. })
            {
                let rejected = rejected_fields(driver)?;
                if !rejected.is_empty() {
                    let descriptors: Vec<&str> =
                        rejected.iter().map(|f| f.descriptor.as_str()).collect();
                    // One correction per distinct set of rejected fields. The
                    // click is not held back here: the refusal asks for it to
                    // be re-authored, so the remainder carries it back, and a
                    // copy kept locally would either be discarded by that
                    // remainder or performed twice on top of it.
                    if replans < MAX_STEP_REPLANS
                        && refused_keys.insert(format!("rejected:{}", descriptors.join(",")))
                    {
                        // The writes that produced these red fields are already
                        // in `steps`, and the correction is about to overwrite
                        // them on the page. A trace records what the page
                        // ACCEPTED, not the journey to it - the same reason an
                        // occluded click or a walk-away from a rejected form is
                        // never written. Mark these fields so the superseded
                        // writes to them are dropped before the trace is
                        // minted, leaving only the value that stuck.
                        for field in &rejected {
                            superseded.insert(field.token.clone());
                        }
                        replans += 1;
                        match replan_remainder(
                            spec,
                            &step_app,
                            driver,
                            &mut client,
                            &prior_history,
                            &capture_names,
                            &step_intent,
                            &executed_summaries,
                            &format!(
                                "the page REJECTED these values, each with the rule it \
                                 enforced: {}. Correct them - obeying those rules - and then \
                                 repeat the action that leaves this screen",
                                descriptors.join("; ")
                            ),
                            guidance,
                        )? {
                            None => break,
                            Some((rest, continues)) => {
                                pending_continuation = continues;
                                plan = keys_typed_as_text(rest, step_app == "vision");
                                continue;
                            }
                        }
                    }
                    // The correction did not take, or the budget is gone.
                    // Clicking now is the single outcome this guard exists to
                    // prevent, and reaching it this way is worse than never
                    // having looked: the recorder SAW the rejection, asked for
                    // a correction, watched the same fields come back red, and
                    // would then write the click into the trace as a success
                    // the page refused to give. So it refuses instead, and
                    // names the fields that stayed wrong.
                    return Err(RecordError::AssertMismatch {
                        intent: spec_step.intent().to_string(),
                        expected: "the page to accept these values before the step leaves \
                                   this screen"
                            .to_string(),
                        actual: format!(
                            "it still rejects {}. The click was not recorded, because a \
                             click that walks away from a rejected form records a success \
                             the page refused to give",
                            descriptors.join("; ")
                        ),
                    });
                }
            }
            let targeted = || selector.as_ref().expect("targeted action has a selector");
            // A click whose only job is to reveal the step's next target -
            // reopening a menu that closed while the model was authoring.
            // Noted now, while that target still cannot be clicked; whether
            // the click revealed it is known once it has run.
            let reveals = match (&action, plan.front()) {
                (ResolvedAction::Press { .. }, Some(next)) => action_selector(next)
                    .filter(|next_selector| {
                        matches!(driver.element_exists(next_selector), Ok(true))
                            && matches!(driver.element_reachable(next_selector), Ok(Some(false)))
                    })
                    .map(|next_selector| (next_selector, next.clone())),
                _ => None,
            };
            // What the target is, read BEFORE the action runs (#910). A click
            // that submits or navigates takes its own target off the page, so
            // a read afterwards finds nothing - and those clicks are the ones
            // exporters most need to type. The a11y hint and the native id
            // have the exact same problem - a `<button>Login</button>` that
            // submits a form was leaving no a11y/native rung either - so all
            // three reads move to before the action, best-effort throughout,
            // with a post-action read kept as a fallback for the case the
            // target only appeared while the action waited for it.
            let (observed_before, a11y_before, native_before) = match action_selector(&action) {
                Some(uia) => (
                    driver.fingerprint(&uia).ok().flatten(),
                    driver.a11y_hint(&uia).ok().flatten(),
                    driver.native_hint(&uia).ok().flatten(),
                ),
                None => (None, None, None),
            };
            // A folded-in dialog is armed BEFORE the trigger dispatches: a JS
            // dialog blocks JS synchronously, so the one-shot handler must be
            // in place before the click opens it. The `${VAR}` in a prompt
            // reply resolves here, exactly like TypeText.
            // Where a page check found its text, once it holds (#906).
            let mut found_in: Option<flowproof_trace::format::FoundIn> = None;
            // What a dropdown read as once this step had picked from it.
            // Only asked of a target that may be one: a fingerprint naming
            // another kind of control settles it without a read.
            let mut selected_options: Vec<String> = Vec::new();
            let may_be_dropdown = observed_before
                .as_ref()
                .and_then(|seen| seen.kind.as_deref())
                .is_none_or(|kind| kind == "select");
            let armed_dialog = crate::rules::action_dialog(&action).cloned();
            if let Some(dialog) = &armed_dialog {
                driver.arm_dialog(crate::rules::dialog_arm(dialog)?)?;
            }
            match &action {
                ResolvedAction::Drag { onto, .. } => {
                    let to = target_selector(onto).ok_or_else(|| RecordError::AssertMismatch {
                        intent: spec_step.intent().to_string(),
                        expected: "the drop target to resolve to an element".to_string(),
                        actual: "it names nothing that can be dropped onto".to_string(),
                    })?;
                    if let Some(rec) = recorder.as_mut() {
                        rec.pointer_event(driver, targeted(), 50.0, 50.0);
                    }
                    driver.drag(targeted(), &to)?;
                    if let Some(rec) = recorder.as_mut() {
                        rec.pointer_event(driver, &to, 50.0, 50.0);
                    }
                }
                ResolvedAction::Press { .. } => {
                    // Replay refuses to click an element another element
                    // would receive the click for; recording did not, and
                    // that asymmetry is the worst way round. The click
                    // landed on the occluder, the page did not react, and
                    // the step was written into the trace as a success - a
                    // recording that cannot replay, made by the tool whose
                    // job is to notice exactly that. Same predicate AND the
                    // same waiting as replay's actionability gate, so the two
                    // agree by construction; `None` means the surface cannot
                    // tell, which is satisfied.
                    let started = std::time::Instant::now();
                    let clear = wait_until_receives_events(
                        || driver.element_receives_events(targeted()),
                        || std::thread::sleep(ASSERT_POLL_INTERVAL),
                        || started.elapsed(),
                        occlusion_budget(),
                    )?;
                    if !clear {
                        let selector = targeted().to_string();
                        // Name what is in the way. Without it a model can only
                        // guess "an overlay - press Escape and retry", which is
                        // the same refused click again.
                        let refusal = match driver.occluding_element(targeted())? {
                            Some(occluder) => format!(
                                "click on {selector} - a {occluder} would receive that click \
                                 instead, and it stayed that way for the whole wait"
                            ),
                            None => format!(
                                "click on {selector} - another element would receive that click, \
                                 and it stayed that way for the whole wait"
                            ),
                        };
                        if closed_loop
                            && replans < MAX_STEP_REPLANS
                            && refused_keys.insert(format!("occluded:{selector}"))
                        {
                            replans += 1;
                            match replan_remainder(
                                spec,
                                &step_app,
                                driver,
                                &mut client,
                                &prior_history,
                                &capture_names,
                                &step_intent,
                                &executed_summaries,
                                &refusal,
                                guidance,
                            )? {
                                None => break,
                                Some((rest, continues)) => {
                                    pending_continuation = continues;
                                    plan = keys_typed_as_text(rest, step_app == "vision");
                                    continue;
                                }
                            }
                        }
                        return Err(RecordError::AssertMismatch {
                            intent: spec_step.intent().to_string(),
                            expected: "the click to reach the element".to_string(),
                            actual: "another element would receive it. The click was not \
                                     recorded, because a click that lands on an occluder \
                                     records a success the page never saw"
                                .to_string(),
                        });
                    }
                    if let Some(rec) = recorder.as_mut() {
                        rec.pointer_event(driver, targeted(), 50.0, 50.0);
                    }
                    driver.invoke(targeted())?
                }
                ResolvedAction::ClickAt { x_pct, y_pct, .. } => {
                    if let Some(rec) = recorder.as_mut() {
                        rec.pointer_event(driver, targeted(), *x_pct, *y_pct);
                    }
                    driver.click_at(targeted(), *x_pct, *y_pct)?;
                }
                ResolvedAction::SelectOptions { values, .. } => {
                    // One commit for the whole set. A missing option fails
                    // the step in the driver, before anything is selected.
                    driver.select_options(targeted(), values)?;
                    // Only for options the flow names outright (see TypeText).
                    if !values.iter().any(|v| v.contains("${")) {
                        selected_options =
                            selected_options_seen(driver, targeted(), &fingerprint_secrets);
                    }
                }
                ResolvedAction::TypeText { text, .. } => {
                    // `${captured.x}` and `${VAR}` both resolve at the moment
                    // of typing, in one pass, so a captured value is never
                    // read for references; the trace only ever stores the
                    // reference (see step_for).
                    let value = match flowproof_trace::captures::resolve(text, &captures) {
                        Ok(value) => value,
                        Err(flowproof_trace::captures::Unresolved::Capture(reason)) => {
                            return Err(RecordError::AssertMismatch {
                                intent: spec_step.intent().to_string(),
                                expected: "a remembered capture to type".to_string(),
                                actual: reason,
                            })
                        }
                        Err(flowproof_trace::captures::Unresolved::Secret(missing)) => {
                            return Err(missing.into())
                        }
                    };
                    // A value from a `${VAR}` reference is not read back: a
                    // masked password field never shows what was typed.
                    let referenced = flowproof_trace::secret::has_refs(text);
                    // Plan 15, finding 14: a vision field types beside its
                    // label (the SAP GUI layout), but most web forms put the
                    // label ABOVE the box. A referenced value follows the
                    // layout its form already showed; any other value tries
                    // beside, then below, and the trace records whichever the
                    // screen showed worked - an observation, not a guess, and
                    // replay follows the recorded relation exactly.
                    let unplaced = step_app == "vision" && targeted().relation.is_none();
                    let below = || targeted().clone().with_relation(Some("below".into()));
                    // A field the screen draws under its label is typed into
                    // there first, and recorded so (#846): typing beside the
                    // label first puts the keystrokes on a terminal's
                    // protected text, and a trace stamped with the default
                    // right_of sent replay there too.
                    landed_below = unplaced
                        && ((referenced && fields_below_labels)
                            || driver.field_below_label(targeted())?);
                    fields_below_labels |= landed_below;
                    if landed_below {
                        driver.type_text(&below(), &value)?;
                    } else {
                        driver.type_text(targeted(), &value)?;
                    }
                    let mut arrived = if referenced {
                        None
                    } else {
                        driver.typed_value_arrived(&value)?
                    };
                    if arrived == Some(false) && unplaced {
                        driver.type_text(&below(), &value)?;
                        arrived = driver.typed_value_arrived(&value)?;
                        landed_below = arrived == Some(true);
                        fields_below_labels |= landed_below;
                    }
                    if arrived == Some(false) {
                        return Err(RecordError::AssertMismatch {
                            intent: spec_step.intent().to_string(),
                            expected: format!("'{value}' to appear in the field"),
                            actual: "it never appeared on screen - the click missed the field, or the keystrokes went to something else".to_string(),
                        });
                    }
                    // A dropdown takes the option by its value or the start
                    // of its text as readily as by its whole text; note what
                    // the chosen option reads as, now, before a later step
                    // changes it. Never for a value that came from a `${VAR}`
                    // or a capture: the option's text is that value under
                    // its other name, and the trace stores only the reference.
                    if value == *text && may_be_dropdown {
                        selected_options =
                            selected_options_seen(driver, targeted(), &fingerprint_secrets);
                    }
                    // An autocomplete that only takes a value picked from its
                    // list (Stadtwerke Flensburg's postcode and street) left
                    // the list open over the next button and the house
                    // number disabled: typed, never picked. The pick is
                    // clicked as its own step, so the trace says it and
                    // replay is a plain type and a plain click - traces
                    // recorded before this replay exactly as they did. A
                    // `${...}` value is never written as a click target. A
                    // probe that cannot read the field (replaced after the
                    // keystrokes) picks nothing; the type itself succeeded.
                    if !referenced {
                        if let Ok(Some(label)) = driver.typed_suggestion(targeted(), &value) {
                            let planned = matches!(
                                plan.front(),
                                Some(ResolvedAction::Press { target: Target::Text(next), .. })
                                    if next.eq_ignore_ascii_case(&label)
                            );
                            if !planned {
                                plan.push_front(ResolvedAction::Press {
                                    target: Target::Text(label.clone()),
                                    label,
                                    dialog: None,
                                });
                                suggestion_next = true;
                            }
                        }
                    }
                }
                ResolvedAction::TypeFocused { text } => {
                    let value = flowproof_trace::secret::resolve_refs(text)?;
                    driver.type_focused(&value)?;
                    if !text.contains("${") && driver.typed_value_arrived(&value)? == Some(false) {
                        return Err(RecordError::AssertMismatch {
                            intent: spec_step.intent().to_string(),
                            expected: format!("'{value}' to appear where it was typed"),
                            actual: "it never appeared on screen - nothing had focus, or the keystrokes went to something else".to_string(),
                        });
                    }
                }
                ResolvedAction::Clear { .. } => {
                    // A field below its label is cleared below it too. Live, a
                    // Clear on the field just typed into below `Describe:` acted
                    // beside the label, deleted nothing, and the old value
                    // stayed (plan 15). The layout the form has shown applies,
                    // and is recorded so replay clears the same place.
                    landed_below = step_app == "vision"
                        && targeted().relation.is_none()
                        && (fields_below_labels || driver.field_below_label(targeted())?);
                    if landed_below {
                        driver
                            .clear_text(&targeted().clone().with_relation(Some("below".into())))?
                    } else {
                        driver.clear_text(targeted())?
                    }
                }
                ResolvedAction::SetChecked { checked, .. } => {
                    driver.set_checked(targeted(), *checked)?
                }
                ResolvedAction::Capture { name, count, .. } => {
                    let value = if *count {
                        let found = flowproof_driver::count_matching(
                            driver,
                            targeted(),
                            flowproof_driver::COUNT_DIAGNOSTIC_CAP,
                        )?;
                        // Zero FAILS rather than remembering "0". A
                        // selector typo matches nothing, and so does an
                        // empty table - and a capture that answered `0` to
                        // both would type a confident wrong number into the
                        // app. The step that MEANS zero is an assertion,
                        // and the error says so.
                        if found == 0 {
                            return Err(RecordError::AssertMismatch {
                                intent: spec_step.intent().to_string(),
                                expected: "at least one matching element to count".to_string(),
                                actual: "nothing matched, so the count would be a guess - \
                                         to assert emptiness write 'assert: the \"<target>\" \
                                         appears 0 times'"
                                    .to_string(),
                            });
                        }
                        found.to_string()
                    } else {
                        driver.read_text(targeted())?
                    };
                    captures.insert(name.clone(), value);
                }
                // No `targeted()` call — a download has no on-screen
                // selector to wait actionable, exactly like `Reload`/
                // `Navigate` above.
                ResolvedAction::CaptureDownload { name, timeout_ms } => {
                    let path = driver.wait_for_download(Duration::from_millis(*timeout_ms))?;
                    captures.insert(name.clone(), path.display().to_string());
                }
                ResolvedAction::AssertCaptured {
                    name,
                    offset,
                    timeout_ms,
                    ..
                } => assertions::captured(
                    driver,
                    targeted(),
                    name,
                    *offset,
                    *timeout_ms,
                    &captures,
                    &spec_step.intent(),
                )?,
                ResolvedAction::Upload { path, .. } => {
                    driver.set_files(targeted(), std::slice::from_ref(path))?
                }
                ResolvedAction::ContextClick { .. } => {
                    if let Some(rec) = recorder.as_mut() {
                        rec.pointer_event(driver, targeted(), 50.0, 50.0);
                    }
                    driver.context_click(targeted())?
                }
                ResolvedAction::DoubleClick { .. } => {
                    if let Some(rec) = recorder.as_mut() {
                        rec.pointer_event(driver, targeted(), 50.0, 50.0);
                    }
                    driver.double_click(targeted())?
                }
                ResolvedAction::Hover { .. } => {
                    if let Some(rec) = recorder.as_mut() {
                        rec.pointer_event(driver, targeted(), 50.0, 50.0);
                    }
                    driver.hover(targeted())?
                }
                ResolvedAction::AssertScreenshot { name, masks, .. } => {
                    // Recording MINTS the masked baseline — re-record (or
                    // `record --reuse`) is the update path.
                    mint_baseline(driver, out, name, masks)?;
                }
                ResolvedAction::AssertSql {
                    connection,
                    query,
                    equals,
                    timeout_ms,
                } => {
                    let probe = flowproof_driver::oob::OobProbe::Sql {
                        connection: connection.clone(),
                        query: flowproof_trace::secret::resolve_refs(query)?,
                        equals: match equals {
                            Some(e) => Some(flowproof_trace::secret::resolve_refs(e)?),
                            None => None,
                        },
                    };
                    let templates = [query.as_str(), equals.as_deref().unwrap_or_default()];
                    poll_oob(&probe, *timeout_ms, &spec_step.intent(), &templates)?;
                }
                ResolvedAction::AssertApi {
                    count,
                    count_at_least,
                    retry,
                    method,
                    url,
                    headers,
                    body,
                    status,
                    body_contains,
                    body_json,
                    equals,
                    header,
                    header_equals,
                    header_contains,
                    capture,
                    timeout_ms,
                } => {
                    // Resolved like `equals` above: the trace keeps the raw
                    // ${VAR}; only the live probe sees values — including
                    // header tokens and body string leaves. Earlier captures
                    // resolve in the same pass, as `TypeText` does, so a
                    // captured value is never read for references.
                    let unresolved = |e: flowproof_trace::captures::Unresolved| match e {
                        flowproof_trace::captures::Unresolved::Capture(reason) => {
                            RecordError::AssertMismatch {
                                intent: spec_step.intent().to_string(),
                                expected: "a remembered capture in the request".to_string(),
                                actual: reason,
                            }
                        }
                        flowproof_trace::captures::Unresolved::Secret(missing) => missing.into(),
                    };
                    let probe = flowproof_driver::oob::OobProbe::Api {
                        count: array_count(*count, *count_at_least),
                        retry: *retry,
                        method: method.clone(),
                        url: flowproof_trace::captures::resolve(url, &captures)
                            .map_err(unresolved)?,
                        body: match body {
                            Some(b) => Some(
                                flowproof_trace::captures::resolve_json(b, &captures)
                                    .map_err(unresolved)?,
                            ),
                            None => None,
                        },
                        headers: headers
                            .iter()
                            .map(|(k, v)| {
                                let v = flowproof_trace::captures::resolve(v, &captures)
                                    .map_err(unresolved)?;
                                Ok((k.clone(), v))
                            })
                            .collect::<Result<_, RecordError>>()?,
                        status: *status,
                        body_contains: match body_contains {
                            Some(needle) => {
                                let resolved = flowproof_trace::secret::resolve_refs(needle)?;
                                refuse_blank(&spec_step.intent(), needle, &resolved)?;
                                Some(resolved)
                            }
                            None => None,
                        },
                        body_json: body_json.clone(),
                        // A `${VAR}` in `equals` resolves here at probe time,
                        // exactly like `body_contains`: only the ref travels.
                        equals: match equals {
                            Some(serde_json::Value::String(s)) => Some(serde_json::Value::String(
                                flowproof_trace::secret::resolve_refs(s)?,
                            )),
                            Some(other) => Some(other.clone()),
                            None => None,
                        },
                        // The header name is literal; a `${VAR}` in the value
                        // predicate resolves here, exactly like `body_contains`.
                        header: header.clone(),
                        header_equals: match header_equals {
                            Some(want) => Some(flowproof_trace::secret::resolve_refs(want)?),
                            None => None,
                        },
                        header_contains: match header_contains {
                            Some(want) => {
                                let resolved = flowproof_trace::secret::resolve_refs(want)?;
                                refuse_blank(&spec_step.intent(), want, &resolved)?;
                                Some(resolved)
                            }
                            None => None,
                        },
                    };
                    let body_text = body.as_ref().map(|b| b.to_string()).unwrap_or_default();
                    let equals_text = equals.as_ref().map(|e| e.to_string()).unwrap_or_default();
                    let mut templates =
                        vec![url.as_str(), body_text.as_str(), equals_text.as_str()];
                    templates.extend(headers.values().map(String::as_str));
                    templates.extend(
                        [body_contains, header_equals, header_contains]
                            .into_iter()
                            .filter_map(|t| t.as_deref()),
                    );
                    let body = poll_oob(&probe, *timeout_ms, &spec_step.intent(), &templates)?;
                    // Kept values join this run's captures, in memory only.
                    let kept = flowproof_driver::oob::capture_json(
                        body.as_deref().unwrap_or_default(),
                        capture,
                    )
                    .map_err(|reason| RecordError::AssertMismatch {
                        intent: spec_step.intent().to_string(),
                        expected: "a value at each capture path".to_string(),
                        actual: reason,
                    })?;
                    captures.extend(kept);
                    // The response body joins the corpus a secret-leak scan
                    // reads. Held in memory, never written to the trace.
                    if scan_secrets {
                        if let Some(text) = body {
                            secret_corpus.push(("an assert_api response body".to_string(), text));
                        }
                    }
                }
                ResolvedAction::AssertSpreadsheet {
                    path,
                    sheet,
                    at,
                    column,
                    row_contains,
                    equals,
                    contains,
                    timeout_ms,
                } => {
                    let resolved =
                        assertions::spreadsheet_path(path, &captures, &spec_step.intent())?;
                    let probe = flowproof_driver::oob::OobProbe::Spreadsheet {
                        path: resolved,
                        sheet: sheet.clone(),
                        at: at.clone(),
                        column: column.clone(),
                        row_contains: row_contains.clone(),
                        equals: equals.clone(),
                        contains: contains.clone(),
                    };
                    poll_oob(&probe, *timeout_ms, &spec_step.intent(), &[path.as_str()])?;
                }
                ResolvedAction::PressKey { key, modifiers } => {
                    let mods: Vec<flowproof_driver::KeyMod> =
                        modifiers.iter().map(driver_key_mod).collect();
                    driver.press_key(key, &mods)?
                }
                ResolvedAction::Navigate { path } => {
                    let path = flowproof_trace::secret::resolve_refs(path)?;
                    // Rewritten to a full address above whenever a page
                    // is open; only the blank page has nothing to resolve
                    // a relative path against.
                    if target.command == BLANK_START && !path.contains("://") {
                        return Err(RecordError::BlankStart {
                            intent: spec_step.intent().to_string(),
                        });
                    }
                    driver
                        .navigate(&flowproof_driver::absolute_url(&path, &target.command))
                        .map_err(|e| e.masked(&[&spec_templates(spec)]))?
                }
                ResolvedAction::Reload => driver.reload()?,
                ResolvedAction::AssertText {
                    expected,
                    matcher,
                    timeout_ms,
                    ..
                } => {
                    found_in = assertions::text(
                        driver,
                        selector.as_ref(),
                        expected,
                        *matcher,
                        *timeout_ms,
                        &spec_step.intent(),
                    )?;
                }
                ResolvedAction::AssertPresence {
                    present,
                    timeout_ms,
                    ..
                } => assertions::presence(
                    driver,
                    targeted(),
                    *present,
                    *timeout_ms,
                    &spec_step.intent(),
                )?,
                ResolvedAction::AssertCount {
                    count, timeout_ms, ..
                } => {
                    assertions::count(driver, targeted(), *count, *timeout_ms, &spec_step.intent())?
                }
                ResolvedAction::AssertChecked {
                    checked,
                    timeout_ms,
                    ..
                } => assertions::checked(
                    driver,
                    targeted(),
                    *checked,
                    *timeout_ms,
                    &spec_step.intent(),
                )?,
                ResolvedAction::AssertEnabled {
                    enabled,
                    timeout_ms,
                    ..
                } => assertions::enabled(
                    driver,
                    targeted(),
                    *enabled,
                    *timeout_ms,
                    &spec_step.intent(),
                )?,
                // Scroll executes instantly, no settle-wait: the next
                // assertion auto-waits. The driver verifies it took (position
                // reached the edge / rect within viewport), like set_checked.
                ResolvedAction::Scroll { to, .. } => {
                    driver.scroll(selector.as_ref(), driver_scroll_to(*to))?
                }
                ResolvedAction::AssertAttribute {
                    name,
                    check,
                    timeout_ms,
                    ..
                } => assertions::attribute(
                    driver,
                    targeted(),
                    name,
                    check,
                    *timeout_ms,
                    &spec_step.intent(),
                )?,
                ResolvedAction::AssertStyle {
                    prop,
                    value,
                    negate,
                    timeout_ms,
                    ..
                } => assertions::style(
                    driver,
                    targeted(),
                    prop,
                    value,
                    *negate,
                    *timeout_ms,
                    &spec_step.intent(),
                )?,
            }
            // Dialog post-condition: a DECLARED dialog must have fired and
            // been handled as recorded (parallel to set_checked verifying its
            // state took). The armed one-shot handler already responded on
            // the listener thread; here we read what it observed.
            if let Some(dialog) = &armed_dialog {
                let arm = crate::rules::dialog_arm(dialog)?;
                let fired = driver.take_fired_dialog();
                if let Err(reason) = flowproof_driver::verify_dialog(&arm, fired.as_ref()) {
                    return Err(RecordError::Dialog {
                        intent: spec_step.intent().to_string(),
                        reason,
                    });
                }
            }
            // Safety net: an UNDECLARED dialog was dismissed by the flow-wide
            // listener and fails this step, rather than hanging on an
            // unanswered dialog (the least diagnosable failure).
            if let Some(unexpected) = driver.take_unexpected_dialog() {
                return Err(RecordError::Dialog {
                    intent: spec_step.intent().to_string(),
                    reason: format!("an unexpected dialog opened: {}", unexpected.message),
                });
            }
            if let Some(rec) = recorder.as_mut() {
                rec.step_finished(driver);
            }
            // What a continuation reply must not repeat, recorded from the
            // action that actually RAN rather than the one that was planned.
            executed_summaries.push(action_summary(&action));
            if executed_summaries.len() > crate::author::MAX_STEP_ACTIONS {
                return Err(RecordError::AssertMismatch {
                    intent: spec_step.intent().to_string(),
                    expected: format!(
                        "one step to finish within {} actions",
                        crate::author::MAX_STEP_ACTIONS
                    ),
                    actual: "it kept authoring more; a step this long is a model looping"
                        .to_string(),
                });
            }
            let mut step = step_for(steps.len() + 1, &spec_step.intent(), &step_app, &action);
            if landed_below {
                for selector in &mut step.selectors {
                    if selector.tier == SelectorTier::TextAnchor {
                        selector.payload.insert("relation".into(), "below".into());
                    }
                }
            }
            // Which surface ran it — how a multi-surface replay knows the
            // driver a step belongs to. None on single-surface flows.
            step.surface = current_surface.clone();
            step.guards = guards.clone();
            if let Some((next_selector, next)) = &reveals {
                // Revealed if the target takes a click now (a menu animates
                // open, so give it a moment). Replay then runs this click
                // only while the target is still out of reach: a menu that
                // stayed open at replay's pace is left open, not toggled shut.
                let started = std::time::Instant::now();
                let revealed = wait_until_receives_events(
                    || driver.element_reachable(next_selector),
                    || std::thread::sleep(ASSERT_POLL_INTERVAL),
                    || started.elapsed(),
                    Duration::from_millis(1500),
                )
                .unwrap_or(false);
                if revealed {
                    let name = driver
                        .a11y_hint(next_selector)
                        .ok()
                        .flatten()
                        .map(|hints| hints.name);
                    step.guards.push(reveal_guard(
                        &step_app,
                        next,
                        name.as_deref(),
                        steps.len() + 1,
                    ));
                }
            }
            step.repeat = loop_ctx.clone();
            match write_token(&action) {
                Some(token) => typed_at.push((steps.len(), token)),
                None => {
                    if !matches!(
                        action,
                        ResolvedAction::SelectOptions { .. } | ResolvedAction::SetChecked { .. }
                    ) {
                        observers.push(steps.len());
                    }
                }
            }
            steps.push(step);
            if let Some(found) = found_in.take() {
                // What that control is, as a target's fingerprint says: an
                // exporter that checks one control at a time types it from
                // this (an SAP output field that is a hotspot is a link to
                // Tosca, #578) and places it on its screen by `title`.
                let described = driver
                    .fingerprint(&UiaSelector {
                        automation_id: Some(found.id.clone()),
                        ..Default::default()
                    })
                    .ok()
                    .flatten()
                    .and_then(|fingerprint| observed(fingerprint, &fingerprint_secrets))
                    .and_then(|seen| seen.fingerprint);
                if let Some(step) = steps.last_mut() {
                    let evidence = step.observed.get_or_insert_with(Default::default);
                    evidence.found_in = Some(found);
                    if evidence.fingerprint.is_none() {
                        evidence.fingerprint = described;
                    }
                }
            }
            if !selected_options.is_empty() {
                if let Some(step) = steps.last_mut() {
                    step.observed
                        .get_or_insert_with(Default::default)
                        .selected_options = std::mem::take(&mut selected_options);
                }
            }
            // Harvest record-time hints for a cell target (#58): the
            // column's field and the row's id, so replay can fall back to
            // them if the header text or the anchor changed. Best-effort -
            // a text-only cell payload is already valid.
            if let Some(cell_uia) = action_selector(&action).filter(|u| u.cell.is_some()) {
                if let Ok(Some(hints)) = driver.cell_hints(&cell_uia) {
                    if let Some(step) = steps.last_mut() {
                        enrich_cell_hints(step, &hints);
                    }
                }
            }
            // The same harvest for a scoped-container target: the
            // container's own id, so a reworded anchor still resolves.
            if let Some(scope_uia) = action_selector(&action).filter(|u| u.scope.is_some()) {
                if let Ok(Some(hints)) = driver.scope_hints(&scope_uia) {
                    if let Some(step) = steps.last_mut() {
                        enrich_scope_hints(step, &hints);
                    }
                }
            }
            // H1's fix: an a11y-tier selector alongside whatever rung the
            // ladder already recorded, web-only and best-effort - absent
            // when the target has no meaningful accessible name. Prefer the
            // read taken before the action (#910) so a navigating click's
            // target still gets its a11y rung.
            if let Some(uia) = action_selector(&action) {
                if let Some(hints) = a11y_before.or_else(|| driver.a11y_hint(&uia).ok().flatten()) {
                    if let Some(step) = steps.last_mut() {
                        enrich_a11y_hint(step, &hints);
                    }
                }
                // #907: the element's own id, so a label-resolved target
                // exports to tools that address controls technically. Same
                // before-then-after fallback as the a11y hint, for the same
                // reason: a `<button>Login</button>` that submits a form was
                // leaving no native rung when it was only read after the
                // click.
                if let Some(css) = native_before.or_else(|| driver.native_hint(&uia).ok().flatten())
                {
                    if let Some(step) = steps.last_mut() {
                        enrich_native_hint(step, &css, &fingerprint_secrets);
                    }
                }
                // What the target was (plans/014), best-effort like the hint:
                // as read before the action ran, or now when the target only
                // appeared while the action waited for it.
                if let Some(fingerprint) =
                    observed_before.or_else(|| driver.fingerprint(&uia).ok().flatten())
                {
                    if let Some(step) = steps.last_mut() {
                        // Sets the fingerprint only: a page check's
                        // `found_in` may already be on the step.
                        if let Some(seen) = observed(fingerprint, &fingerprint_secrets) {
                            step.observed
                                .get_or_insert_with(Default::default)
                                .fingerprint = seen.fingerprint;
                        }
                    }
                }
            }
        }
        // The step is done; settle which of its writes the trace should keep.
        // For every field the guard saw refused, the corrected value is the
        // LAST write to that field this step - the page accepted it, nothing
        // superseded it. Every earlier write to that field (the refused value,
        // and the clear that preceded the retype) is what the page rejected,
        // and belongs no more in the trace than an occluded click does. Drop
        // them; keep the one that stuck. Scoped per spec step, so a field
        // legitimately typed again in a LATER step is untouched.
        for token in &superseded {
            // A positional token (`nth-of-type` paths) can name DIFFERENT
            // elements before and after a DOM mutation in the same step, and
            // last-write-wins on the string would then drop an accepted write
            // to a different element. Only stable tokens are pruned; the rest
            // keep their journal, which is the fail-open direction throughout.
            if token.contains("nth-of-type") {
                continue;
            }
            let mut writes: Vec<usize> = typed_at
                .iter()
                .filter(|(_, t)| t == token)
                .map(|(index, _)| *index)
                .collect();
            if let Some(kept) = writes.pop() {
                for dropped in writes {
                    if dropped != kept
                        && !observers
                            .iter()
                            .any(|&observer| dropped < observer && observer < kept)
                    {
                        superseded_steps.insert(dropped);
                    }
                }
            }
        }
        // Step boundary: sample the web surface text (the same text `page
        // shows` reads, not the page source). Per-step, not continuous: a
        // secret that flashes into the DOM between boundaries is invisible to
        // this control, an exclusion the audit output echoes.
        if scan_secrets && spec.app.id() == "web" {
            secret_corpus.push((
                "the surface text at a step boundary".to_string(),
                driver.surface_text()?,
            ));
        }
        if let Some(last) = prior_history.last_mut() {
            *last = step_history(&step_intent, &executed_summaries, is_check);
        }
        stamp_spec_step(&mut steps, &mut stamped, stamp_as);
        live.keep_passed(&steps, &superseded_steps);
        live.finish("PASS");
    }
    stamp_spec_step(&mut steps, &mut stamped, stamp_as);

    // The recording spans join FIRST, by the ids both sides minted while the
    // actions ran - and only then are steps dropped and renumbered. The other
    // order re-reads the join by the NEW ids, so every survivor after the
    // first drop inherits the time window of a different executed action, and
    // heal's before/after frames show the wrong moment. A dropped step takes
    // its span with it; its frames stay in the bundle, referenced by nothing.
    let recording = recorder.and_then(|recorder| recorder.finish_with_driver(driver));
    finish::join_recording_times(&mut steps, recording.as_ref());

    // Drop the superseded writes and renumber what remains, so the trace reads
    // as the sequence that WORKED - not the fumble on the way. The step ids
    // are positional (`s0001`…), so a removal from the middle has to renumber
    // or the ids gap; replay does not depend on the ids, but a person reading
    // the trace does. Nothing here changes what ran against the live app: the
    // corrected value was typed, and only the record of the refused keystrokes
    // is removed.
    if !superseded_steps.is_empty() {
        steps = finish::drop_superseded(steps, &superseded_steps);
    }

    // STORE-GUARD: scan the in-memory corpus BEFORE any trace is minted, by
    // the SAME mechanism replay uses. A leak (or a too-short secret, or a
    // corpus-less kind) fails the run here, so the leaked value never reaches
    // disk and no trace is written.
    if scan_secrets {
        flowproof_trace::secret_scan::scan_corpus(&leak_assertions, &secret_corpus)
            .map_err(RecordError::SecretLeak)?;
    }

    let mut header = Header {
        format: FORMAT_NAME.to_string(),
        version: FORMAT_VERSION,
        trace_id: trace_id.clone(),
        recorded_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        recording: recording
            .as_ref()
            .map(|r| flowproof_trace::format::RecordingRef {
                format: r.format.clone(),
                dir: format!("{bundle_rel}/{}", r.dir),
                started_at: None,
            }),
        redaction: spec
            .redact
            .iter()
            .filter_map(|rule| serde_json::to_value(rule).ok())
            .collect(),
        // The RAW session setup — cookie values keep their `${VAR}` refs.
        // A `session: <name>` ref has been dereferenced to its identity's
        // inline setup at flow load, so the header carries the setup itself,
        // never a pointer to the suite. The trace stays self-contained.
        session: spec.session.as_ref().and_then(|s| s.inline()).cloned(),
        // Mock rules travel with the trace: what was mocked at record MUST
        // be mocked at replay, or the two executions test different things.
        mock: spec.mock.clone(),
        // Browser shape travels too: a flow recorded mobile replays mobile,
        // one recorded rejecting consent dialogs replays rejecting them, and
        // one recorded in a full-screen window replays at that size.
        browser: recorded_setup.clone(),
        spec: Some(flowproof_trace::format::SpecRef {
            name: spec.name.clone(),
            path: None,
            hash: None,
        }),
        app: finish::app_info(spec, &target, applied_geometry.clone()),
        // Single-surface recording mints no surface map; the multi-surface
        // record path is its own slice (docs/multi-surface.md).
        apps: Default::default(),
        agent: (llm_used && client.is_some()).then(|| {
            let (backend, model) = client.as_ref().map(|c| c.identity()).unwrap_or_default();
            flowproof_trace::format::AgentInfo {
                backend: agent_backend(&backend),
                model: Some(model),
            }
        }),
        env: EnvInfo {
            os: std::env::consts::OS.to_string(),
            resolution: (width.max(1), height.max(1)),
            dpi_scale: None,
            locale: None,
        },
        // The control this flow validates, copied so the evidence is
        // self-describing. Additive/optional: absent for flows with no
        // `control:` block, which serialize byte-identical to before.
        control: spec.control.clone(),
    };
    if multi {
        // The sentinel: deliberately not a copy of any one surface, so an
        // engine predating multi-surface fails loudly at load instead of
        // replaying every step against whichever surface happened first.
        // The real surfaces travel in `apps`, config stored as WRITTEN —
        // a `${VAR}` url or connection resolves again at every replay.
        header.app = AppInfo {
            name: "multi".into(),
            adapter: flowproof_trace::format::Adapter::Multi,
            window_title: None,
            command: None,
            geometry: None,
            url: None,
            browser: None,
            // The sentinel names no identity either: identities live on
            // the surfaces, and no surface logs itself in yet.
            login_user: None,
            version: None,
        };
        header.apps = finish::surface_apps(spec, &surface_geometry);
    }

    finish::write_trace(out, &header, &steps)?;

    Ok(RecordSummary {
        trace_path: out.to_path_buf(),
        steps: steps.len(),
        reused_steps: reuse.map(|c| c.reused_steps).unwrap_or(0),
        routing,
    })
}

/// The trace's name for the backend a client calls itself. Anything that is
/// not Anthropic or an agent speaks the OpenAI-compatible shape, which is
/// what the trace has always called OpenAI's own API too.
fn agent_backend(backend: &str) -> flowproof_trace::format::AgentBackend {
    use flowproof_trace::format::AgentBackend;
    match backend {
        "anthropic" => AgentBackend::Anthropic,
        "claude-code" => AgentBackend::ClaudeCode,
        "codex" => AgentBackend::Codex,
        _ => AgentBackend::OpenaiCompatible,
    }
}

// The tests live in `tests/unit/recorder.rs`. They are still this module's
// child, so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/recorder.rs"]
mod tests;
