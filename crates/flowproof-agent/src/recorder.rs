//! Rule-based recording: perform each resolved step's existence check
//! against the live application and write a v1 trace.

use std::io::Write;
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
                } => {
                    let Some(captured) = captures.get(name).cloned() else {
                        return Err(RecordError::AssertMismatch {
                            intent: spec_step.intent().to_string(),
                            expected: format!("capture '{name}' to have been remembered"),
                            actual: if captures.is_empty() {
                                "no captures in scope".to_string()
                            } else {
                                format!("in scope: {}", in_scope(&captures))
                            },
                        });
                    };
                    let deadline = std::time::Instant::now() + Duration::from_millis(*timeout_ms);
                    loop {
                        // The element may not have rendered yet (the value
                        // this compares against usually arrives with an
                        // async fetch), so absence is a reason to keep
                        // polling, not to read a missing element.
                        let Some(actual) = driver
                            .element_exists(targeted())?
                            .then(|| driver.read_text(targeted()))
                            .transpose()?
                        else {
                            if std::time::Instant::now() >= deadline {
                                return Err(RecordError::AssertMismatch {
                                    intent: spec_step.intent().to_string(),
                                    expected: describe_capture(name, &captured, *offset),
                                    actual: format!("no element matched [{}]", targeted()),
                                });
                            }
                            std::thread::sleep(ASSERT_POLL_INTERVAL);
                            continue;
                        };
                        match flowproof_driver::capture_matches(&captured, *offset, &actual) {
                            Ok(true) => break,
                            Ok(false) => {
                                if std::time::Instant::now() >= deadline {
                                    return Err(RecordError::AssertMismatch {
                                        intent: spec_step.intent().to_string(),
                                        expected: describe_capture(name, &captured, *offset),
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
                                    intent: spec_step.intent().to_string(),
                                    expected: describe_capture(name, &captured, *offset),
                                    actual: why,
                                })
                            }
                        }
                        std::thread::sleep(ASSERT_POLL_INTERVAL);
                    }
                }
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
                    // The trace stores references, never values: a
                    // `${captured.x}` (the downloaded export's own path is
                    // the common case) resolves from this run's captures,
                    // and a `${VAR}` from the environment, in one pass like
                    // `TypeText`.
                    let resolved = match flowproof_trace::captures::resolve(path, &captures) {
                        Ok(resolved) => resolved,
                        Err(flowproof_trace::captures::Unresolved::Capture(reason)) => {
                            return Err(RecordError::AssertMismatch {
                                intent: spec_step.intent().to_string(),
                                expected: "a remembered capture in the spreadsheet path"
                                    .to_string(),
                                actual: reason,
                            })
                        }
                        Err(flowproof_trace::captures::Unresolved::Secret(missing)) => {
                            return Err(missing.into())
                        }
                    };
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
                    // Assertions auto-wait while recording too: the flow is
                    // being performed for real, so a slow backend operation
                    // takes just as long here as it will at replay. The
                    // element itself may also still be appearing (a toast),
                    // so existence is part of the same poll. A surface-
                    // scoped assert (no selector) reads the whole surface.
                    let wanted = flowproof_trace::secret::resolve_refs(expected)?;
                    if is_needle(*matcher) {
                        refuse_blank(&spec_step.intent(), expected, &wanted)?;
                    }
                    let deadline = std::time::Instant::now() + Duration::from_millis(*timeout_ms);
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
                                    if let Some(warning) =
                                        flowproof_driver::secure_over_http_warning(
                                            fact,
                                            &driver.current_url().unwrap_or_default(),
                                        )
                                    {
                                        eprintln!("{warning}");
                                    }
                                    break;
                                }
                                Err(reason) => {
                                    if std::time::Instant::now() >= deadline {
                                        return Err(RecordError::AssertMismatch {
                                            intent: spec_step.intent().to_string(),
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
                        } else if matches!(
                            matcher,
                            TextMatch::TitleEquals | TextMatch::TitleContains
                        ) {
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
                            if assert_holds(actual, &wanted, *matcher, ocr) {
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
                                (_, Some(text)) => {
                                    (format!("'{expected}'"), format!("{subject} shows '{text}'"))
                                }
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
                                intent: spec_step.intent().to_string(),
                                expected,
                                actual,
                            });
                        }
                        std::thread::sleep(ASSERT_POLL_INTERVAL);
                    }
                }
                ResolvedAction::AssertPresence {
                    present,
                    timeout_ms,
                    ..
                } => {
                    let deadline = std::time::Instant::now() + Duration::from_millis(*timeout_ms);
                    loop {
                        let (resolved, visible) =
                            flowproof_driver::visible_now(driver, targeted())?;
                        if visible == *present {
                            break;
                        }
                        if std::time::Instant::now() >= deadline {
                            return Err(RecordError::AssertMismatch {
                                intent: spec_step.intent().to_string(),
                                expected: if *present {
                                    "element visible".to_string()
                                } else {
                                    "element not visible".to_string()
                                },
                                // Resolved-but-hidden is its own answer:
                                // "never appeared" would send the reader
                                // hunting for a selector bug that is not
                                // there.
                                actual: if *present && resolved {
                                    "element is present but not rendered".to_string()
                                } else if *present {
                                    "element never appeared".to_string()
                                } else {
                                    "element still on screen".to_string()
                                },
                            });
                        }
                        std::thread::sleep(ASSERT_POLL_INTERVAL);
                    }
                }
                ResolvedAction::AssertCount {
                    count, timeout_ms, ..
                } => {
                    let wanted = *count as usize;
                    let deadline = std::time::Instant::now() + Duration::from_millis(*timeout_ms);
                    loop {
                        // `wanted + 1` questions decide it: the Nth must be
                        // there and the N+1th must not.
                        let found =
                            flowproof_driver::count_matching(driver, targeted(), wanted + 1)?;
                        if found == wanted {
                            break;
                        }
                        if std::time::Instant::now() >= deadline {
                            // Only now is it worth counting further, to say
                            // what was actually there instead of "not N".
                            let actual = flowproof_driver::count_matching(
                                driver,
                                targeted(),
                                flowproof_driver::COUNT_DIAGNOSTIC_CAP,
                            )?;
                            return Err(RecordError::AssertMismatch {
                                intent: spec_step.intent().to_string(),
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
                }
                ResolvedAction::AssertChecked {
                    checked,
                    timeout_ms,
                    ..
                } => {
                    let state = |c: bool| if c { "checked" } else { "unchecked" };
                    let deadline = std::time::Instant::now() + Duration::from_millis(*timeout_ms);
                    loop {
                        // Absent and present-but-not-a-checkbox are DIFFERENT
                        // diagnoses (a drifted anchor versus a mislabelled
                        // target), so they are read separately and reported
                        // separately - one message covering both sends the
                        // reader looking in the wrong place.
                        let exists = driver.element_exists(targeted())?;
                        let seen = if exists {
                            driver.element_checked(targeted())?
                        } else {
                            None
                        };
                        if seen == Some(*checked) {
                            break;
                        }
                        if std::time::Instant::now() >= deadline {
                            return Err(RecordError::AssertMismatch {
                                intent: spec_step.intent().to_string(),
                                expected: format!("checkbox {}", state(*checked)),
                                actual: match (exists, seen) {
                                    (_, Some(c)) => format!("checkbox {}", state(c)),
                                    (true, None) => {
                                        format!("[{}] is not a checkbox", targeted())
                                    }
                                    (false, None) => {
                                        format!("no element matched [{}]", targeted())
                                    }
                                },
                            });
                        }
                        std::thread::sleep(ASSERT_POLL_INTERVAL);
                    }
                }
                ResolvedAction::AssertEnabled {
                    enabled,
                    timeout_ms,
                    ..
                } => {
                    let state = |e: bool| if e { "enabled" } else { "disabled" };
                    let deadline = std::time::Instant::now() + Duration::from_millis(*timeout_ms);
                    loop {
                        if driver.element_exists(targeted())?
                            && driver.element_enabled(targeted())? == *enabled
                        {
                            break;
                        }
                        if std::time::Instant::now() >= deadline {
                            return Err(RecordError::AssertMismatch {
                                intent: spec_step.intent().to_string(),
                                expected: format!("element {}", state(*enabled)),
                                actual: format!("element {}", state(!*enabled)),
                            });
                        }
                        std::thread::sleep(ASSERT_POLL_INTERVAL);
                    }
                }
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
                } => {
                    // Resolve any ${VAR} in a value form once; the message
                    // keeps the raw reference.
                    let wanted = match check {
                        AttrCheck::Value { value, .. } => {
                            Some(flowproof_trace::secret::resolve_refs(value)?)
                        }
                        AttrCheck::Present(_) => None,
                    };
                    let deadline = std::time::Instant::now() + Duration::from_millis(*timeout_ms);
                    loop {
                        let exists = driver.element_exists(targeted())?;
                        let actual = if exists {
                            driver.element_attribute(targeted(), name)?
                        } else {
                            None
                        };
                        let holds = exists
                            && match check {
                                AttrCheck::Value { negate, .. } => {
                                    flowproof_driver::attribute_value_matches(
                                        wanted.as_deref().unwrap_or_default(),
                                        *negate,
                                        actual.as_deref(),
                                    )
                                }
                                AttrCheck::Present(present) => actual.is_some() == *present,
                            };
                        if holds {
                            break;
                        }
                        if std::time::Instant::now() >= deadline {
                            let (expected, actual) =
                                describe_attribute(name, check, exists, actual.as_deref());
                            return Err(RecordError::AssertMismatch {
                                intent: spec_step.intent().to_string(),
                                expected,
                                actual,
                            });
                        }
                        std::thread::sleep(ASSERT_POLL_INTERVAL);
                    }
                }
                ResolvedAction::AssertStyle {
                    prop,
                    value,
                    negate,
                    timeout_ms,
                    ..
                } => {
                    let wanted = flowproof_trace::secret::resolve_refs(value)?;
                    let deadline = std::time::Instant::now() + Duration::from_millis(*timeout_ms);
                    let mut last: Option<String> = None;
                    loop {
                        if driver.element_exists(targeted())? {
                            let actual = driver.element_computed_style(targeted(), prop)?;
                            match flowproof_driver::style_matches(prop, &wanted, *negate, &actual) {
                                Ok(true) => break,
                                Ok(false) => last = Some(actual),
                                // An unparseable computed value (or a non-color
                                // expected) cannot resolve by waiting.
                                Err(why) => {
                                    return Err(RecordError::AssertMismatch {
                                        intent: spec_step.intent().to_string(),
                                        expected: describe_style(prop, value, *negate),
                                        actual: why,
                                    })
                                }
                            }
                        }
                        if std::time::Instant::now() >= deadline {
                            return Err(RecordError::AssertMismatch {
                                intent: spec_step.intent().to_string(),
                                expected: describe_style(prop, value, *negate),
                                actual: match last {
                                    Some(seen) => format!("computed {prop} is '{seen}'"),
                                    None => "element not found".to_string(),
                                },
                            });
                        }
                        std::thread::sleep(ASSERT_POLL_INTERVAL);
                    }
                }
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
    if let Some(recording) = &recording {
        for step in &mut steps {
            if let Some(timing) = recording.steps.iter().find(|t| t.id == step.id) {
                step.artifacts.recording = Some(flowproof_trace::format::StepRecording {
                    start_ms: timing.start_ms,
                    end_ms: timing.end_ms,
                });
            }
        }
    }

    // Drop the superseded writes and renumber what remains, so the trace reads
    // as the sequence that WORKED - not the fumble on the way. The step ids
    // are positional (`s0001`…), so a removal from the middle has to renumber
    // or the ids gap; replay does not depend on the ids, but a person reading
    // the trace does. Nothing here changes what ran against the live app: the
    // corrected value was typed, and only the record of the refused keystrokes
    // is removed.
    if !superseded_steps.is_empty() {
        let mut kept = Vec::with_capacity(steps.len());
        for (index, mut step) in steps.into_iter().enumerate() {
            if superseded_steps.contains(&index) {
                continue;
            }
            step.id = format!("s{:04}", kept.len() + 1);
            kept.push(step);
        }
        steps = kept;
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
        app: AppInfo {
            name: spec.app.id().to_string(),
            adapter: match spec.app.id() {
                "web" => flowproof_trace::format::Adapter::Web,
                "sap" => flowproof_trace::format::Adapter::SapCom,
                "vision" => flowproof_trace::format::Adapter::Vision,
                "api" => flowproof_trace::format::Adapter::Api,
                _ => flowproof_trace::format::Adapter::Uia,
            },
            // THE header slot for a window title, whichever spec key
            // supplied it. A mapping-form `app:` stores its title RAW so a
            // `${VAR}` resolves again at replay; the registry path keeps
            // recording the resolved target name it always did.
            window_title: match spec.app.launch_parts() {
                Some((_, window_title)) => Some(window_title.to_string()),
                None => (!target.window_name.is_empty()).then(|| target.window_name.to_string()),
            },
            command: spec
                .app
                .launch_parts()
                .map(|(command, _)| command.to_string()),
            // What was APPLIED, not what was asked for: a spec that gave
            // no position still pins the one the window actually got.
            geometry: applied_geometry.clone(),
            // If the spec URL (or SAP connection) carries `${VAR}` refs, the
            // header stores them RAW (resolved again at each replay);
            // otherwise the resolved launch value (absolute file:// paths
            // included). For `app: sap` this field carries the connection
            // description — how replay reaches the same system.
            url: match spec.app.id() {
                "web" => Some(
                    spec.url
                        .as_ref()
                        .filter(|u| flowproof_trace::secret::has_refs(u))
                        .cloned()
                        .unwrap_or_else(|| target.command.clone()),
                ),
                "sap" => spec
                    .connection
                    .as_ref()
                    .filter(|c| flowproof_trace::secret::has_refs(c))
                    .cloned()
                    .or_else(|| (!target.command.is_empty()).then(|| target.command.clone())),
                _ => None,
            },
            // RAW, like every other header identity: a `${VAR}` stays a
            // reference so it resolves fresh at replay. The password has no
            // header field at all — it never leaves the spec.
            login_user: spec.login.as_ref().map(|login| login.user.clone()),
            // Single-surface flows keep the header-level `browser` field.
            browser: None,
            version: None,
        },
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
        header.apps = spec
            .apps
            .iter()
            .map(|(name, s)| {
                let mut info = surface_app_info(s);
                // What was APPLIED at the surface's first activation.
                info.geometry = surface_geometry.get(name).cloned();
                (name.clone(), info)
            })
            .collect();
    }

    let io_err = |source: std::io::Error| RecordError::Io {
        path: out.display().to_string(),
        source,
    };
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(io_err)?;
    }
    let mut file = std::fs::File::create(out).map_err(io_err)?;
    writeln!(file, "{}", serde_json::to_string(&header)?).map_err(io_err)?;
    for step in &steps {
        writeln!(file, "{}", serde_json::to_string(step)?).map_err(io_err)?;
    }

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

#[cfg(test)]
mod tests {
    use flowproof_driver::mock::MockAppDriver;
    use flowproof_trace::TraceLine;

    use super::*;

    #[test]
    fn a_trace_names_the_agent_that_authored_it() {
        use flowproof_trace::format::AgentBackend;
        assert_eq!(agent_backend("claude-code"), AgentBackend::ClaudeCode);
        assert_eq!(agent_backend("codex"), AgentBackend::Codex);
        assert_eq!(agent_backend("anthropic"), AgentBackend::Anthropic);
        assert_eq!(agent_backend("openai"), AgentBackend::OpenaiCompatible);
    }
    use crate::spec::FlowSpec;

    /// A carousel mid-rotation: covered for the first few probes, then not.
    /// Recording must wait it out rather than refuse a page that is merely
    /// mid-animation — the trace it used to refuse would have replayed.
    #[test]
    fn a_transient_occluder_is_waited_out_rather_than_refused() {
        let answers =
            std::cell::RefCell::new(vec![Some(false), Some(false), Some(false), Some(true)]);
        let mut pauses = 0;
        let clear = super::wait_until_receives_events(
            || Ok(answers.borrow_mut().remove(0)),
            || pauses += 1,
            || Duration::ZERO,
            Duration::from_secs(5),
        )
        .expect("probe succeeds");
        assert!(clear, "the occluder cleared, so the click is recordable");
        assert_eq!(pauses, 3, "waited exactly as long as it had to");
    }

    /// A datepicker that never goes away is a real refusal, and it must still
    /// be one — bounded, so recording cannot hang on it.
    #[test]
    fn a_persistent_occluder_is_still_refused_within_the_budget() {
        let spent = std::cell::Cell::new(Duration::ZERO);
        let mut pauses = 0;
        let clear = super::wait_until_receives_events(
            || Ok(Some(false)),
            || {
                pauses += 1;
                spent.set(spent.get() + Duration::from_millis(250));
            },
            || spent.get(),
            Duration::from_secs(1),
        )
        .expect("probe succeeds");
        assert!(!clear, "a cover that never clears is refused");
        assert_eq!(pauses, 4, "bounded by the budget, not by the page");
    }

    /// The bound is WALL CLOCK. Counting polls omits the probe round-trips
    /// between them, and on a slow transport recording would out-wait replay
    /// — accepting a click replay then refuses, which mints a trace whose
    /// very first replay fails.
    #[test]
    fn a_slow_probe_spends_the_budget_it_actually_consumed() {
        let spent = std::cell::Cell::new(Duration::ZERO);
        let mut pauses = 0;
        let clear = super::wait_until_receives_events(
            || {
                spent.set(spent.get() + Duration::from_millis(900));
                Ok(Some(false))
            },
            || pauses += 1,
            || spent.get(),
            Duration::from_secs(1),
        )
        .expect("probe succeeds");
        assert!(!clear);
        assert_eq!(pauses, 1, "gives up on elapsed time, not on a poll count");
    }

    /// `None` is "this driver cannot tell", not "this is covered". Every
    /// non-web adapter answers `None`, and recording on them must not pay the
    /// whole wait to learn nothing.
    #[test]
    fn a_driver_that_cannot_tell_does_not_wait() {
        let mut pauses = 0;
        let clear = super::wait_until_receives_events(
            || Ok(None),
            || pauses += 1,
            || Duration::ZERO,
            Duration::from_secs(5),
        )
        .expect("probe succeeds");
        assert!(clear);
        assert_eq!(pauses, 0, "unknown is satisfied immediately");
    }

    /// The invariant that sets the budget: recording waits exactly what it
    /// writes into the trace for replay to wait, so the two agree by
    /// construction rather than by a constant someone must keep in step.
    #[test]
    fn recording_waits_exactly_what_it_writes_for_replay() {
        assert_eq!(
            super::occlusion_budget(),
            Duration::from_millis(step_timeout_ms())
        );
    }

    /// An inventory that was true when it was read and false by the time it
    /// was acted on.
    ///
    /// The scene is captured before the step runs, so a control the page
    /// swaps out mid-step is named in good faith and then is not there.
    /// Plan 15: on `app: vision` the model is shown only the visible frame,
    /// so a step naming a field below the fold must bring that field into
    /// view first - or the model reports it missing and the step stops
    /// before the driver's own scroll search is ever asked.
    /// Plan 15, finding 21: a vision type step whose value never reached its
    /// field recorded and replayed green. A driver that reads the value
    /// back and does not see it now fails the step - except for a value
    /// from a `${...}` reference, which a masked field never shows.
    /// A bare `Type X` is read back too: typed into nothing, it fails.
    #[test]
    fn a_focused_type_that_never_arrived_fails_the_step() {
        let spec = FlowSpec::parse("name: x\napp: vision\nwindow: W\nsteps:\n  - Type Zebra42\n")
            .expect("spec parses");
        let mut driver = MockAppDriver::new(&[]);
        driver.typed_arrived = Some(false);
        let out = std::env::temp_dir().join("flowproof-focused-readback.trace.jsonl");
        let err = record(&spec, &mut driver, &out).expect_err("typed into nothing");
        assert!(
            err.to_string().contains("never appeared on screen"),
            "{err}"
        );
        std::fs::remove_file(out).ok();
    }

    #[test]
    fn a_typed_value_that_never_arrived_fails_the_step_unless_it_is_a_reference() {
        let spec = |value: &str| {
            FlowSpec::parse(&format!(
                "name: x\napp: vision\nwindow: W\nsteps:\n  - Type {value} into the \"Name\" field\n"
            ))
            .expect("spec parses")
        };
        let mut driver = MockAppDriver::new(&["Name"]);
        driver.typed_arrived = Some(false);
        let out = std::env::temp_dir().join("flowproof-readback.trace.jsonl");
        let err = record(&spec("Ada"), &mut driver, &out).expect_err("typed into nothing");
        assert!(
            err.to_string().contains("never appeared on screen"),
            "{err}"
        );

        std::env::set_var("FLOWPROOF_READBACK_TEST_PW", "hunter2");
        let mut driver = MockAppDriver::new(&["Name"]);
        driver.typed_arrived = Some(false);
        record(&spec("${FLOWPROOF_READBACK_TEST_PW}"), &mut driver, &out)
            .expect("a referenced value is not read back");
        std::env::remove_var("FLOWPROOF_READBACK_TEST_PW");
        std::fs::remove_file(out).ok();
    }

    /// Stadtwerke Flensburg's postcode field only takes a value picked from
    /// its list: typed and never picked, the list stayed open over "Preis
    /// berechnen" and the click was refused as occluded. The pick is now
    /// clicked, and written into the trace as its own click, so replay is
    /// a plain type and a plain click.
    #[test]
    fn a_typed_value_its_field_suggests_is_picked_and_traced_as_a_click() {
        let spec = FlowSpec::parse(
            "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - Type 24944 Flensburg into the \"PLZ und Ort\" field\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["PLZ und Ort", "24944 Flensburg"]);
        driver
            .suggestions
            .insert("PLZ und Ort".into(), "24944 Flensburg".into());
        let out = std::env::temp_dir().join("flowproof-suggestion-pick.trace.jsonl");
        record(&spec, &mut driver, &out).expect("records");
        assert_eq!(driver.invoked, vec!["24944 Flensburg".to_string()]);
        let trace = std::fs::read_to_string(&out).expect("trace written");
        let typed = trace.find("type_text").expect("the type is traced");
        let clicked = trace.find("\"click\"").expect("the pick is traced");
        assert!(typed < clicked, "the pick follows the type:\n{trace}");
        std::fs::remove_file(out).ok();
    }

    /// A `${...}` value is never written into the trace as a click target,
    /// so its suggestion is left alone, as before.
    #[test]
    fn a_referenced_value_is_never_picked_from_suggestions() {
        let spec = FlowSpec::parse(
            "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - Type ${FLOWPROOF_SUGGESTION_TEST_STREET} into the \"Street\" field\n",
        )
        .expect("spec parses");
        std::env::set_var("FLOWPROOF_SUGGESTION_TEST_STREET", "Schottweg");
        let mut driver = MockAppDriver::new(&["Street", "Schottweg"]);
        driver
            .suggestions
            .insert("Street".into(), "Schottweg".into());
        let out = std::env::temp_dir().join("flowproof-suggestion-ref.trace.jsonl");
        record(&spec, &mut driver, &out).expect("records");
        std::env::remove_var("FLOWPROOF_SUGGESTION_TEST_STREET");
        assert!(driver.invoked.is_empty(), "{:?}", driver.invoked);
        std::fs::remove_file(out).ok();
    }

    /// Plan 15, finding 14: a web-style form puts each label ABOVE its box.
    /// The user name is tried beside its label, does not arrive, is typed
    /// below and arrives - and the trace says `below`. The password, from a
    /// reference that cannot be read back, follows the layout the form has
    /// shown and is typed below once, never beside first.
    /// Plan 15: with grammar-authored vision steps, the recorder's up-front
    /// existence check ran before anything scrolled, so an off-screen field
    /// was "not found". It reveals the target first, as replay does.
    #[test]
    fn recording_reveals_a_target_before_requiring_it() {
        let spec = FlowSpec::parse(
            "name: x\napp: vision\nwindow: W\nsteps:\n  - Type HALFOFF into the \"Coupon Code\" field\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["Coupon Code"]);
        let out = std::env::temp_dir().join("flowproof-record-reveal.trace.jsonl");
        record(&spec, &mut driver, &out).expect("records");
        assert_eq!(driver.revealed, vec!["Coupon Code".to_string()]);
        std::fs::remove_file(out).ok();
    }

    /// A Clear on a field the form has shown sits below its label is
    /// cleared below it, and the trace records that for replay.
    #[test]
    fn a_vision_clear_follows_the_layout_its_form_has_shown() {
        let spec = FlowSpec::parse(
            "name: x\napp: vision\nwindow: W\nsteps:\n  - Type ada into the \"User\" field\n  - Clear the \"User\" field\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["User"]);
        driver.fields_below = true;
        let out = std::env::temp_dir().join("flowproof-clear-below.trace.jsonl");
        record(&spec, &mut driver, &out).expect("records");
        let trace = std::fs::read_to_string(&out).expect("trace written");
        assert_eq!(trace.matches(r#""relation":"below""#).count(), 2, "{trace}");
        std::fs::remove_file(out).ok();
    }

    #[test]
    fn a_vision_form_with_labels_above_its_fields_records_below() {
        std::env::set_var("FLOWPROOF_BELOW_TEST_PW", "hunter2");
        let spec = FlowSpec::parse(
            "name: x\napp: vision\nwindow: W\nsteps:\n  - Type ada into the \"User\" field\n  - Type ${FLOWPROOF_BELOW_TEST_PW} into the \"Password\" field\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["User", "Password"]);
        driver.fields_below = true;
        let out = std::env::temp_dir().join("flowproof-below.trace.jsonl");
        record(&spec, &mut driver, &out).expect("records below the labels");
        std::env::remove_var("FLOWPROOF_BELOW_TEST_PW");
        let below = Some("below".to_string());
        assert_eq!(
            driver.typed_relations,
            vec![None, below.clone(), below],
            "user: beside then below; password: below only"
        );
        let trace = std::fs::read_to_string(&out).expect("trace written");
        assert_eq!(trace.matches(r#""relation":"below""#).count(), 2, "{trace}");
        std::fs::remove_file(out).ok();
    }

    #[test]
    fn a_vision_step_scrolls_its_off_screen_label_into_view_before_authoring() {
        let step = r#"Type HALFOFF into the "Coupon Code" field"#;
        let mut below = MockAppDriver::new(&[]).with_surface_text("Actions\nEmail address");
        reveal_quoted_label(&mut below, "vision", step).expect("reveals");
        assert_eq!(
            below.scrolls,
            vec![(Some("Coupon Code".to_string()), "into_view".to_string())]
        );

        let mut visible = MockAppDriver::new(&[]).with_surface_text("Coupon Code\nSubmit");
        reveal_quoted_label(&mut visible, "vision", step).expect("nothing to do");
        assert!(visible.scrolls.is_empty(), "already on screen");

        let mut web = MockAppDriver::new(&[]).with_surface_text("Actions");
        reveal_quoted_label(&mut web, "web", step).expect("not vision");
        assert!(web.scrolls.is_empty(), "a DOM driver scrolls when it acts");
    }

    /// Aborting was the old answer, and it threw away a recording the very
    /// next look would have completed.
    #[test]
    fn a_web_flow_without_a_url_starts_blank_and_its_steps_navigate() {
        let spec = FlowSpec::parse(
            "name: Two sites\napp: web\nsteps:\n  - Go to https://a.example.test/start\n  - Go to https://b.example.test/next\n",
        )
        .expect("a web flow without url: parses");
        let mut driver = MockAppDriver::default();
        let out = std::env::temp_dir().join("flowproof-blank-start.trace.jsonl");
        record(&spec, &mut driver, &out).expect("records without a url");
        assert_eq!(
            driver.launched.as_ref().map(|l| l.0.as_str()),
            Some(BLANK_START)
        );
        assert_eq!(
            driver.navigations,
            vec![
                "https://a.example.test/start",
                "https://b.example.test/next"
            ]
        );
        std::fs::remove_file(out).ok();
    }

    #[test]
    fn a_go_to_on_the_blank_start_page_never_asks_the_model() {
        let spec =
            FlowSpec::parse("name: x\napp: web\nsteps:\n  - Go to https://a.example.test/start\n")
                .expect("spec parses");
        let mut driver = MockAppDriver {
            url: Some(BLANK_START.into()),
            scene: Some("[]".into()),
            ..Default::default()
        };
        // What a model shown an empty page has been seen to answer.
        let mut client = CountingClient {
            reply:
                r##"{"action":"previous_step_incomplete","evidence":"No elements are present"}"##
                    .into(),
            calls: 0,
        };
        let out = std::env::temp_dir().join("flowproof-blank-go-to.trace.jsonl");
        let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("a full address needs no model");
        assert_eq!(client.calls, 0);
        assert_eq!(summary.routing[0].route, StepAuthoringRoute::Rules);
        assert_eq!(driver.navigations, vec!["https://a.example.test/start"]);
        std::fs::remove_file(out).ok();
    }

    /// Plan 15, findings 18 and 19, on a vision flow: a bare `Type` names no
    /// element, so the model is never asked (it refused one live), and a
    /// `page shows` whose text was on screen before the typing is flagged
    /// as unable to fail (one replayed green with the value never typed).
    #[test]
    fn a_vision_flow_types_bare_text_without_the_model_and_flags_a_check_that_could_not_fail() {
        let spec = FlowSpec::parse(
            "name: x\napp: vision\nwindow: Kitchen\nsteps:\n  - Type Zebra42\n  - assert: page shows slow.typing@email.com\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver {
            scene: Some("[]".into()),
            ..Default::default()
        }
        .with_surface_text("cy.get('.action-email').type('slow.typing@email.com')");
        let mut client = CountingClient {
            reply: r##"{"action":"previous_step_incomplete","evidence":"Double click to edit"}"##
                .into(),
            calls: 0,
        };
        let out = std::env::temp_dir().join("flowproof-vision-honest.trace.jsonl");
        let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("records");
        assert_eq!(
            client.calls, 0,
            "a bare Type has nothing for the model to ground"
        );
        assert_eq!(summary.routing[0].route, StepAuthoringRoute::Rules);
        let warning = summary.routing[1].warning.as_deref().expect("flagged");
        assert!(warning.contains("already held before"), "{warning}");
        std::fs::remove_file(out).ok();
    }

    /// #846: a host terminal's status line, on screen before the first step
    /// and after it, was reported by the model as the first step's failure
    /// and the recording stopped. The recorder now hands the model what the
    /// screen read before the previous step, the report is refused, and the
    /// step is authored on the retry.
    #[test]
    fn a_vision_status_line_shown_all_along_does_not_stop_the_recording() {
        let spec = FlowSpec::parse(
            "name: x\napp: vision\nwindow: Erfassung\nsteps:\n  - Type Zebra42\n  - Move keyboard focus into the editable field directly below the BelDat label\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver {
            scene: Some(r#"[{"target":"text:BelDat","text":"BelDat"}]"#.into()),
            ..MockAppDriver::new(&["BelDat"])
        }
        .with_surface_text("Erfassung BelDat\n1/01 :Eingabe unvollständig");
        let mut client = ScriptedClient::new(&[
            r#"{"action":"previous_step_incomplete","evidence":"1/01 :Eingabe unvollständig"}"#,
            r#"{"action":"click","target":"text:BelDat"}"#,
        ]);
        let out = std::env::temp_dir().join("flowproof-vision-status-line.trace.jsonl");
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("the status line is not the first step's failure");
        assert_eq!(client.prompts.len(), 2, "refused once, then authored");
        assert_eq!(driver.invoked, vec!["BelDat".to_string()]);
        std::fs::remove_file(out).ok();
    }

    /// #846: told to move focus into the field under a label, the model
    /// clicked the label itself - protected text. The click goes into the
    /// field and the trace says `below`.
    #[test]
    fn a_click_on_a_label_with_its_field_under_it_goes_into_the_field() {
        let spec = FlowSpec::parse(
            "name: x
app: vision
window: Erfassung
steps:
  - Click \"BelDat\"
",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver {
            fields_drawn_below: vec!["BelDat".into()],
            ..MockAppDriver::new(&["BelDat"])
        };
        let out = std::env::temp_dir().join("flowproof-click-field-below.trace.jsonl");
        record_with_client(
            &spec,
            &mut driver,
            &out,
            Author::Rules,
            None::<&mut CountingClient>,
        )
        .expect("records");
        let trace = std::fs::read_to_string(&out).expect("trace");
        assert!(trace.contains(r#""relation":"below""#), "{trace}");
        std::fs::remove_file(out).ok();
    }

    /// #846: the model typed a value one key at a time onto a terminal's
    /// protected text; no key alone is checked, so the step passed with the
    /// field empty. A run of keys is typed as text and must appear.
    #[test]
    fn keys_pressed_one_by_one_are_typed_as_text_on_vision() {
        let key = |k: &str| ResolvedAction::PressKey {
            key: k.into(),
            modifiers: Vec::new(),
        };
        let plan = keys_typed_as_text(
            vec![key("1"), key("2"), key("3"), key("Enter"), key("y")],
            true,
        );
        assert_eq!(
            Vec::from(plan),
            vec![
                ResolvedAction::TypeFocused { text: "123".into() },
                key("Enter"),
                key("y"),
            ]
        );
        let plan = keys_typed_as_text(vec![key("1"), key("2")], false);
        assert_eq!(Vec::from(plan), vec![key("1"), key("2")], "only on vision");
    }

    /// #846: a terminal draws a label's field on the line under it. The
    /// recorder types there first and records `below`, so replay types in
    /// the same place instead of beside the label, where the default
    /// `right_of` would send it.
    #[test]
    fn a_field_drawn_under_its_label_is_recorded_below() {
        let spec = FlowSpec::parse(
            "name: x\napp: vision\nwindow: Erfassung\nsteps:\n  - Type 120345678 into the \"BelDat\" field\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver {
            fields_drawn_below: vec!["BelDat".into()],
            ..MockAppDriver::new(&["BelDat"])
        };
        let out = std::env::temp_dir().join("flowproof-field-below-label.trace.jsonl");
        record_with_client(
            &spec,
            &mut driver,
            &out,
            Author::Rules,
            None::<&mut CountingClient>,
        )
        .expect("records");
        let trace = std::fs::read_to_string(&out).expect("trace");
        assert!(trace.contains(r#""relation":"below""#), "{trace}");
        std::fs::remove_file(out).ok();
    }

    /// Plan 15, finding 21: shown only a label's OCR text, the model twice
    /// refused to type into the field under it. On vision a quoted step the
    /// grammar reads is the same anchor the model would have produced.
    #[test]
    fn a_vision_step_naming_a_quoted_field_never_asks_the_model() {
        let spec = FlowSpec::parse(
            "name: x\napp: vision\nwindow: W\nsteps:\n  - Type ada into the \"Email address\" field\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver {
            scene: Some(r#"[{"target":"text:Email address","text":"Email address"}]"#.into()),
            ..MockAppDriver::new(&["Email address"])
        };
        let mut client = CountingClient {
            reply: r##"{"action":"previous_step_incomplete","evidence":"only a label"}"##.into(),
            calls: 0,
        };
        let out = std::env::temp_dir().join("flowproof-vision-quoted.trace.jsonl");
        let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("records");
        assert_eq!(client.calls, 0);
        assert_eq!(summary.routing[0].route, StepAuthoringRoute::Rules);
        assert_eq!(
            driver.typed,
            vec![("Email address".to_string(), "ada".to_string())]
        );
        std::fs::remove_file(out).ok();
    }

    #[test]
    fn a_check_for_text_the_actions_produced_is_not_flagged() {
        let shows = |text: &str| ResolvedAction::AssertText {
            target: Target::Surface,
            expected: text.into(),
            matcher: TextMatch::Contains,
            timeout_ms: 1000,
        };
        let before = Some("Double click to edit");
        assert!(vacuous_check("x", &[shows("Zebra42")], before).is_none());
        assert!(vacuous_check("x", &[shows("Double click")], before).is_some());
        assert!(
            vacuous_check("x", &[shows("Double click")], None).is_none(),
            "no snapshot (not vision, or no actions before it): nothing to judge"
        );
    }

    /// "the 8 shows 8" is found by the very text it checks for, so it passes
    /// on a Calculator showing 5 - on the 8 key. A target found by something
    /// else, or a value the anchor does not contain, is a real check.
    #[test]
    fn a_check_found_by_the_text_it_expects_is_flagged() {
        let check = |target: Target, expected: &str| ResolvedAction::AssertText {
            target,
            expected: expected.into(),
            matcher: TextMatch::Contains,
            timeout_ms: 1000,
        };
        let warning = self_matching_check(
            "Verify that the calculator displays \"8\"",
            &[check(Target::text("8"), "8")],
        )
        .expect("the 8 shows 8 cannot fail");
        assert!(warning.contains("cannot fail"), "{warning}");
        assert!(
            self_matching_check("x", &[check(Target::nth(2, Target::text("Total: 8")), "8")])
                .is_some()
        );
        assert!(self_matching_check("x", &[check(Target::text("Total"), "8")]).is_none());
        assert!(self_matching_check("x", &[check(Target::css("#display"), "8")]).is_none());
        assert!(self_matching_check("x", &[check(Target::Surface, "8")]).is_none());
        assert!(
            self_matching_check(
                "x",
                &[check(
                    Target::text("${captured.total}"),
                    "${captured.total}"
                )]
            )
            .is_none(),
            "a reference is resolved at run time, not judged here"
        );
    }

    /// #815: a web flow that says nothing about consent records rejecting
    /// it, and says so in its trace; `consent: keep` turns it off; a
    /// surface without a browser gets nothing staged at all.
    #[test]
    fn a_web_flow_records_rejecting_consent_dialogs_unless_it_keeps_them() {
        let record_web = |extra: &str| {
            let spec = FlowSpec::parse(&format!(
                "name: x\napp: web\nurl: https://e.test/x\n{extra}steps:\n  - Click the \"8\"\n"
            ))
            .expect("parses");
            let mut driver = MockAppDriver::new(&["8"]);
            let out =
                std::env::temp_dir().join(format!("flowproof-consent-{}.trace.jsonl", extra.len()));
            record(&spec, &mut driver, &out).expect("records");
            let trace = std::fs::read_to_string(&out).expect("trace written");
            std::fs::remove_file(&out).ok();
            (driver.staged_browser, trace)
        };

        let (staged, trace) = record_web("");
        assert!(staged.expect("browser staged").reject_consent);
        assert!(trace.contains(r#""consent":"reject""#), "{trace}");

        let (staged, trace) = record_web("browser:\n  consent: keep\n");
        assert!(!staged.expect("browser staged").reject_consent);
        assert!(trace.contains(r#""consent":"keep""#), "{trace}");

        let spec = FlowSpec::parse("name: x\napp: vision\nwindow: W\nsteps:\n  - Type Zebra42\n")
            .expect("parses");
        let mut driver = MockAppDriver::new(&[]);
        let out = std::env::temp_dir().join("flowproof-consent-vision.trace.jsonl");
        record(&spec, &mut driver, &out).expect("records");
        std::fs::remove_file(out).ok();
        assert!(driver.staged_browser.is_none());
    }

    /// End to end through the recorder: the warning reaches the step's
    /// routing diagnostic, which `record` prints and `--json` carries.
    #[test]
    fn recording_a_self_matching_check_warns_on_that_step() {
        let spec = FlowSpec::parse(
            "name: Calc\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - Click the \"8\"\n  \
             - assert: the \"8\" shows 8\n",
        )
        .expect("parses");
        let mut driver = MockAppDriver::new(&["8"]).with_text("8", "8");
        let out = std::env::temp_dir().join("flowproof-self-matching-check.trace.jsonl");
        let summary = record_with_client(
            &spec,
            &mut driver,
            &out,
            Author::Rules,
            None::<&mut CountingClient>,
        )
        .expect("records - a warning, not a refusal");
        assert!(summary.routing[0].warning.is_none());
        let warning = summary.routing[1]
            .warning
            .as_deref()
            .expect("the check is flagged");
        assert!(warning.contains("cannot fail"), "{warning}");
        std::fs::remove_file(out).ok();
    }

    #[test]
    fn a_relative_go_to_without_a_url_says_what_to_write() {
        let spec = FlowSpec::parse("name: x\napp: web\nsteps:\n  - Go to /settings\n")
            .expect("spec parses");
        let mut driver = MockAppDriver::default();
        let out = std::env::temp_dir().join("flowproof-blank-relative.trace.jsonl");
        let err = record(&spec, &mut driver, &out).expect_err("nothing to resolve against");
        assert!(matches!(err, RecordError::BlankStart { .. }), "{err}");
        assert!(driver.navigations.is_empty());
        assert!(err.to_string().contains("Go to https://"), "{err}");
    }

    #[test]
    fn a_relative_go_to_after_a_page_opened_is_recorded_in_full() {
        let spec = FlowSpec::parse(
            "name: x\napp: web\nsteps:\n  - Go to https://a.example.test/start\n  - Go to /next\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver {
            url: Some("https://a.example.test/start".into()),
            ..Default::default()
        };
        let out = std::env::temp_dir().join("flowproof-blank-relative-after.trace.jsonl");
        record(&spec, &mut driver, &out).expect("resolves against the open page");
        assert_eq!(
            driver.navigations,
            vec![
                "https://a.example.test/start",
                "https://a.example.test/next"
            ]
        );
        let trace = std::fs::read_to_string(&out).expect("trace written");
        assert!(
            trace.contains("https://a.example.test/next"),
            "stored in full"
        );
        std::fs::remove_file(out).ok();
    }

    #[test]
    fn a_step_on_the_blank_page_says_the_flow_never_opened_one() {
        let spec = FlowSpec::parse("name: x\napp: web\nsteps:\n  - Click \"Submit\"\n")
            .expect("spec parses");
        let mut driver = MockAppDriver::new(&[]);
        driver.url = Some(BLANK_START.into());
        let out = std::env::temp_dir().join("flowproof-blank-click.trace.jsonl");
        let err = record(&spec, &mut driver, &out).expect_err("no page to click on");
        assert!(matches!(err, RecordError::BlankStart { .. }), "{err}");
    }

    #[test]
    fn an_element_named_too_early_is_re_authored_against_what_the_screen_became() {
        let spec = FlowSpec::parse(ADDRESS_SPEC).expect("spec parses");
        // `#billing-next` is in the inventory but not on the page — the
        // shape of a scene that has gone stale under the step using it.
        let stale = r##"[{"target":"css:#expand","tag":"button","text":"Add billing address"},
             {"target":"css:#billing-next","tag":"button","text":"Continue"}]"##;
        let current = r##"[{"target":"css:#billing","tag":"button","text":"Billing"}]"##;
        let mut driver = MockAppDriver::new(&["#expand"])
            .with_scene_sequence(&[stale, current])
            .revealing("#expand", &["#billing"]);
        driver.scene = Some(current.into());
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"click","target":"css:#expand"},
                 {"action":"click","target":"css:#billing-next"}]"##,
            r##"[{"action":"click","target":"css:#billing"}]"##,
            r##"[{"action":"step_complete"}]"##,
        ]);
        let out = std::env::temp_dir().join("flowproof-named-too-early.trace.jsonl");
        std::fs::remove_file(&out).ok();
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("the step recovers against the screen as it now is");

        assert_eq!(
            driver.invoked,
            vec!["#expand", "#billing"],
            "the control that was really there was clicked; the stale one never was"
        );
        assert_eq!(client.prompts.len(), 3);
        assert!(
            client.prompts[1].contains("not on the current screen")
                && client.prompts[1].contains("css=#billing-next"),
            "the correction names what was missing: {}",
            client.prompts[1]
        );
        std::fs::remove_file(&out).ok();
    }

    /// Records "Click Haushaltsstrom" where the model first reopens the
    /// "Produkte" menu; `open` says whether the menu is already open.
    fn record_menu_step(open: bool) -> String {
        let spec = FlowSpec::parse(
            "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  - Click Haushaltsstrom\n",
        )
        .expect("spec parses");
        let scene = r##"[{"target":"css:#produkte","tag":"a","text":"Produkte"},
             {"target":"css:#haushaltsstrom","tag":"a","text":"Haushaltsstrom"}]"##;
        let mut driver = MockAppDriver::new(&["#produkte", "#haushaltsstrom"])
            .revealing("#produkte", &["#haushaltsstrom"]);
        driver.scene = Some(scene.into());
        driver.a11y.insert(
            "#haushaltsstrom".into(),
            flowproof_driver::A11yHints {
                role: "link".into(),
                name: "Haushaltsstrom".into(),
                ancestor_role: Some("navigation".into()),
                ancestor_name: Some("Hauptnavigation".into()),
            },
        );
        if !open {
            driver.obscured = vec!["#haushaltsstrom".into()];
        }
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"click","target":"css:#produkte"},
                 {"action":"click","target":"css:#haushaltsstrom"}]"##,
            r##"[{"action":"step_complete"}]"##,
        ]);
        let out = std::env::temp_dir().join(format!("flowproof-reveal-{open}.trace.jsonl"));
        std::fs::remove_file(&out).ok();
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("records");
        assert_eq!(driver.invoked, vec!["#produkte", "#haushaltsstrom"]);
        let trace = std::fs::read_to_string(&out).expect("trace written");
        std::fs::remove_file(&out).ok();
        trace
    }

    /// The Stadtwerke Flensburg menu closed while the model authored the
    /// next step, so the step reopened it. That click is only right while
    /// the link it reveals cannot be clicked, and the trace now says so.
    #[test]
    fn a_click_that_reveals_the_next_target_runs_only_while_it_is_out_of_reach() {
        let trace = record_menu_step(false);
        let steps: Vec<&str> = trace.lines().filter(|l| l.contains("\"action\"")).collect();
        let reveal = steps
            .iter()
            .find(|l| l.contains("#produkte"))
            .expect("the reveal click is traced");
        assert!(
            reveal.contains(r#""element_receives_events":false"#),
            "{reveal}"
        );
        // Named as a person reads it, not by its selector.
        assert!(
            reveal.contains(r#"\"Haushaltsstrom\" cannot be clicked yet"#),
            "{reveal}"
        );
        let target = steps
            .iter()
            .find(|l| l.contains("#haushaltsstrom") && !l.contains("#produkte"))
            .expect("the target click is traced");
        assert!(!target.contains("guards"), "{target}");
    }

    #[test]
    fn a_click_whose_next_target_was_already_reachable_gets_no_guard() {
        let trace = record_menu_step(true);
        assert!(!trace.contains("element_receives_events"), "{trace}");
    }

    /// The budget, spent on distinct refusals until it is gone.
    ///
    /// Each new refusal earns a look; `MAX_STEP_REPLANS` caps how many. A
    /// step still arguing with the page after that is one flowproof should
    /// refuse rather than keep paying for, and the refusal is the ordinary
    /// one for the last thing it could not find.
    #[test]
    fn the_replan_budget_bounds_a_step_that_keeps_naming_ghosts() {
        let spec = FlowSpec::parse(ADDRESS_SPEC).expect("spec parses");
        let scene = r##"[{"target":"css:#ghost1","tag":"button","text":"One"},
             {"target":"css:#ghost2","tag":"button","text":"Two"},
             {"target":"css:#ghost3","tag":"button","text":"Three"},
             {"target":"css:#ghost4","tag":"button","text":"Four"}]"##;
        let mut driver = MockAppDriver::new(&["#anchor"]);
        driver.scene = Some(scene.into());
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"click","target":"css:#ghost1"}]"##,
            r##"[{"action":"click","target":"css:#ghost2"}]"##,
            r##"[{"action":"click","target":"css:#ghost3"}]"##,
            r##"[{"action":"click","target":"css:#ghost4"}]"##,
        ]);
        let out = std::env::temp_dir().join("flowproof-replan-budget.trace.jsonl");
        std::fs::remove_file(&out).ok();
        let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect_err("a step that never grounds is refused");

        assert_eq!(
            err.to_string(),
            "element for step 'Fill in the delivery address and continue' not found: \
             [css=#ghost4]"
        );
        assert_eq!(
            client.prompts.len(),
            usize::try_from(MAX_STEP_REPLANS).expect("the budget fits a usize") + 1,
            "the first authoring plus the whole budget, and then it stops"
        );
        assert!(driver.invoked.is_empty());
        std::fs::remove_file(&out).ok();
    }

    /// it authored after the page refused those values.
    struct ScriptedClient {
        replies: std::collections::VecDeque<String>,
        prompts: Vec<String>,
    }

    impl ScriptedClient {
        fn new(replies: &[&str]) -> Self {
            Self {
                replies: replies.iter().map(|r| (*r).to_string()).collect(),
                prompts: Vec::new(),
            }
        }
    }

    impl crate::ModelClient for ScriptedClient {
        fn complete(&mut self, _system: &str, user: &str) -> Result<String, crate::AgentError> {
            self.prompts.push(user.to_string());
            self.replies
                .pop_front()
                .ok_or_else(|| crate::AgentError::Authoring {
                    step: "scripted".into(),
                    reason: "the recorder asked for more replies than the test scripted".into(),
                })
        }

        fn identity(&self) -> (String, String) {
            ("openai-compatible".into(), "test-model".into())
        }
    }

    /// The refusal that names the overlay is worth paying for only if the
    /// name reaches somewhere that can act on it.
    ///
    /// Recording refuses a click another element would receive, because a
    /// trace of a click the page never saw cannot replay. The refusal names
    /// the occluder; the loop hands that name to the model, which dismisses
    /// the thing by name rather than guessing at Escape.
    #[test]
    fn an_overlay_is_named_dismissed_and_the_click_then_lands() {
        let spec = FlowSpec::parse(
            "name: Submit\napp: web\nurl: https://shop.test/submit\nsteps:\n  \
             - Submit the order\n",
        )
        .expect("spec parses");
        let scene = r##"[{"target":"css:#submit","tag":"button","text":"Submit"},
             {"target":"css:#close-toast","tag":"button","text":"Dismiss"}]"##;
        let mut driver = MockAppDriver::new(&["#submit", "#close-toast"])
            .with_occluder("a `div.toast`", &["#submit"])
            .dismissing("#close-toast", &["#submit"]);
        driver.scene = Some(scene.into());
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"click","target":"css:#submit"}]"##,
            r##"[{"action":"click","target":"css:#close-toast"},
                 {"action":"click","target":"css:#submit"}]"##,
            r##"[{"action":"step_complete"}]"##,
        ]);
        let out = std::env::temp_dir().join("flowproof-overlay-dismissed.trace.jsonl");
        std::fs::remove_file(&out).ok();
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("the overlay is dismissed and the click records");

        assert_eq!(
            driver.invoked,
            vec!["#close-toast", "#submit"],
            "dismissed first, then the click the page could finally receive"
        );
        assert_eq!(client.prompts.len(), 3);
        assert!(
            client.prompts[1].contains("a `div.toast` would receive that click"),
            "the correction names the occluder, not just that one exists: {}",
            client.prompts[1]
        );
        std::fs::remove_file(&out).ok();
    }

    const ADDRESS_SPEC: &str = "\
name: Checkout
app: web
url: https://shop.test/checkout
steps:
  - Fill in the delivery address and continue
";

    /// A form the page rejects, offered a correction the page rejects the
    /// same way.
    ///
    /// The guard used to dedupe the whole recovery on the set of rejected
    /// fields, so the second identical rejection failed to claim the key,
    /// fell out of the `if`, and clicked — recording the wizard walking away
    /// from a red form as a success. That is a false green, priority 1: the
    /// only defect class that destroys the product's value. It must be a
    /// refusal, and the refusal must name the fields that stayed wrong.
    #[test]
    fn a_second_identical_rejection_refuses_instead_of_clicking_through() {
        let spec = FlowSpec::parse(
            "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the email and continue\n",
        )
        .expect("spec parses");
        let rejected_scene = r##"[{"target":"css:#email","tag":"input","label":"Email",
             "invalid":true,"rule":"must be a work address"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
        let mut driver = MockAppDriver::new(&["#email", "#next"]);
        driver.scene = Some(rejected_scene.into());
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"type_text","target":"css:#email","text":"me@home.example"},
                 {"action":"click","target":"css:#next"}]"##,
            r##"[{"action":"type_text","target":"css:#email","text":"me@else.example"},
                 {"action":"click","target":"css:#next"}]"##,
        ]);
        let out = std::env::temp_dir().join("flowproof-rejected-twice.trace.jsonl");
        std::fs::remove_file(&out).ok();
        let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect_err("a form the page still rejects is not recordable");

        assert!(
            driver.invoked.is_empty(),
            "the click must never land on a rejected form, but it did: {:?}",
            driver.invoked
        );
        let message = err.to_string();
        assert!(
            message.contains("css:#email") && message.contains("must be a work address"),
            "the refusal names the field and the rule it kept breaking: {message}"
        );
        assert!(
            message.contains("was not recorded"),
            "and says the click was not written to the trace: {message}"
        );
        assert!(
            !out.exists(),
            "and no trace is left behind claiming the step succeeded"
        );
        // Exactly one correction was asked for: the first reply, then the
        // remainder. A third would mean the dedupe key stopped working.
        assert_eq!(client.prompts.len(), 2);
        assert!(
            client.prompts[1].contains("REJECTED"),
            "the second prompt is the correction request: {}",
            client.prompts[1]
        );
        std::fs::remove_file(&out).ok();
    }

    /// The other half, so the refusal above cannot be satisfied by refusing
    /// everything: when the correction DOES take, the click still leaves the
    /// screen and the step records normally.
    #[test]
    fn a_rejection_the_correction_fixes_still_leaves_the_screen() {
        let spec = FlowSpec::parse(
            "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the email and continue\n",
        )
        .expect("spec parses");
        let rejected_scene = r##"[{"target":"css:#email","tag":"input","label":"Email",
             "invalid":true,"rule":"must be a work address"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
        let accepted_scene = r##"[{"target":"css:#email","tag":"input","label":"Email"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
        // Three reads happen while the page is still refusing: authoring,
        // the guard that catches it, and the re-authoring against it. The
        // fourth is the guard looking again after the correction was typed,
        // and by then the page has accepted it.
        let mut driver = MockAppDriver::new(&["#email", "#next"]).with_scene_sequence(&[
            rejected_scene,
            rejected_scene,
            rejected_scene,
        ]);
        driver.scene = Some(accepted_scene.into());
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"type_text","target":"css:#email","text":"me@home.example"},
                 {"action":"click","target":"css:#next"}]"##,
            r##"[{"action":"type_text","target":"css:#email","text":"me@work.example"},
                 {"action":"click","target":"css:#next"}]"##,
            r##"[{"action":"step_complete"}]"##,
        ]);
        let out = std::env::temp_dir().join("flowproof-rejected-then-fixed.trace.jsonl");
        std::fs::remove_file(&out).ok();
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("the corrected form records");

        assert_eq!(
            driver.invoked,
            vec!["#next"],
            "the click lands exactly once — the corrected plan carries it, so nothing \
             is held back and replayed on top"
        );
        assert_eq!(
            driver.typed,
            vec![
                ("#email".to_string(), "me@home.example".to_string()),
                ("#email".to_string(), "me@work.example".to_string()),
            ],
            "the refused value, then the one the page accepted"
        );
        std::fs::remove_file(&out).ok();
    }

    /// A write the guard never saw refused is untouched, however many times
    /// its neighbour fumbled - and the click that leaves the screen is
    /// recorded exactly once, not once per attempt.
    #[test]
    fn an_unrefused_neighbour_survives_the_prune_and_the_click_lands_once() {
        let spec = FlowSpec::parse(
            "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the form and continue\n",
        )
        .expect("spec parses");
        let rejected = r##"[{"target":"css:#name","tag":"input","label":"Name","value":"Ada"},
             {"target":"css:#email","tag":"input","label":"Email",
              "value":"me@home.example","invalid":true,"rule":"must be a work address"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
        let accepted = r##"[{"target":"css:#name","tag":"input","label":"Name","value":"Ada"},
             {"target":"css:#email","tag":"input","label":"Email","value":"me@work.example"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
        let mut driver = MockAppDriver::new(&["#name", "#email", "#next"])
            .with_scene_sequence(&[rejected, rejected, rejected]);
        driver.scene = Some(accepted.into());
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"type_text","target":"css:#name","text":"Ada"},
                 {"action":"type_text","target":"css:#email","text":"me@home.example"},
                 {"action":"click","target":"css:#next"}]"##,
            r##"[{"action":"type_text","target":"css:#email","text":"me@work.example"},
                 {"action":"click","target":"css:#next"}]"##,
            r##"[{"action":"step_complete"}]"##,
        ]);
        let out = std::env::temp_dir().join("flowproof-neighbour-survives.trace.jsonl");
        std::fs::remove_file(&out).ok();
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("the corrected form records");
        let trace = std::fs::read_to_string(&out).expect("trace readable");
        assert_eq!(
            trace.matches(r#""text":"Ada""#).count(),
            1,
            "the write nobody refused stays exactly where it was:\n{trace}"
        );
        assert!(!trace.contains("me@home.example"));
        assert_eq!(
            trace.matches(r#""type":"click""#).count(),
            1,
            "the click that leaves the screen is recorded once:\n{trace}"
        );
        std::fs::remove_file(&out).ok();
    }

    /// A capture between the refused write and the correction read the page
    /// WITH the fumble in it. A trace without the fumble would replay a
    /// different observation than the one recording verified - so the prune
    /// stands down and the journal is kept, refused value and all.
    #[test]
    fn an_observer_between_fumble_and_correction_blocks_the_prune() {
        let spec = FlowSpec::parse(
            "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the email, remember the preview, and continue\n",
        )
        .expect("spec parses");
        let rejected = r##"[{"target":"css:#email","tag":"input","label":"Email",
             "value":"me@home.example","invalid":true,"rule":"must be a work address"},
             {"target":"css:#preview","tag":"div","text":"me@home.example"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
        let accepted = r##"[{"target":"css:#email","tag":"input","label":"Email",
             "value":"me@work.example"},
             {"target":"css:#preview","tag":"div","text":"me@work.example"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
        let mut driver = MockAppDriver::new(&["#email", "#preview", "#next"])
            .with_scene_sequence(&[rejected, rejected, rejected]);
        driver.scene = Some(accepted.into());
        driver
            .texts
            .insert("#preview".into(), "me@home.example".into());
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"type_text","target":"css:#email","text":"me@home.example"},
                 {"action":"capture_text","target":"css:#preview","name":"preview"},
                 {"action":"click","target":"css:#next"}]"##,
            r##"[{"action":"type_text","target":"css:#email","text":"me@work.example"},
                 {"action":"click","target":"css:#next"}]"##,
            r##"[{"action":"step_complete"}]"##,
        ]);
        let out = std::env::temp_dir().join("flowproof-observer-blocks-prune.trace.jsonl");
        std::fs::remove_file(&out).ok();
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("the corrected form records");
        let trace = std::fs::read_to_string(&out).expect("trace readable");
        assert!(
            trace.contains("me@home.example"),
            "the capture saw the fumbled page, so the fumble stays in the record:\n{trace}"
        );
        std::fs::remove_file(&out).ok();
    }

    /// A value the page refused does not reach the trace. The correction
    /// still ran against the live app - the fumble happened - but the record
    /// reads as the one line a person would have left: the value that stuck.
    ///
    /// The rejection here is a non-numeric rule, so the grounding-time range
    /// challenge does not pre-empt it - the page is the one that says no, and
    /// this is the path that drops what the page refused from the trace.
    #[test]
    fn a_refused_value_is_dropped_and_only_the_accepted_one_is_recorded() {
        let spec = FlowSpec::parse(
            "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the email and continue\n",
        )
        .expect("spec parses");
        let rejected = r##"[{"target":"css:#email","tag":"input","label":"Email",
             "value":"me@home.example","invalid":true,"rule":"must be a work address"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
        let accepted = r##"[{"target":"css:#email","tag":"input","label":"Email",
             "value":"me@work.example"},{"target":"css:#next","tag":"button","text":"Next"}]"##;
        let mut driver = MockAppDriver::new(&["#email", "#next"])
            .with_scene_sequence(&[rejected, rejected, rejected]);
        driver.scene = Some(accepted.into());
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"type_text","target":"css:#email","text":"me@home.example"},
                 {"action":"click","target":"css:#next"}]"##,
            r##"[{"action":"type_text","target":"css:#email","text":"me@work.example"},
                 {"action":"click","target":"css:#next"}]"##,
            r##"[{"action":"step_complete"}]"##,
        ]);
        let out = std::env::temp_dir().join("flowproof-refused-value-dropped.trace.jsonl");
        std::fs::remove_file(&out).ok();
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("the corrected form records");

        // The live app saw the fumble: both values were typed.
        assert_eq!(
            driver.typed,
            vec![
                ("#email".to_string(), "me@home.example".to_string()),
                ("#email".to_string(), "me@work.example".to_string()),
            ],
            "the correction ran against the app - the refused value, then the accepted one"
        );

        // The trace did not.
        let trace = std::fs::read_to_string(&out).expect("trace readable");
        assert!(
            !trace.contains("me@home.example"),
            "the value the page refused is not in the trace:\n{trace}"
        );
        assert_eq!(
            trace.matches(r#""text":"me@work.example""#).count(),
            1,
            "the accepted value is recorded exactly once:\n{trace}"
        );
        // And the ids that survived are contiguous - a middle removal
        // renumbered, so no gap.
        let ids: Vec<String> = trace
            .lines()
            .skip(1)
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter_map(|v| v["id"].as_str().map(str::to_string))
            .collect();
        let expected: Vec<String> = (1..=ids.len()).map(|n| format!("s{n:04}")).collect();
        assert_eq!(ids, expected, "step ids stay contiguous after the drop");
        std::fs::remove_file(&out).ok();
    }

    /// What a failed recording hands back is what a repair retry replays:
    /// every step that passed, none of the one that failed, so the retry
    /// asks the model only about the step it patched.
    #[test]
    fn a_failed_recording_hands_back_the_steps_that_passed() {
        let spec = FlowSpec::parse(
            "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the email and continue\n  - Save the profile\n  - Publish it\n",
        )
        .expect("spec parses");
        let scene = r##"[{"target":"css:#email","tag":"input","label":"Email"},
             {"target":"css:#next","tag":"button","text":"Next"},
             {"target":"css:#save","tag":"button","text":"Save"},
             {"target":"css:#publish","tag":"button","text":"Publish"}]"##;
        let dir = std::env::temp_dir().join("flowproof-failed-hands-back-passed");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let out = dir.join("signup.trace.jsonl");
        let _ = std::fs::remove_file(&out);
        let options = flowproof_driver::RecordingOptions::default;

        // The model answers the first two steps and has nothing for the third.
        let mut driver = MockAppDriver::new(&["#email", "#next", "#save", "#publish"]);
        driver.scene = Some(scene.into());
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"type_text","target":"css:#email","text":"me@work.example"},
                 {"action":"click","target":"css:#next"}]"##,
            r##"[{"action":"click","target":"css:#save"}]"##,
        ]);
        let failed = record_with_reuse_located(
            &spec,
            &mut driver,
            &out,
            Author::Auto,
            Some(&mut client),
            None,
            options(),
            None,
        )
        .expect_err("the third step has no answer");
        let intents: Vec<&str> = failed.completed.iter().map(|s| s.intent.as_str()).collect();
        assert_eq!(
            intents,
            [
                "Fill in the email and continue",
                "Fill in the email and continue",
                "Save the profile"
            ]
        );
        let ids: Vec<&str> = failed.completed.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["s0001", "s0002", "s0003"]);
        assert!(!out.exists(), "a failed recording writes no trace");

        // Replaying them, the model is asked about the third step only.
        let mut driver = MockAppDriver::new(&["#email", "#next", "#save", "#publish"]);
        driver.scene = Some(scene.into());
        let mut client =
            ScriptedClient::new(&[r##"[{"action":"click","target":"css:#publish"}]"##]);
        let summary = record_with_reuse_located(
            &spec,
            &mut driver,
            &out,
            Author::Auto,
            Some(&mut client),
            Some(&failed.completed),
            options(),
            None,
        )
        .expect("the retry records");
        assert_eq!(
            client.prompts.len(),
            1,
            "only the step that failed is authored"
        );
        assert_eq!(summary.reused_steps, 3);
        assert_eq!(summary.steps, 4);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// What an earlier recording left about the step it stopped at reaches
    /// the model for that step and no other: the note is about one screen,
    /// and on any other step it would be noise at best.
    #[test]
    fn only_the_step_a_recording_stopped_at_is_authored_with_its_guidance() {
        let spec = FlowSpec::parse(
            "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the email\n  - Save the profile\n  - Publish it\n",
        )
        .expect("spec parses");
        let dir = std::env::temp_dir().join("flowproof-guided-stuck-step");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let out = dir.join("signup.trace.jsonl");
        let mut driver = MockAppDriver::new(&["#email", "#save", "#publish"]);
        driver.scene = Some(
            r##"[{"target":"css:#email","tag":"input","label":"Email"},
             {"target":"css:#save","tag":"button","text":"Save"},
             {"target":"css:#publish","tag":"button","text":"Publish"}]"##
                .into(),
        );
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"type_text","target":"css:#email","text":"me@work.example"}]"##,
            r##"[{"action":"click","target":"css:#save"}]"##,
            r##"[{"action":"click","target":"css:#publish"}]"##,
        ]);
        let guidance = crate::StepGuidance {
            intent: "Save the profile".into(),
            earlier: vec!["Pressed the Publish button instead.".into()],
            note: Some("Save is the button under the form, not the one in the header.".into()),
        };
        record_with_reuse_located(
            &spec,
            &mut driver,
            &out,
            Author::Auto,
            Some(&mut client),
            None,
            flowproof_driver::RecordingOptions::default(),
            Some(&guidance),
        )
        .expect("records");
        assert_eq!(client.prompts.len(), 3);
        assert!(client.prompts[1].contains("Pressed the Publish button instead."));
        assert!(client.prompts[1].contains("the button under the form"));
        for other in [&client.prompts[0], &client.prompts[2]] {
            assert!(!other.contains("the button under the form"));
            assert!(!other.contains("An earlier recording of this flow"));
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The rejected-form guard is scoped to model authoring, and stays that
    /// way.
    ///
    /// It exists because the authoring scene is captured before the step
    /// types anything, so only a plan the model is still holding can be
    /// corrected by what validation then said. A REUSED step carries a
    /// decision a human already reviewed in a trace; second-guessing it
    /// would make an incremental re-record start refusing pages it recorded
    /// yesterday.
    #[test]
    fn a_reused_step_is_not_second_guessed_by_the_rejected_form_guard() {
        let spec = FlowSpec::parse(
            "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Fill in the email and continue\n",
        )
        .expect("spec parses");
        let accepted = r##"[{"target":"css:#email","tag":"input","label":"Email"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
        let rejected = r##"[{"target":"css:#email","tag":"input","label":"Email",
             "invalid":true,"rule":"must be a work address"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
        let dir = std::env::temp_dir().join("flowproof-reused-not-second-guessed");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let out = dir.join("signup.trace.jsonl");

        let mut driver = MockAppDriver::new(&["#email", "#next"]);
        driver.scene = Some(accepted.into());
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"type_text","target":"css:#email","text":"me@work.example"},
                 {"action":"click","target":"css:#next"}]"##,
        ]);
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("the original records");
        let (_, old_steps) = load_steps(&out);

        // Re-record against a page that is now flagging the field. The
        // reused plan runs unchanged and nothing is asked of the model.
        let mut driver = MockAppDriver::new(&["#email", "#next"]);
        driver.scene = Some(rejected.into());
        let mut client =
            ScriptedClient::new(&[r##"[{"action":"click","target":"css:#WRONG-IF-CALLED"}]"##]);
        let summary = record_with_reuse(
            &spec,
            &mut driver,
            &out,
            Author::Auto,
            Some(&mut client),
            Some(&old_steps),
        )
        .expect("the reused step records");

        assert!(
            client.prompts.is_empty(),
            "a reused step consults nothing — the loop must not have given it a reason to"
        );
        assert_eq!(summary.routing[0].route, StepAuthoringRoute::Reused);
        assert_eq!(summary.reused_steps, 2);
        assert_eq!(driver.invoked, vec!["#next"]);
        assert_eq!(
            driver.typed,
            vec![("#email".to_string(), "me@work.example".to_string())]
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// One screen, one spec step, and a click the page moved out from under
    /// the plan: accepting the cookie notice re-renders the form, taking
    /// `#continue` away and putting `#next` in its place.
    ///
    /// The scene is deliberately held still while the ELEMENTS change. Both
    /// tests below turn on which actions ran, not on what the model could
    /// see, and a scene that also moved would make the two recordings ground
    /// against different inventories for reasons unrelated to the claim.
    const COOKIE_SCENE: &str = r##"[{"target":"css:#accept-cookies","tag":"button","text":"Accept"},
         {"target":"css:#email","tag":"input","label":"Email"},
         {"target":"css:#continue","tag":"button","text":"Continue"},
         {"target":"css:#next","tag":"button","text":"Next"}]"##;

    fn cookie_spec() -> FlowSpec {
        FlowSpec::parse(
            "name: Signup\napp: web\nurl: https://example.test\nsteps:\n  \
             - Accept the cookie notice, enter the email and continue\n",
        )
        .expect("spec parses")
    }

    /// The page as it behaves in both recordings: accepting the notice
    /// swaps the button, so `#continue` is gone by the time a plan built
    /// against it gets there.
    fn cookie_page() -> MockAppDriver {
        let mut driver = MockAppDriver::new(&["#accept-cookies", "#email", "#continue"])
            .with_surface_text("Accept cookies to continue. Email. Next.")
            .revealing("#accept-cookies", &["#next"])
            .hiding("#accept-cookies", &["#continue"]);
        driver.scene = Some(COOKIE_SCENE.into());
        driver
    }

    /// The "Already performed" block of a continuation prompt, verbatim.
    ///
    /// Read as a block rather than by searching the whole prompt: the prompt
    /// also carries the refusal and the element inventory, so every selector
    /// in the flow appears in it somewhere. Only this block claims anything
    /// HAPPENED.
    fn already_performed(prompt: &str) -> Vec<String> {
        let head = "Already performed - never repeat these:\n";
        let start = prompt.find(head).expect("the prompt is a continuation") + head.len();
        let rest = &prompt[start..];
        let end = rest
            .find("\nThe next planned action was refused:")
            .expect("the block is closed by the refusal");
        rest[..end]
            .lines()
            .map(|line| line.trim().to_string())
            .collect()
    }

    /// A step is re-authored from where it actually got to, not from where
    /// its plan got to.
    ///
    /// The two are different the moment an action is refused: the click on
    /// `#continue` was planned, was rejected before it reached the driver,
    /// and never happened. Listing it as "already performed" would tell the
    /// model the step is further along than it is - so it would author the
    /// remainder AFTER a click that never landed, and the recording would
    /// silently lose the action that leaves the screen. The prompt therefore
    /// lists exactly the two actions that ran, in order, and nothing else.
    #[test]
    fn a_continuation_prompt_lists_only_the_actions_that_ran() {
        let spec = cookie_spec();
        let mut driver = cookie_page();
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"click","target":"css:#accept-cookies"},
                 {"action":"type_text","target":"css:#email","text":"ada@example.test"},
                 {"action":"click","target":"css:#continue"}]"##,
            r##"[{"action":"click","target":"css:#next"}]"##,
            r##"[{"action":"step_complete"}]"##,
        ]);
        let out = std::env::temp_dir().join("flowproof-continuation-prompt.trace.jsonl");
        std::fs::remove_file(&out).ok();
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("the re-authored step records");

        assert_eq!(
            client.prompts.len(),
            3,
            "one authoring call, one continuation and its step_complete, no more"
        );
        let performed = already_performed(&client.prompts[1]);
        assert_eq!(
            performed,
            vec![
                "1. clicked Css(\"#accept-cookies\")".to_string(),
                "2. typed \"ada@example.test\" into Css(\"#email\")".to_string(),
            ],
            "only what ran, in the order it ran: {performed:?}"
        );
        assert!(
            !performed.iter().any(|line| line.contains("#continue")),
            "the refused click never ran and must not be reported as done: {performed:?}"
        );
        // The other half of the same fact, seen from the driver: the plan
        // named three actions and the page took two.
        assert_eq!(driver.invoked, vec!["#accept-cookies", "#next"]);
        std::fs::remove_file(&out).ok();
    }

    /// A step whose remainder is on a screen that does not exist yet.
    ///
    /// The model can only ground against the inventory it was given, so a
    /// step spanning two screens used to be unauthorable: name the second
    /// screen's controls and the reply is refused as ungrounded, omit them
    /// and the step is silently half done. It now ends its reply with
    /// `step_continues`, flowproof performs what was grounded, reads the
    /// screen those actions produced, and asks for the rest against that.
    ///
    /// The trace is unaffected — it records the actions that ran, never the
    /// deliberation — so this replays exactly like a single-reply step.
    #[test]
    fn a_step_that_spans_two_screens_is_authored_in_two_installments() {
        let spec = FlowSpec::parse(ADDRESS_SPEC).expect("spec parses");
        let first_screen = r##"[{"target":"css:#street","tag":"input","label":"Street"},
             {"target":"css:#next","tag":"button","text":"Next"}]"##;
        let second_screen = r##"[{"target":"css:#city","tag":"input","label":"City"},
             {"target":"css:#finish","tag":"button","text":"Finish"}]"##;
        // Read once to author, once by the rejected-form guard ahead of the
        // click, and a third time by the replan — which is the first read
        // that can see what that click produced.
        let mut driver = MockAppDriver::new(&["#street", "#next"])
            .with_scene_sequence(&[first_screen, first_screen, second_screen])
            .revealing("#next", &["#city", "#finish"]);
        driver.scene = Some(second_screen.into());
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"type_text","target":"css:#street","text":"1 Main"},
                 {"action":"click","target":"css:#next"},
                 {"action":"step_continues"}]"##,
            r##"[{"action":"type_text","target":"css:#city","text":"Vienna"},
                 {"action":"click","target":"css:#finish"}]"##,
            r##"[{"action":"step_complete"}]"##,
        ]);
        let out = std::env::temp_dir().join("flowproof-two-installments.trace.jsonl");
        std::fs::remove_file(&out).ok();
        let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("a step spanning two screens records");

        assert_eq!(
            driver.typed,
            vec![
                ("#street".to_string(), "1 Main".to_string()),
                ("#city".to_string(), "Vienna".to_string()),
            ],
            "both screens were filled in, in the order the page offered them"
        );
        assert_eq!(driver.invoked, vec!["#next", "#finish"]);
        assert_eq!(
            summary.steps, 4,
            "one spec step, four trace actions — the installments are an authoring \
             detail and leave no seam in the trace"
        );
        assert_eq!(
            summary.routing.len(),
            1,
            "and still exactly one routing decision, on the Llm route"
        );
        assert_eq!(summary.routing[0].route, StepAuthoringRoute::Llm);
        assert_eq!(
            client.prompts.len(),
            3,
            "authored, asked for the rest, then asked to confirm it is done"
        );
        assert!(
            client.prompts[1].contains("PARTWAY DONE")
                && client.prompts[1].contains("typed \"1 Main\""),
            "the second prompt names what already ran so it is not repeated: {}",
            client.prompts[1]
        );
        std::fs::remove_file(&out).ok();
    }

    /// A step can span more than two screens. The sentence the system prompt
    /// teaches for a first reply has to mean the same thing in a
    /// continuation, or the second installment fails as an unknown action -
    /// after the model followed the instruction it was given.
    #[test]
    fn a_step_may_be_authored_across_three_screens() {
        let spec = FlowSpec::parse(
            "name: Quote\napp: web\nurl: https://example.test\nsteps:\n               - Fill in what sending the quote needs and send it\n",
        )
        .expect("spec parses");
        let one = r##"[{"target":"css:#a","tag":"button","text":"A"}]"##;
        let two = r##"[{"target":"css:#b","tag":"button","text":"B"}]"##;
        let three = r##"[{"target":"css:#c","tag":"button","text":"C"}]"##;
        // Two reads per screen: the authoring (or re-authoring) call, and the
        // guard that looks for rejected fields before the click that leaves.
        let mut driver = MockAppDriver::new(&["#a", "#b", "#c"])
            .with_scene_sequence(&[one, one, two, two, three, three]);
        driver.scene = Some(three.into());
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"click","target":"css:#a"},{"action":"step_continues"}]"##,
            r##"[{"action":"click","target":"css:#b"},{"action":"step_continues"}]"##,
            r##"[{"action":"click","target":"css:#c"}]"##,
            r##"[{"action":"step_complete"}]"##,
        ]);
        let out = std::env::temp_dir().join("flowproof-three-screens.trace.jsonl");
        std::fs::remove_file(&out).ok();
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("a three-screen step records");
        assert_eq!(
            driver.invoked,
            vec!["#a", "#b", "#c"],
            "every installment ran, in order"
        );
        std::fs::remove_file(&out).ok();
    }

    /// A continuation reply that simply stops does not end the step. The
    /// page refused the first "Send code", the model sent it again and
    /// stopped there, and the step used to record green without ever
    /// signing in. Once a step has needed a second look, only the model's own
    /// `step_complete` ends it.
    #[test]
    fn a_continued_step_ends_only_on_step_complete() {
        let spec = FlowSpec::parse(
            "name: Login\napp: web\nurl: https://example.test\nsteps:\n  \
             - Sign in with ada@example.test and code 123456\n",
        )
        .expect("spec parses");
        let scene = r##"[{"target":"css:#email","tag":"input","label":"Email"},
             {"target":"css:#send","tag":"button","text":"Send code"},
             {"target":"css:#code","tag":"input","label":"Code"},
             {"target":"css:#verify","tag":"button","text":"Verify"}]"##;
        let mut driver = MockAppDriver::new(&["#email", "#send", "#code", "#verify"]);
        driver.scene = Some(scene.into());
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"type_text","target":"css:#email","text":"ada@example.test"},
                 {"action":"click","target":"css:#send"},
                 {"action":"step_continues"}]"##,
            r##"[{"action":"click","target":"css:#send"}]"##,
            r##"[{"action":"type_text","target":"css:#code","text":"123456"},
                 {"action":"click","target":"css:#verify"}]"##,
            r##"[{"action":"step_complete"}]"##,
        ]);
        let out = std::env::temp_dir().join("flowproof-continued-step-complete.trace.jsonl");
        std::fs::remove_file(&out).ok();
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("the step records once the model says it is complete");
        assert_eq!(
            driver.invoked,
            vec!["#send", "#send", "#verify"],
            "the retried send did not end the step; the code was entered and verified"
        );
        assert_eq!(
            client.prompts.len(),
            4,
            "authored, continued twice, confirmed"
        );
        std::fs::remove_file(&out).ok();
    }

    /// A value the flow never gets, or an app it cannot drive, fails the same
    /// way on every attempt, so repair must not spend another run on it.
    #[test]
    fn only_configuration_failures_are_setup_errors() {
        let missing = RecordError::Secret(flowproof_trace::secret::MissingSecret {
            var: "SAP_INVOICE_DOCUMENT".into(),
        });
        assert!(missing.is_setup_error());
        assert!(RecordError::UnknownApp("teletype".into()).is_setup_error());
        let not_found = RecordError::ElementNotFound {
            intent: "Click Save".into(),
            selector: "css:#save".into(),
            hint: None,
        };
        assert!(
            !not_found.is_setup_error(),
            "a missing element may be repairable"
        );
    }

    /// Calculator's `=` is drawn only as strokes, and vision never finds it.
    /// The recording says why, and what to write instead - only for a
    /// driver that reads by OCR, and only for a symbol.
    #[test]
    fn a_symbol_an_ocr_driver_cannot_find_says_why() {
        let symbol = UiaSelector {
            name: Some("=".into()),
            ..UiaSelector::default()
        };
        let word = UiaSelector {
            name: Some("Submit".into()),
            ..UiaSelector::default()
        };
        let mut vision = flowproof_driver::mock::MockAppDriver::new(&[]);
        vision.ocr = true;
        let hint = ocr_symbol_hint(&mut vision, &symbol)
            .expect("asks")
            .expect("a hint");
        assert!(hint.contains("`Type <symbol>`"), "{hint}");
        assert!(ocr_symbol_hint(&mut vision, &word).expect("asks").is_none());
        let mut uia = flowproof_driver::mock::MockAppDriver::new(&[]);
        assert!(ocr_symbol_hint(&mut uia, &symbol).expect("asks").is_none());
        let err = RecordError::ElementNotFound {
            intent: "Click the \"=\" button".into(),
            selector: "name==".into(),
            hint: Some(hint),
        };
        assert!(
            err.to_string().ends_with("presses that key instead"),
            "{err}"
        );
    }

    /// A step the model never stops continuing is REFUSED, not quietly
    /// recorded as finished. Breaking here would write down a step the model
    /// itself said was unfinished, and a trace short of actions replays green
    /// for ever while asserting less than it claims to.
    #[test]
    fn a_step_that_never_stops_continuing_is_refused_by_name() {
        let spec = FlowSpec::parse(
            "name: Quote\napp: web\nurl: https://example.test\nsteps:\n               - Fill in what sending the quote needs and send it\n",
        )
        .expect("spec parses");
        let scene = r##"[{"target":"css:#a","tag":"button","text":"A"}]"##;
        let mut driver = MockAppDriver::new(&["#a"]);
        driver.scene = Some(scene.into());
        let forever = r##"[{"action":"click","target":"css:#a"},{"action":"step_continues"}]"##;
        let mut client = ScriptedClient::new(&[forever, forever, forever, forever, forever]);
        let out = std::env::temp_dir().join("flowproof-never-stops.trace.jsonl");
        std::fs::remove_file(&out).ok();
        let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect_err("a step that never finishes is refused");
        let message = err.to_string();
        assert!(
            message.contains("still had more to do"),
            "the refusal names the promise that was left outstanding: {message}"
        );
        assert!(
            !out.exists(),
            "a step the model left unfinished writes no trace"
        );
        std::fs::remove_file(&out).ok();
    }

    /// The floor stays where it is. `step_continues` alone is not an answer
    /// in a FIRST reply: a step must do something, and lifting that for the
    /// sentinel's sake is exactly how a step comes to record zero actions and
    /// report success - a trace that replays green having asserted nothing.
    #[test]
    fn a_lone_continuation_sentinel_cannot_start_a_step() {
        let spec = FlowSpec::parse(
            "name: Quote\napp: web\nurl: https://example.test\nsteps:\n               - Fill in the applicant name\n",
        )
        .expect("spec parses");
        let scene = r##"[{"target":"css:#a","tag":"button","text":"A"}]"##;
        let mut driver = MockAppDriver::new(&["#a"]);
        driver.scene = Some(scene.into());
        let mut client = ScriptedClient::new(&[
            r##"[{"action":"step_continues"}]"##,
            r##"[{"action":"step_complete"}]"##,
        ]);
        let out = std::env::temp_dir().join("flowproof-lone-sentinel.trace.jsonl");
        std::fs::remove_file(&out).ok();
        let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect_err("a step that authors nothing is refused");
        assert!(
            driver.invoked.is_empty(),
            "nothing was performed, so nothing may be recorded: {:?}",
            driver.invoked
        );
        assert!(
            !out.exists(),
            "a step that did nothing writes no trace: {err}"
        );
        std::fs::remove_file(&out).ok();
    }

    /// The runaway bound survives being authored in pieces.
    ///
    /// A per-reply cap cannot see a step assembled across installments, so
    /// the bound that matters is the one counting what actually RAN. Without
    /// it the closed loop is a way to spend a whole budget one reply at a
    /// time.
    #[test]
    fn the_runaway_bound_still_bites_when_a_step_is_authored_in_installments() {
        let spec = FlowSpec::parse(
            "name: Notes\napp: web\nurl: https://example.test\nsteps:\n  \
             - Write the note\n",
        )
        .expect("spec parses");
        let scene = r##"[{"target":"css:#note","tag":"input","label":"Note"}]"##;
        let mut driver = MockAppDriver::new(&["#note"]);
        driver.scene = Some(scene.into());

        // Exactly the per-reply maximum, then one more in the remainder.
        let mut lines: Vec<String> = (0..crate::author::MAX_STEP_ACTIONS)
            .map(|i| {
                format!(r##"{{"action":"type_text","target":"css:#note","text":"line {i}"}}"##)
            })
            .collect();
        lines.push(r##"{"action":"step_continues"}"##.to_string());
        let first = format!("[{}]", lines.join(","));
        let mut client = ScriptedClient::new(&[
            first.as_str(),
            r##"[{"action":"type_text","target":"css:#note","text":"one too many"}]"##,
        ]);
        let out = std::env::temp_dir().join("flowproof-installment-runaway.trace.jsonl");
        std::fs::remove_file(&out).ok();
        let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect_err("a step that never ends is refused");

        let message = err.to_string();
        assert!(
            message.contains(&format!(
                "one step to finish within {} actions",
                crate::author::MAX_STEP_ACTIONS
            )) && message.contains("a model looping"),
            "the bound names itself: {message}"
        );
        assert_eq!(
            driver.typed.len(),
            crate::author::MAX_STEP_ACTIONS + 1,
            "it stops on the action that crosses the bound, not a moment later"
        );
        assert!(!out.exists());
        std::fs::remove_file(&out).ok();
    }

    const CALC_SPEC: &str = "\
name: Add two numbers
app: calc
steps:
  - Type 5
  - Press plus
  - Type 3
  - Press equals
  - assert: display shows 8
";

    const CALC_ELEMENTS: [&str; 5] = [
        "num5Button",
        "num3Button",
        "plusButton",
        "equalButton",
        "CalculatorResults",
    ];

    #[test]
    fn records_the_calc_flow_against_a_mock() {
        let spec = FlowSpec::parse(CALC_SPEC).expect("spec parses");
        let mut driver =
            MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
        let dir = std::env::temp_dir().join("flowproof-recorder-test");
        let out = dir.join("calc.trace.jsonl");
        let summary = record(&spec, &mut driver, &out).expect("recording succeeds");

        assert_eq!(summary.steps, 5); // 4 presses + 1 assert
        assert_eq!(
            driver.launched,
            Some(("calc.exe".to_string(), "Calculator".to_string()))
        );
        // Recording really performed the flow.
        assert_eq!(
            driver.invoked,
            vec!["num5Button", "plusButton", "num3Button", "equalButton"]
        );

        let contents = std::fs::read_to_string(&out).expect("trace written");
        let lines: Vec<_> = contents.lines().collect();
        assert_eq!(lines.len(), 6);
        assert!(matches!(
            TraceLine::parse(lines[0]).expect("header parses"),
            TraceLine::Header(_)
        ));
        for line in &lines[1..] {
            assert!(matches!(
                TraceLine::parse(line).expect("step parses"),
                TraceLine::Step(_)
            ));
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    const LOOP_SPEC: &str = "\
name: Press until it settles
app: calc
steps:
  - repeat:
      until: page shows Done
      max: 5
      steps:
        - Press plus
  - when: page shows Error
    steps:
      - Press equals
  - assert: display shows 8
";

    fn surface_reads(driver: &mut MockAppDriver, reads: &[&str]) {
        driver.text_sequence.insert(
            MockAppDriver::SURFACE.to_string(),
            reads.iter().map(|s| s.to_string()).collect(),
        );
    }

    #[test]
    fn a_repeat_records_the_passes_that_actually_ran() {
        let spec = FlowSpec::parse(LOOP_SPEC).expect("spec parses");
        let mut driver =
            MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
        // Read before the first pass, then after each: it settles on the
        // third. The fourth read is the `when`, which does not hold.
        surface_reads(
            &mut driver,
            &["counting", "counting", "Done", "all is well"],
        );
        let out = std::env::temp_dir().join("flowproof-recorder-repeat.trace.jsonl");
        let summary = record(&spec, &mut driver, &out).expect("recording succeeds");

        // Two passes ran, so two presses - not a loop, not the `max` of five -
        // and no equalButton, because the `when` guarding it was false.
        assert_eq!(driver.invoked, vec!["plusButton", "plusButton"]);
        assert_eq!(summary.steps, 3);
        let contents = std::fs::read_to_string(&out).expect("trace written");
        let lines: Vec<&str> = contents.lines().collect();
        assert!(
            lines[1].contains("\"pass\":1") && lines[2].contains("\"pass\":2"),
            "the trace holds the passes that ran, each numbered"
        );
        std::fs::remove_file(&out).ok();
    }

    /// The block's steps carry the condition as a guard, in the form
    /// replay reads: the same assertion with its auto-wait set to zero.
    #[test]
    fn a_when_that_holds_records_its_condition_as_a_guard() {
        let spec = FlowSpec::parse(LOOP_SPEC).expect("spec parses");
        let mut driver =
            MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
        surface_reads(&mut driver, &["Done", "Error"]);
        let out = std::env::temp_dir().join("flowproof-recorder-when-guard.trace.jsonl");
        record(&spec, &mut driver, &out).expect("recording succeeds");

        let contents = std::fs::read_to_string(&out).expect("trace written");
        let step = |n: usize| match TraceLine::parse(contents.lines().nth(n).expect("line")) {
            Ok(TraceLine::Step(step)) => step,
            other => panic!("expected a step, got {other:?}"),
        };
        let guard = step(1).guards.pop().expect("the press is guarded");
        assert_eq!(guard.id, "g0001");
        assert_eq!(guard.condition, "page shows Error");
        assert_eq!(guard.expect["value_contains"], "Error");
        assert_eq!(guard.expect["scope"], "surface");
        assert_eq!(guard.expect["timeout_ms"], 0, "a condition never waits");
        assert!(step(2).guards.is_empty(), "the assert is outside the block");
        std::fs::remove_file(&out).ok();
    }

    /// A condition reads `${VAR}` the way replay's guard does. Recording
    /// compared the raw `${X}` against the page, so `when: page shows ${X}`
    /// never held, its block was never recorded, and replay passed without
    /// ever running the checks inside it.
    #[test]
    fn a_condition_resolves_its_references_and_the_guard_keeps_them() {
        std::env::set_var("FP_RECORDER_WHEN_ERROR", "Error");
        std::env::set_var("FP_RECORDER_WHEN_DISPLAY", "Display is 8");
        let spec = FlowSpec::parse(
            "name: x\napp: calc\nsteps:\n  \
             - when: page shows ${FP_RECORDER_WHEN_ERROR}\n    steps:\n      - Press plus\n  \
             - when: the \"id:CalculatorResults\" shows ${FP_RECORDER_WHEN_DISPLAY}\n    steps:\n      - Press equals\n",
        )
        .expect("spec parses");
        let mut driver =
            MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
        surface_reads(&mut driver, &["Error"]);
        let out = std::env::temp_dir().join("flowproof-recorder-when-ref.trace.jsonl");
        record(&spec, &mut driver, &out).expect("recording succeeds");
        std::env::remove_var("FP_RECORDER_WHEN_ERROR");
        std::env::remove_var("FP_RECORDER_WHEN_DISPLAY");

        assert_eq!(driver.invoked, vec!["plusButton", "equalButton"]);
        let contents = std::fs::read_to_string(&out).expect("trace written");
        assert!(
            contents.contains("page shows ${FP_RECORDER_WHEN_ERROR}")
                && !contents.contains("\"value_contains\":\"Error\""),
            "the guard keeps the reference, not the value:\n{contents}"
        );
        std::fs::remove_file(&out).ok();
    }

    /// An unset variable in a condition fails the recording by name, as it
    /// does in any other step, instead of quietly not taking the branch.
    #[test]
    fn a_condition_naming_an_unset_variable_fails_the_recording() {
        std::env::remove_var("FP_RECORDER_WHEN_UNSET");
        let spec = FlowSpec::parse(
            "name: x\napp: calc\nsteps:\n  \
             - when: page shows ${FP_RECORDER_WHEN_UNSET}\n    steps:\n      - Press plus\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&CALC_ELEMENTS);
        surface_reads(&mut driver, &["anything"]);
        let out = std::env::temp_dir().join("flowproof-recorder-when-unset.trace.jsonl");
        let err = record(&spec, &mut driver, &out).expect_err("an unset variable fails");
        assert!(err.to_string().contains("FP_RECORDER_WHEN_UNSET"), "{err}");
        assert!(driver.invoked.is_empty());
        std::fs::remove_file(&out).ok();
    }

    /// A condition whose reference arrives blank fails the recording by
    /// name: `page shows` blank text would always take the branch, and
    /// `page does not show` it would never take it.
    #[test]
    fn a_condition_whose_reference_is_blank_fails_the_recording() {
        std::env::set_var("FP_RECORDER_WHEN_BLANK", "  ");
        for condition in [
            "page shows ${FP_RECORDER_WHEN_BLANK}",
            "page does not show ${FP_RECORDER_WHEN_BLANK}",
            "the \"id:CalculatorResults\" shows ${FP_RECORDER_WHEN_BLANK}",
        ] {
            let spec = FlowSpec::parse(&format!(
                "name: x\napp: calc\nsteps:\n  - when: {condition}\n    steps:\n      - Press plus\n"
            ))
            .expect("spec parses");
            let mut driver =
                MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
            surface_reads(&mut driver, &["anything"]);
            let out = std::env::temp_dir().join("flowproof-recorder-when-blank.trace.jsonl");
            let err = record(&spec, &mut driver, &out).expect_err("a blank reference fails");
            assert!(
                err.to_string()
                    .contains("${FP_RECORDER_WHEN_BLANK} is empty"),
                "{condition}: {err}"
            );
            assert!(
                driver.invoked.is_empty(),
                "{condition}: the branch did not run"
            );
            std::fs::remove_file(&out).ok();
        }
        std::env::remove_var("FP_RECORDER_WHEN_BLANK");
    }

    /// Every recorded pass carries the loop: same id, its own pass number,
    /// the bound, and the reading replay takes. The step after carries none.
    #[test]
    fn a_repeat_records_its_condition_on_every_pass() {
        let spec = FlowSpec::parse(LOOP_SPEC).expect("spec parses");
        let mut driver =
            MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
        surface_reads(&mut driver, &["counting", "counting", "Done", "calm"]);
        let out = std::env::temp_dir().join("flowproof-recorder-repeat-loop.trace.jsonl");
        record(&spec, &mut driver, &out).expect("recording succeeds");

        let contents = std::fs::read_to_string(&out).expect("trace written");
        let step = |n: usize| match TraceLine::parse(contents.lines().nth(n).expect("line")) {
            Ok(TraceLine::Step(step)) => step,
            other => panic!("expected a step, got {other:?}"),
        };
        let (first, second) = (
            step(1).repeat.expect("pass 1"),
            step(2).repeat.expect("pass 2"),
        );
        assert_eq!((first.id.as_str(), first.pass, first.max), ("l0001", 1, 5));
        assert_eq!((second.id.as_str(), second.pass), ("l0001", 2));
        assert_eq!(first.condition, "page shows Done");
        assert_eq!(first.expect["timeout_ms"], 0, "a condition never waits");
        assert!(step(3).repeat.is_none(), "the assert is outside the loop");
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn a_repeat_that_never_settles_names_its_bound() {
        let spec = FlowSpec::parse(LOOP_SPEC).expect("spec parses");
        let driver =
            MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
        let mut driver = driver.with_text(MockAppDriver::SURFACE, "counting"); // forever
        let out = std::env::temp_dir().join("flowproof-recorder-unbounded.trace.jsonl");
        let err = record(&spec, &mut driver, &out).expect_err("must fail");

        let msg = err.to_string();
        assert!(msg.contains("within 5 passes"), "names the bound: {msg}");
        // It ran the bound and stopped there rather than pressing forever.
        assert_eq!(driver.invoked.len(), 5);
        std::fs::remove_file(&out).ok();
    }

    const COMPARE_SPEC: &str = "\
name: Swap only when out of order
app: calc
steps:
  - when: the \"id:left\" is greater than the \"id:right\"
    steps:
      - Press plus
  - assert: display shows 8
";

    fn compare_driver(left: &str, right: &str) -> MockAppDriver {
        let mut ids = CALC_ELEMENTS.to_vec();
        ids.extend(["left", "right"]);
        MockAppDriver::new(&ids)
            .with_text("CalculatorResults", "Display is 8")
            .with_text("left", left)
            .with_text("right", right)
    }

    #[test]
    fn a_comparison_reads_both_sides_as_numbers() {
        let spec = FlowSpec::parse(COMPARE_SPEC).expect("spec parses");
        // 9 sorts AFTER 10 as text and BEFORE it as a number. The numeric
        // reading is the one a person means by "greater".
        let mut driver = compare_driver("9", "10");
        let out = std::env::temp_dir().join("flowproof-recorder-cmp-lt.trace.jsonl");
        record(&spec, &mut driver, &out).expect("recording succeeds");
        assert!(driver.invoked.is_empty(), "9 is not greater than 10");

        let mut driver = compare_driver("10", "9");
        record(&spec, &mut driver, &out).expect("recording succeeds");
        assert_eq!(driver.invoked, vec!["plusButton"]);
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn a_comparison_of_unreadable_text_says_which_side() {
        let spec = FlowSpec::parse(COMPARE_SPEC).expect("spec parses");
        let mut driver = compare_driver("nine", "10");
        let out = std::env::temp_dir().join("flowproof-recorder-cmp-bad.trace.jsonl");
        let err = record(&spec, &mut driver, &out).expect_err("must fail");

        let msg = err.to_string();
        assert!(msg.contains("\"nine\""), "quotes what it read: {msg}");
        assert!(msg.contains("id:left"), "names the side: {msg}");
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn an_occluded_press_is_refused_rather_than_recorded() {
        let spec = FlowSpec::parse(CALC_SPEC).expect("spec parses");
        let mut driver =
            MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 8");
        driver.obscured.push("plusButton".to_string());
        let out = std::env::temp_dir().join("flowproof-recorder-occluded.trace.jsonl");
        let err = record(&spec, &mut driver, &out).expect_err("must fail");

        let msg = err.to_string();
        assert!(msg.contains("another element would receive it"), "{msg}");
        // And the click really did not go out: recording a press whose
        // effect the page never saw is the failure being prevented.
        assert_eq!(driver.invoked, vec!["num5Button"]);
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn a_drag_records_both_ends_and_dispatches_the_drop() {
        const SPEC: &str = "\
name: Move the row
app: calc
steps:
  - Drag the \"id:row\" onto the \"id:bin\"
  - assert: display shows 8
";
        let spec = FlowSpec::parse(SPEC).expect("spec parses");
        let mut ids = CALC_ELEMENTS.to_vec();
        ids.extend(["row", "bin"]);
        let mut driver = MockAppDriver::new(&ids).with_text("CalculatorResults", "Display is 8");
        let out = std::env::temp_dir().join("flowproof-recorder-drag.trace.jsonl");
        record(&spec, &mut driver, &out).expect("recording succeeds");

        // The drop really was dispatched, at both named ends.
        assert_eq!(driver.dragged, vec![("row".to_string(), "bin".to_string())]);
        // And the drop target survives into the trace as its own ladder, not
        // as a bare string - it has to resist the same drift the source does.
        let trace = std::fs::read_to_string(&out).expect("trace written");
        assert!(trace.contains("\"onto\""), "the drop target is recorded");
        assert!(trace.contains("bin"), "including how to find it again");
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn missing_element_fails_recording() {
        let spec = FlowSpec::parse(CALC_SPEC).expect("spec parses");
        // No plusButton in the fake UI.
        let mut driver = MockAppDriver::new(&[
            "num5Button",
            "num3Button",
            "equalButton",
            "CalculatorResults",
        ]);
        let out = std::env::temp_dir().join("flowproof-recorder-missing.trace.jsonl");
        let err = record(&spec, &mut driver, &out).expect_err("must fail");
        assert!(matches!(err, RecordError::ElementNotFound { .. }));
    }

    #[test]
    fn appears_zero_times_records_with_no_matching_elements() {
        // AssertCount does its own counting: the up-front element_exists
        // probe must not fire ElementNotFound when zero elements match and
        // zero is exactly what the flow asserts.
        let spec = FlowSpec::parse(
            "name: Nothing there
app: web
url: https://e.test/x
steps:
  - assert: the \"css:.gone\" appears 0 times
",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&[]);
        let dir = std::env::temp_dir().join("flowproof-recorder-count-zero");
        let out = dir.join("zero.trace.jsonl");
        let summary = record(&spec, &mut driver, &out).expect("zero-count assert records");
        assert_eq!(summary.steps, 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_checkbox_assert_names_the_selector_when_nothing_matched() {
        // Absent target: the message must name what failed to resolve, the
        // way ElementNotFound did before this assertion started waiting.
        let spec = FlowSpec::parse(
            "name: Ghost checkbox
app: web
url: https://e.test/x
steps:
  - assert: the \"id:tos\" checkbox is checked within 1s
",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&[]);
        let dir = std::env::temp_dir().join("flowproof-recorder-checkbox-absent");
        let err = record(&spec, &mut driver, &dir.join("t.trace.jsonl"))
            .expect_err("an absent checkbox must fail");
        match err {
            RecordError::AssertMismatch { actual, .. } => {
                assert!(
                    actual.contains("no element matched") && actual.contains("tos"),
                    "absent target must name the selector, got: {actual}"
                );
            }
            other => panic!("expected AssertMismatch, got {other:?}"),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_checkbox_assert_says_so_when_the_target_is_not_a_checkbox() {
        // Present but not a checkbox is a DIFFERENT diagnosis from absent:
        // the anchor resolved, it is the wrong kind of element.
        let spec = FlowSpec::parse(
            "name: Not a checkbox
app: web
url: https://e.test/x
steps:
  - assert: the \"id:tos\" checkbox is checked within 1s
",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["tos"]);
        let dir = std::env::temp_dir().join("flowproof-recorder-checkbox-wrongkind");
        let err = record(&spec, &mut driver, &dir.join("t.trace.jsonl"))
            .expect_err("a non-checkbox must fail");
        match err {
            RecordError::AssertMismatch { actual, .. } => {
                assert!(
                    actual.contains("is not a checkbox"),
                    "a resolved non-checkbox must say so, got: {actual}"
                );
                assert!(
                    !actual.contains("no element matched"),
                    "must not also claim nothing matched, got: {actual}"
                );
            }
            other => panic!("expected AssertMismatch, got {other:?}"),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn nonzero_count_assert_still_records_against_matching_elements() {
        let spec = FlowSpec::parse(
            "name: Two rows
app: web
url: https://e.test/x
steps:
  - assert: the \"css:.row\" appears 2 times
",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&[".row"]).with_occurrences(".row", 2);
        let dir = std::env::temp_dir().join("flowproof-recorder-count-two");
        let out = dir.join("two.trace.jsonl");
        let summary = record(&spec, &mut driver, &out).expect("two-count assert records");
        assert_eq!(summary.steps, 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Records a web flow of `steps`, each one a line of the `steps:` list.
    fn record_web_steps(
        steps: &[&str],
        driver: &mut MockAppDriver,
        dir: &str,
    ) -> Result<RecordSummary, RecordError> {
        let steps: String = steps.iter().map(|step| format!("  - {step}\n")).collect();
        let spec = FlowSpec::parse(&format!(
            "name: Checks\napp: web\nurl: https://e.test/x\nsteps:\n{steps}"
        ))
        .expect("spec parses");
        let dir = std::env::temp_dir().join(dir);
        let result = record(&spec, driver, &dir.join("t.trace.jsonl"));
        std::fs::remove_dir_all(&dir).ok();
        result
    }

    /// Records a one-step web flow whose only step is `assertion`.
    fn record_one_check(
        assertion: &str,
        driver: &mut MockAppDriver,
        dir: &str,
    ) -> Result<RecordSummary, RecordError> {
        record_web_steps(&[&format!("assert: {assertion}")], driver, dir)
    }

    /// What a failed check says it wanted and what it says it found.
    fn mismatch(result: Result<RecordSummary, RecordError>) -> (String, String) {
        match result.expect_err("the check must fail") {
            RecordError::AssertMismatch {
                expected, actual, ..
            } => (expected, actual),
            other => panic!("expected AssertMismatch, got {other:?}"),
        }
    }

    #[test]
    fn an_enabled_check_records_when_the_control_is_enabled() {
        let mut driver = MockAppDriver::new(&["save"]);
        let summary = record_one_check(
            r#"the "id:save" is enabled"#,
            &mut driver,
            "flowproof-recorder-enabled-pass",
        )
        .expect("an enabled control passes");
        assert_eq!(summary.steps, 1);
    }

    #[test]
    fn a_disabled_check_records_when_the_control_is_disabled() {
        let mut driver = MockAppDriver::new(&["save"]);
        driver.disabled.push("save".into());
        let summary = record_one_check(
            r#"the "id:save" is disabled"#,
            &mut driver,
            "flowproof-recorder-disabled-pass",
        )
        .expect("a disabled control passes");
        assert_eq!(summary.steps, 1);
    }

    #[test]
    fn an_enabled_check_fails_on_a_control_that_stays_disabled() {
        // Nothing is recorded for a state the app never reached: the check
        // waits its `within`, then names both states.
        let mut driver = MockAppDriver::new(&["save"]);
        driver.disabled.push("save".into());
        let (expected, actual) = mismatch(record_one_check(
            r#"the "id:save" is enabled within 1s"#,
            &mut driver,
            "flowproof-recorder-enabled-fail",
        ));
        assert_eq!(expected, "element enabled");
        assert_eq!(actual, "element disabled");
    }

    #[test]
    fn a_disabled_check_fails_on_a_control_that_stays_enabled() {
        let mut driver = MockAppDriver::new(&["save"]);
        let (expected, actual) = mismatch(record_one_check(
            r#"the "id:save" is disabled within 1s"#,
            &mut driver,
            "flowproof-recorder-disabled-fail",
        ));
        assert_eq!(expected, "element disabled");
        assert_eq!(actual, "element enabled");
    }

    #[test]
    fn a_visible_check_records_when_the_element_is_there() {
        let mut driver = MockAppDriver::new(&["banner"]);
        let summary = record_one_check(
            r#"the "id:banner" is visible"#,
            &mut driver,
            "flowproof-recorder-visible-pass",
        )
        .expect("a present element passes");
        assert_eq!(summary.steps, 1);
    }

    #[test]
    fn a_not_visible_check_records_when_the_element_is_absent() {
        // Like `appears 0 times`: the element not resolving is the answer the
        // step asks for, not a failure to find its target.
        let mut driver = MockAppDriver::new(&[]);
        let summary = record_one_check(
            r#"the "id:banner" is not visible"#,
            &mut driver,
            "flowproof-recorder-not-visible-pass",
        )
        .expect("an absent element passes");
        assert_eq!(summary.steps, 1);
    }

    #[test]
    fn a_visible_check_fails_on_an_element_that_never_appears() {
        let mut driver = MockAppDriver::new(&[]);
        let (expected, actual) = mismatch(record_one_check(
            r#"the "id:banner" is visible within 1s"#,
            &mut driver,
            "flowproof-recorder-visible-fail",
        ));
        assert_eq!(expected, "element visible");
        assert_eq!(actual, "element never appeared");
    }

    #[test]
    fn a_not_visible_check_fails_on_an_element_that_stays() {
        let mut driver = MockAppDriver::new(&["banner"]);
        let (expected, actual) = mismatch(record_one_check(
            r#"the "id:banner" is not visible within 1s"#,
            &mut driver,
            "flowproof-recorder-not-visible-fail",
        ));
        assert_eq!(expected, "element not visible");
        assert_eq!(actual, "element still on screen");
    }

    #[test]
    fn a_count_check_fails_with_the_number_that_was_there() {
        // "Not 2" would leave the reader to count the page themselves.
        let mut driver = MockAppDriver::new(&[".row"]).with_occurrences(".row", 3);
        let (expected, actual) = mismatch(record_one_check(
            r#"the "css:.row" appears 2 times within 1s"#,
            &mut driver,
            "flowproof-recorder-count-three",
        ));
        assert_eq!(expected, "2 matching elements");
        assert_eq!(actual, "3");
    }

    #[test]
    fn a_count_check_fails_with_zero_when_nothing_matched() {
        let mut driver = MockAppDriver::new(&[]);
        let (expected, actual) = mismatch(record_one_check(
            r#"the "css:.row" appears 2 times within 1s"#,
            &mut driver,
            "flowproof-recorder-count-none",
        ));
        assert_eq!(expected, "2 matching elements");
        assert_eq!(actual, "0");
    }

    #[test]
    fn a_count_check_stops_counting_at_the_diagnostic_cap() {
        // The failure message counts further than the check needs, but not
        // without end: past the cap it says "or more".
        let cap = flowproof_driver::COUNT_DIAGNOSTIC_CAP;
        let mut driver = MockAppDriver::new(&[".row"]).with_occurrences(".row", cap + 5);
        let (expected, actual) = mismatch(record_one_check(
            r#"the "css:.row" appears 2 times within 1s"#,
            &mut driver,
            "flowproof-recorder-count-cap",
        ));
        assert_eq!(expected, "2 matching elements");
        assert_eq!(actual, format!("{cap} or more"));
    }

    #[test]
    fn an_attribute_value_check_records_when_the_value_matches() {
        let mut driver = MockAppDriver::new(&["menu"]).with_attribute("menu", "data-state", "open");
        let summary = record_one_check(
            r#"the "id:menu" attribute data-state is open"#,
            &mut driver,
            "flowproof-recorder-attr-value-pass",
        )
        .expect("a matching value passes");
        assert_eq!(summary.steps, 1);
    }

    #[test]
    fn an_attribute_value_check_fails_with_the_value_it_found() {
        let mut driver =
            MockAppDriver::new(&["menu"]).with_attribute("menu", "data-state", "closed");
        let (expected, actual) = mismatch(record_one_check(
            r#"the "id:menu" attribute data-state is open within 1s"#,
            &mut driver,
            "flowproof-recorder-attr-value-fail",
        ));
        assert_eq!(expected, "attribute `data-state` = 'open'");
        assert_eq!(actual, "attribute `data-state` = 'closed'");
    }

    #[test]
    fn an_attribute_value_check_says_when_the_attribute_is_missing() {
        // Missing is not the same answer as a different value.
        let mut driver = MockAppDriver::new(&["menu"]);
        let (expected, actual) = mismatch(record_one_check(
            r#"the "id:menu" attribute data-state is open within 1s"#,
            &mut driver,
            "flowproof-recorder-attr-value-missing",
        ));
        assert_eq!(expected, "attribute `data-state` = 'open'");
        assert_eq!(actual, "the element has no `data-state` attribute");
    }

    #[test]
    fn an_attribute_is_not_check_passes_when_the_attribute_is_missing() {
        // An absent attribute never equals a value, so `is not` holds.
        let mut driver = MockAppDriver::new(&["menu"]);
        let summary = record_one_check(
            r#"the "id:menu" attribute data-state is not open"#,
            &mut driver,
            "flowproof-recorder-attr-not-pass",
        )
        .expect("an absent attribute is not 'open'");
        assert_eq!(summary.steps, 1);
    }

    #[test]
    fn an_attribute_presence_check_fails_naming_both_states() {
        let mut driver = MockAppDriver::new(&["export"]);
        let (expected, actual) = mismatch(record_one_check(
            r#"the "id:export" has attribute download within 1s"#,
            &mut driver,
            "flowproof-recorder-attr-present-fail",
        ));
        assert_eq!(expected, "attribute `download` present");
        assert_eq!(actual, "attribute `download` absent");
    }

    #[test]
    fn an_attribute_absence_check_records_when_the_attribute_is_missing() {
        let mut driver = MockAppDriver::new(&["export"]);
        let summary = record_one_check(
            r#"the "id:export" does not have attribute download"#,
            &mut driver,
            "flowproof-recorder-attr-absent-pass",
        )
        .expect("a missing attribute is absent");
        assert_eq!(summary.steps, 1);
    }

    #[test]
    fn an_attribute_check_says_when_the_element_is_not_there() {
        // No element is a different diagnosis from no attribute.
        let mut driver = MockAppDriver::new(&[]);
        let (expected, actual) = mismatch(record_one_check(
            r#"the "id:export" has attribute download within 1s"#,
            &mut driver,
            "flowproof-recorder-attr-no-element",
        ));
        assert_eq!(expected, "attribute `download` to be checked");
        assert_eq!(actual, "element not found");
    }

    #[test]
    fn a_style_check_fails_with_the_computed_value() {
        let mut driver =
            MockAppDriver::new(&["amount"]).with_style("amount", "color", "rgb(0, 0, 255)");
        let (expected, actual) = mismatch(record_one_check(
            r#"the "id:amount" style color is red within 1s"#,
            &mut driver,
            "flowproof-recorder-style-fail",
        ));
        assert_eq!(expected, "style color is 'red'");
        assert_eq!(actual, "computed color is 'rgb(0, 0, 255)'");
    }

    #[test]
    fn a_style_check_says_when_the_element_is_not_there() {
        let mut driver = MockAppDriver::new(&[]);
        let (expected, actual) = mismatch(record_one_check(
            r#"the "id:amount" style color is red within 1s"#,
            &mut driver,
            "flowproof-recorder-style-no-element",
        ));
        assert_eq!(expected, "style color is 'red'");
        assert_eq!(actual, "element not found");
    }

    #[test]
    fn a_style_check_does_not_wait_on_a_value_that_is_not_a_color() {
        // Waiting cannot turn a non-color into a color, so this fails at
        // once: the step allows a minute and the test would time out on it.
        let mut driver = MockAppDriver::new(&["amount"]).with_style("amount", "color", "banana");
        let started = std::time::Instant::now();
        let (expected, actual) = mismatch(record_one_check(
            r#"the "id:amount" style color is red within 60s"#,
            &mut driver,
            "flowproof-recorder-style-not-a-color",
        ));
        assert!(started.elapsed() < Duration::from_secs(30));
        assert_eq!(expected, "style color is 'red'");
        assert!(
            actual.contains("'banana'") && actual.contains("not a color"),
            "names the value that could not be read as a color, got: {actual}"
        );
    }

    #[test]
    fn a_remembered_value_check_records_when_the_text_matches() {
        let mut driver = MockAppDriver::new(&["total", "receipt"])
            .with_text("total", "42")
            .with_text("receipt", "42");
        let summary = record_web_steps(
            &[
                r#"Remember the "id:total" as total"#,
                r#"assert: the "id:receipt" shows ${captured.total}"#,
            ],
            &mut driver,
            "flowproof-recorder-captured-pass",
        )
        .expect("the receipt shows the remembered total");
        assert_eq!(summary.steps, 2);
    }

    #[test]
    fn a_remembered_value_check_fails_with_what_the_element_shows() {
        let mut driver = MockAppDriver::new(&["total", "receipt"])
            .with_text("total", "42")
            .with_text("receipt", "17");
        let (expected, actual) = mismatch(record_web_steps(
            &[
                r#"Remember the "id:total" as total"#,
                r#"assert: the "id:receipt" shows ${captured.total} within 1s"#,
            ],
            &mut driver,
            "flowproof-recorder-captured-fail",
        ));
        assert_eq!(expected, "text matching capture 'total' ('42')");
        assert_eq!(actual, "element shows '17'");
    }

    #[test]
    fn a_remembered_value_check_says_when_the_element_never_appears() {
        let mut driver = MockAppDriver::new(&["total"]).with_text("total", "42");
        let (expected, actual) = mismatch(record_web_steps(
            &[
                r#"Remember the "id:total" as total"#,
                r#"assert: the "id:receipt" shows ${captured.total} within 1s"#,
            ],
            &mut driver,
            "flowproof-recorder-captured-no-element",
        ));
        assert_eq!(expected, "text matching capture 'total' ('42')");
        assert!(
            actual.starts_with("no element matched [") && actual.contains("receipt"),
            "names the selector that matched nothing, got: {actual}"
        );
    }

    #[test]
    fn a_remembered_number_check_does_not_wait_on_text_that_is_not_a_number() {
        // An offset needs a number on both sides. Text that is not one will
        // not become one, so this fails at once and says which side it was.
        let mut driver = MockAppDriver::new(&["balance", "after"])
            .with_text("balance", "100")
            .with_text("after", "pending");
        let started = std::time::Instant::now();
        let (expected, actual) = mismatch(record_web_steps(
            &[
                r#"Remember the "id:balance" as balance"#,
                r#"assert: the "id:after" shows ${captured.balance} - 10 within 60s"#,
            ],
            &mut driver,
            "flowproof-recorder-captured-not-numeric",
        ));
        assert!(started.elapsed() < Duration::from_secs(30));
        assert_eq!(expected, "capture 'balance' ('100') - 10");
        assert_eq!(actual, "the live text 'pending' is not numeric");
    }

    #[test]
    fn a_text_check_says_when_its_element_never_appears() {
        let mut driver = MockAppDriver::new(&[]);
        let (expected, actual) = mismatch(record_one_check(
            r#"the "id:toast" shows Saved within 1s"#,
            &mut driver,
            "flowproof-recorder-text-no-element",
        ));
        assert_eq!(expected, "'Saved'");
        assert_eq!(actual, "element not found");
    }

    #[test]
    fn a_page_title_check_records_when_the_title_matches() {
        let mut driver = MockAppDriver::new(&[]).with_title("Orders");
        let summary = record_one_check(
            "page title is Orders",
            &mut driver,
            "flowproof-recorder-title-pass",
        )
        .expect("the title matches");
        assert_eq!(summary.steps, 1);
    }

    #[test]
    fn a_page_title_check_fails_with_the_title_it_read() {
        let mut driver = MockAppDriver::new(&[]).with_title("Home");
        let (expected, actual) = mismatch(record_one_check(
            "page title is Orders within 1s",
            &mut driver,
            "flowproof-recorder-title-fail",
        ));
        assert_eq!(expected, "'Orders'");
        assert_eq!(actual, "page shows 'Home'");
    }

    /// A session cookie as a server that cares would set it.
    fn session_cookie() -> flowproof_driver::CookieFacts {
        flowproof_driver::CookieFacts {
            http_only: true,
            secure: true,
            persistent: false,
        }
    }

    #[test]
    fn a_cookie_check_records_each_fact_the_cookie_has() {
        for fact in ["exists", "is httpOnly", "is secure"] {
            let mut driver = MockAppDriver::new(&[]).with_cookie("session", session_cookie());
            let summary = record_one_check(
                &format!(r#"cookie "session" {fact}"#),
                &mut driver,
                "flowproof-recorder-cookie-pass",
            )
            .unwrap_or_else(|e| panic!("`{fact}` holds for this cookie: {e:?}"));
            assert_eq!(summary.steps, 1);
        }
    }

    #[test]
    fn a_cookie_check_fails_naming_the_fact_the_cookie_lacks() {
        let mut driver = MockAppDriver::new(&[]).with_cookie("session", session_cookie());
        let (expected, actual) = mismatch(record_one_check(
            r#"cookie "session" is persistent within 1s"#,
            &mut driver,
            "flowproof-recorder-cookie-fact-fail",
        ));
        assert_eq!(expected, "cookie 'session'");
        assert_eq!(actual, "cookie 'session' is set, but not persistent");
    }

    #[test]
    fn a_cookie_check_lists_the_cookies_that_are_set_when_its_own_is_not() {
        // Names only: enough to spot a misspelt cookie, and no value to leak.
        let mut driver = MockAppDriver::new(&[]).with_cookie("sid", session_cookie());
        let (expected, actual) = mismatch(record_one_check(
            r#"cookie "session" exists within 1s"#,
            &mut driver,
            "flowproof-recorder-cookie-absent",
        ));
        assert_eq!(expected, "cookie 'session'");
        assert_eq!(
            actual,
            "cookie 'session' was never set (cookies present: sid)"
        );
    }

    #[test]
    fn a_spreadsheet_check_fails_on_a_path_that_names_no_remembered_value() {
        let mut driver = MockAppDriver::new(&[]);
        let (expected, _actual) = mismatch(record_web_steps(
            &[r#"assert_spreadsheet: {path: "${captured.export}", at: A1, equals: "1"}"#],
            &mut driver,
            "flowproof-recorder-sheet-no-capture",
        ));
        assert_eq!(expected, "a remembered capture in the spreadsheet path");
    }

    #[test]
    fn a_spreadsheet_check_fails_when_the_file_never_arrives() {
        // A missing file is waited for, like a download still landing, and
        // is a failed check once the step's time is up: not a driver error.
        let missing = std::env::temp_dir().join("flowproof-recorder-no-such-export.xlsx");
        let step = format!(
            r#"assert_spreadsheet: {{path: "{}", at: A1, equals: "1", timeout_seconds: 1}}"#,
            missing.display()
        );
        let mut driver = MockAppDriver::new(&[]);
        let started = std::time::Instant::now();
        let (_expected, actual) = mismatch(record_web_steps(
            &[&step],
            &mut driver,
            "flowproof-recorder-sheet-missing",
        ));
        assert!(
            started.elapsed() >= Duration::from_millis(900),
            "waited the step's second for the file"
        );
        assert!(!actual.is_empty(), "says why the cell could not be read");
    }

    #[test]
    fn failing_assert_aborts_recording() {
        let spec = FlowSpec::parse(CALC_SPEC).expect("spec parses");
        let mut driver =
            MockAppDriver::new(&CALC_ELEMENTS).with_text("CalculatorResults", "Display is 9");
        let out = std::env::temp_dir().join("flowproof-recorder-mismatch.trace.jsonl");
        let err = record(&spec, &mut driver, &out).expect_err("must fail");
        assert!(matches!(err, RecordError::AssertMismatch { .. }));
    }

    const NOTEPAD_SPEC: &str = "\
name: Write a note
app: notepad
steps:
  - Type hello from flowproof
  - assert: document contains hello
";

    #[test]
    fn records_the_notepad_flow_against_a_mock() {
        let spec = FlowSpec::parse(NOTEPAD_SPEC).expect("spec parses");
        let mut driver = MockAppDriver::new(&["15"]);
        let dir = std::env::temp_dir().join("flowproof-recorder-notepad");
        let out = dir.join("notepad.trace.jsonl");
        let summary = record(&spec, &mut driver, &out).expect("recording succeeds");

        assert_eq!(summary.steps, 2); // one type + one assert
        assert_eq!(
            driver.typed,
            vec![("15".to_string(), "hello from flowproof".to_string())]
        );

        // The editor step carries the two-rung selector ladder.
        let contents = std::fs::read_to_string(&out).expect("trace written");
        let step_line = contents.lines().nth(1).expect("first step");
        let step: serde_json::Value = serde_json::from_str(step_line).expect("step is JSON");
        let selectors = step["selectors"].as_array().expect("selectors array");
        assert_eq!(selectors.len(), 2);
        assert_eq!(selectors[0]["payload"]["automation_id"], "15");
        assert_eq!(selectors[1]["payload"]["control_type"], "Edit");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn records_keyboard_clear_and_focused_typing() {
        let spec = FlowSpec::parse(
            "name: Keyboard flow
app: web
url: https://e.test/x
steps:
  - Type old into the \"Template name\" field
  - Clear the \"Template name\" field
  - Type new
  - Press Enter
  - Press Control+V
",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["Template name"]);
        let dir = std::env::temp_dir().join("flowproof-recorder-keyboard");
        let out = dir.join("keyboard.trace.jsonl");
        let summary = record(&spec, &mut driver, &out).expect("recording succeeds");
        assert_eq!(summary.steps, 5);
        assert_eq!(driver.cleared, vec!["Template name"]);
        assert_eq!(driver.typed_focused, vec!["new"]);
        assert_eq!(driver.keys_pressed, vec!["Enter", "Ctrl+v"]);

        let contents = std::fs::read_to_string(&out).expect("trace written");
        // Clear is a replace-with-nothing TypeText.
        assert!(contents.contains("\"replace\":true"), "clear encoded");
        // The key press travels as a first-class press_key action.
        assert!(contents.contains("\"press_key\""), "press_key encoded");
        assert!(
            contents.contains("\"modifiers\":[\"ctrl\"]"),
            "modifiers encoded"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn upload_right_click_and_portable_modifier_record_and_encode() {
        let spec = FlowSpec::parse(
            "name: Import
app: web
url: https://e.test/x
steps:
  - Upload fixtures/data.qif into the \"Import file\" field
  - Right-click \"Accounts\"
  - Double-click \"Accounts\"
  - Hover over \"Accounts\"
  - Press Mod+K
",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["Import file", "Accounts"]);
        let dir = std::env::temp_dir().join("flowproof-recorder-upload");
        let out = dir.join("upload.trace.jsonl");
        let summary = record(&spec, &mut driver, &out).expect("recording succeeds");
        assert_eq!(summary.steps, 5);
        assert_eq!(
            driver.uploads,
            vec![("Import file".to_string(), "fixtures/data.qif".to_string())]
        );
        assert_eq!(driver.context_clicked, vec!["Accounts"]);
        assert_eq!(driver.double_clicked, vec!["Accounts"]);
        assert_eq!(driver.hovered, vec!["Accounts"]);
        // Mod resolves per-OS at execution (Ctrl here on CI), but the
        // TRACE stays neutral: the same file replays on any OS.
        let expected_chord = if cfg!(target_os = "macos") {
            "Meta+k"
        } else {
            "Ctrl+k"
        };
        assert_eq!(driver.keys_pressed, vec![expected_chord]);

        let contents = std::fs::read_to_string(&out).expect("trace written");
        assert!(contents.contains("\"upload\""), "upload action encoded");
        assert!(
            contents.contains("\"path\":\"fixtures/data.qif\""),
            "upload path encoded"
        );
        assert!(
            contents.contains("\"right_click\""),
            "right_click action encoded"
        );
        assert!(
            contents.contains("\"double_click\""),
            "double_click action encoded"
        );
        assert!(contents.contains("\"hover\""), "hover action encoded");
        assert!(
            contents.contains("\"modifiers\":[\"mod\"]"),
            "portable modifier stored neutrally, not resolved into the trace"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// #907: a target the rules resolved by its label also records the
    /// element's own id, LAST, so the trace exports to tools that address
    /// controls technically while replay and reuse decide as before. A
    /// target that already names its CSS gets no second native rung.
    #[test]
    fn a_rules_resolved_web_target_records_its_native_id_last() {
        let spec = FlowSpec::parse(
            "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - Click \"Log On\"\n  \
             - Click \"css:#help\"\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["Log On", "#help"]);
        driver.a11y.insert(
            "Log On".into(),
            flowproof_driver::A11yHints {
                role: "button".into(),
                name: "Log On".into(),
                ancestor_role: None,
                ancestor_name: None,
            },
        );
        driver.native.insert("Log On".into(), "#LOGIN_LINK".into());
        driver.native.insert("#help".into(), "#help-link".into());
        let out = std::env::temp_dir().join("flowproof-native-hint.trace.jsonl");
        record_with_client(
            &spec,
            &mut driver,
            &out,
            Author::Rules,
            None::<&mut CountingClient>,
        )
        .expect("records");
        let trace = std::fs::read_to_string(&out).expect("trace written");
        std::fs::remove_file(&out).ok();
        let steps: Vec<Step> = trace
            .lines()
            .filter(|l| l.contains("\"action\""))
            .map(|l| serde_json::from_str(l).expect("a step"))
            .collect();
        assert_eq!(steps.len(), 2, "{trace}");

        let tiers: Vec<SelectorTier> = steps[0].selectors.iter().map(|s| s.tier).collect();
        assert_eq!(
            tiers,
            vec![
                SelectorTier::A11y,
                SelectorTier::TextAnchor,
                SelectorTier::NativeId
            ]
        );
        let native = steps[0].selectors.last().expect("a rung");
        assert_eq!(native.payload["css"], "#LOGIN_LINK");
        assert_eq!(native.provenance, flowproof_trace::format::Adapter::Web);
        assert!(
            matches!(
                target_from_selector(&steps[0].selectors),
                Some(Target::Text(t)) if t == "Log On"
            ),
            "reuse still reads the label"
        );

        let css: Vec<&str> = steps[1]
            .selectors
            .iter()
            .filter(|s| s.tier == SelectorTier::NativeId)
            .filter_map(|s| s.payload["css"].as_str())
            .collect();
        assert_eq!(
            css,
            vec!["#help"],
            "one native rung, the one the step named"
        );
    }

    /// An id that carries a value the flow resolved from `${VAR}` stays out
    /// of the trace, like any other record-time evidence.
    #[test]
    fn a_native_hint_carrying_a_secret_is_not_recorded() {
        let click = ResolvedAction::Press {
            target: Target::text("Account"),
            label: "Click Account".into(),
            dialog: None,
        };
        let mut step = step_for(1, "Click Account", "web", &click);
        let before = step.selectors.len();
        enrich_native_hint(
            &mut step,
            "#row-alice@example.test",
            &["alice@example.test".into()],
        );
        assert_eq!(step.selectors.len(), before);
        enrich_native_hint(&mut step, "#account", &["alice@example.test".into()]);
        assert_eq!(step.selectors.len(), before + 1);
    }

    /// On SAP GUI the native hint is the control's scripting id, recorded
    /// as the `sap-com` rung a step given by id has (desktop#579).
    #[test]
    fn an_sap_native_hint_is_recorded_as_the_scripting_id() {
        let click = ResolvedAction::Press {
            target: Target::text("Sales"),
            label: "Click the Sales tab".into(),
            dialog: None,
        };
        let mut step = step_for(1, "Click the \"Sales\" tab", "sap", &click);
        assert!(step
            .selectors
            .iter()
            .all(|s| s.provenance == flowproof_trace::format::Adapter::SapCom));
        let tab = "wnd[0]/usr/tabsTAXI_TABSTRIP_OVERVIEW/tabpT\\01";
        enrich_native_hint(&mut step, tab, &[]);
        let native = step
            .selectors
            .iter()
            .find(|s| s.tier == SelectorTier::NativeId)
            .expect("a native rung");
        assert_eq!(native.provenance, flowproof_trace::format::Adapter::SapCom);
        assert_eq!(native.payload.get("id").and_then(|v| v.as_str()), Some(tab));
        assert!(!native.payload.contains_key("css"));
        // The text the step named stays its first rung.
        assert_eq!(step.selectors[0].tier, SelectorTier::TextAnchor);
    }

    #[test]
    fn a_step_with_an_a11y_hint_still_decodes_for_reuse() {
        let click = ResolvedAction::Press {
            target: Target::css("#greet"),
            label: "Press the greet button".into(),
            dialog: None,
        };
        let mut step = step_for(1, "Press the greet button", "web", &click);
        enrich_a11y_hint(
            &mut step,
            &flowproof_driver::A11yHints {
                role: "button".into(),
                name: "Greet".into(),
                ancestor_role: Some("RootWebArea".into()),
                ancestor_name: Some("Greeter".into()),
            },
        );
        assert_eq!(step.selectors[0].tier, SelectorTier::A11y, "the hint leads");
        assert_eq!(decode_step(&step), Some(click));

        let only_a_hint = Step {
            selectors: step.selectors[..1].to_vec(),
            ..step
        };
        assert_eq!(
            decode_step(&only_a_hint),
            None,
            "a role and name alone are not a target to reuse"
        );
    }

    #[test]
    fn upload_and_right_click_decode_back_for_reuse() {
        // decode_step must be a strict inverse of step_for so `record
        // --reuse` re-executes these without rules or model involvement.
        let upload = ResolvedAction::Upload {
            target: Target::text("Import file"),
            path: "fixtures/data.qif".into(),
        };
        let step = step_for(1, "Upload data", "web", &upload);
        assert_eq!(decode_step(&step), Some(upload));

        let context_click = ResolvedAction::ContextClick {
            target: Target::text("Accounts"),
            label: "Right-click Accounts".into(),
            dialog: None,
        };
        let step = step_for(2, "Right-click Accounts", "web", &context_click);
        match decode_step(&step) {
            Some(ResolvedAction::ContextClick { target, .. }) => {
                assert_eq!(target, Target::text("Accounts"));
            }
            other => panic!("right_click must decode to ContextClick, got {other:?}"),
        }

        let double_click = ResolvedAction::DoubleClick {
            target: Target::text("Accounts"),
            label: "Double-click Accounts".into(),
            dialog: None,
        };
        let step = step_for(3, "Double-click Accounts", "web", &double_click);
        match decode_step(&step) {
            Some(ResolvedAction::DoubleClick { target, .. }) => {
                assert_eq!(target, Target::text("Accounts"));
            }
            other => panic!("double_click must decode to DoubleClick, got {other:?}"),
        }

        let hover = ResolvedAction::Hover {
            target: Target::text("Accounts"),
            label: "Hover over Accounts".into(),
            dialog: None,
        };
        let step = step_for(4, "Hover over Accounts", "web", &hover);
        match decode_step(&step) {
            Some(ResolvedAction::Hover { target, .. }) => {
                assert_eq!(target, Target::text("Accounts"));
            }
            other => panic!("hover must decode to Hover, got {other:?}"),
        }
    }

    /// A folded-in dialog round-trips through the trace `params` bag as a
    /// `dialog` object and decodes back byte-for-byte, so `record --reuse`
    /// re-arms it. The reply travels as the raw `${VAR}` reference.
    #[test]
    fn dialog_round_trips_through_the_trace() {
        use flowproof_trace::format::{Dialog, DialogDisposition};
        let dialog = Dialog {
            disposition: DialogDisposition::Accept,
            message: Some("Are you sure?".into()),
            match_mode: "contains".into(),
            reply: Some("${NEW_NAME}".into()),
        };
        let press = ResolvedAction::Press {
            target: Target::text("Delete"),
            label: "Delete".into(),
            dialog: Some(dialog.clone()),
        };
        let step = step_for(1, "Delete", "web", &press);
        // The dialog is serialized under params.dialog with match=contains.
        let Action::Click(params) = &step.action else {
            panic!("expected click");
        };
        let encoded = params.get("dialog").expect("dialog param present");
        assert_eq!(encoded["disposition"], "accept");
        assert_eq!(encoded["match"], "contains");
        assert_eq!(encoded["message"], "Are you sure?");
        // Value-free: only the reference travels, never a resolved value.
        assert_eq!(encoded["reply"], "${NEW_NAME}");
        // And it decodes back identically.
        assert_eq!(decode_step(&step), Some(press));
    }

    /// STRICTLY ADDITIVE: a trigger with no dialog serializes with an EMPTY
    /// params bag, byte-identical to before the field existed (no `dialog`
    /// key ever appears).
    #[test]
    fn no_dialog_is_byte_identical() {
        let press = ResolvedAction::Press {
            target: Target::text("Save"),
            label: "Save".into(),
            dialog: None,
        };
        let step = step_for(1, "Save", "web", &press);
        let Action::Click(params) = &step.action else {
            panic!("expected click");
        };
        assert!(
            params.is_empty(),
            "no-dialog params must be empty: {params:?}"
        );
        let line = serde_json::to_string(&step.action).expect("serializes");
        assert_eq!(line, r#"{"type":"click","params":{}}"#);
    }

    /// SCOPE: a native (UIA) driver rejects arming a dialog with the
    /// web-only message - a desktop message box is a real window, driven by
    /// ordinary steps.
    #[test]
    fn non_web_driver_rejects_dialog() {
        use flowproof_driver::{AppDriver, DialogArm, DialogDisposition};
        let mut driver = flowproof_driver::mock::MockAppDriver::default();
        let err = driver
            .arm_dialog(DialogArm {
                disposition: DialogDisposition::Accept,
                message: None,
                reply: None,
            })
            .expect_err("native driver has no dialogs");
        assert!(err.to_string().contains("web-only"), "{err}");
    }

    #[test]
    fn records_attribute_style_and_scroll_against_the_mock() {
        // The full record pass verifies each new form against the live
        // (mock) app: a present-empty attribute, a canonical color, and a
        // page scroll that the driver records.
        let spec = FlowSpec::parse(
            "\
name: web checks
app: web
url: https://example.test
steps:
  - Scroll to the bottom
  - assert: the \"css:#export\" has attribute download
  - assert: the \"css:#amount\" style color is rgb(255, 0, 0)
  - assert: the \"css:#amount\" style color is not green
",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["#export", "#amount"])
            .with_attribute("#export", "download", "")
            .with_style("#amount", "color", "rgb(255, 0, 0)");
        let out = std::env::temp_dir().join("flowproof-web-checks.trace.jsonl");
        let summary = record_with_client(
            &spec,
            &mut driver,
            &out,
            Author::Rules,
            None::<&mut CountingClient>,
        )
        .expect("records the flow");
        assert_eq!(summary.steps, 4);
        // The page scroll reached the driver with no target.
        assert_eq!(driver.scrolls, vec![(None, "bottom".to_string())]);
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn attribute_style_and_scroll_round_trip_for_reuse() {
        // Every new action must decode back identically, or `record --reuse`
        // would re-author a step it could have reused verbatim.
        let cases = vec![
            ResolvedAction::AssertAttribute {
                target: Target::text("Link"),
                name: "href".into(),
                check: AttrCheck::Value {
                    value: "/new".into(),
                    negate: false,
                },
                timeout_ms: 10_000,
            },
            ResolvedAction::AssertAttribute {
                target: Target::text("Docs"),
                name: "target".into(),
                check: AttrCheck::Value {
                    value: "_self".into(),
                    negate: true,
                },
                timeout_ms: 10_000,
            },
            ResolvedAction::AssertAttribute {
                target: Target::text("Export"),
                name: "download".into(),
                check: AttrCheck::Present(true),
                timeout_ms: 10_000,
            },
            ResolvedAction::AssertStyle {
                target: Target::css(".amount"),
                prop: "color".into(),
                value: "rgb(255, 0, 0)".into(),
                negate: false,
                timeout_ms: 10_000,
            },
            ResolvedAction::AssertStyle {
                target: Target::text("Amount"),
                prop: "color".into(),
                value: "green".into(),
                negate: true,
                timeout_ms: 10_000,
            },
            ResolvedAction::Scroll {
                target: Some(Target::text("Transactions")),
                to: ScrollTo::Bottom,
            },
            ResolvedAction::Scroll {
                target: Some(Target::text("Grace Hopper")),
                to: ScrollTo::IntoView,
            },
            ResolvedAction::Scroll {
                target: None,
                to: ScrollTo::Top,
            },
        ];
        for action in cases {
            let step = step_for(1, "step", "web", &action);
            assert_eq!(
                decode_step(&step),
                Some(action.clone()),
                "must round-trip: {action:?}"
            );
        }
    }

    struct CountingClient {
        reply: String,
        calls: usize,
    }

    struct RefusingClient {
        calls: usize,
    }

    impl crate::ModelClient for RefusingClient {
        fn complete(&mut self, _system: &str, _user: &str) -> Result<String, crate::AgentError> {
            self.calls += 1;
            Err(crate::AgentError::ModelRefusedKey {
                provider: "Anthropic".into(),
                status: 401,
                detail: ": invalid x-api-key".into(),
            })
        }

        fn identity(&self) -> (String, String) {
            ("anthropic".into(), "test-model".into())
        }
    }

    /// An expired key used to surface as an `authoring` failure whose hint
    /// asked for the step to be reworded, after repair and a fresh retry had
    /// each spent another call on the same refusal. It is a setup failure:
    /// one call, nothing done to the app, and a kind that names the key.
    #[test]
    fn a_refused_key_stops_the_recording_as_a_setup_failure() {
        let spec = FlowSpec::parse(
            "name: Key\napp: web\nurl: https://example.test\nsteps:\n  \
             - Open the link that leads to more information\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["#more"]);
        driver.scene = Some(r##"[{"target":"css:#more","tag":"a","text":"More"}]"##.into());
        let mut client = RefusingClient { calls: 0 };
        let out = std::env::temp_dir().join("flowproof-refused-key.trace.jsonl");
        let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect_err("a refused key cannot record");
        assert_eq!(err.kind(), "model_auth");
        assert!(err.is_setup_error(), "repair must not spend a run on it");
        assert_eq!(client.calls, 1, "a refused key is not asked twice");
        assert!(driver.invoked.is_empty());
        std::fs::remove_file(&out).ok();
    }

    impl crate::ModelClient for CountingClient {
        fn complete(&mut self, _system: &str, _user: &str) -> Result<String, crate::AgentError> {
            self.calls += 1;
            Ok(self.reply.clone())
        }

        fn identity(&self) -> (String, String) {
            ("openai-compatible".into(), "test-model".into())
        }
    }

    struct PromptClient {
        reply: String,
        prompts: Vec<String>,
    }

    impl crate::ModelClient for PromptClient {
        fn complete(&mut self, _system: &str, user: &str) -> Result<String, crate::AgentError> {
            self.prompts.push(user.to_string());
            Ok(self.reply.clone())
        }

        fn identity(&self) -> (String, String) {
            ("openai-compatible".into(), "test-model".into())
        }
    }

    #[test]
    fn failing_natural_check_does_not_replan_or_change_the_page() {
        let spec = FlowSpec::parse("name: False check\napp: web\nurl: https://example.test\nsteps:\n  - assert: The customer should see Success within 1s\n").expect("spec parses");
        let mut driver = MockAppDriver::default().with_surface_text("Failure");
        driver.scene = Some("[]".into());
        let mut client = CountingClient {
            reply: r##"{"action":"assert_text","target":"surface","expected":"Success"}"##.into(),
            calls: 0,
        };
        let out = std::env::temp_dir().join("flowproof-false-natural-check.trace.jsonl");
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect_err("false assertion fails");
        assert_eq!(
            client.calls, 1,
            "never ask the model to make a false check pass"
        );
        assert!(driver.invoked.is_empty());
    }

    #[test]
    fn existing_assertions_stay_deterministic_with_a_model() {
        for author in [Author::Auto, Author::Llm, Author::Rules] {
            let spec = FlowSpec::parse("name: Explicit check\napp: web\nurl: https://example.test\nsteps:\n  - assert: page shows Expected\n").expect("spec parses");
            let mut driver = MockAppDriver::default().with_surface_text("Expected");
            let mut client = CountingClient {
                reply: "invalid model output".into(),
                calls: 0,
            };
            let out = std::env::temp_dir().join("flowproof-existing-assertion.trace.jsonl");
            let summary = record_with_client(&spec, &mut driver, &out, author, Some(&mut client))
                .expect("existing check records");
            assert_eq!(client.calls, 0);
            assert_eq!(summary.routing[0].route, StepAuthoringRoute::Rules);
            std::fs::remove_file(out).ok();
        }
    }

    #[test]
    fn natural_language_check_records_a_deterministic_assertion() {
        let spec = FlowSpec::parse("name: Human check\napp: web\nurl: https://example.test\nsteps:\n  - assert: The task Prepare customer demo is visible.\n").expect("spec parses");
        let mut driver = MockAppDriver::new(&["#task"]).with_surface_text("Prepare customer demo");
        driver.scene = Some(r##"[{"target":"css:#task","tag":"label","text":"Prepare customer demo","actionable":false}]"##.into());
        let mut client = CountingClient { reply: r##"{"action":"assert_text","target":"surface","expected":"Prepare customer demo"}"##.into(), calls: 0 };
        let out = std::env::temp_dir().join("flowproof-natural-check.trace.jsonl");
        let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("natural check records");
        assert_eq!(client.calls, 1);
        assert_eq!(summary.steps, 1);
        assert_eq!(summary.routing[0].route, StepAuthoringRoute::Llm);
        assert!(driver.invoked.is_empty(), "a check must not click");
        std::fs::remove_file(out).ok();
    }

    #[test]
    fn auto_plain_steps_prefer_the_model_even_when_rules_can_resolve_them() {
        let spec = FlowSpec::parse(
            "name: Model first\napp: web\nurl: https://example.test\nsteps:\n  \
             - Press the greet button\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["greet", "#shiny"]);
        driver.scene = Some(r##"[{"target":"css:#shiny","tag":"button","text":"Shiny"}]"##.into());
        let mut client = CountingClient {
            reply: r##"{"action":"click","target":"css:#shiny"}"##.into(),
            calls: 0,
        };
        let out = std::env::temp_dir().join("flowproof-model-first.trace.jsonl");
        let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("model authors the plain step");
        assert_eq!(client.calls, 1);
        assert_eq!(driver.invoked, vec!["#shiny"]);
        assert_eq!(summary.routing.len(), 1);
        assert_eq!(summary.routing[0].route, StepAuthoringRoute::Llm);
        assert_eq!(summary.routing[0].step, 1);
        assert!(summary.routing[0].warning.is_none());
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn plain_step_uses_the_model_and_stamps_agent() {
        let spec = FlowSpec::parse(
            "name: Freeform
app: web
url: https://example.test/x
steps:
  - Smash that shiny button
",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["#shiny", "body"]);
        driver.scene = Some(r##"[{"target":"css:#shiny","tag":"button","text":"Shiny"}]"##.into());
        let mut client = CountingClient {
            reply: r##"{"action":"click","target":"css:#shiny"}"##.into(),
            calls: 0,
        };
        let dir = std::env::temp_dir().join("flowproof-llm-fallback");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let out = dir.join("freeform.trace.jsonl");
        let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("model authors the step");
        assert_eq!(client.calls, 1);
        assert_eq!(summary.routing[0].route, StepAuthoringRoute::Llm);
        assert_eq!(driver.invoked, vec!["#shiny"]);
        let header = std::fs::read_to_string(&out)
            .expect("trace written")
            .lines()
            .next()
            .map(str::to_string)
            .expect("header line");
        assert!(header.contains("\"agent\""), "agent stamped: {header}");
        assert!(header.contains("openai-compatible"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn model_authored_uia_click_records_the_scene_name_not_the_full_intent() {
        let spec =
            FlowSpec::parse("name: Save\napp: notepad\nsteps:\n  - Please save the document now\n")
                .expect("parses");
        let mut driver = MockAppDriver::new(&["save"]);
        driver.scene =
            Some(r##"[{"target":"id:save","control_type":"Button","text":"Save"}]"##.into());
        let mut client = CountingClient {
            reply: r##"{"action":"click","target":"id:save"}"##.into(),
            calls: 0,
        };
        let out = std::env::temp_dir().join("flowproof-model-uia-label.trace.jsonl");
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("records");
        let (_, steps) = load_steps(&out);
        assert_eq!(steps[0].selectors[0].payload["automation_id"], "save");
        assert_eq!(steps[0].selectors[0].payload["name"], "Save");
        assert_ne!(
            steps[0].selectors[0].payload["name"],
            "Please save the document now"
        );
        std::fs::remove_file(&out).ok();
    }

    /// plans/014: the target's fingerprint lands in `observed`, a field
    /// holding a resolved `${VAR}` value is refused rather than stored, and
    /// a target the driver describes nothing of adds no `observed` at all.
    #[test]
    fn fingerprints_are_recorded_without_resolved_values() {
        std::env::set_var("FP_RECORDER_USER", "jdoe-fingerprint");
        let spec = FlowSpec::parse(
            "name: Fingerprint\napp: web\nurl: https://example.test\nsteps:\n  \
             - rules: Type ${FP_RECORDER_USER} into the \"css:#user\" field\n  \
             - rules: Press the \"css:#go\" button\n  \
             - rules: Press the \"css:#plain\" button\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["#user", "#go", "#plain"]);
        let fingerprint =
            |kind: &str, label: &str, title: &str| flowproof_trace::format::Fingerprint {
                kind: Some(kind.into()),
                label: Some(label.into()),
                title: Some(title.into()),
                ..Default::default()
            };
        let long_label = "Go ".repeat(40);
        driver.fingerprints.insert(
            "#user".into(),
            fingerprint("input[text]", "User", "Hello jdoe-fingerprint"),
        );
        driver
            .fingerprints
            .insert("#go".into(), fingerprint("button", &long_label, "Sign in"));
        let out = std::env::temp_dir().join("flowproof-fingerprint.trace.jsonl");
        record(&spec, &mut driver, &out).expect("records");
        let trace = std::fs::read_to_string(&out).expect("trace written");
        assert!(
            !trace.contains("jdoe-fingerprint"),
            "a resolved value never reaches the trace"
        );

        let steps: Vec<Step> = trace
            .lines()
            .skip(1)
            .map(|l| match TraceLine::parse(l).expect("line parses") {
                TraceLine::Step(step) => step,
                TraceLine::Header(_) => panic!("one header"),
            })
            .collect();
        let seen = |i: usize| steps[i].observed.clone().and_then(|o| o.fingerprint);
        let user = seen(0).expect("typed target observed");
        assert_eq!(user.kind.as_deref(), Some("input[text]"));
        assert_eq!(user.label.as_deref(), Some("User"));
        assert_eq!(
            user.title, None,
            "the title held the resolved value and was refused"
        );
        let go = seen(1).expect("pressed target observed");
        assert_eq!(
            go.label.map(|l| l.chars().count()),
            Some(FINGERPRINT_MAX_CHARS)
        );
        assert_eq!(go.title.as_deref(), Some("Sign in"));
        assert!(
            steps[2].observed.is_none(),
            "nothing observed, nothing stored"
        );
        assert!(!trace
            .lines()
            .nth(3)
            .expect("third step")
            .contains("observed"));
        std::fs::remove_file(&out).ok();
    }

    /// A dropdown step notes what its chosen option reads as, because the
    /// flow may have named it by value ("3000000" for "3.000.000,00") and a
    /// tool that matches the shown text needs the latter. A text box, whose
    /// fingerprint says it is not a dropdown, is never asked.
    #[test]
    fn a_dropdown_step_records_what_its_option_reads_as() {
        let spec = FlowSpec::parse(
            "name: Options\napp: web\nurl: https://example.test\nsteps:\n  \
             - rules: Select 3000000 from the \"css:#sum\" field\n  \
             - rules: Select Full from the \"css:#cover\" field\n  \
             - rules: Type Vienna into the \"css:#city\" field\n  \
             - rules: Type Graz into the \"css:#plain\" field\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["#sum", "#cover", "#city", "#plain"]);
        let kind = |kind: &str| flowproof_trace::format::Fingerprint {
            kind: Some(kind.into()),
            ..Default::default()
        };
        driver.fingerprints.insert("#sum".into(), kind("select"));
        driver
            .fingerprints
            .insert("#city".into(), kind("input[text]"));
        let selected = |text: &str| vec![text.to_string()];
        driver
            .selected
            .insert("#sum".into(), selected("3.000.000,00"));
        // No fingerprint at all: the read itself decides.
        driver
            .selected
            .insert("#cover".into(), selected("Full Coverage"));
        // A driver that would answer for a text box is not asked.
        driver.selected.insert("#city".into(), selected("Vienna"));
        let out = std::env::temp_dir().join("flowproof-selected-options.trace.jsonl");
        record(&spec, &mut driver, &out).expect("records");
        let trace = std::fs::read_to_string(&out).expect("trace written");
        let steps: Vec<Step> = trace
            .lines()
            .skip(1)
            .map(|line| serde_json::from_str(line).expect("step"))
            .collect();
        let seen = |i: usize| {
            steps[i]
                .observed
                .as_ref()
                .map(|o| o.selected_options.clone())
                .unwrap_or_default()
        };
        assert_eq!(seen(0), ["3.000.000,00"], "named by value");
        assert_eq!(seen(1), ["Full Coverage"], "named by the start of its text");
        assert!(
            seen(2).is_empty(),
            "a text box has no option: {:?}",
            seen(2)
        );
        assert!(seen(3).is_empty(), "nothing read, nothing recorded");
        // What the step wrote is untouched: replay still matches by it.
        assert!(trace.contains(r#""params":{"text":"3000000"}"#), "{trace}");
        assert!(
            !trace.contains(r#""selected_options":[]"#),
            "absent, never empty: {trace}"
        );
    }

    /// The option's text is the step's value under another name, so it is
    /// kept only for a value the flow writes out. A `${VAR}`, a text that
    /// holds a resolved value, an option that reads as nothing and one too
    /// long to keep whole all record nothing.
    #[test]
    fn a_dropdown_step_never_records_a_referenced_or_unusable_option() {
        std::env::set_var("FP_RECORDER_PLAN", "platinum-plan-4711");
        let spec = FlowSpec::parse(
            "name: Options\napp: web\nurl: https://example.test\nsteps:\n  \
             - rules: Select ${FP_RECORDER_PLAN} from the \"css:#plan\" field\n  \
             - rules: Select 2 from the \"css:#leak\" field\n  \
             - rules: Select 3 from the \"css:#blank\" field\n  \
             - rules: Select 4 from the \"css:#long\" field\n  \
             - rules: Select 5 from the \"css:#fine\" field\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["#plan", "#leak", "#blank", "#long", "#fine"]);
        let selected = |text: &str| vec![text.to_string()];
        driver
            .selected
            .insert("#plan".into(), selected("Platinum plan"));
        driver.selected.insert(
            "#leak".into(),
            selected("Upgrade to platinum-plan-4711 today"),
        );
        driver.selected.insert("#blank".into(), selected(""));
        driver
            .selected
            .insert("#long".into(), selected(&"x".repeat(201)));
        driver.selected.insert("#fine".into(), selected("Five"));
        let out = std::env::temp_dir().join("flowproof-selected-options-refs.trace.jsonl");
        record(&spec, &mut driver, &out).expect("records");
        std::env::remove_var("FP_RECORDER_PLAN");
        let trace = std::fs::read_to_string(&out).expect("trace written");
        assert!(
            !trace.contains("platinum-plan-4711") && !trace.contains("Platinum plan"),
            "neither a resolved value nor its option text reaches the trace: {trace}"
        );
        assert_eq!(
            trace.matches("selected_options").count(),
            1,
            "only the option the flow wrote out is kept: {trace}"
        );
        assert!(trace.contains(r#""selected_options":["Five"]"#), "{trace}");
    }

    /// #910: a click that submits or navigates takes its own target off the
    /// page. The fingerprint, the a11y hint and the native id are all read
    /// before the click, so the step still says what was clicked - the
    /// herokuapp `<button>Login</button>` was recording no a11y / native
    /// rung when they were only read after a navigating click, and the
    /// Tosca export the exporter builds from those rungs then had nothing
    /// to identify the button with.
    #[test]
    fn a_click_that_removes_its_target_still_records_what_it_clicked() {
        let spec = FlowSpec::parse(
            "name: Leaves\napp: web\nurl: https://example.test\nsteps:\n  \
             - rules: Press the \"css:#login\" button\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["#login"]).hiding("#login", &["#login"]);
        driver.fingerprints.insert(
            "#login".into(),
            flowproof_trace::format::Fingerprint {
                kind: Some("button".into()),
                label: Some("Log On".into()),
                ..Default::default()
            },
        );
        driver.a11y.insert(
            "#login".into(),
            flowproof_driver::A11yHints {
                role: "button".into(),
                name: "Log On".into(),
                ancestor_role: None,
                ancestor_name: None,
            },
        );
        driver.native.insert("#login".into(), "#login".into());
        let out = std::env::temp_dir().join("flowproof-fingerprint-leaves.trace.jsonl");
        record(&spec, &mut driver, &out).expect("records");
        assert_eq!(driver.invoked, ["#login"], "the click ran");
        assert!(
            !driver.elements.contains(&"#login".to_string()),
            "and took its target off the screen"
        );
        let trace = std::fs::read_to_string(&out).expect("trace written");
        let step =
            match TraceLine::parse(trace.lines().nth(1).expect("one step")).expect("line parses") {
                TraceLine::Step(step) => step,
                TraceLine::Header(_) => panic!("a step"),
            };
        let seen = step
            .observed
            .clone()
            .and_then(|o| o.fingerprint)
            .expect("the clicked target is observed");
        assert_eq!(seen.kind.as_deref(), Some("button"));
        assert_eq!(seen.label.as_deref(), Some("Log On"));
        // #910's a11y half: the ladder has an a11y rung for the clicked
        // button even though it's gone post-click. Checked with the
        // `a11y` tier string an exporter actually reads.
        let has_a11y_rung = step.selectors.iter().any(|s| {
            matches!(&s.tier, flowproof_trace::SelectorTier::A11y)
                && s.payload.get("role").and_then(|v| v.as_str()) == Some("button")
                && s.payload.get("name").and_then(|v| v.as_str()) == Some("Log On")
        });
        assert!(
            has_a11y_rung,
            "navigating click must still carry its a11y rung; got {:?}",
            step.selectors,
        );
        // #907's native-id half: the ladder has the clicked element's own
        // id even though it's gone post-click.
        let has_native_rung = step.selectors.iter().any(|s| {
            matches!(&s.tier, flowproof_trace::SelectorTier::NativeId)
                && s.payload.get("css").and_then(|v| v.as_str()) == Some("#login")
        });
        assert!(
            has_native_rung,
            "navigating click must still carry its native_id rung; got {:?}",
            step.selectors,
        );
        std::fs::remove_file(&out).ok();
    }

    /// #906: a page check records the one control that held its text, so
    /// an exporter can verify that control - and nothing when the text is
    /// in more than one control, or the driver cannot say.
    #[test]
    fn a_page_check_records_the_one_control_that_held_its_text() {
        let spec = FlowSpec::parse(
            "name: Found in\napp: web\nurl: https://example.test\nsteps:\n  \
             - assert: page shows has been saved\n  \
             - assert: page shows Standard Order\n  \
             - assert: page shows Overview\n",
        )
        .expect("spec parses");
        let part = |id: &str, kind: &str, text: &str| flowproof_driver::SurfacePart {
            id: id.into(),
            kind: kind.into(),
            text: text.into(),
        };
        let mut driver = MockAppDriver::new(&[]);
        driver.surface_parts = vec![
            part("wnd[0]", "GuiMainWindow", "Create Standard Order: Overview"),
            part(
                "wnd[0]/sbar",
                "GuiStatusbar",
                "Standard Order 4711 has been saved",
            ),
        ];
        driver.texts.insert(
            MockAppDriver::SURFACE.into(),
            "Create Standard Order: Overview\nStandard Order 4711 has been saved".into(),
        );
        let out = std::env::temp_dir().join("flowproof-found-in.trace.jsonl");
        record(&spec, &mut driver, &out).expect("records");
        let trace = std::fs::read_to_string(&out).expect("trace written");
        let steps: Vec<Step> = trace
            .lines()
            .skip(1)
            .map(|l| match TraceLine::parse(l).expect("line parses") {
                TraceLine::Step(step) => step,
                TraceLine::Header(_) => panic!("one header"),
            })
            .collect();
        let found = |i: usize| {
            steps[i]
                .observed
                .clone()
                .and_then(|o| o.found_in)
                .map(|f| (f.id, f.kind))
        };
        assert_eq!(
            found(0),
            Some(("wnd[0]/sbar".to_string(), "GuiStatusbar".to_string())),
            "only the status bar holds it"
        );
        assert_eq!(found(1), None, "the title and the status bar both hold it");
        assert_eq!(
            found(2),
            Some(("wnd[0]".to_string(), "GuiMainWindow".to_string())),
            "the window title"
        );
        assert!(
            steps.iter().all(|s| s
                .observed
                .as_ref()
                .and_then(|o| o.fingerprint.as_ref())
                .is_none()),
            "a page check has no target to fingerprint"
        );
        assert!(!trace.contains("4711"), "a place, never what it showed");
        std::fs::remove_file(&out).ok();
    }

    /// #578: a page check also records what its control is, as a target's
    /// fingerprint would: an exporter types the control from this (Tosca
    /// finds an SAP output field that is a hotspot as a Link) and places it
    /// on its screen by `title`.
    #[test]
    fn a_page_check_describes_the_control_that_held_its_text() {
        let spec = FlowSpec::parse(
            "name: Found in\napp: web\nurl: https://example.test\nsteps:\n  \
             - assert: page shows Company Bike World\n",
        )
        .expect("spec parses");
        let id = "wnd[0]/usr/txtKUAGV-TXTPA";
        let mut driver = MockAppDriver::new(&[id]);
        driver.surface_parts = vec![flowproof_driver::SurfacePart {
            id: id.into(),
            kind: "GuiTextField".into(),
            text: "Company Bike World, ATLANTA GA 30303, USA".into(),
        }];
        driver.texts.insert(
            MockAppDriver::SURFACE.into(),
            "Company Bike World, ATLANTA GA 30303, USA".into(),
        );
        driver.fingerprints.insert(
            id.into(),
            flowproof_trace::format::Fingerprint {
                kind: Some("GuiTextField".into()),
                name: Some("KUAGV-TXTPA".into()),
                title: Some("Display Standard Order 314: Overview".into()),
                hotspot: true,
                output_field: true,
                ..Default::default()
            },
        );
        let out = std::env::temp_dir().join("flowproof-found-in-described.trace.jsonl");
        record(&spec, &mut driver, &out).expect("records");
        let trace = std::fs::read_to_string(&out).expect("trace written");
        let step = trace
            .lines()
            .skip(1)
            .find_map(|l| match TraceLine::parse(l).expect("line parses") {
                TraceLine::Step(step) => Some(step),
                TraceLine::Header(_) => None,
            })
            .expect("one step");
        let observed = step.observed.expect("observed");
        assert_eq!(observed.found_in.map(|f| f.id), Some(id.to_string()));
        let fingerprint = observed.fingerprint.expect("the control is described");
        assert_eq!(fingerprint.name.as_deref(), Some("KUAGV-TXTPA"));
        assert_eq!(
            fingerprint.title.as_deref(),
            Some("Display Standard Order 314: Overview")
        );
        assert!(fingerprint.hotspot && fingerprint.output_field);
        assert!(
            trace.contains(r#""hotspot":true,"output_field":true"#),
            "both are written: {trace}"
        );
        assert!(!trace.contains("ATLANTA"), "a place, never what it showed");
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn explicit_rules_step_stays_deterministic_with_a_model_configured() {
        let spec = FlowSpec::parse(
            "name: Explicit rules\napp: web\nurl: https://example.test\nsteps:\n  \
             - rules: Press the greet button\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["greet", "#wrong"]);
        driver.scene = Some(r##"[{"target":"css:#wrong","tag":"button"}]"##.into());
        let mut client = CountingClient {
            reply: r##"{"action":"click","target":"css:#wrong"}"##.into(),
            calls: 0,
        };
        let out = std::env::temp_dir().join("flowproof-explicit-rules.trace.jsonl");
        let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("explicit rules author the step");
        assert_eq!(client.calls, 0);
        assert_eq!(driver.invoked, vec!["greet"]);
        assert_eq!(summary.routing[0].route, StepAuthoringRoute::Rules);
        assert!(summary.routing[0].warning.is_none());
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn auto_without_a_model_warns_and_falls_back_to_rules() {
        let spec = FlowSpec::parse(
            "name: Visible fallback\napp: web\nurl: https://example.test\nsteps:\n  \
             - Press the greet button\n",
        )
        .expect("spec parses");
        let mut driver = MockAppDriver::new(&["greet"]);
        let out = std::env::temp_dir().join("flowproof-visible-fallback.trace.jsonl");
        let summary = record_with_client(
            &spec,
            &mut driver,
            &out,
            Author::Auto,
            Option::<&mut CountingClient>::None,
        )
        .expect("rules fallback authors the step");
        assert_eq!(driver.invoked, vec!["greet"]);
        assert_eq!(summary.routing[0].route, StepAuthoringRoute::Fallback);
        assert!(summary.routing[0]
            .warning
            .as_deref()
            .is_some_and(|warning| warning.contains("no model backend is configured")));
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn rules_only_mode_refuses_unresolvable_steps() {
        let spec = FlowSpec::parse(
            "name: x
app: web
url: https://e.test/x
steps:
  - Smash that shiny button
",
        )
        .expect("parses");
        let mut driver = MockAppDriver::new(&["#shiny"]);
        driver.scene = Some(r##"[{"target":"css:#shiny"}]"##.into());
        let mut client = CountingClient {
            reply: r##"{"action":"click","target":"css:#shiny"}"##.into(),
            calls: 0,
        };
        let out = std::env::temp_dir().join("flowproof-rules-only.trace.jsonl");
        let err = record_with_client(&spec, &mut driver, &out, Author::Rules, Some(&mut client))
            .expect_err("rules-only must fail");
        assert!(matches!(err, RecordError::Rules(_)));
        assert_eq!(client.calls, 0);
    }

    #[test]
    fn rules_only_mode_authors_plain_steps_without_calling_a_configured_model() {
        let spec = FlowSpec::parse(
            "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  - Press the greet button\n",
        )
        .expect("parses");
        let mut driver = MockAppDriver::new(&["greet", "#wrong"]);
        let mut client = CountingClient {
            reply: r##"{"action":"click","target":"css:#wrong"}"##.into(),
            calls: 0,
        };
        let out = std::env::temp_dir().join("flowproof-rules-only-success.trace.jsonl");
        let summary =
            record_with_client(&spec, &mut driver, &out, Author::Rules, Some(&mut client))
                .expect("rules-only authors the plain step");
        assert_eq!(client.calls, 0);
        assert_eq!(driver.invoked, vec!["greet"]);
        assert_eq!(summary.routing[0].route, StepAuthoringRoute::Rules);
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn live_progress_names_each_step_and_the_one_that_failed() {
        let spec = FlowSpec::parse(
            "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  - Press the greet button\n  - Press the missing button\n",
        )
        .expect("parses");
        let mut driver = MockAppDriver::new(&["greet"]);
        let out = std::env::temp_dir().join("flowproof-live-steps.trace.jsonl");
        let mut live = LiveSteps::default();
        let err = record_steps(
            &spec,
            &mut driver,
            &out,
            Author::Rules,
            None::<&mut CountingClient>,
            None,
            flowproof_driver::RecordingOptions::default(),
            &mut live,
            None,
        )
        .expect_err("the second button is not on the page");
        assert!(matches!(err, RecordError::ElementNotFound { .. }));
        live.finish("FAIL");
        let marks: Vec<&str> = live
            .lines
            .iter()
            .map(|line| line.split(" (").next().expect("a line"))
            .collect();
        assert_eq!(
            marks,
            vec![
                "  [PASS] s0001 Press the greet button",
                "  [FAIL] s0002 Press the missing button",
            ]
        );
        live.finish("FAIL");
        assert_eq!(live.lines.len(), 2, "no step in progress, nothing to close");
    }

    #[test]
    fn llm_only_mode_without_a_model_does_not_fall_back_to_rules() {
        let spec = FlowSpec::parse(
            "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  - Press the greet button\n",
        )
        .expect("parses");
        let mut driver = MockAppDriver::new(&["greet"]);
        let out = std::env::temp_dir().join("flowproof-llm-only-no-model.trace.jsonl");
        let err = record_with_client(
            &spec,
            &mut driver,
            &out,
            Author::Llm,
            Option::<&mut CountingClient>::None,
        )
        .expect_err("forced model authoring must not silently change meaning");
        let RecordError::NeedsClarification(clarification) = err else {
            panic!("expected model configuration clarification, got {err:?}");
        };
        assert_eq!(clarification.stage, crate::ClarifyStage::NoModel);
        assert!(clarification.reason.contains("--author llm was requested"));
        assert!(driver.invoked.is_empty());
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn explicit_rules_step_stays_deterministic_under_global_llm_mode() {
        let spec = FlowSpec::parse(
            "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  - rules: Press the greet button\n",
        )
        .expect("parses");
        let mut driver = MockAppDriver::new(&["greet", "#wrong"]);
        let mut client = CountingClient {
            reply: r##"{"action":"click","target":"css:#wrong"}"##.into(),
            calls: 0,
        };
        let out = std::env::temp_dir().join("flowproof-explicit-rules-under-llm.trace.jsonl");
        let summary = record_with_client(&spec, &mut driver, &out, Author::Llm, Some(&mut client))
            .expect("per-step rules marker wins");
        assert_eq!(client.calls, 0);
        assert_eq!(driver.invoked, vec!["greet"]);
        assert_eq!(summary.routing[0].route, StepAuthoringRoute::Rules);
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn model_context_receives_sorted_capture_names_from_prior_steps() {
        let spec = FlowSpec::parse(
            "name: Captures\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - rules: Remember the \"Zulu\" as zulu\n  \
             - rules: Remember the \"Alpha\" as alpha\n  \
             - Type alpha into the \"Destination\" field\n",
        )
        .expect("parses");
        let mut driver = MockAppDriver::new(&["Zulu", "Alpha", "Destination"])
            .with_text("Zulu", "Z")
            .with_text("Alpha", "A");
        driver.scene = Some(r##"[{"target":"text:Destination","tag":"input"}]"##.into());
        let mut client = PromptClient {
            reply: r##"{"action":"type_captured","target":"text:Destination","capture":"alpha"}"##
                .into(),
            prompts: Vec::new(),
        };
        let out = std::env::temp_dir().join("flowproof-model-captures.trace.jsonl");
        let summary = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("model reuses a remembered capture");
        assert_eq!(client.prompts.len(), 1);
        assert!(client.prompts[0].contains(r#"Remembered captures in scope: ["alpha","zulu"]"#));
        assert!(driver.typed.iter().any(|(_, text)| text == "A"));
        assert_eq!(
            summary
                .routing
                .iter()
                .map(|diagnostic| diagnostic.route)
                .collect::<Vec<_>>(),
            vec![
                StepAuthoringRoute::Rules,
                StepAuthoringRoute::Rules,
                StepAuthoringRoute::Llm,
            ]
        );
        std::fs::remove_file(&out).ok();
    }

    /// The model authoring a later step is told what the earlier ones DID,
    /// not only what they said - the actions a computer-use model keeps in
    /// its context. A remembered value is named, never shown.
    #[test]
    fn model_context_tells_what_earlier_steps_did() {
        let spec = FlowSpec::parse(
            "name: History\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - rules: Type 12 into the \"Amount\" field\n  \
             - rules: Remember the \"Total\" as total\n  \
             - Type it into the destination field\n",
        )
        .expect("parses");
        let mut driver =
            MockAppDriver::new(&["Amount", "Total", "Destination"]).with_text("Total", "4711");
        driver.scene = Some(r##"[{"target":"text:Destination","tag":"input"}]"##.into());
        let mut client = PromptClient {
            reply: r##"{"action":"type_captured","target":"text:Destination","capture":"total"}"##
                .into(),
            prompts: Vec::new(),
        };
        let out = std::env::temp_dir().join("flowproof-model-history.trace.jsonl");
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("records");
        assert_eq!(client.prompts.len(), 1);
        let prompt = &client.prompts[0];
        assert!(
            prompt.contains("Type 12 into the \"Amount\" field (did: typed \"12\" into"),
            "{prompt}"
        );
        assert!(
            prompt.contains("Remember the \"Total\" as total (did: remembered"),
            "{prompt}"
        );
        assert!(
            !prompt.contains("4711"),
            "a remembered value stays out: {prompt}"
        );
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn step_history_bounds_a_long_step_and_leaves_a_check_as_worded() {
        let done: Vec<String> = (1..=15).map(|n| format!("clicked {n}")).collect();
        let line = step_history("Fill the form", &done, false);
        assert!(
            line.starts_with("Fill the form (did: clicked 1, clicked 2"),
            "{line}"
        );
        assert!(line.ends_with("clicked 12, and 3 more)"), "{line}");
        assert_eq!(
            step_history("page shows 36", &["performed AssertText".into()], true),
            "page shows 36"
        );
        assert_eq!(step_history("Wait", &[], false), "Wait");
    }

    #[test]
    fn ambiguous_pronoun_surfaces_structured_capture_candidates() {
        let spec = FlowSpec::parse(
            "name: Captures\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - rules: Remember the \"Order\" as order_number\n  \
             - rules: Remember the \"Customer\" as customer_id\n  \
             - Enter it in the destination field\n",
        )
        .expect("parses");
        let mut driver = MockAppDriver::new(&["Order", "Customer", "Destination"])
            .with_text("Order", "O-1")
            .with_text("Customer", "C-1");
        driver.scene = Some(r##"[{"target":"text:Destination","tag":"input"}]"##.into());
        let mut client = PromptClient {
            reply:
                r##"{"action":"type_captured","target":"text:Destination","capture":"order_number"}"##
                    .into(),
            prompts: Vec::new(),
        };
        let out = std::env::temp_dir().join("flowproof-ambiguous-capture.trace.jsonl");
        let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect_err("an ambiguous pronoun must stop");
        let RecordError::NeedsClarification(clarification) = err else {
            panic!("expected clarification, got {err:?}");
        };
        assert_eq!(
            clarification.capture_reference.as_deref(),
            Some("Enter it in the destination field")
        );
        assert_eq!(
            clarification.capture_candidates,
            vec!["customer_id", "order_number"]
        );
        assert!(clarification.reason.contains("ambiguous"));
        assert!(!out.exists(), "a failed recording must not mint a trace");
    }

    /// A count is a READING, like any capture: taken at execution time on
    /// record and on every replay, so a page that grew a row does not need
    /// the trace rewritten. The number therefore never enters the trace -
    /// only the reference does, exactly as a text capture works.
    #[test]
    fn a_counted_capture_records_the_reference_and_not_the_number() {
        let spec = FlowSpec::parse(
            "name: Rows\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - Remember how many \"css:.row\" appear as rows\n  \
             - Type ${captured.rows} into the \"Count\" field\n",
        )
        .expect("parses");
        let mut driver = MockAppDriver::new(&[".row", "Count"]).with_occurrences(".row", 7);
        let out = std::env::temp_dir().join("flowproof-count-capture.trace.jsonl");
        record(&spec, &mut driver, &out).expect("records");

        // The app was handed the count, not the reference.
        assert!(
            driver.typed.iter().any(|(_, text)| text == "7"),
            "the resolved count must be typed: {:?}",
            driver.typed
        );
        let trace = std::fs::read_to_string(&out).expect("trace readable");
        assert!(trace.contains("\"count\":true"), "the reading is recorded");
        assert!(
            trace.contains("${captured.rows}"),
            "the typed step stores the REFERENCE"
        );
        assert!(
            !trace.contains("\"text\":\"7\""),
            "the number itself must never enter the trace: {trace}"
        );
        std::fs::remove_file(&out).ok();
    }

    /// The red path, and the reason this capture is not allowed to answer
    /// `0`. A selector typo matches nothing and so does an empty table -
    /// and `0` is a confident, plausible number to type into an app. The
    /// step that MEANS zero is an assertion, and the error says so.
    #[test]
    fn a_count_of_zero_fails_instead_of_remembering_zero() {
        let spec = FlowSpec::parse(
            "name: Rows\napp: web\nurl: https://e.test/x\nsteps:\n  \
             - Remember how many \"css:.typo\" appear as rows\n",
        )
        .expect("parses");
        // `.typo` is not on the page - the shape of a selector mistake.
        let mut driver = MockAppDriver::new(&[".row"]);
        let out = std::env::temp_dir().join("flowproof-count-zero.trace.jsonl");
        let err =
            record(&spec, &mut driver, &out).expect_err("a count of zero must fail the recording");
        let message = err.to_string();
        assert!(
            message.contains("appears 0 times"),
            "the failure must point at the step that MEANS zero: {message}"
        );
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn a_declined_shape_never_reaches_the_model_author() {
        for step in [
            r#"Click "Next" until the "Status" shows Done"#,
            r#"If the "Banner" is visible, click "Dismiss""#,
            r#"Remember the "Total" matching /[0-9.]+/ as amount"#,
            r#"Type ${date:tomorrow} into the "Due" field"#,
        ] {
            let spec = FlowSpec::parse(&format!(
                "name: x\napp: web\nurl: https://e.test/x\nsteps:\n  - {step}\n"
            ))
            .expect("parses");
            let mut driver = MockAppDriver::new(&["#shiny"]);
            driver.scene = Some(r##"[{"target":"css:#shiny"}]"##.into());
            let mut client = CountingClient {
                reply: r##"{"action":"click","target":"css:#shiny"}"##.into(),
                calls: 0,
            };
            let out = std::env::temp_dir().join("flowproof-declined.trace.jsonl");
            // A deterministic authoring request must preserve the rules
            // refusal exactly and never reinterpret it through a model.
            let err =
                record_with_client(&spec, &mut driver, &out, Author::Rules, Some(&mut client))
                    .expect_err("a declined shape must fail the recording");
            assert!(
                matches!(
                    err,
                    RecordError::Rules(crate::rules::RulesError::Refused { .. })
                ),
                "{step}: expected a Refused, got {err:?}"
            );
            assert_eq!(
                client.calls, 0,
                "{step}: the model was asked to author a shape that was deliberately declined"
            );
            assert!(
                !out.exists(),
                "{step}: a declined shape must not mint a trace"
            );
        }
    }

    #[test]
    fn incremental_reuses_stable_steps_with_zero_model_calls() {
        let spec = FlowSpec::parse(
            "name: Mixed\napp: web\nurl: https://e.test/x\nsteps:\n  - rules: Type hello into the \"Name\" field\n  - Smash that shiny button\n",
        )
        .expect("parses");
        let dir = std::env::temp_dir().join("flowproof-incremental-stable");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let out = dir.join("mixed.trace.jsonl");

        // Original recording: the freeform step needs the model.
        let mut driver = MockAppDriver::new(&["Name", "#shiny"]);
        driver.scene = Some(r##"[{"target":"css:#shiny","tag":"button"}]"##.into());
        let mut client = CountingClient {
            reply: r##"{"action":"click","target":"css:#shiny"}"##.into(),
            calls: 0,
        };
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("original records");
        assert_eq!(client.calls, 1);
        let (_, old_steps) = load_steps(&out);
        let old_selectors: Vec<_> = old_steps.iter().map(|s| s.selectors.clone()).collect();

        // Unchanged app: the explicit rules step re-authors deterministically
        // so a newly-added marker can never reuse an old model decision. The
        // natural step reuses and the model is NEVER consulted.
        let mut driver = MockAppDriver::new(&["Name", "#shiny"]);
        driver.scene = Some(r##"[{"target":"css:#shiny","tag":"button"}]"##.into());
        let mut client = CountingClient {
            reply: r##"{"action":"click","target":"css:#WRONG-IF-CALLED"}"##.into(),
            calls: 0,
        };
        let summary = record_with_reuse(
            &spec,
            &mut driver,
            &out,
            Author::Auto,
            Some(&mut client),
            Some(&old_steps),
        )
        .expect("incremental records");
        assert_eq!(client.calls, 0, "stable steps must not consult the model");
        assert_eq!(summary.reused_steps, 1);
        assert_eq!(
            summary
                .routing
                .iter()
                .map(|diagnostic| diagnostic.route)
                .collect::<Vec<_>>(),
            vec![StepAuthoringRoute::Rules, StepAuthoringRoute::Reused]
        );
        let (_, new_steps) = load_steps(&out);
        let new_selectors: Vec<_> = new_steps.iter().map(|s| s.selectors.clone()).collect();
        assert_eq!(new_selectors, old_selectors, "selectors identical");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn incremental_reauthors_only_the_drifted_step() {
        let spec = FlowSpec::parse(
            "name: Mixed\napp: web\nurl: https://e.test/x\nsteps:\n  - rules: Type hello into the \"Name\" field\n  - Smash that shiny button\n",
        )
        .expect("parses");
        let dir = std::env::temp_dir().join("flowproof-incremental-drift");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let out = dir.join("mixed.trace.jsonl");

        let mut driver = MockAppDriver::new(&["Name", "#shiny"]);
        driver.scene = Some(r##"[{"target":"css:#shiny","tag":"button"}]"##.into());
        let mut client = CountingClient {
            reply: r##"{"action":"click","target":"css:#shiny"}"##.into(),
            calls: 0,
        };
        record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect("original records");
        let (_, old_steps) = load_steps(&out);

        // The app drifted: #shiny became #polished. The explicit Type step
        // re-authors through rules; the drifted natural step re-grounds via
        // the model against the new scene.
        let mut driver = MockAppDriver::new(&["Name", "#polished"]);
        driver.scene = Some(r##"[{"target":"css:#polished","tag":"button"}]"##.into());
        let mut client = CountingClient {
            reply: r##"{"action":"click","target":"css:#polished"}"##.into(),
            calls: 0,
        };
        let summary = record_with_reuse(
            &spec,
            &mut driver,
            &out,
            Author::Auto,
            Some(&mut client),
            Some(&old_steps),
        )
        .expect("incremental records");
        assert_eq!(client.calls, 1, "only the drifted step consults the model");
        assert_eq!(summary.reused_steps, 0, "explicit rules do not reuse");
        assert_eq!(
            summary
                .routing
                .iter()
                .map(|diagnostic| diagnostic.route)
                .collect::<Vec<_>>(),
            vec![StepAuthoringRoute::Rules, StepAuthoringRoute::Llm]
        );
        let trace = std::fs::read_to_string(&out).expect("trace readable");
        assert!(trace.contains("#polished"), "drifted step re-grounded");
        assert!(!trace.contains("#shiny"), "stale selector gone");
        std::fs::remove_dir_all(&dir).ok();
    }

    fn load_steps(path: &Path) -> ((), Vec<Step>) {
        let contents = std::fs::read_to_string(path).expect("trace readable");
        let steps = contents
            .lines()
            .skip(1)
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str::<Step>(l).expect("step parses"))
            .collect();
        ((), steps)
    }

    #[test]
    fn no_model_backend_yields_clarification_with_scene() {
        let spec = FlowSpec::parse(
            "name: Vague
app: web
url: https://e.test/x
steps:
  - Type acme into the \"Supplier\" field
  - make required field changes
",
        )
        .expect("parses");
        let mut driver = MockAppDriver::new(&["Supplier"]);
        driver.scene = Some(
            r##"[{"target":"css:#price","tag":"input","type":"text","label":"Net Price"}]"##.into(),
        );
        let out = std::env::temp_dir().join("flowproof-clarify-nomodel.trace.jsonl");
        let err = record_with_client(
            &spec,
            &mut driver,
            &out,
            Author::Auto,
            Option::<&mut CountingClient>::None,
        )
        .expect_err("vague step with no model must need clarification");
        let RecordError::NeedsClarification(c) = err else {
            panic!("expected NeedsClarification, got: {err}");
        };
        assert_eq!(c.step, "make required field changes");
        assert_eq!(c.step_index, 1);
        assert_eq!(c.stage, crate::ClarifyStage::NoModel);
        assert!(c.reason.contains("visible deterministic fallback"));
        assert_eq!(
            c.completed_steps,
            vec!["Type acme into the \"Supplier\" field"]
        );
        // The live inventory reached the payload — the driving agent can
        // see the "Net Price" field exists and rewrite the step.
        assert_eq!(c.scene.len(), 1);
        assert_eq!(c.scene[0].label.as_deref(), Some("Net Price"));
        assert!(c.rules_error.is_some());
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn ungrounded_model_yields_clarification() {
        let spec = FlowSpec::parse(
            "name: Vague
app: web
url: https://e.test/x
steps:
  - make required field changes
",
        )
        .expect("parses");
        let mut driver = MockAppDriver::new(&["#price"]);
        driver.scene = Some(r##"[{"target":"css:#price","tag":"input"}]"##.into());
        // The model invents a selector on both attempts — grounding fails.
        let mut client = CountingClient {
            reply: r##"{"action":"click","target":"css:#invented"}"##.into(),
            calls: 0,
        };
        let out = std::env::temp_dir().join("flowproof-clarify-model.trace.jsonl");
        let err = record_with_client(&spec, &mut driver, &out, Author::Auto, Some(&mut client))
            .expect_err("ungroundable step must need clarification");
        let RecordError::NeedsClarification(c) = err else {
            panic!("expected NeedsClarification, got: {err}");
        };
        assert_eq!(c.stage, crate::ClarifyStage::Model);
        assert_eq!(client.calls, 2, "one attempt + one self-correcting retry");
        assert!(
            c.rules_error.is_none(),
            "model-first authoring has no speculative rules diagnostic"
        );
        assert_eq!(c.scene[0].target, "css:#price");
        std::fs::remove_file(&out).ok();
    }

    #[test]
    fn unknown_app_is_rejected() {
        let spec =
            FlowSpec::parse("name: x\napp: oracle-forms\nsteps:\n  - Type 1\n").expect("parses");
        let mut driver = MockAppDriver::new(&[]);
        let out = std::env::temp_dir().join("unused.trace.jsonl");
        assert!(matches!(
            record(&spec, &mut driver, &out).expect_err("must fail"),
            RecordError::UnknownApp(_)
        ));
    }

    fn scoped(inner: Target) -> Target {
        Target::Scoped {
            container: "item".into(),
            anchor: "Invoice 4711".into(),
            also: Vec::new(),
            inner: Box::new(inner),
        }
    }

    /// The inner keys are PREFIXED, and that is load-bearing rather than
    /// cosmetic: an engine that predates this rung reads bare `css`/`text`
    /// off any structural payload, so a bare key here would make it resolve
    /// the inner target PAGE-WIDE and pass on the wrong element.
    #[test]
    fn a_scoped_rung_prefixes_every_inner_key() {
        for (inner, key, value) in [
            (Target::text("Amount"), "inner_text", "Amount"),
            (Target::css(".amount"), "inner_css", ".amount"),
            (Target::id("amount"), "inner_id", "amount"),
        ] {
            let ladder = selectors_for("web", &scoped(inner), None);
            assert_eq!(ladder.len(), 1, "a scoped target has no fallback rung");
            let payload = &ladder[0].payload;
            assert_eq!(ladder[0].tier, SelectorTier::Structural);
            assert_eq!(ladder[0].confidence, Some(0.9));
            assert_eq!(payload.get("kind").and_then(|v| v.as_str()), Some("scoped"));
            assert_eq!(
                payload.get("container").and_then(|v| v.as_str()),
                Some("item")
            );
            assert_eq!(
                payload.get("container_anchor").and_then(|v| v.as_str()),
                Some("Invoice 4711")
            );
            assert_eq!(payload.get(key).and_then(|v| v.as_str()), Some(value));
            for bare in ["css", "text", "automation_id", "name", "id"] {
                assert!(
                    !payload.contains_key(bare),
                    "a bare '{bare}' key would resolve unscoped on an older engine"
                );
            }
        }
    }

    /// No text-anchor fallback: an unscoped "Amount" would match any
    /// "Amount" on the page and pass green-degraded on a lie.
    #[test]
    fn a_scoped_target_records_no_fallback_rung() {
        let ladder = selectors_for("web", &scoped(Target::text("Amount")), Some("Amount"));
        assert_eq!(ladder.len(), 1);
        assert!(ladder
            .iter()
            .all(|s| s.tier != SelectorTier::TextAnchor && s.tier != SelectorTier::NativeId));
    }

    /// The container id rides in as a HINT, exactly like a cell's row_id.
    #[test]
    fn the_container_id_hint_is_merged_into_the_scoped_payload() {
        let mut step = step_for(
            1,
            "Click",
            "web",
            &ResolvedAction::Press {
                target: scoped(Target::text("Amount")),
                label: "Amount".into(),
                dialog: None,
            },
        );
        enrich_scope_hints(
            &mut step,
            &flowproof_driver::ScopeHints {
                container_id: Some("transaction-183".into()),
                anchor_without_container: false,
            },
        );
        assert_eq!(
            step.selectors[0]
                .payload
                .get("container_id")
                .and_then(|v| v.as_str()),
            Some("transaction-183")
        );
        // Existing cell payloads are untouched by the scoped pass.
        let mut cell_step = step_for(
            2,
            "Click",
            "web",
            &ResolvedAction::Press {
                target: Target::Cell {
                    column: "Actions".into(),
                    anchor: "Grace Hopper".into(),
                    also: Vec::new(),
                },
                label: "Actions".into(),
                dialog: None,
            },
        );
        enrich_scope_hints(
            &mut cell_step,
            &flowproof_driver::ScopeHints {
                container_id: Some("row-102".into()),
                anchor_without_container: false,
            },
        );
        assert!(!cell_step.selectors[0].payload.contains_key("container_id"));
        assert_eq!(
            cell_step.selectors[0]
                .payload
                .get("kind")
                .and_then(|v| v.as_str()),
            Some("cell")
        );
    }

    #[test]
    fn surface_login_targets_and_header_keep_identity_without_password() {
        let spec = FlowSpec::parse("name: users\napps:\n  clerk: {app: sap, connection: TS3, login: {user: clerk, password: secret}}\nsteps:\n  - in: clerk\n    steps: [Go to /nVA01]\n").expect("valid login test fixture");
        assert_eq!(
            surface_targets(&spec).expect("valid login test fixture")[0]
                .1
                .command,
            "TS3"
        );
        let info = surface_app_info(&spec.apps["clerk"]);
        assert_eq!(info.login_user.as_deref(), Some("clerk"));
        assert!(!serde_json::to_string(&info)
            .expect("valid login test fixture")
            .contains("secret"));
    }

    /// The counterpart: surfaces without `login:` still launch, so the
    /// refusal is scoped to the one shape that cannot be driven.
    #[test]
    fn surfaces_without_a_login_still_launch() {
        let spec = FlowSpec::parse(
            "name: Two surfaces\napps:\n  gui: {app: sap, connection: TS3}\n  \
             portal: {app: web, url: 'http://x'}\nsteps:\n  - in: gui\n    \
             steps: [Go to /nVA01]\n  - in: portal\n    steps: [Click \"Search\"]\n",
        )
        .expect("spec parses");
        let targets = surface_targets(&spec).expect("targets resolve");
        assert_eq!(targets.len(), 2);
    }

    /// The live-driver selector carries the container query, so the web
    /// adapter resolves the container first and the inner target inside it.
    #[test]
    fn a_scoped_target_becomes_a_scope_query_for_the_driver() {
        let uia = target_selector(&scoped(Target::text("Amount"))).expect("has a selector");
        let scope = uia.scope.clone().expect("carries a scope query");
        assert_eq!(scope.container, "item");
        assert_eq!(scope.anchor, "Invoice 4711");
        assert_eq!(scope.inner_text.as_deref(), Some("Amount"));
        assert!(scope.inner_css.is_none() && scope.inner_id.is_none());
        assert!(!uia.is_empty());
    }
}
