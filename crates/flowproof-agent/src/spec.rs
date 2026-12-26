//! YAML flow specs: natural-language steps plus a target app id.
//!
//! ```yaml
//! name: Add two numbers
//! app: calc
//! steps:
//!   - Type 5
//!   - Press plus
//!   - Type 3
//!   - Press equals
//!   - assert: display shows 8
//! ```

use std::path::Path;

use serde::{Deserialize, Serialize};

mod app;
pub use app::*;
mod agent;
pub use agent::*;
mod surfaces;
pub use surfaces::*;
mod validate;
use validate::*;
mod step;
pub use step::*;
mod asserts;
pub use asserts::*;
mod foreach;
pub use foreach::*;
mod suite;
pub use suite::*;

#[derive(Debug, thiserror::Error)]
pub enum SpecError {
    #[error("cannot read spec {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("invalid spec: {0}")]
    Parse(#[from] serde_yaml::Error),
    #[error("spec has no steps")]
    Empty,
    #[error("invalid foreach: {0}")]
    Foreach(String),
    #[error("invalid clock: {0}")]
    Clock(String),
    #[error("invalid window: {0}")]
    Window(String),
    #[error("invalid agent flow: {0}")]
    Agent(String),
    #[error("invalid control: {0}")]
    Control(String),
    #[error("invalid drag: {0}")]
    Drag(String),
    #[error("invalid exports: {0}")]
    Exports(String),
    #[error("invalid apps: {0}")]
    Surfaces(String),
    #[error("invalid login: {0}")]
    Login(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowSpec {
    pub name: String,
    /// App id resolved via `flowproof_driver::resolve_app` (e.g. `calc`),
    /// or `web` for browser flows. Defaulted (to the unset sentinel) only
    /// so a multi-surface flow can give `apps:` INSTEAD — `validate_surfaces`
    /// enforces exactly one of the two, so a flow with neither still fails
    /// at parse with an error naming both spellings.
    #[serde(default, skip_serializing_if = "AppSpec::is_unset")]
    pub app: AppSpec,
    /// Named surfaces for a MULTI-surface flow: `name -> {app, url|connection}`.
    /// Mutually exclusive with `app:`. Steps then live in `in: <name>`
    /// blocks, exactly one surface active at a time — SAP GUI scripting,
    /// UIA and vision all inject real input into the foreground window, so
    /// sequential blocks are correctness, not a simplification. Captures
    /// share ONE namespace across blocks; that reach is the feature.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub apps: std::collections::BTreeMap<String, SurfaceSpec>,
    /// For `app: web`: the URL to open (relative paths become `file://`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// For `app: sap`: the SAP Logon connection description to select or open
    /// (e.g. `S/4HANA Development`). Flowproof starts SAP Logon if necessary.
    /// Omitted = attach to any logged-in SAP GUI session already running. May
    /// carry `${VAR}` references, resolved at launch time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    /// For `app: sap`: who this flow logs in as. Present = this flow owns its
    /// identity and needs NO environment at all; absent = the historical
    /// behaviour, `SAP_USER`/`SAP_PASSWORD` from the process environment.
    ///
    /// The point is that credentials are per-FLOW. Environment variables are
    /// process-global, so a test case that acts as a clerk and then as an
    /// approver could not name its second user — a suite of flows, each with
    /// its own `login:`, can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<LoginSpec>,
    /// The window this flow drives: which one, and what shape.
    ///
    /// A bare string is shorthand for `{title: …}` and is vision-only -
    /// `title` is an ATTACH selector for a window flowproof never launched,
    /// which is a different thing from `app.window_title`, the launch
    /// parameter naming which window of a process it started. Each app kind
    /// has exactly one spelling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowSpec>,
    /// Regions to mask in every persisted frame (password fields are always
    /// masked, with or without rules here). Copied into the trace header at
    /// record time so replays redact identically without the spec.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redact: Vec<flowproof_driver::RedactionRule>,
    /// Session state (cookies, localStorage) applied before the page loads —
    /// how authenticated flows start without a login walk. Values may be
    /// `${VAR}` references, resolved at apply time and never stored. Copied
    /// into the trace header so replays authenticate identically.
    ///
    /// Accepted strictness gap: `SessionSetup` is the trace-shared type
    /// (trace v1 allows additive optional fields), so unknown keys INSIDE
    /// `session:` are not rejected — only spec-owned types deny them.
    ///
    /// Untagged string-or-mapping (`SessionRef`): a bare string names a
    /// suite `identities:` entry (dereferenced to an inline mapping at flow
    /// load), a mapping is inline setup as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionRef>,
    /// Skip this flow (visible as junit `skipped`, exit 0) unless every
    /// listed environment variable is set and non-empty — first-class
    /// env-flag gating (`RUN_AGENT_E2E`-style) instead of invisible bash
    /// guards. Checked after suite env applies, so `suite.yaml` can
    /// satisfy it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip_unless_env: Vec<String>,
    /// Network mock rules (web flows): requests matching `url_contains`
    /// are answered locally with the canned response — at record AND every
    /// replay identically (the rules travel in the trace header). The tool
    /// for third-party calls and hard-to-provoke server states.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mock: Vec<flowproof_trace::format::MockRule>,
    /// Browser launch/emulation config (web flows): viewport/mobile
    /// emulation, user-agent override, extra Chrome flags. Copied into the
    /// trace header so record and every replay run the same browser shape.
    /// A suite's `browser:` applies when the spec has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<flowproof_trace::format::BrowserSetup>,
    /// The system under test, for `app: agent` flows. Required for that
    /// app and meaningless for any other; `validate` enforces both halves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentSpec>,
    /// Tools mocked at the model boundary (`app: agent`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolMock>,
    /// MCP servers this flow's agent uses as tool boundaries
    /// (`app: agent`). Each speaks exactly one transport - a stdio
    /// `command:` flowproof stands in as, or a streamable-HTTP `url:`
    /// flowproof hosts an in-process listener for. flowproof records the
    /// JSON-RPC traffic once, then replays it deterministically.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<McpServerSpec>,
    /// Forbid any tool call no `assert_tool_call` listed (`app: agent`).
    /// The default is subsequence matching, which tolerates unlisted
    /// calls; `strict: true` is for flows where the exact call set is the
    /// contract.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strict: bool,
    /// The named security control this flow validates: a stable id plus
    /// optional title/description. At most one per flow. The id is the join
    /// key an audit report folds by; its format is validated here and its
    /// per-suite uniqueness at suite load (`check_control_ids`). Copied into
    /// the trace header at record so the evidence is self-describing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<flowproof_trace::format::Control>,
    pub steps: Vec<SpecStep>,
    /// Values this flow hands to the flows that RUN AFTER it in a suite:
    /// `ENV_NAME -> template`. Templates may carry `${captured.<name>}`
    /// references (resolved from this flow's captures when its last step
    /// has passed) and `${VAR}` references (resolved from the environment,
    /// like suite `env`). The resolved pairs become environment variables
    /// for the remaining flows in the run — which is how a value one
    /// technology mints (an order number typed nowhere but read off SAP's
    /// status bar) reaches a flow driving another (the portal that must
    /// show it). Resolution happens on record's verification replay and on
    /// every later replay alike; the trace stores nothing — like a capture,
    /// an exported value lives only in the memory of the run that minted
    /// it. An export whose capture was never remembered fails THIS flow,
    /// not the downstream one that would otherwise fail holding a variable
    /// nobody set.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub exports: std::collections::BTreeMap<String, String>,
}

impl FlowSpec {
    /// The control id this flow declares, if any.
    pub fn control_id(&self) -> Option<&str> {
        self.control.as_ref().map(|c| c.id.as_str())
    }

    /// Every `${VAR}` selector named by an `assert_no_secret_leak` step,
    /// deduped and in first-seen order. The audit report's `secrets_checked`
    /// list, and a convenience for callers building the corpus scan.
    pub fn secret_leak_selectors(&self) -> Vec<String> {
        let mut seen = std::collections::BTreeSet::new();
        let mut out = Vec::new();
        for step in &self.steps {
            if let SpecStep::AssertNoSecretLeak {
                assert_no_secret_leak,
            } = step
            {
                for selector in assert_no_secret_leak {
                    if seen.insert(selector.clone()) {
                        out.push(selector.clone());
                    }
                }
            }
        }
        out
    }

    /// The `assert_no_secret_leak` steps as corpus-scan assertions: each
    /// step's `${VAR}` selectors paired with its 1-based position in `steps:`,
    /// for the failure message. The single source both the record store-guard
    /// and every replay build their scan from, so a web/api flow scans the
    /// same names at both phases exactly as an agent flow does.
    pub fn secret_leak_assertions(&self) -> Vec<flowproof_trace::secret_scan::LeakAssertion> {
        self.steps
            .iter()
            .enumerate()
            .filter_map(|(i, step)| match step {
                SpecStep::AssertNoSecretLeak {
                    assert_no_secret_leak,
                } => Some(flowproof_trace::secret_scan::LeakAssertion {
                    // 1-based, so the message reads as an author counts steps.
                    step_index: i + 1,
                    selectors: assert_no_secret_leak.clone(),
                }),
                _ => None,
            })
            .collect()
    }

    /// Dereference a `session: <name>` ref against a suite's `identities:`
    /// map, replacing it with the named identity's inline setup - a
    /// LOAD-TIME COPY, so the trace stays self-contained (it carries the
    /// identity's `${VAR}`-bearing setup, not a pointer to the suite). An
    /// inline `session:` mapping is left untouched. `has_suite` distinguishes
    /// "no governing suite" (a bare name is a load-time error naming the
    /// missing suite) from "a suite with no such identity" (a parse error
    /// listing the declared names). A no-op when there is no named ref.
    pub fn dereference_session(
        &mut self,
        identities: &std::collections::BTreeMap<String, flowproof_trace::format::SessionSetup>,
        has_suite: bool,
    ) -> Result<(), String> {
        let Some(name) = self
            .session
            .as_ref()
            .and_then(|s| s.name())
            .map(str::to_string)
        else {
            return Ok(());
        };
        if !has_suite {
            return Err(format!(
                "`session: {name}` names a suite identity, but this flow has no governing \
                 suite.yaml to resolve it against; add a `suite.yaml` with an `identities:` \
                 block, or write an inline `session:` mapping"
            ));
        }
        let Some(setup) = identities.get(&name) else {
            let declared = if identities.is_empty() {
                "none declared".to_string()
            } else {
                identities.keys().cloned().collect::<Vec<_>>().join(", ")
            };
            return Err(format!(
                "`session: {name}` names an identity the suite does not declare; \
                 declared identities: {declared}"
            ));
        };
        self.session = Some(SessionRef::Inline(setup.clone()));
        Ok(())
    }

    /// The reason to skip this flow, if its `skip_unless_env` gate is not
    /// satisfied — naming every missing/empty variable.
    pub fn skip_reason(&self) -> Option<String> {
        let missing: Vec<&str> = self
            .skip_unless_env
            .iter()
            .filter(|var| std::env::var(var.as_str()).map_or(true, |v| v.is_empty()))
            .map(String::as_str)
            .collect();
        (!missing.is_empty()).then(|| format!("required env not set: {}", missing.join(", ")))
    }
}

impl FlowSpec {
    /// Whether model-first authoring can be requested anywhere in this spec.
    /// Explicit `rules:` and structured steps do not count.
    pub fn has_plain_steps(&self) -> bool {
        fn contains(steps: &[SpecStep]) -> bool {
            steps.iter().any(|step| match step {
                SpecStep::Plain(_) => true,
                SpecStep::Repeat { repeat } => contains(&repeat.steps),
                SpecStep::When { when } => contains(&when.steps),
                _ => false,
            })
        }

        contains(&self.steps)
    }

    pub fn parse(yaml: &str) -> Result<Self, SpecError> {
        // The Value round-trip costs line/column info in errors (names
        // still appear); only pay it when a foreach is actually present.
        let spec: FlowSpec = if yaml.contains("foreach") {
            let mut doc: serde_yaml::Value = serde_yaml::from_str(yaml)?;
            expand_foreach(&mut doc)?;
            serde_yaml::from_value(doc)?
        } else {
            serde_yaml::from_str(yaml)?
        };
        if spec.steps.is_empty() {
            return Err(SpecError::Empty);
        }
        // Surfaces first: a multi-surface flow should get surface errors,
        // and a flow with no `app:` at all should get the error naming both
        // spellings before any app-kind check reads the unset sentinel.
        spec.validate_surfaces()?;
        spec.validate_window()?;
        spec.validate_login()?;
        spec.validate_agent()?;
        spec.validate_clock()?;
        spec.validate_random()?;
        spec.validate_control()?;
        spec.validate_exports()?;
        validate_drags_are_asserted(&spec.steps)?;
        Ok(spec)
    }

    pub fn load(path: &Path) -> Result<Self, SpecError> {
        let yaml = std::fs::read_to_string(path).map_err(|source| SpecError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Self::parse(&yaml)
    }
}

// These tests live in `tests/unit/spec/tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/spec/tests.rs"]
mod tests;

// These tests live in `tests/unit/spec/app_and_window_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/spec/app_and_window_tests.rs"]
mod app_and_window_tests;

// These tests live in `tests/unit/spec/security_spine_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/spec/security_spine_tests.rs"]
mod security_spine_tests;

// These tests live in `tests/unit/spec/step_form_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/spec/step_form_tests.rs"]
mod step_form_tests;

// These tests live in `tests/unit/spec/foreach_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/spec/foreach_tests.rs"]
mod foreach_tests;

// These tests live in `tests/unit/spec/surface_rule_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/spec/surface_rule_tests.rs"]
mod surface_rule_tests;

// These tests live in `tests/unit/spec/flow_rule_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/spec/flow_rule_tests.rs"]
mod flow_rule_tests;
