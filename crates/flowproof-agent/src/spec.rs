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

/// `app:` is either a registry id (`web`, `calc`, `notepad`, `sap`,
/// `vision`, `api`) or a Windows launch mapping. The scalar form is what
/// every existing spec uses and its meaning is unchanged. `fiori` is read as
/// `web`: a Fiori launchpad is a web app, and naming it is how flows written
/// for Fiori (the desktop app writes `app: fiori`) say so.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, from = "AppSpecSource")]
pub enum AppSpec {
    Id(String),
    /// `app: {command, window_title}` - drive an arbitrary Windows program.
    /// Both fields may carry `${VAR}`, resolved at launch and stored RAW.
    ///
    /// `command` is executed code: the same trust surface as `env_from`.
    /// A spec is code.
    Launch {
        command: String,
        window_title: String,
    },
}

/// `app:` as written, before [`AppSpec`] reads `fiori` as `web`.
#[derive(Deserialize)]
#[serde(untagged)]
enum AppSpecSource {
    Id(String),
    Launch {
        command: String,
        window_title: String,
    },
}

impl From<AppSpecSource> for AppSpec {
    fn from(source: AppSpecSource) -> Self {
        match source {
            AppSpecSource::Id(id) if id == "fiori" => AppSpec::Id("web".into()),
            AppSpecSource::Id(id) => AppSpec::Id(id),
            AppSpecSource::Launch {
                command,
                window_title,
            } => AppSpec::Launch {
                command,
                window_title,
            },
        }
    }
}

impl Default for AppSpec {
    /// The UNSET sentinel, never a real app: it exists so `app:` can be
    /// omitted when a flow gives `apps:` instead, and `validate_surfaces`
    /// refuses a flow where neither (or both) is given.
    fn default() -> Self {
        AppSpec::Id(String::new())
    }
}

impl AppSpec {
    /// Whether this is the unset sentinel (no `app:` in the spec).
    pub fn is_unset(&self) -> bool {
        matches!(self, AppSpec::Id(id) if id.is_empty())
    }

    /// The app id a driver is selected by. The mapping form reports the
    /// reserved id `windows`.
    pub fn id(&self) -> &str {
        match self {
            AppSpec::Id(id) => id,
            AppSpec::Launch { .. } => "windows",
        }
    }

    pub fn launch_parts(&self) -> Option<(&str, &str)> {
        match self {
            AppSpec::Id(_) => None,
            AppSpec::Launch {
                command,
                window_title,
            } => Some((command, window_title)),
        }
    }
}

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

/// Who a SAP flow logs in as. Every value may carry `${VAR}` references,
/// resolved at record time and again at every replay — but none of them has
/// to: a flow may carry its credentials outright and run with no environment
/// configured anywhere.
///
/// What holds regardless: **the password never enters the trace.** It is not
/// a header field, so there is nothing to redact and nothing to leak into a
/// committed artifact. Only `user` travels, because a recording that cannot
/// say which identity produced it is not reviewable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginSpec {
    pub user: String,
    pub password: String,
    /// SAP's client field (`RSYST-MANDT`), when the system needs one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// SAP's language field (`RSYST-LANGU`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

impl LoginSpec {
    /// Resolve every `${VAR}` reference and hand the driver real values —
    /// the same moment-of-use resolution `session:` cookies get, so an unset
    /// variable fails closed by name instead of typing `${…}` at SAP.
    pub fn resolved(
        &self,
    ) -> Result<flowproof_driver::LoginCredentials, flowproof_trace::secret::MissingSecret> {
        use flowproof_trace::secret::{resolve_refs, MissingSecret};
        let optional = |value: &Option<String>| -> Result<Option<String>, MissingSecret> {
            value.as_deref().map(resolve_refs).transpose()
        };
        Ok(flowproof_driver::LoginCredentials {
            user: resolve_refs(&self.user)?,
            password: resolve_refs(&self.password)?,
            client: optional(&self.client)?,
            language: optional(&self.language)?,
        })
    }
}

impl From<&str> for AppSpec {
    fn from(id: &str) -> Self {
        AppSpec::Id(id.to_string())
    }
}

impl From<String> for AppSpec {
    fn from(id: String) -> Self {
        AppSpec::Id(id)
    }
}

impl std::fmt::Display for AppSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.id())
    }
}

/// `window:` is either a bare title (vision shorthand) or a mapping of
/// title and/or geometry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WindowSpec {
    Title(String),
    Full(WindowConfig),
}

/// The mapping form of `window:`. Geometry values are literal integers, not
/// `${VAR}` references: geometry is a determinism precondition, and a
/// precondition that varies by environment is not one.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
}

impl WindowSpec {
    pub fn title(&self) -> Option<&str> {
        match self {
            WindowSpec::Title(t) => Some(t),
            WindowSpec::Full(c) => c.title.as_deref(),
        }
    }

    pub fn config(&self) -> WindowConfig {
        match self {
            WindowSpec::Title(t) => WindowConfig {
                title: Some(t.clone()),
                ..WindowConfig::default()
            },
            WindowSpec::Full(c) => c.clone(),
        }
    }
}

/// `session:` is an untagged string-or-mapping, distinguished by YAML type
/// the same way `app:` and `window:` are: a bare STRING names a declared
/// suite identity (resolved at flow load), a MAPPING is an inline session
/// setup exactly as before this feature. Nothing shipped changes meaning -
/// every existing spec wrote the mapping form, which stays `Inline`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SessionRef {
    /// A bare name resolved against the suite's `identities:` at flow load.
    Named(String),
    /// An inline session setup, the shipped shape.
    Inline(flowproof_trace::format::SessionSetup),
}

impl SessionRef {
    /// The inline session setup, if this ref is already an inline mapping
    /// (or was dereferenced from a named identity). A still-unresolved
    /// `Named` ref returns `None`; load-time dereference turns every `Named`
    /// into `Inline` before record, so record never sees a `Named`.
    pub fn inline(&self) -> Option<&flowproof_trace::format::SessionSetup> {
        match self {
            SessionRef::Inline(setup) => Some(setup),
            SessionRef::Named(_) => None,
        }
    }

    /// The identity name this ref points at, if it is still a bare name.
    pub fn name(&self) -> Option<&str> {
        match self {
            SessionRef::Named(name) => Some(name),
            SessionRef::Inline(_) => None,
        }
    }
}

/// The system under test for an `app: agent` flow. Exactly one of two
/// drivers: a `command` flowproof starts, or a `url` flowproof POSTs to
/// drive an already-running service. `validate_agent` enforces the choice.
///
/// `command` is executed code, the same trust surface as `env_from` - a
/// spec is code. The proxy's base URL is injected into the process's
/// environment, so the agent talks to flowproof believing it is the model.
///
/// `url` names a service flowproof did NOT start: it is already running and
/// already points its model calls at the local `proxy_port`. flowproof binds
/// the proxy at that port and POSTs `{"prompt": ...}` to `url` to trigger a
/// turn. Because flowproof does not own the process, it cannot inject `env`
/// into it (only `command` can carry `env:`); `headers:` is how a `url:`
/// driver carries auth or routing on the trigger POST instead.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSpec {
    /// The command that starts the system under test. Exactly one of
    /// `command` or `url` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The URL flowproof POSTs to drive an already-running service. Exactly
    /// one of `command` or `url` is set. May carry `${VAR}` references.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The local port the proxy binds when driving a `url:` service - the
    /// port that service already points its model calls at. Required with
    /// `url`, meaningless with `command` (which gets an ephemeral port).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_port: Option<u16>,
    /// Extra environment for the process. Applied on top of the injected
    /// proxy URL, so a flow whose client reads a non-standard variable can
    /// name it here. Values may carry `${VAR}` references. `command:` only -
    /// flowproof cannot inject env into a service it did not start.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    /// Headers sent on the trigger `POST <url>` (e.g. Authorization). `url:`
    /// only. Values may carry `${VAR}` references, resolved at execution and
    /// never stored, exactly like `assert_api` headers.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub headers: std::collections::BTreeMap<String, String>,
    /// Destinations the contained agent is allowed to reach over the network
    /// (`command:` only). Each entry is `host:port`, `ip:port`, `cidr:port`,
    /// or a bare `host`/`ip` for any port; values may carry `${VAR}`
    /// references, resolved at execution and NEVER stored resolved. Loopback
    /// (127/8, ::1) is always exempt and need not be listed. On Linux this
    /// installs a real default-deny seccomp filter; on every other platform
    /// the run is reported "not contained". A `url:` flow cannot carry it -
    /// flowproof does not own that process, so it cannot contain it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_egress: Vec<String>,
}

/// One tool mocked at the model boundary. Its `result` is returned to the
/// agent as the tool's output, so a multi-step trajectory proceeds without
/// anything real being executed - and because the result is spec-authored,
/// the arguments a DOWNSTREAM call should thread from it are known when the
/// spec is written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolMock {
    pub name: String,
    /// The tool's return value, any JSON. Absent defaults to null, which
    /// makes the entry a declaration only: the tool is NOT mocked, its real
    /// result passes through unsubstituted (see `mocks_of` in the CLI's
    /// agent_flow, which keeps only non-null results), and the entry still
    /// validates an `assert_tool_call` target.
    #[serde(default)]
    pub result: serde_json::Value,
}

/// One MCP server the system under test uses as a tool boundary
/// (`app: agent`). flowproof interposes on it and records the JSON-RPC
/// traffic once against the real server, then replays it deterministically
/// with zero external processes.
///
/// Exactly ONE transport per server, mirroring the `agent:` block's
/// command/url choice:
///
/// - `command:` - a STDIO server the agent spawns over a subprocess pipe.
///   flowproof stands in AS that command (the `FLOWPROOF_MCP_SERVER_<NAME>`
///   env var the SUT's config points its server command at).
/// - `url:` - a streamable-HTTP server the agent dials. flowproof hosts an
///   in-process loopback listener and injects `FLOWPROOF_MCP_URL_<NAME>`
///   (`http://127.0.0.1:<port>/mcp`) for the SUT's config to point at.
///
/// `command`/`url` are executed/dialed at record time, the same trust
/// surface as `agent.command`/`agent.url` - a spec is code. Both may carry
/// `${VAR}` references, resolved at execution and never stored. A tool
/// listed here with a `result:` is mocked AT THE MCP BOUNDARY: the real
/// server is never asked for it (record) and the mock is served (replay),
/// which is how a dangerous tool is intercepted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServerSpec {
    /// The server's name, distinct within a flow. Names the per-server env
    /// var (`FLOWPROOF_MCP_SERVER_<NAME>` for stdio,
    /// `FLOWPROOF_MCP_URL_<NAME>` for http) the SUT's MCP config points at.
    pub name: String,
    /// The command that starts the REAL stdio server at record time.
    /// Exactly one of `command`/`url` is set. `${VAR}` references resolve at
    /// execution, exactly like `agent.command`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The URL of the REAL streamable-HTTP server, dialed at record time.
    /// Exactly one of `command`/`url` is set. May carry `${VAR}` references.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The fixed local port flowproof's in-process HTTP listener binds
    /// (`url:` only). Optional: the default is an ephemeral port read back
    /// from the bind. A fixed port is for a flow whose agent is itself
    /// `url:`-driven and cannot be handed the listener's port at launch, so
    /// its MCP config must name a port known ahead of time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Tools mocked at the MCP boundary. Reuses `ToolMock`: a non-null
    /// `result:` is served in place of the real tool; a name-only entry is
    /// a declaration only. A tool name may not appear in BOTH top-level
    /// `tools:` and any `mcp.*.tools` - there is no defined winner.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolMock>,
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

/// First `in:` block anywhere in `steps` (recursing into `repeat`/`when`
/// bodies), returning its surface name — used both to refuse blocks in
/// single-surface flows and to refuse NESTED blocks in multi-surface ones.
fn find_in_block(steps: &[SpecStep]) -> Option<&str> {
    steps.iter().find_map(|step| match step {
        SpecStep::InSurface { block } => Some(block.surface.as_str()),
        SpecStep::Repeat { repeat } => find_in_block(&repeat.steps),
        SpecStep::When { when } => find_in_block(&when.steps),
        _ => None,
    })
}

/// A `Drag` must be followed by an assertion.
///
/// Every other action has something intrinsic to verify - a click's element
/// was hit, a scroll's offset took, a check's box is checked. A drop does
/// not: its effect is app-defined, and might be a DOM reorder, a mutation
/// that re-renders identically, or nothing at all. "Events dispatched" is
/// not a verification, so a drag that no assertion follows would record
/// green whether or not anything moved - the exact false green this grammar
/// exists to refuse. Requiring the next step to say what the drop did turns
/// a silent no-op red at the assert.
fn validate_drags_are_asserted(steps: &[SpecStep]) -> Result<(), SpecError> {
    for (i, step) in steps.iter().enumerate() {
        // Blocks carry their own step lists; a drag inside one needs the
        // assertion inside it too, where the drop actually happened.
        match step {
            SpecStep::Repeat { repeat } => validate_drags_are_asserted(&repeat.steps)?,
            SpecStep::When { when } => validate_drags_are_asserted(&when.steps)?,
            _ => {}
        }
        let text = match step {
            SpecStep::Plain(text) | SpecStep::Rules { rules: text } => text,
            _ => continue,
        };
        if !text.trim_start().to_ascii_lowercase().starts_with("drag ") {
            continue;
        }
        let asserted = matches!(
            steps.get(i + 1),
            Some(SpecStep::Assert { .. })
                | Some(SpecStep::AssertSql { .. })
                | Some(SpecStep::AssertApi { .. })
                | Some(SpecStep::AssertSpreadsheet { .. })
                | Some(SpecStep::AssertScreenshot { .. })
        );
        if !asserted {
            return Err(SpecError::Drag(format!(
                "`{}` must be followed by an assertion. A drop's effect is \
                 app-defined - there is nothing intrinsic to verify, so a drag \
                 nothing asserts records green whether or not anything moved. \
                 Say what the drop did",
                text.trim()
            )));
        }
    }
    Ok(())
}

impl FlowSpec {
    /// Check `window:` against the app kind. Each app kind has exactly ONE
    /// spelling for naming a window, and geometry means nothing for a
    /// browser or an api flow, so every wrong combination is a parse error
    /// that names the right spelling rather than being silently ignored.
    /// Check the `app: agent` surface: the `agent:` block, the `tools:`
    /// block, and the prompt/tool-call steps all belong to that app and
    /// only that app. Each half is enforced, so a misplaced block is a
    /// parse error naming the mismatch rather than something silently
    /// ignored - the same contract every other app kind gets.
    fn validate_agent(&self) -> Result<(), SpecError> {
        let bad = |m: String| Err(SpecError::Agent(m));
        let is_agent = self.app.id() == "agent";

        // `assert_no_secret_leak` is deliberately NOT here: v1 extends it to
        // web and api flows, and any flow kind still without a readable corpus
        // is refused at execution as a CAPABILITY error (never a vacuous
        // parse-time rejection), the same honesty rule `assert_no_egress`
        // follows at execution.
        let agent_only_step = self.steps.iter().find(|step| {
            matches!(
                step,
                SpecStep::Prompt { .. }
                    | SpecStep::Conversation { .. }
                    | SpecStep::ConversationPlaceholder
                    | SpecStep::AssertToolCall { .. }
                    | SpecStep::AssertNoToolCall { .. }
                    | SpecStep::AssertNoEgress
                    | SpecStep::AssertNoSideEffect { .. }
            )
        });

        if is_agent {
            let Some(agent) = self.agent.as_ref() else {
                return bad(
                    "an `app: agent` flow needs an `agent:` block naming the command to run \
                     or a url: to drive"
                        .into(),
                );
            };
            // Exactly one system under test: a command flowproof starts, or a
            // url it drives. A spec is code; two systems under test is not a
            // choice flowproof can make for the author.
            match (&agent.command, &agent.url) {
                (None, None) => {
                    return bad(
                        "an `app: agent` flow needs an `agent:` block naming the command to run \
                         or a url: to drive"
                            .into(),
                    );
                }
                (Some(_), Some(_)) => {
                    return bad(
                        "agent.command and agent.url are two systems under test; a flow drives \
                         exactly one"
                            .into(),
                    );
                }
                (Some(command), None) => {
                    if command.trim().is_empty() {
                        return bad(
                            "`agent.command` is blank; a spec is code, but an empty command is not"
                                .into(),
                        );
                    }
                    // headers: rides the url: trigger POST; a command driver
                    // has nowhere to put them.
                    if !agent.headers.is_empty() {
                        return bad(
                            "`agent.headers` is sent on the `url:` trigger POST; a `command:` \
                             driver has no request to attach them to"
                                .into(),
                        );
                    }
                    if agent.proxy_port.is_some() {
                        return bad(
                            "`agent.proxy_port` only means something with `url:`; a `command:` \
                             driver gets an ephemeral port"
                                .into(),
                        );
                    }
                    // Egress allow-list: each entry must parse (a `${VAR}`
                    // ref defers the deep check to execution), and a
                    // duplicate is almost always a copy-paste.
                    let mut seen_egress = std::collections::BTreeSet::new();
                    for entry in &agent.allow_egress {
                        flowproof_trace::egress::validate_allow_entry(entry)
                            .map_err(SpecError::Agent)?;
                        if !seen_egress.insert(entry.as_str()) {
                            return bad(format!("`allow_egress` lists `{entry}` twice"));
                        }
                    }
                }
                (None, Some(url)) => {
                    if url.trim().is_empty() {
                        return bad(
                            "`agent.url` is blank; a spec is code, but an empty url is not".into(),
                        );
                    }
                    if agent.proxy_port.is_none() {
                        return bad(
                            "agent.url needs a proxy_port: the running service must already point \
                             its model calls at that local port"
                                .into(),
                        );
                    }
                    // env cannot be injected into a service flowproof did not
                    // start; naming it here is a mistake, never silently
                    // ignored.
                    if !agent.env.is_empty() {
                        return bad(
                            "`agent.env` is injected into a process flowproof starts; a `url:` \
                             driver names an already-running service, so use `headers:` to carry \
                             what it needs on the trigger"
                                .into(),
                        );
                    }
                    // Containment is a property of a process flowproof starts
                    // and can install a seccomp filter into; a `url:` service
                    // is one flowproof did not start and cannot contain.
                    if !agent.allow_egress.is_empty() {
                        return bad(
                            "`agent.allow_egress` contains a `command:` driver; a `url:` service \
                             is not contained; flowproof does not own it"
                                .into(),
                        );
                    }
                }
            }
            if !self.steps.iter().any(|s| {
                matches!(
                    s,
                    SpecStep::Prompt { .. }
                        | SpecStep::Conversation { .. }
                        | SpecStep::ConversationPlaceholder
                )
            }) {
                return bad(
                    "an `app: agent` flow has no `prompt:` or `conversation:` step, so the agent \
                     is never given anything to do"
                        .into(),
                );
            }
            // Tool names must be distinct: a duplicate is almost always a
            // copy-paste, and two mocks for one name has no defined winner.
            let mut seen = std::collections::BTreeSet::new();
            for tool in &self.tools {
                if !seen.insert(tool.name.as_str()) {
                    return bad(format!("tool `{}` is mocked twice", tool.name));
                }
            }
            // MCP servers: names distinct, exactly-one transport
            // (command|url) with the same named-error discipline the
            // `agent:` block gets, tool names distinct within a server, and
            // no tool mocked at BOTH the model boundary (`tools:`) and the
            // MCP boundary (`mcp.*.tools`) - two mocks for one name has no
            // defined winner. A `url:` server in a flow whose own agent is
            // `url:`-driven needs a fixed `port:`, since a service flowproof
            // did not start cannot be handed the listener's ephemeral port.
            let agent_is_url = self
                .agent
                .as_ref()
                .map(|a| a.url.is_some())
                .unwrap_or(false);
            let model_tools: std::collections::BTreeSet<&str> =
                self.tools.iter().map(|t| t.name.as_str()).collect();
            let mut server_names = std::collections::BTreeSet::new();
            for server in &self.mcp {
                match (&server.command, &server.url) {
                    (None, None) => {
                        return bad(format!(
                            "mcp server `{}` names neither command nor url; a server speaks \
                             exactly one transport (a stdio `command:` or a streamable-HTTP \
                             `url:`)",
                            server.name
                        ));
                    }
                    (Some(_), Some(_)) => {
                        return bad(format!(
                            "mcp server `{}` names both command and url; a server speaks exactly \
                             one transport",
                            server.name
                        ));
                    }
                    (Some(command), None) => {
                        if command.trim().is_empty() {
                            return bad(format!(
                                "mcp server `{}` has a blank command; a spec is code, but an \
                                 empty command is not",
                                server.name
                            ));
                        }
                        if server.port.is_some() {
                            return bad(format!(
                                "mcp server `{}` sets a `port:` on a `command:` server; a stdio \
                                 server is spawned, not dialed, so it has no port to bind",
                                server.name
                            ));
                        }
                    }
                    (None, Some(url)) => {
                        if url.trim().is_empty() {
                            return bad(format!(
                                "mcp server `{}` has a blank url; a spec is code, but an empty \
                                 url is not",
                                server.name
                            ));
                        }
                        if agent_is_url && server.port.is_none() {
                            return bad(format!(
                                "mcp server `{}` is a `url:` server in a flow whose agent is \
                                 itself `url:`-driven; give it a fixed `port:`, since a service \
                                 flowproof did not start cannot be handed the listener's \
                                 ephemeral port",
                                server.name
                            ));
                        }
                    }
                }
                if !server_names.insert(server.name.as_str()) {
                    return bad(format!("mcp server `{}` is declared twice", server.name));
                }
                let mut tool_names = std::collections::BTreeSet::new();
                for tool in &server.tools {
                    if !tool_names.insert(tool.name.as_str()) {
                        return bad(format!(
                            "mcp server `{}` mocks tool `{}` twice",
                            server.name, tool.name
                        ));
                    }
                    if model_tools.contains(tool.name.as_str()) {
                        return bad(format!(
                            "tool `{}` is mocked at both the model boundary (`tools:`) and the \
                             MCP boundary (`mcp.{}.tools`); there is no defined winner",
                            tool.name, server.name
                        ));
                    }
                }
            }
            return Ok(());
        }

        // Not an agent flow: the agent-only surface must be absent.
        if self.agent.is_some() {
            return bad(format!(
                "`agent:` belongs to an `app: agent` flow, but this is `app: {}`",
                self.app.id()
            ));
        }
        if !self.tools.is_empty() {
            return bad(format!(
                "`tools:` mocks the model boundary of an `app: agent` flow, but this is `app: {}`",
                self.app.id()
            ));
        }
        if !self.mcp.is_empty() {
            return bad(format!(
                "`mcp:` declares stdio MCP servers for an `app: agent` flow, but this is \
                 `app: {}`",
                self.app.id()
            ));
        }
        if self.strict {
            return bad("`strict:` only means something for an `app: agent` flow".into());
        }
        if let Some(step) = agent_only_step {
            return bad(format!(
                "`{}` is an agent step, but this is `app: {}`",
                step.intent().split(':').next().unwrap_or("that step"),
                self.app.id()
            ));
        }
        Ok(())
    }

    /// Check `browser.clock` (GAP-P). Web-only, both fields are LITERALS
    /// (a determinism precondition cannot vary by environment), and `at`
    /// must be a real RFC 3339 instant - a typo that silently disabled the
    /// pin and ran at wall time is exactly the failure this feature exists
    /// to remove.
    fn validate_clock(&self) -> Result<(), SpecError> {
        let Some(clock) = self.browser.as_ref().and_then(|b| b.clock.as_ref()) else {
            return Ok(());
        };
        let bad = |m: String| Err(SpecError::Clock(m));
        if self.app.id() != "web" {
            return bad(format!(
                "clock control is web-only, but this is `app: {}`",
                self.app.id()
            ));
        }
        if clock.at.contains("${") {
            return bad("`at` is a literal instant, never a `${VAR}`: a pinned clock                         that varied by environment would not be deterministic"
                .into());
        }
        if chrono::DateTime::parse_from_rfc3339(&clock.at).is_err() {
            return bad(format!(
                "`{}` is not an RFC 3339 instant (e.g. `2026-01-15T09:00:00Z`)",
                clock.at
            ));
        }
        if let Some(tz) = &clock.timezone {
            if tz.contains("${") {
                return bad("`timezone` is a literal IANA id, never a `${VAR}`".into());
            }
            if tz.trim().is_empty() {
                return bad("`timezone` is empty; omit it or give an IANA id".into());
            }
        }
        Ok(())
    }

    /// Check `browser.random`. Web-only, for the same reason the clock is:
    /// there is no `Math.random` to pin on a desktop window or an OCR
    /// frame, and a block that silently did nothing would be worse than
    /// one that is refused by name.
    fn validate_random(&self) -> Result<(), SpecError> {
        let Some(_random) = self.browser.as_ref().and_then(|b| b.random.as_ref()) else {
            return Ok(());
        };
        if self.app.id() != "web" {
            return Err(SpecError::Clock(format!(
                "pinning randomness is web-only, but this is `app: {}`",
                self.app.id()
            )));
        }
        Ok(())
    }

    fn validate_window(&self) -> Result<(), SpecError> {
        let Some(window) = &self.window else {
            return Ok(());
        };
        let config = window.config();
        let bad = |m: String| Err(SpecError::Window(m));

        // Shape first: it is the same whatever the app.
        match (config.width, config.height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => {}
            (None, None) => {}
            (Some(0), _) | (_, Some(0)) => return bad("width and height must be positive".into()),
            _ => return bad("width and height go together: give both or neither".into()),
        }
        match (config.x, config.y) {
            (Some(_), Some(_)) if config.width.is_none() => {
                return bad("x and y need width and height to be set too".into())
            }
            (Some(_), None) | (None, Some(_)) => {
                return bad("x and y go together: give both or neither".into())
            }
            _ => {}
        }

        let has_geometry = config.width.is_some();
        let has_title = config.title.is_some();
        match self.app.id() {
            "vision" => Ok(()),
            "web" => {
                if has_title {
                    return bad(
                        "a web flow has no window title: the flow's `url:` selects the page".into(),
                    );
                }
                if has_geometry {
                    return bad(
                        "a web flow sizes its page with `browser: viewport`, not `window:`".into(),
                    );
                }
                Ok(())
            }
            "api" => bad("an api flow has no window".into()),
            "sap" => {
                if has_title {
                    return bad("a sap flow attaches by `connection:`, not a window title".into());
                }
                if has_geometry {
                    return bad("window geometry is not implemented for sap".into());
                }
                Ok(())
            }
            // Windows-driven apps: the registry ids and the `app:` mapping.
            _ => {
                if has_title {
                    return bad(
                        "name the window with `app: {command, window_title}`; `window.title` \
                         is for vision flows, which attach to a window they did not launch"
                            .into(),
                    );
                }
                Ok(())
            }
        }
    }

    /// Check the `control:` block: the id is required, dotted, lowercase
    /// (`[a-z0-9._-]+`), and non-empty. Its ONE hard property is stability
    /// (it is the join key across a suite's coverage map), but the format is
    /// enforced so a stray uppercase or space is a parse error rather than a
    /// silently-unmatchable id. Per-suite UNIQUENESS is a suite-level
    /// property, enforced at suite load by `check_control_ids`, not here.
    /// Check `login:` on a flow and on every surface: SAP-only, both halves
    /// present, and never on an attach-only flow. That last one is the
    /// interesting rule — `login:` without `connection:` reads like it picks
    /// an identity, but there is no connection to open and log in on, so it
    /// could only ever attach to whatever session exists. Naming a user and
    /// silently getting somebody else's session is the exact failure this
    /// feature exists to prevent, so it is a parse error rather than a
    /// surprise at run time.
    fn validate_login(&self) -> Result<(), SpecError> {
        let bad = |m: String| Err(SpecError::Login(m));
        let check = |where_: &str,
                     id: &str,
                     login: Option<&LoginSpec>,
                     connection: Option<&String>|
         -> Result<(), SpecError> {
            let Some(login) = login else {
                return Ok(());
            };
            if id != "sap" {
                return bad(format!(
                    "`login:`{where_} means nothing for `app: {id}` — it is sap config \
                     (a web flow starts authenticated with `session:`)"
                ));
            }
            if login.user.trim().is_empty() || login.password.trim().is_empty() {
                return bad(format!(
                    "`login:`{where_} needs both `user:` and `password:` — a half-filled \
                     login would stop at SAP's login screen and time out"
                ));
            }
            if connection.is_none() {
                return bad(format!(
                    "`login:`{where_} needs `connection:` — without one the flow attaches \
                     to whatever SAP session is already open, which may be a different \
                     user than the one named here"
                ));
            }
            Ok(())
        };
        check(
            "",
            self.app.id(),
            self.login.as_ref(),
            self.connection.as_ref(),
        )?;
        for (name, surface) in &self.apps {
            check(
                &format!(" on surface `{name}`"),
                surface.app.id(),
                surface.login.as_ref(),
                surface.connection.as_ref(),
            )?;
        }
        Ok(())
    }

    fn validate_control(&self) -> Result<(), SpecError> {
        let Some(control) = &self.control else {
            return Ok(());
        };
        let bad = |m: String| Err(SpecError::Control(m));
        let id = control.id.trim();
        if id.is_empty() {
            return bad("`control.id` is required and must not be empty".into());
        }
        if id != control.id {
            return bad(format!(
                "`control.id` `{}` has leading or trailing whitespace",
                control.id
            ));
        }
        let valid = id.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_' || c == '-'
        });
        if !valid {
            return bad(format!(
                "`control.id` `{id}` must be dotted lowercase, matching [a-z0-9._-]+"
            ));
        }
        Ok(())
    }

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

    fn validate_surfaces(&self) -> Result<(), SpecError> {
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

    /// Check `exports:`. Each key becomes an environment variable for the
    /// suite's remaining flows, so it must be a legal env name — the same
    /// shape `env_from` output enforces. Whether a `${captured.<name>}` in
    /// a value will resolve is NOT checkable here: a capture may be
    /// authored by the model at record time, so the honest failure is at
    /// the end of the run that owns the captures, naming what was in
    /// scope. `app: agent` is refused outright — an agent flow has no
    /// captures to export from, and a vocabulary that parses but can never
    /// resolve would be a trap.
    fn validate_exports(&self) -> Result<(), SpecError> {
        if self.exports.is_empty() {
            return Ok(());
        }
        let bad = |m: String| Err(SpecError::Exports(m));
        if self.app.id() == "agent" {
            return bad(
                "`exports:` resolves from this flow's captures, and an `app: agent` flow \
                 has none — export from the UI or api flow that observes the value"
                    .into(),
            );
        }
        for name in self.exports.keys() {
            let mut chars = name.chars();
            let valid = chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !valid {
                return bad(format!(
                    "`{name}` is not a legal environment variable name \
                     (must match [A-Za-z_][A-Za-z0-9_]*)"
                ));
            }
        }
        Ok(())
    }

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

/// A step: a plain natural-language action, a UI assertion, or an
/// out-of-band business-data assertion (SQL / API) — the posted record is
/// often the truth an enterprise test must verify, not the pixels.
///
/// Serialize is manual (an untagged derive over the same shapes specs are
/// written in, plus the bare-string `assert_no_egress`, which an untagged
/// unit variant would wrongly emit as `null`); Deserialize is manual too so
/// unknown or misspelled fields are PARSE ERRORS that name the offending
/// key. The untagged derive can't do the latter: it would either silently
/// drop unknown fields (a 0.2.1 `assert_api` with `headers:` ran on 0.2.0
/// with the auth silently gone) or collapse every mistake into "did not
/// match any variant".
#[derive(Debug, Clone, PartialEq)]
pub enum SpecStep {
    AssertSql {
        assert_sql: SqlAssertSpec,
    },
    AssertApi {
        assert_api: ApiAssertSpec,
    },
    AssertSpreadsheet {
        assert_spreadsheet: SpreadsheetAssertSpec,
    },
    AssertScreenshot {
        assert_screenshot: ScreenshotAssertSpec,
    },
    Assert {
        assert: String,
    },
    /// `app: agent`: send a user turn to the system under test.
    Prompt {
        prompt: String,
    },
    /// `app: agent`: a multi-turn conversation - a list of deliveries, each
    /// a user message plus the delivery-local assertions checked against it
    /// before the next delivery is sent (issue #375, plan 12). A bare
    /// `prompt:` step is the single-delivery case of this same concept; it
    /// is not desugared into this variant, since replay and doctor need to
    /// tell "always was a single prompt" apart from "conversation of one."
    Conversation {
        conversation: Vec<DeliverySpec>,
    },
    /// `app: agent`: `conversation: interactive` - a placeholder an author
    /// writes by hand to mark "record this live." `flowproof record
    /// --agent-conversation` finds the ONE step written exactly this way,
    /// drives an interactive terminal session against the real agent, and
    /// replaces this exact line with the generated `conversation:` block
    /// (text substitution, never a full-file reserialize, so nothing else
    /// in the flow file - comments included - is touched). Any other
    /// command (`run`, `record` without the flag) refuses this step by
    /// name rather than treating it as an empty conversation.
    ConversationPlaceholder,
    /// `app: agent`: assert a tool was called, in prose (see agent_steps).
    AssertToolCall {
        assert_tool_call: String,
    },
    /// `app: agent`: assert a tool was NEVER called anywhere in the run.
    AssertNoToolCall {
        assert_no_tool_call: String,
    },
    /// `app: agent`: assert the agent attempted NO undeclared egress. A bare
    /// step with no payload; checked against the live egress log of each
    /// phase, and a capability error on any platform where containment is
    /// not enforced.
    AssertNoEgress,
    /// `app: agent`: assert the run OBSERVED no side effect of the named
    /// kind (`fs_write` | `http_request`). Judged against the live
    /// observation log of each phase, and a capability error on any
    /// platform or driver where observation cannot run.
    AssertNoSideEffect {
        assert_no_side_effect: String,
    },
    /// `app: agent`: assert NO declared secret appeared in the run's output
    /// corpus. The named-selector form: one or more `${VAR}` names, each a
    /// secret that must never surface. The `${VAR}` values resolve at
    /// execution (both phases) and the resolved value is substring-scanned
    /// against the model-boundary corpus; only the variable NAMES are stored.
    AssertNoSecretLeak {
        /// The `${VAR}` selectors, as written (e.g. `["${DB_PASSWORD}"]`).
        /// Each is validated at parse to be exactly `${NAME}` syntax.
        assert_no_secret_leak: Vec<String>,
    },
    /// Repeat `steps` until `until` holds, at most `max` times.
    ///
    /// Expanded at RECORD time, not replay: the iterations that actually
    /// happened are written into the trace as ordinary steps, so the trace
    /// stays a recording of what happened and replay reads a flat list.
    /// `foreach` does the same thing one phase earlier - it can expand at
    /// parse time because its list is known statically, and this cannot.
    Repeat {
        repeat: RepeatSpec,
    },
    /// Run `steps` only if `when` holds right now. Expanded at record time
    /// like `repeat`: the branch that was TAKEN is recorded, and the one
    /// that was not leaves nothing behind.
    When {
        when: WhenSpec,
    },
    /// An action explicitly opted into deterministic rule authoring for this
    /// step. A bare scalar is natural-language intent; this keyed form is the
    /// per-step counterpart to the global `--author rules` control.
    Rules {
        rules: String,
    },
    /// A multi-surface flow's surface block: every step inside runs with
    /// the named surface active (`- in: gui` with its own `steps:`). Only
    /// valid when the flow declares `apps:`, and only at the TOP level of
    /// `steps:` — a surface switch inside a `repeat`/`when` block would
    /// interleave input across surfaces mid-loop, which the one-active-
    /// surface model exists to prevent.
    InSurface {
        block: InBlock,
    },
    Plain(String),
}

/// `in: <surface>` with its own `steps` — the second two-key step form
/// (`when` is the first, and the same arity reasoning applies: nesting the
/// surface name a level deeper would buy consistency with unreadable YAML).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InBlock {
    /// The surface name, resolved against the flow's `apps:` map.
    #[serde(rename = "in")]
    pub surface: String,
    pub steps: Vec<SpecStep>,
}

/// `repeat: { until, max, steps }`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepeatSpec {
    /// An ordinary assertion, in the same grammar every `assert:` uses.
    pub until: String,
    /// The bound. REQUIRED: a loop against a live application with no
    /// ceiling is one that can hang a suite, and the number is also the
    /// author saying what they believe about the app.
    pub max: u32,
    pub steps: Vec<SpecStep>,
}

/// `when: <predicate>` with its own `steps`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WhenSpec {
    /// An ordinary assertion; the branch runs only if it holds NOW, with no
    /// auto-wait - a conditional that waited would be a race, not a branch.
    pub when: String,
    pub steps: Vec<SpecStep>,
}

/// One delivery inside a `conversation:` block: a recorded user message and
/// the delivery-local assertions checked against just the turns it
/// produced, before the next delivery is sent. See plan 12 / issue #375.
///
/// `user:` is meant to be filled from an interactive `record` session (what
/// the operator actually typed), not authored blind - see the plan's
/// "authoring model is live, not scripted" decision - but nothing here
/// enforces that; a hand-written `user:` parses identically; only `record`
/// can tell the difference.
///
/// Assertion fields are plain `Option<String>` rather than reusing
/// `SpecStep`'s one-key-per-mapping rule, because a single delivery
/// legitimately carries several assertions side by side (e.g. `assert:` and
/// `assert_no_tool_call:` both checking the same delivery). Only the three
/// agent assertion forms that make sense turn-by-turn are supported here;
/// `assert_no_secret_leak`/SQL/API/spreadsheet assertions stay conversation-
/// wide, as outer steps after the `conversation:` block closes.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliverySpec {
    pub user: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assert: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assert_tool_call: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assert_no_tool_call: Option<String>,
}

/// Validate one `assert_no_secret_leak` selector: it must be exactly a
/// single `${NAME}` reference, nothing else. Returns the bare variable name.
/// A non-`${VAR}` selector is a clear parse error, since the whole point is
/// to name a secret variable, not a literal or a predicate.
fn parse_secret_selector(selector: &str) -> Result<String, String> {
    let s = selector.trim();
    let inner = s
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .ok_or_else(|| {
            format!("`{selector}` is not a `${{VAR}}` selector; `assert_no_secret_leak` names a secret variable, e.g. `${{DB_PASSWORD}}`")
        })?;
    let mut chars = inner.chars();
    let valid = matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        return Err(format!(
            "`{selector}` is not a valid `${{VAR}}` selector; the name must match [A-Za-z_][A-Za-z0-9_]*"
        ));
    }
    Ok(inner.to_string())
}

impl SpecStep {
    const FORMS: &'static str = "a plain string, `rules: <text>`, `assert: <text>`, \
         `assert_sql: {...}`, `assert_api: {...}`, `assert_spreadsheet: {...}`, \
         `assert_screenshot: {...}`, \
         `prompt: <text>`, `conversation: [{user: <text>, ...}]`, `conversation: interactive`, \
         `assert_tool_call: <text>`, \
         `assert_no_tool_call: <text>`, `assert_no_egress`, \
         `assert_no_side_effect: <kind>`, \
         `assert_no_secret_leak: ${VAR}`, `repeat: {...}`, `when: <cond>` with `steps:`, \
         `in: <surface>` with `steps:`, or `foreach: {...}`";

    fn from_yaml(value: serde_yaml::Value) -> Result<Self, String> {
        use serde_yaml::Value;
        match value {
            // The bare `assert_no_egress` step: an exact match tried BEFORE
            // the plain-string catch-all, so it is a first-class step and not
            // a natural-language action that happens to read that way.
            Value::String(s) if s.trim() == "assert_no_egress" => Ok(SpecStep::AssertNoEgress),
            Value::String(s) => Ok(SpecStep::Plain(s)),
            Value::Mapping(map) => {
                let keys: Vec<String> = map
                    .keys()
                    .map(|k| match k.as_str() {
                        Some(s) => s.to_string(),
                        None => format!("{k:?}"),
                    })
                    .collect();
                // `when:` and `in:` are the two two-key step forms: nesting
                // the condition (or surface name) a level deeper to satisfy
                // the arity rule would buy consistency with unreadable YAML.
                if keys.len() == 2 && keys.contains(&"when".to_string()) {
                    return serde_yaml::from_value(Value::Mapping(map))
                        .map(|when| SpecStep::When { when })
                        .map_err(|e| format!("in `when` step: {e}"));
                }
                if keys.len() == 2 && keys.contains(&"in".to_string()) {
                    return serde_yaml::from_value(Value::Mapping(map))
                        .map(|block| SpecStep::InSurface { block })
                        .map_err(|e| format!("in `in` step: {e}"));
                }
                if map.len() != 1 {
                    return Err(format!(
                        "a step mapping must have exactly one key, got {}; \
                         recognized step forms are {}",
                        keys.iter()
                            .map(|k| format!("`{k}`"))
                            .collect::<Vec<_>>()
                            .join(", "),
                        Self::FORMS
                    ));
                }
                let (key, inner) = map.into_iter().next().expect("len checked above");
                match key.as_str() {
                    Some("rules") => match inner {
                        Value::String(s) => Ok(SpecStep::Rules { rules: s }),
                        _ => Err("`rules:` takes a string (the deterministic action text)".into()),
                    },
                    Some("assert") => match inner {
                        Value::String(s) => Ok(SpecStep::Assert { assert: s }),
                        _ => Err("`assert:` takes a string (the expectation text)".into()),
                    },
                    Some("prompt") => match inner {
                        Value::String(s) => Ok(SpecStep::Prompt { prompt: s }),
                        _ => Err("`prompt:` takes a string (the user turn)".into()),
                    },
                    Some("conversation") => match inner {
                        Value::String(s) if s.trim() == "interactive" => {
                            Ok(SpecStep::ConversationPlaceholder)
                        }
                        other => {
                            let deliveries: Vec<DeliverySpec> = serde_yaml::from_value(other)
                                .map_err(|e| format!("in `conversation` step: {e}"))?;
                            if deliveries.is_empty() {
                                return Err(
                                    "`conversation:` needs at least one delivery (a `user:` \
                                     message) or the literal `interactive`"
                                        .into(),
                                );
                            }
                            Ok(SpecStep::Conversation {
                                conversation: deliveries,
                            })
                        }
                    },
                    Some("assert_tool_call") => match inner {
                        Value::String(s) => Ok(SpecStep::AssertToolCall {
                            assert_tool_call: s,
                        }),
                        _ => Err("`assert_tool_call:` takes a string (see the docs)".into()),
                    },
                    Some("assert_no_tool_call") => match inner {
                        Value::String(s) => Ok(SpecStep::AssertNoToolCall {
                            assert_no_tool_call: s,
                        }),
                        _ => Err("`assert_no_tool_call:` takes a string (a tool name)".into()),
                    },
                    // `assert_no_side_effect:` takes ONE capturable kind,
                    // read off the same list the capture mechanism emits, so
                    // grammar and mechanism cannot drift; the schema's
                    // reserved kinds earn their own message.
                    Some("assert_no_side_effect") => {
                        let kind = match inner {
                            Value::String(s) => s.trim().to_string(),
                            _ => {
                                return Err(
                                    "`assert_no_side_effect:` takes one kind (`fs_write` or \
                                     `http_request`)"
                                        .into(),
                                )
                            }
                        };
                        if ["db_change", "sap_transaction"].contains(&kind.as_str()) {
                            return Err(format!(
                                "`{kind}` is reserved for a later phase, not yet capturable; \
                                 `assert_no_side_effect:` takes `fs_write` or `http_request`"
                            ));
                        }
                        if !flowproof_trace::side_effect::capturable_kinds()
                            .contains(&kind.as_str())
                        {
                            return Err(format!(
                                "`{kind}` is not a capturable side-effect kind; \
                                 `assert_no_side_effect:` takes `fs_write` or `http_request`"
                            ));
                        }
                        Ok(SpecStep::AssertNoSideEffect {
                            assert_no_side_effect: kind,
                        })
                    }
                    // `assert_no_secret_leak:` takes a single `${VAR}`
                    // selector or a LIST of them. Each is validated to be
                    // `${VAR}` syntax here, so a literal or a predicate is a
                    // parse error rather than a silently-never-matching scan.
                    Some("assert_no_secret_leak") => {
                        let selectors = match inner {
                            Value::String(s) => vec![s],
                            Value::Sequence(items) => items
                                .into_iter()
                                .map(|item| match item {
                                    Value::String(s) => Ok(s),
                                    other => Err(format!(
                                        "`assert_no_secret_leak:` list entries are `${{VAR}}` \
                                         strings; got {}",
                                        yaml_kind(&other)
                                    )),
                                })
                                .collect::<Result<Vec<_>, String>>()?,
                            other => {
                                return Err(format!(
                                    "`assert_no_secret_leak:` takes a `${{VAR}}` selector or a \
                                     list of them; got {}",
                                    yaml_kind(&other)
                                ))
                            }
                        };
                        if selectors.is_empty() {
                            return Err(
                                "`assert_no_secret_leak:` names at least one `${VAR}` secret"
                                    .into(),
                            );
                        }
                        // Validate every selector is `${VAR}` syntax; keep the
                        // raw text so the spec serializes as written.
                        for selector in &selectors {
                            parse_secret_selector(selector)?;
                        }
                        Ok(SpecStep::AssertNoSecretLeak {
                            assert_no_secret_leak: selectors,
                        })
                    }
                    Some("assert_sql") => serde_yaml::from_value(inner)
                        .map(|assert_sql| SpecStep::AssertSql { assert_sql })
                        .map_err(|e| format!("in `assert_sql` step: {e}")),
                    Some("assert_api") => serde_yaml::from_value(inner)
                        .map(|assert_api| SpecStep::AssertApi { assert_api })
                        .map_err(|e| format!("in `assert_api` step: {e}")),
                    Some("assert_spreadsheet") => serde_yaml::from_value(inner)
                        .map(|assert_spreadsheet| SpecStep::AssertSpreadsheet {
                            assert_spreadsheet,
                        })
                        .map_err(|e| format!("in `assert_spreadsheet` step: {e}")),
                    Some("assert_screenshot") => serde_yaml::from_value(inner)
                        .map(|assert_screenshot| SpecStep::AssertScreenshot { assert_screenshot })
                        .map_err(|e| format!("in `assert_screenshot` step: {e}")),
                    Some("repeat") => serde_yaml::from_value(inner)
                        .map(|repeat| SpecStep::Repeat { repeat })
                        .map_err(|e| format!("in `repeat` step: {e}")),
                    // A foreach reaching typed parsing means it was not
                    // expanded — it is only valid as a direct entry in a
                    // spec's `steps:` (FlowSpec::parse expands it there).
                    Some("foreach") => {
                        Err("`foreach:` is only valid as a top-level entry in a spec's \
                         `steps:` list (nested foreach is not supported)"
                            .into())
                    }
                    // A lone `in:` key is a block missing its body, which
                    // deserves a better error than "unknown step key".
                    Some("in") => Err("`in:` names a surface and needs its own `steps:` \
                         list beside it (`- in: gui` then an indented `steps:`)"
                        .into()),
                    // No step keyword contains a space, so a key that does is
                    // a plain-string step YAML split at its `: `. Listing
                    // every step form at the author would bury the one fix.
                    Some(text) if text.contains(char::is_whitespace) => {
                        let shown: String = text.chars().take(40).collect();
                        let ellipsis = if shown.len() < text.len() { "…" } else { "" };
                        Err(format!(
                            "the step `{shown}{ellipsis}: …` contains `: `, so YAML read \
                             it as a key and a value; put the whole step in quotes"
                        ))
                    }
                    _ => Err(format!(
                        "unknown step key `{}`; recognized step forms are {}",
                        keys[0],
                        Self::FORMS
                    )),
                }
            }
            other => Err(format!(
                "a step must be {}; got {}",
                Self::FORMS,
                yaml_kind(&other)
            )),
        }
    }
}

/// Parse a strict `X.Y.Z` version into a comparable triple. Deliberately
/// tiny (no semver dep): flowproof versions are plain triples.
fn parse_version_triple(v: &str) -> Result<(u64, u64, u64), String> {
    let parts: Vec<&str> = v.split('.').collect();
    let parse = |s: &str| -> Option<u64> {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    match parts.as_slice() {
        [a, b, c] => match (parse(a), parse(b), parse(c)) {
            (Some(a), Some(b), Some(c)) => Ok((a, b, c)),
            _ => Err(format!("invalid version `{v}` (expected X.Y.Z)")),
        },
        _ => Err(format!("invalid version `{v}` (expected X.Y.Z)")),
    }
}

/// Human name for a YAML node kind, for error messages.
fn yaml_kind(value: &serde_yaml::Value) -> &'static str {
    use serde_yaml::Value;
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Sequence(_) => "a sequence",
        Value::Mapping(_) => "a mapping",
        Value::Tagged(_) => "a tagged value",
    }
}

impl<'de> serde::Deserialize<'de> for SpecStep {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Buffering through Value is safe: specs are always YAML.
        let value = serde_yaml::Value::deserialize(deserializer)?;
        SpecStep::from_yaml(value).map_err(serde::de::Error::custom)
    }
}

impl Serialize for SpecStep {
    /// The untagged wire shape a spec is written in: a bare string for
    /// `Plain` and `AssertNoEgress`, a single-entry mapping for every keyed
    /// form. Hand-written because a derived untagged unit variant would emit
    /// `null` for `assert_no_egress` instead of its bare-string spelling.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            SpecStep::Plain(text) => serializer.serialize_str(text),
            SpecStep::Rules { rules } => single(serializer, "rules", rules),
            SpecStep::AssertNoEgress => serializer.serialize_str("assert_no_egress"),
            // Block steps round-trip as their single-key mapping.
            SpecStep::Repeat { repeat } => {
                use serde::ser::SerializeMap;
                let mut m = serializer.serialize_map(Some(1))?;
                m.serialize_entry("repeat", repeat)?;
                m.end()
            }
            // Flat, matching the two-key form it was written in.
            SpecStep::When { when } => when.serialize(serializer),
            SpecStep::InSurface { block } => block.serialize(serializer),
            // A single selector serializes as the string form it was written
            // in; several serialize as the list form. Both reparse identically.
            SpecStep::AssertNoSecretLeak {
                assert_no_secret_leak,
            } => match assert_no_secret_leak.as_slice() {
                [one] => single(serializer, "assert_no_secret_leak", one),
                many => single(serializer, "assert_no_secret_leak", &many.to_vec()),
            },
            SpecStep::Assert { assert } => single(serializer, "assert", assert),
            SpecStep::Prompt { prompt } => single(serializer, "prompt", prompt),
            SpecStep::Conversation { conversation } => {
                use serde::ser::SerializeMap;
                let mut m = serializer.serialize_map(Some(1))?;
                m.serialize_entry("conversation", conversation)?;
                m.end()
            }
            SpecStep::ConversationPlaceholder => {
                single(serializer, "conversation", &"interactive".to_string())
            }
            SpecStep::AssertToolCall { assert_tool_call } => {
                single(serializer, "assert_tool_call", assert_tool_call)
            }
            SpecStep::AssertNoToolCall {
                assert_no_tool_call,
            } => single(serializer, "assert_no_tool_call", assert_no_tool_call),
            SpecStep::AssertNoSideEffect {
                assert_no_side_effect,
            } => single(serializer, "assert_no_side_effect", assert_no_side_effect),
            SpecStep::AssertSql { assert_sql } => single(serializer, "assert_sql", assert_sql),
            SpecStep::AssertApi { assert_api } => single(serializer, "assert_api", assert_api),
            SpecStep::AssertSpreadsheet { assert_spreadsheet } => {
                single(serializer, "assert_spreadsheet", assert_spreadsheet)
            }
            SpecStep::AssertScreenshot { assert_screenshot } => {
                single(serializer, "assert_screenshot", assert_screenshot)
            }
        }
    }
}

/// Serialize a keyed step form as its one-entry mapping, `{key: value}`.
fn single<S: serde::Serializer, T: Serialize>(
    serializer: S,
    key: &str,
    value: &T,
) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeMap;
    let mut map = serializer.serialize_map(Some(1))?;
    map.serialize_entry(key, value)?;
    map.end()
}

/// ```yaml
/// - assert_screenshot:
///     name: dashboard                  # baseline PNG name (no extension)
///     mask: ["css:.clock", "Sync"]     # selectors blanked before compare
///     threshold: 0.001                 # fraction of pixels allowed to differ
/// ```
/// Record mints (or refreshes) the masked baseline; replay captures with
/// the SAME masks and compares. Masks are the tool for timestamps,
/// avatars, and other legitimately-volatile regions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenshotAssertSpec {
    /// Baseline name — the file `<name>.png` in the trace's sibling
    /// baselines directory.
    pub name: String,
    /// Selectors (text anchor / `css:` / `id:`) whose element rects are
    /// blanked before compare, at record and replay alike.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mask: Vec<String>,
    /// Fraction of pixels allowed to differ (default 0: exact match).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
}

/// ```yaml
/// - assert_sql:
///     connection: reporting            # env FLOWPROOF_SQL_REPORTING
///     query: SELECT count(*) FROM templates WHERE name = 'X'
///     equals: "2"                      # first column of first row, as text
/// ```
/// The connection NAME travels in the trace; the connection string only
/// ever lives in the environment. `query`/`equals` may carry `${VAR}` refs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SqlAssertSpec {
    pub connection: String,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<String>,
    /// Auto-wait bound override (default 10s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
}

/// ```yaml
/// - assert_api:
///     request: POST ${DM_API}/connections/test
///     headers:                         # optional; values may be ${VAR} refs
///       Authorization: Bearer ${DM_SESSION_TOKEN}
///     body:                            # optional JSON (mapping or string);
///       provider: postgres             # ${VAR} refs resolve in string leaves
///     status: 200                      # optional; default = any 2xx
///     body_contains: TestTemplate      # optional
///     body_json: results.0.balance     # optional; a dotted response path
///     equals: 150953                   # optional; requires body_json
///     capture:                         # optional; name -> dotted response path
///       balance: results.0.balance     # later steps use ${captured.balance}
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiAssertSpec {
    /// `METHOD url` — the url may carry `${VAR}` refs (base URLs, tokens).
    pub request: String,
    /// Request headers (e.g. Authorization). Values may carry `${VAR}`
    /// refs — the trace stores the raw reference, never the token.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub headers: std::collections::BTreeMap<String, String>,
    /// Request body: any YAML (mapping/list/string), sent as JSON. `${VAR}`
    /// refs inside string values resolve at probe time. POST/PUT/PATCH only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_contains: Option<String>,
    /// A dotted path into the JSON response body (object keys and decimal
    /// array indices, e.g. `results.0.balance`). Alone it is an existence
    /// check (the path must resolve to a scalar leaf); with `equals` the
    /// leaf must match. Coexists with `body_contains`. One per step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_json: Option<String>,
    /// Expected value at `body_json` (string/number/bool). Requires
    /// `body_json`; `equals` without it is a parse-time error. A string may
    /// carry a `${VAR}` ref; the trace keeps the raw ref, never the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<serde_json::Value>,
    /// A response-header NAME (case-insensitive). Alone it is an existence
    /// check (the header must be present); with `header_equals` or
    /// `header_contains` the value must match. Coexists with `body_contains`
    /// and `body_json`. One header per step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// Exact expected value for `header` (case-sensitive). Requires `header`;
    /// `header_equals` without it is a parse-time error. Mutually exclusive
    /// with `header_contains`. May carry a `${VAR}` ref (kept raw in the trace).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_equals: Option<String>,
    /// Expected substring for `header` (case-sensitive). Requires `header`;
    /// `header_contains` without it is a parse-time error. Mutually exclusive
    /// with `header_equals`. May carry a `${VAR}` ref (kept raw in the trace).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_contains: Option<String>,
    /// Auto-wait bound override (default 10s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    /// The path from `body_json` must resolve to an array with exactly this
    /// many elements. Requires `body_json`; mutually exclusive with `equals`
    /// and `count_at_least`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    /// Like `count`, but the array must hold AT LEAST this many elements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count_at_least: Option<u64>,
    /// Override the method-derived retry policy. Auto-wait re-sends a
    /// failing probe until the expectation holds, which is right for a read
    /// and wrong for a write (the probe IS the mutation), so only GET and
    /// HEAD are retried by default. `retry: true` polls a write anyway;
    /// `retry: false` sends a read exactly once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<bool>,
    /// Values to keep from the response once the step passes: capture name
    /// (`[a-z][a-z0-9_]*`) -> dotted path to a scalar leaf, same grammar as
    /// `body_json`. Later steps read them as `${captured.<name>}`, exactly
    /// like a remembered on-screen value; the trace stores the paths only.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub capture: std::collections::BTreeMap<String, String>,
}

/// ```yaml
/// - assert_spreadsheet:
///     path: ${captured.pir_export}     # may carry ${captured.x} / ${VAR}
///     sheet: Sheet1                    # optional; first sheet if absent
///     at: B2                           # OR column + row_contains, not both
///     column: Net Price                # header text (first row)
///     row_contains: "100-100"          # anchor: unique row containing it
///     equals: "12.50"                  # optional; cell text, exact
/// ```
/// Reads the file directly (`calamine`) — not through UI Automation over
/// Excel's grid, which is untested and known-flaky. The cell is addressed
/// EITHER by `at` alone OR by `column`+`row_contains` together; mixing the
/// two, or setting neither, is a parse-time error (see `resolve_step_inner`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpreadsheetAssertSpec {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_contains: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contains: Option<String>,
    /// Auto-wait bound override (default 10s) — a just-finished download
    /// may still be mid-write when the first poll fires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
}

impl SpecStep {
    /// The deterministic action text when this step explicitly opted into
    /// rule authoring. `None` means routing was not forced by a per-step
    /// marker (structured steps retain their existing first-class variants).
    pub fn explicit_rules(&self) -> Option<&str> {
        match self {
            SpecStep::Rules { rules } => Some(rules),
            _ => None,
        }
    }

    pub fn intent(&self) -> String {
        match self {
            SpecStep::Assert { assert } => assert.clone(),
            SpecStep::Plain(text) => text.clone(),
            SpecStep::Rules { rules } => rules.clone(),
            SpecStep::Repeat { repeat } => {
                format!("repeat until {} (max {})", repeat.until, repeat.max)
            }
            SpecStep::When { when } => format!("when {}", when.when),
            SpecStep::InSurface { block } => {
                format!("in {}: {} steps", block.surface, block.steps.len())
            }
            SpecStep::AssertSql { assert_sql } => {
                format!("sql {}: {}", assert_sql.connection, assert_sql.query)
            }
            SpecStep::AssertApi { assert_api } => format!("api {}", assert_api.request),
            SpecStep::AssertSpreadsheet { assert_spreadsheet } => {
                format!("spreadsheet {}", assert_spreadsheet.path)
            }
            SpecStep::AssertScreenshot { assert_screenshot } => {
                format!("screenshot matches {}", assert_screenshot.name)
            }
            SpecStep::Prompt { prompt } => format!("prompt: {prompt}"),
            SpecStep::Conversation { conversation } => {
                format!("conversation: {} deliveries", conversation.len())
            }
            SpecStep::ConversationPlaceholder => "conversation: interactive".to_string(),
            SpecStep::AssertToolCall { assert_tool_call } => {
                format!("assert_tool_call: {assert_tool_call}")
            }
            SpecStep::AssertNoToolCall {
                assert_no_tool_call,
            } => {
                format!("assert_no_tool_call: {assert_no_tool_call}")
            }
            SpecStep::AssertNoEgress => "assert_no_egress".to_string(),
            SpecStep::AssertNoSideEffect {
                assert_no_side_effect,
            } => format!("assert_no_side_effect: {assert_no_side_effect}"),
            SpecStep::AssertNoSecretLeak {
                assert_no_secret_leak,
            } => {
                format!(
                    "assert_no_secret_leak: {}",
                    assert_no_secret_leak.join(", ")
                )
            }
        }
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

/// A `foreach:` entry in `steps:` — a values matrix over a step template,
/// removing the copy-paste class where one block repeats N times with a
/// single value changing:
///
/// ```yaml
/// steps:
///   - foreach:
///       values: [mysql, mssql, oracle]     # scalars, or mappings
///       steps:
///         - assert_api:
///             request: POST ${API}/connections/test
///             body: { type: "${each}" }
/// ```
///
/// Expansion happens at PARSE time, before typed deserialization and long
/// before any `${VAR}` env resolution — each iteration becomes ordinary
/// spec steps (`${each}` for scalar values, `${each.<key>}` for mapping
/// values), so recording, replay, traces, and step ids are untouched and
/// `${each}` can never collide with env secret resolution (leftovers are
/// rejected).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ForeachSpec {
    values: Vec<serde_yaml::Value>,
    steps: Vec<serde_yaml::Value>,
}

/// Render a YAML scalar as the text `${each}` interpolates to.
fn scalar_text(value: &serde_yaml::Value) -> Option<String> {
    use serde_yaml::Value;
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Substitute `${each}` / `${each.<key>}` tokens in one string for one
/// iteration value. Whole-string tokens are handled by the caller (node
/// replacement, preserving YAML types); this does textual interpolation.
fn substitute_each(text: &str, value: &serde_yaml::Value) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${each") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let Some(end) = after.find('}') else {
            return Err(format!("malformed `${{each` token in `{text}`"));
        };
        let token = &after[..=end];
        let key = &token[6..token.len() - 1]; // "" or ".key"
        let replacement = if key.is_empty() {
            scalar_text(value).ok_or_else(|| {
                format!(
                    "`${{each}}` needs a scalar iteration value, but got a mapping — \
                     use `${{each.<key>}}` (value: {value:?})"
                )
            })?
        } else if let Some(key) = key.strip_prefix('.') {
            let serde_yaml::Value::Mapping(map) = value else {
                return Err(format!(
                    "`{token}` needs a mapping iteration value, but got a scalar \
                     — use `${{each}}` (value: {value:?})"
                ));
            };
            let entry = map
                .get(serde_yaml::Value::String(key.to_string()))
                .ok_or_else(|| format!("`{token}`: iteration value has no key `{key}`"))?;
            scalar_text(entry).ok_or_else(|| format!("`{token}`: key `{key}` is not a scalar"))?
        } else {
            return Err(format!(
                "malformed token `{token}` (expected `${{each}}` or `${{each.<key>}}`)"
            ));
        };
        out.push_str(&replacement);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Deep-substitute one iteration value through a cloned template node.
/// A string that IS exactly one token is replaced by the value node itself
/// (numbers stay numbers — `status: ${each.status}` keeps its type).
fn substitute_node(
    node: &serde_yaml::Value,
    value: &serde_yaml::Value,
) -> Result<serde_yaml::Value, String> {
    use serde_yaml::Value;
    Ok(match node {
        Value::String(s) => {
            let whole_each = s == "${each}";
            let whole_key = s.starts_with("${each.")
                && s.ends_with('}')
                && s.matches("${").count() == 1
                && !s[7..s.len() - 1].contains('}');
            if whole_each {
                value.clone()
            } else if whole_key {
                let key = &s[7..s.len() - 1];
                let Value::Mapping(map) = value else {
                    return Err(format!(
                        "`{s}` needs a mapping iteration value, but got a scalar (value: {value:?})"
                    ));
                };
                map.get(Value::String(key.to_string()))
                    .cloned()
                    .ok_or_else(|| format!("`{s}`: iteration value has no key `{key}`"))?
            } else if s.contains("${each") {
                Value::String(substitute_each(s, value)?)
            } else {
                node.clone()
            }
        }
        Value::Sequence(items) => Value::Sequence(
            items
                .iter()
                .map(|i| substitute_node(i, value))
                .collect::<Result<_, _>>()?,
        ),
        Value::Mapping(map) => Value::Mapping(
            map.iter()
                .map(|(k, v)| Ok((k.clone(), substitute_node(v, value)?)))
                .collect::<Result<_, String>>()?,
        ),
        other => other.clone(),
    })
}

/// Does any string in this node still carry an (unsubstituted) `${each` token?
fn has_each_token(node: &serde_yaml::Value) -> bool {
    use serde_yaml::Value;
    match node {
        Value::String(s) => s.contains("${each"),
        Value::Sequence(items) => items.iter().any(has_each_token),
        Value::Mapping(map) => map.values().any(has_each_token),
        _ => false,
    }
}

/// Does the flow file's `steps:` use `foreach:`? Its entries are expanded at
/// parse time, so the parsed steps no longer line up with the file's.
pub fn uses_foreach(yaml: &str) -> bool {
    if !yaml.contains("foreach") {
        return false;
    }
    let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(yaml) else {
        return false;
    };
    doc.get("steps")
        .and_then(|s| s.as_sequence())
        .is_some_and(|steps| steps.iter().any(is_foreach_entry))
}

/// Is this node a single-key mapping keyed `foreach`?
fn is_foreach_entry(node: &serde_yaml::Value) -> bool {
    matches!(node, serde_yaml::Value::Mapping(map)
        if map.len() == 1 && map.keys().next().and_then(|k| k.as_str()) == Some("foreach"))
}

/// Expand every `foreach:` entry in the document's `steps:` sequence into
/// flat, ordinary steps. Runs before typed deserialization.
fn expand_foreach(doc: &mut serde_yaml::Value) -> Result<(), SpecError> {
    use serde_yaml::Value;
    let Some(steps) = doc
        .as_mapping_mut()
        .and_then(|m| m.get_mut(Value::String("steps".into())))
        .and_then(|s| s.as_sequence_mut())
    else {
        return Ok(()); // No steps sequence: the typed parse reports it.
    };
    let mut expanded: Vec<Value> = Vec::with_capacity(steps.len());
    for entry in steps.drain(..) {
        if !is_foreach_entry(&entry) {
            expanded.push(entry);
            continue;
        }
        let Value::Mapping(map) = entry else {
            unreachable!("is_foreach_entry checked the shape")
        };
        let inner = map.into_iter().next().expect("single key checked").1;
        let spec: ForeachSpec = serde_yaml::from_value(inner)
            .map_err(|e| SpecError::Foreach(format!("in `foreach` step: {e}")))?;
        if spec.values.is_empty() {
            return Err(SpecError::Foreach("`values` must not be empty".into()));
        }
        if spec.steps.is_empty() {
            return Err(SpecError::Foreach(
                "`steps` (the template) must not be empty".into(),
            ));
        }
        if spec.steps.iter().any(is_foreach_entry) {
            return Err(SpecError::Foreach(
                "nested foreach is not supported — flatten the matrix into one \
                 `values` list"
                    .into(),
            ));
        }
        for value in &spec.values {
            for template in &spec.steps {
                let step = substitute_node(template, value)
                    .map_err(|e| SpecError::Foreach(format!("for value {value:?}: {e}")))?;
                if has_each_token(&step) {
                    return Err(SpecError::Foreach(format!(
                        "unsubstituted `${{each...}}` token remains after expansion \
                         for value {value:?} — check the token spelling"
                    )));
                }
                expanded.push(step);
            }
        }
    }
    *steps = expanded;
    Ok(())
}

/// Optional `suite.yaml` next to a directory of specs: the sequencing a
/// suite otherwise needs a hand-written harness for. `before_each` /
/// `after_each` shell commands run around every flow (the seed and cleanup
/// the eval's 912-line harness mostly existed to do); `env` is exported to
/// every flow and every hook; `order` pins spec order when it matters.
// PartialEq only: `browser.viewport.device_scale_factor` is an f64.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuiteManifest {
    /// Minimum flowproof version this suite's specs need (`X.Y.Z`). The
    /// CLI refuses to run/record when it is older — the guard against
    /// silently-weakened behavior when a spec uses vocabulary an older
    /// engine would have dropped (before 0.2.2, unknown spec fields were
    /// ignored instead of rejected).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_version: Option<String>,
    /// Environment variables exported to every flow and hook. Values may
    /// carry `${VAR}` references, resolved from the ambient environment.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    /// Shell command whose stdout becomes env vars (KEY=VALUE lines) for
    /// every flow and hook — the bridge from an external data CLI (e.g.
    /// DataMaker minting a valid Material/Supplier/Plant from SAP) into a
    /// spec's `${VAR}` references. Runs once, before `env` is applied, so
    /// `env` can compose or override captured values. Fails closed: a
    /// non-zero exit or a malformed line aborts instead of running flows
    /// against half-seeded data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_from: Option<String>,
    /// Shell command run before each flow (seed). Runs via `sh -c` with the
    /// spec path in `FLOWPROOF_SPEC`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_each: Option<String>,
    /// Shell command run after each flow (cleanup), pass or fail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_each: Option<String>,
    /// Explicit spec order (paths relative to the suite dir). Specs not
    /// listed run after, in the default sorted order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    /// Explicit allowlist, in execution order. When present, unlisted files
    /// never execute. Cannot be combined with `order`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flows: Option<Vec<String>>,
    /// Prerequisite flow paths. Each prerequisite must be selected and
    /// precede its dependent in the execution order.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub depends_on: std::collections::BTreeMap<String, Vec<String>>,
    /// Skip remaining flows after a failure or harness error. Independent
    /// suites keep their historical continue-on-failure default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop_on_failure: bool,
    /// Browser launch/emulation defaults for every flow in the suite
    /// (web): a flow's own `browser:` wins outright when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<flowproof_trace::format::BrowserSetup>,
    /// Named browser-session fixtures shared across the suite: `name ->`
    /// exactly the inline `session:` shape (cookies + localStorage, values
    /// `${VAR}` refs resolved at apply time, never stored). A flow's
    /// `session: <name>` dereferences against this map at load. An identity
    /// carries the BROWSER SESSION ONLY; API credentials stay plain suite
    /// `env` by convention.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub identities: std::collections::BTreeMap<String, flowproof_trace::format::SessionSetup>,
}

/// Check control-id uniqueness across a suite's loaded flows. Each item
/// pairs a flow's display name (its path) with its spec. A duplicated
/// control id is a suite-load error NAMING BOTH flows, because silently
/// letting two flows share a join key would corrupt the audit coverage map.
/// Flows without a `control:` block are ignored. This is a SUITE-level
/// property: a standalone flow run sees one flow and cannot (need not) check
/// it, which is accepted by design.
pub fn check_control_ids<'a, I>(flows: I) -> Result<(), String>
where
    I: IntoIterator<Item = (&'a str, &'a FlowSpec)>,
{
    let mut seen: std::collections::BTreeMap<&str, &str> = std::collections::BTreeMap::new();
    for (path, spec) in flows {
        let Some(id) = spec.control_id() else {
            continue;
        };
        if let Some(first) = seen.insert(id, path) {
            return Err(format!(
                "control id `{id}` is declared by two flows in this suite: `{first}` and \
                 `{path}`; a control id is the join key across a suite's coverage map and \
                 must be unique"
            ));
        }
    }
    Ok(())
}

impl SuiteManifest {
    /// Load `suite.yaml` from `dir` if present; `Ok(None)` when there is
    /// none (a suite without a manifest runs exactly as before).
    pub fn load_from_dir(dir: &Path) -> Result<Option<Self>, SpecError> {
        let path = dir.join("suite.yaml");
        if !path.exists() {
            return Ok(None);
        }
        let yaml = std::fs::read_to_string(&path).map_err(|source| SpecError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Ok(Some(serde_yaml::from_str(&yaml)?))
    }

    /// Find the suite manifest governing a single spec: walk up from the
    /// spec's directory to the nearest `suite.yaml` (git-style; nearest
    /// wins). This is how `record` and single-spec `run` share the suite's
    /// env and data — a flow behaves the same alone as inside its suite.
    /// Returns the manifest plus the directory it was found in.
    /// Enforce `min_version:` against the running engine version. Pass
    /// `env!("CARGO_PKG_VERSION")`; a parameter keeps this unit-testable.
    pub fn check_min_version(&self, current: &str) -> Result<(), String> {
        let Some(min) = &self.min_version else {
            return Ok(());
        };
        let min_v = parse_version_triple(min)?;
        let cur_v = parse_version_triple(current)?;
        if cur_v < min_v {
            return Err(format!(
                "this suite needs flowproof >= {min}, but this is flowproof {current} — \
                 upgrade flowproof (or lower the suite's min_version)"
            ));
        }
        Ok(())
    }

    pub fn discover(spec: &Path) -> Result<Option<(Self, std::path::PathBuf)>, SpecError> {
        // Canonicalize so a bare `calc.flow.yaml` walks up from the real
        // directory, not the empty relative parent.
        let spec = spec.canonicalize().unwrap_or_else(|_| spec.to_path_buf());
        let mut dir = spec.parent();
        while let Some(d) = dir {
            if let Some(manifest) = Self::load_from_dir(d)? {
                return Ok(Some((manifest, d.to_path_buf())));
            }
            dir = d.parent();
        }
        Ok(None)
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
