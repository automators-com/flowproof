//! Multi-surface flows: the `apps:` map, `in:` blocks and the checks on them.

use super::*;

/// One named surface of a multi-surface flow. Deliberately narrower than a
/// flow: `app` (registry id or Windows launch mapping), `url` for a web
/// surface, `connection` and `login` for a SAP GUI surface, `browser` for a
/// web one, `window` for a desktop one. Anything else is a loud error rather
/// than a silently ignored key that looks configured — hence
/// `deny_unknown_fields`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceSpec {
    pub app: AppSpec,
    /// For web surfaces: the URL to open. Required there, refused elsewhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// For sap surfaces: the SAP Logon connection description (omitted =
    /// attach to a logged-in session), as on a single-surface flow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    /// For sap surfaces: who this surface logs in as, exactly as on a
    /// single-surface flow. This is the shape a same-system two-user case
    /// wants — one flow, `clerk` and `approver` surfaces, one identity each.
    /// Staged separately for each surface before its first activation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<LoginSpec>,
    /// For web surfaces: launch/emulation config (viewport, user-agent,
    /// clock, seeded random), exactly the single-surface `browser:` block.
    /// Travels on the surface's header entry, so record and every replay
    /// launch THIS surface the same shape. Refused on non-web surfaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<flowproof_trace::format::BrowserSetup>,
    /// The surface's window: `title` is the ATTACH selector a vision
    /// surface requires (a window flowproof never launched); geometry pins
    /// the shape any desktop surface gets at its FIRST activation, applied
    /// then and recorded as applied. Refused on web surfaces — a page is
    /// sized with `browser: viewport`, not a window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolMock>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<McpServerSpec>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strict: bool,
}

/// First `in:` block anywhere in `steps` (recursing into `repeat`/`when`
/// bodies), returning its surface name — used both to refuse blocks in
/// single-surface flows and to refuse NESTED blocks in multi-surface ones.
pub(super) fn find_in_block(steps: &[SpecStep]) -> Option<&str> {
    steps.iter().find_map(|step| match step {
        SpecStep::InSurface { block } => Some(block.surface.as_str()),
        SpecStep::Repeat { repeat } => find_in_block(&repeat.steps),
        SpecStep::When { when } => find_in_block(&when.steps),
        _ => None,
    })
}

impl FlowSpec {
    /// Check `apps:` and the `in:` block structure — the multi-surface
    /// vocabulary. Every wrong combination is a parse error naming the
    /// right spelling, never a key that silently does nothing: exactly ONE
    /// of `app:`/`apps:`; blocks require `apps:`, name a declared surface,
    /// hold at least one step, and never nest (one surface is active at a
    /// time — a switch inside a `repeat`/`when` pass would interleave real
    /// input across surfaces); every step lives inside a block; only UI
    /// kinds are surfaces (`agent` and `api` are refused each with its
    /// reason; `vision` requires its `window: {title: …}` attach selector);
    /// `url:`/`connection:`/`browser:`/`window:` sit on the surface of
    /// their kind; and flow-level surface config is refused naming where
    /// it goes. (`assert_screenshot` needs no rule here: the recorder
    /// qualifies each baseline with its surface, so a `gui` baseline can
    /// never be compared against a `portal` frame.)
    /// Agent execution uses the existing single-agent contract per block.
    pub fn surface_flow(&self, name: &str, steps: Vec<SpecStep>) -> Result<Self, SpecError> {
        let surface = self
            .apps
            .get(name)
            .ok_or_else(|| SpecError::Surfaces(format!("Unknown surface {name}")))?;
        let mut flow = self.clone();
        flow.apps.clear();
        flow.app = surface.app.clone();
        flow.url = surface.url.clone();
        flow.connection = surface.connection.clone();
        flow.browser = surface.browser.clone();
        flow.window = surface.window.clone();
        flow.login = surface.login.clone();
        flow.agent = surface.agent.clone();
        flow.tools = surface.tools.clone();
        flow.mcp = surface.mcp.clone();
        flow.strict = surface.strict;
        flow.steps = steps;
        flow.exports.clear();
        Ok(flow)
    }

    pub(super) fn validate_surfaces(&self) -> Result<(), SpecError> {
        let bad = |m: String| Err(SpecError::Surfaces(m));
        let multi = !self.apps.is_empty();
        if self.app.is_unset() && !multi {
            return bad(
                "a flow drives a surface: give `app:` (e.g. `app: web`) or, for a \
                 multi-surface flow, `apps:` with `in:` step blocks"
                    .into(),
            );
        }
        if !self.app.is_unset() && multi {
            return bad(
                "`app:` and `apps:` are mutually exclusive: a single-surface flow names \
                 its one app, a multi-surface flow declares them all under `apps:`"
                    .into(),
            );
        }
        if !multi {
            if let Some(name) = find_in_block(&self.steps) {
                return bad(format!(
                    "`in: {name}` needs `apps:` — a single-surface flow's steps all run \
                     on its one `app:` and take no blocks"
                ));
            }
            return Ok(());
        }
        for (name, surface) in &self.apps {
            let mut chars = name.chars();
            let valid = chars.next().is_some_and(|c| c.is_ascii_lowercase())
                && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c));
            if !valid {
                return bad(format!(
                    "surface name `{name}` must match [a-z][a-z0-9_-]* — it will name the \
                     surface in traces and failure output"
                ));
            }
            if surface.app.is_unset() {
                return bad(format!("surface `{name}` names no app"));
            }
            let id = surface.app.id();
            self.surface_flow(
                name,
                if id == "agent" {
                    vec![SpecStep::Prompt {
                        prompt: "validate configuration".into(),
                    }]
                } else {
                    Vec::new()
                },
            )?
            .validate_agent()?;
            if matches!(id, "agent" | "api") && surface.window.is_some() {
                return bad(format!("surface `{name}` has no window"));
            }
            if id == "web" && surface.url.is_none() {
                return bad(format!("web surface `{name}` needs `url:`"));
            }
            if id != "web" && surface.url.is_some() {
                return bad(format!(
                    "`url:` on surface `{name}` means nothing for `app: {id}` — it is web \
                     surface config"
                ));
            }
            if id != "sap" && surface.connection.is_some() {
                return bad(format!(
                    "`connection:` on surface `{name}` means nothing for `app: {id}` — it \
                     is sap surface config"
                ));
            }
            if id != "web" && surface.browser.is_some() {
                return bad(format!(
                    "`browser:` on surface `{name}` means nothing for `app: {id}` — it \
                     is web surface config"
                ));
            }
            // `window:` — a title is the vision ATTACH selector (required
            // there, meaningless elsewhere); geometry pins any desktop
            // surface's shape. A web page is sized with `browser: viewport`.
            let window = surface.window.as_ref().map(WindowSpec::config);
            if id == "vision" && window.as_ref().and_then(|w| w.title.clone()).is_none() {
                return bad(format!(
                    "vision surface `{name}` needs `window: {{title: …}}` — pixels mode \
                     attaches to a window it never launched"
                ));
            }
            if let Some(config) = &window {
                if id == "web" {
                    return bad(format!(
                        "`window:` on surface `{name}` means nothing for `app: web` — a \
                         page is sized with `browser: viewport`"
                    ));
                }
                if id != "vision" && config.title.is_some() {
                    return bad(format!(
                        "`window.title` on surface `{name}` is the vision ATTACH selector; \
                         a launched app's window is named by `app.window_title`"
                    ));
                }
                if config.width.is_some() != config.height.is_some() {
                    return bad(format!(
                        "surface `{name}`: `width` and `height` go together"
                    ));
                }
                if (config.x.is_some() || config.y.is_some())
                    && (config.x.is_none() || config.y.is_none() || config.width.is_none())
                {
                    return bad(format!(
                        "surface `{name}`: `x` and `y` go together and need a size"
                    ));
                }
            }
        }
        let declared = || {
            self.apps
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        };
        for step in &self.steps {
            let SpecStep::InSurface { block } = step else {
                return bad(format!(
                    "in a multi-surface flow every step lives inside an `in:` block; \
                     `{}` sits at the top level (out-of-band asserts run fine inside a \
                     block)",
                    step.intent()
                ));
            };
            if !self.apps.contains_key(&block.surface) {
                return bad(format!(
                    "`in: {}` names no declared surface (declared: {})",
                    block.surface,
                    declared()
                ));
            }
            self.surface_flow(&block.surface, block.steps.clone())?
                .validate_agent()?;
            if self.apps[&block.surface].app.id() == "agent"
                && block.steps.iter().any(|s| {
                    !matches!(
                        s,
                        SpecStep::Prompt { .. }
                            | SpecStep::Conversation { .. }
                            | SpecStep::Assert { .. }
                            | SpecStep::AssertToolCall { .. }
                            | SpecStep::AssertNoToolCall { .. }
                            | SpecStep::AssertNoEgress
                            | SpecStep::AssertNoSideEffect { .. }
                            | SpecStep::AssertNoSecretLeak { .. }
                    )
                })
            {
                return bad(format!(
                    "Agent surface {} accepts prompts, scripted conversations and agent assertions",
                    block.surface
                ));
            }
            if self.apps[&block.surface].app.id() == "api"
                && block
                    .steps
                    .iter()
                    .any(|s| !matches!(s, SpecStep::AssertApi { .. } | SpecStep::AssertSql { .. }))
            {
                return bad(format!(
                    "API surface {} accepts assert_api and assert_sql steps",
                    block.surface
                ));
            }
            if block.steps.is_empty() {
                return bad(format!("`in: {}` has no steps", block.surface));
            }
            if let Some(nested) = find_in_block(&block.steps) {
                return bad(format!(
                    "`in: {nested}` cannot nest inside `in: {}` — one surface is active \
                     at a time, and a switch inside a block would interleave input",
                    block.surface
                ));
            }
        }
        // Flow-level config that either belongs to the surface entries or
        // is open per-surface design. Each refusal names where it goes.
        let refusals: [(&str, bool); 7] = [
            (
                "`url:` moves into the web surface's entry",
                self.url.is_some(),
            ),
            (
                "`connection:` moves into the sap surface's entry",
                self.connection.is_some(),
            ),
            (
                "`window:` moves into the surface's entry",
                self.window.is_some(),
            ),
            (
                "`browser:` moves into the web surface's entry",
                self.browser.is_some(),
            ),
            (
                "per-surface `session:` config has not shipped yet",
                self.session.is_some(),
            ),
            (
                "per-surface `mock:` rules have not shipped yet",
                !self.mock.is_empty(),
            ),
            (
                "per-surface `redact:` rules have not shipped yet",
                !self.redact.is_empty(),
            ),
        ];
        for (why, present) in refusals {
            if present {
                return bad(format!(
                    "on a multi-surface flow, {why} (docs/multi-surface.md)"
                ));
            }
        }
        if self.agent.is_some() || !self.tools.is_empty() || !self.mcp.is_empty() || self.strict {
            return bad(
                "`agent:`, `tools:`, `mcp:` and `strict:` belong to an `app: agent` flow \
                 — put them inside its `apps:` entry"
                    .into(),
            );
        }
        Ok(())
    }
}
