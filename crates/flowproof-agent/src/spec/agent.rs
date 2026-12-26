//! The `app: agent` surface: the agent, tool-mock and MCP server blocks, and the checks on them.

use super::*;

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
    pub(super) fn validate_agent(&self) -> Result<(), SpecError> {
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
}
