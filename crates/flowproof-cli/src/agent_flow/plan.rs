//! What a spec asks of an agent run: the driver, the prompt, the mocks and the assertions.

use super::*;

/// The mocks a flow substitutes: a tool with a non-null `result:`. A
/// name-only entry (result defaults to null) is a declaration only, per
/// Fable - it validates `assert_tool_call` targets and its real result
/// passes through unsubstituted.
pub(super) fn mocks_of(spec: &FlowSpec) -> Mocks {
    spec.tools
        .iter()
        .filter(|t| !t.result.is_null())
        .map(|t| (t.name.clone(), t.result.clone()))
        .collect()
}

/// The prompt handed to the agent in one shot: every `prompt:` step and
/// every `conversation:` delivery's `user:` text, in order, joined by
/// newlines. Validation already guaranteed at least one exists.
///
/// Plain prompt flows retain their original joined text. Explicit
/// conversations use `drive_plan`, which replaces this value with the
/// first delivery at spawn and sends subsequent deliveries only on settle.
pub(super) fn prompt_of(spec: &FlowSpec) -> String {
    spec.steps
        .iter()
        .flat_map(|s| -> Box<dyn Iterator<Item = &str> + '_> {
            match s {
                SpecStep::Prompt { prompt } => Box::new(std::iter::once(prompt.as_str())),
                SpecStep::Conversation { conversation } => {
                    Box::new(conversation.iter().map(|d| d.user.as_str()))
                }
                _ => Box::new(std::iter::empty()),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The agent's own env, with `${VAR}` references resolved.
pub(super) fn agent_env(spec: &FlowSpec) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    if let Some(agent) = &spec.agent {
        for (key, value) in &agent.env {
            let resolved =
                flowproof_trace::secret::resolve_refs(value).map_err(|e| e.to_string())?;
            env.insert(key.clone(), resolved);
        }
    }
    Ok(env)
}

/// Which system under test a flow drives, resolved from the spec. A trace
/// records NEITHER of these - a cassette is driver-blind, so a recording made
/// through a `command:` replays through a `url:` and vice versa.
pub(super) enum Driver {
    /// A process flowproof starts, with the proxy on an ephemeral port.
    Command(String),
    /// An already-running service flowproof POSTs to, with the proxy bound to
    /// the fixed port the service already calls.
    Http {
        url: String,
        headers: BTreeMap<String, String>,
        proxy_port: u16,
    },
}

/// One delivery's own assertions, parsed once from its `DeliverySpec` the
/// same way `Plan`'s whole-trajectory fields are parsed from top-level
/// steps. Checked against just the turns that delivery produced - see
/// `check_delivery_assertions` (plan 12 / issue #375).
pub(super) struct DeliveryPlan {
    pub(super) user: String,
    pub(super) tool_calls: Vec<ToolCallExpectation>,
    pub(super) forbidden: Vec<ToolCallExpectation>,
    pub(super) reply_contains: Vec<String>,
}

/// Parse an agent `assert:` step's text: v1 supports only `reply contains
/// <text>` (or `reply is <text>`, an alias). Shared by whole-trajectory and
/// delivery-local assertion parsing so both give the identical error for an
/// unsupported form.
pub(super) fn parse_reply_contains(assert: &str) -> Result<String, String> {
    let trimmed = assert.trim();
    let rest = trimmed
        .strip_prefix("reply contains ")
        .or_else(|| trimmed.strip_prefix("reply is "));
    match rest {
        Some(text) => Ok(text.trim().to_string()),
        None => Err(format!(
            "an agent flow's `assert:` only supports `reply contains <text>` in v1; got \
             `{trimmed}`"
        )),
    }
}

/// Everything a phase needs pulled off the spec once.
pub(super) struct Plan {
    pub(super) driver: Driver,
    /// The process env (command driver): the injected proxy vars plus the
    /// spec's own, PROMPT_VAR among them. Unused by the http driver, which
    /// carries the prompt in the trigger body instead.
    pub(super) env: BTreeMap<String, String>,
    /// The joined prompt steps: the http trigger's POST body.
    pub(super) prompt: String,
    pub(super) mocks: Mocks,
    pub(super) strict: bool,
    pub(super) tool_calls: Vec<ToolCallExpectation>,
    pub(super) forbidden: Vec<ToolCallExpectation>,
    pub(super) reply_contains: Vec<String>,
    /// The resolved egress allow-set enforced on a `command:` driver (empty
    /// and unused for `url:`).
    pub(super) allow: AllowSet,
    /// The spec's `allow_egress` entries, kept UNRESOLVED for the trace's
    /// audit lane.
    pub(super) allow_unresolved: Vec<String>,
    /// Whether the flow carries an `assert_no_egress` step.
    pub(super) assert_no_egress: bool,
    /// Whether this flow ENGAGES egress containment: it declares an
    /// `allow_egress` set or asserts no egress. The PURE predicate (see
    /// [`engages_egress`]) that gates whether the command driver runs
    /// contained - identical in record and replay, so both install (or skip)
    /// the seccomp filter the same way.
    pub(super) engages_egress: bool,
    /// The kinds `assert_no_side_effect` steps forbid, in step order.
    pub(super) no_side_effects: Vec<String>,
    /// [`engages_observation`]: routes a Linux `command:` driver through
    /// the supervised path.
    pub(super) observes: bool,
    /// The `assert_no_secret_leak` steps, each naming one or more `${VAR}`
    /// selectors and its 1-based position in the flow's `steps:` (for the
    /// failure message). Only the variable NAMES travel here - never a value.
    /// The shared type web and api flows also build their scan from.
    pub(super) secret_leaks: Vec<flowproof_trace::secret_scan::LeakAssertion>,
    /// Every delivery from every `conversation:` step, in encounter order,
    /// with its own assertions parsed. Empty for a flow with no
    /// `conversation:` step - today's single-delivery flows are unaffected.
    pub(super) deliveries: Vec<DeliveryPlan>,
}

impl Plan {
    /// The port the proxy binds: the fixed `proxy_port` for an http driver,
    /// ephemeral (`0`) for a process.
    pub(super) fn proxy_port(&self) -> u16 {
        match &self.driver {
            Driver::Http { proxy_port, .. } => *proxy_port,
            Driver::Command(_) => 0,
        }
    }

    /// The hint appended to a reproduction failure when the driver is http:
    /// the usual reason a service made zero (or too few) model calls is that
    /// it is not pointed at the proxy. `None` for a process driver.
    pub(super) fn http_hint(&self) -> Option<String> {
        match &self.driver {
            Driver::Http { proxy_port, .. } => Some(format!(
                "is the service pointed at http://127.0.0.1:{proxy_port}/v1?"
            )),
            Driver::Command(_) => None,
        }
    }

    /// Trigger the system under test against an already-started proxy. A
    /// `command:` driver runs CONTAINED only when the flow ENGAGES egress
    /// (`allow_egress` or `assert_no_egress`); this is opt-in, so the common
    /// path installs no seccomp filter. The gating predicate is pure and
    /// identical in record and replay, so both make the same choice. A `url:`
    /// service flowproof did not start is never contained.
    pub(super) fn drive(&self, proxy: &AgentProxy) -> Result<AgentRun, String> {
        match &self.driver {
            Driver::Command(command) if self.engages_egress => run_against_contained(
                proxy,
                command,
                &self.env,
                AGENT_TIMEOUT,
                &self.allow,
                /* egress_engaged: */ true,
            )
            .map_err(|e| e.to_string()),
            // Observation-only supervision, Linux-gated BY CONSTRUCTION
            // (seccomp exists nowhere else): elsewhere the flow takes the
            // plain path below and the assertion fails "cannot certify".
            Driver::Command(command) if cfg!(target_os = "linux") && self.observes => {
                run_against_contained(
                    proxy,
                    command,
                    &self.env,
                    AGENT_TIMEOUT,
                    &AllowSet::allow_all(),
                    /* egress_engaged: */ false,
                )
                .map_err(|e| e.to_string())
            }
            Driver::Command(command) => {
                run_against(proxy, command, &self.env, AGENT_TIMEOUT).map_err(|e| e.to_string())
            }
            Driver::Http { url, headers, .. } => {
                run_http(proxy, url, headers, &self.prompt, AGENT_TIMEOUT)
                    .map_err(|e| e.to_string())
            }
        }
    }
}

/// Append the http driver's hint to a reproduction/progress failure, so a
/// mispointed service tells the author where to point it. A no-op for a
/// process driver.
pub(super) fn with_http_hint(message: String, plan: &Plan) -> String {
    match plan.http_hint() {
        Some(hint) => format!("{message}\n{hint}"),
        None => message,
    }
}

pub(super) fn plan(spec: &FlowSpec) -> Result<Plan, String> {
    let agent = spec
        .agent
        .as_ref()
        .ok_or("an app: agent flow needs an agent: block")?;
    let prompt = prompt_of(spec);
    let mut env = agent_env(spec)?;
    env.insert(PROMPT_VAR.to_string(), prompt.clone());

    // The driver: exactly one of command/url (the spec validator already
    // guaranteed the choice). `${VAR}` refs in the command, url, and header
    // values resolve here, at execution, and are never stored.
    let driver = match (&agent.command, &agent.url) {
        (Some(command), _) => Driver::Command(
            flowproof_trace::secret::resolve_refs(command).map_err(|e| e.to_string())?,
        ),
        (None, Some(url)) => {
            let proxy_port = agent.proxy_port.ok_or(
                "agent.url needs a proxy_port: the running service must already point its \
                 model calls at that local port",
            )?;
            let url = flowproof_trace::secret::resolve_refs(url).map_err(|e| e.to_string())?;
            let mut headers = BTreeMap::new();
            for (name, value) in &agent.headers {
                let resolved =
                    flowproof_trace::secret::resolve_refs(value).map_err(|e| e.to_string())?;
                headers.insert(name.clone(), resolved);
            }
            Driver::Http {
                url,
                headers,
                proxy_port,
            }
        }
        (None, None) => {
            return Err("an app: agent flow needs an agent.command or an agent.url".into())
        }
    };

    // The egress allow-set: the CURRENT spec's `allow_egress`, `${VAR}` refs
    // resolved at execution and DNS names pinned to their IP set once. The
    // UNRESOLVED text is kept for the trace's audit lane. `url:` flows reject
    // `allow_egress` at validation, so this is only ever non-empty for a
    // `command:` driver.
    let allow_unresolved = spec
        .agent
        .as_ref()
        .map(|a| a.allow_egress.clone())
        .unwrap_or_default();
    let mut resolved_allow = Vec::new();
    for entry in &allow_unresolved {
        resolved_allow
            .push(flowproof_trace::secret::resolve_refs(entry).map_err(|e| e.to_string())?);
    }
    // The set keeps each entry's UNRESOLVED spelling beside its resolved
    // form, so an observed destination a `${VAR}` entry admits is recorded
    // by spelling - the value never reaches the trace.
    let spelled: Vec<(&str, &str)> = (allow_unresolved.iter().map(String::as_str))
        .zip(resolved_allow.iter().map(String::as_str))
        .collect();
    let allow = AllowSet::resolve_spelled(&spelled)?;
    let assert_no_egress = spec
        .steps
        .iter()
        .any(|s| matches!(s, SpecStep::AssertNoEgress));

    let mut tool_calls = Vec::new();
    let mut forbidden = Vec::new();
    let mut reply_contains = Vec::new();
    let mut deliveries = Vec::new();
    let mut no_side_effects = Vec::new();
    // The secret-leak assertions come from the shared spec accessor, the same
    // source web and api flows build their scan from.
    let secret_leaks = spec.secret_leak_assertions();
    for step in spec.steps.iter() {
        match step {
            SpecStep::AssertToolCall { assert_tool_call } => {
                tool_calls.push(parse_expectation(assert_tool_call)?);
            }
            SpecStep::AssertNoToolCall {
                assert_no_tool_call,
            } => {
                forbidden.push(parse_expectation(assert_no_tool_call)?);
            }
            SpecStep::AssertNoSideEffect {
                assert_no_side_effect,
            } => no_side_effects.push(assert_no_side_effect.clone()),
            SpecStep::Assert { assert } => {
                reply_contains.push(parse_reply_contains(assert)?);
            }
            SpecStep::Conversation { conversation } => {
                for delivery in conversation {
                    deliveries.push(DeliveryPlan {
                        user: delivery.user.clone(),
                        tool_calls: delivery
                            .assert_tool_call
                            .as_deref()
                            .map(parse_expectation)
                            .transpose()?
                            .into_iter()
                            .collect(),
                        forbidden: delivery
                            .assert_no_tool_call
                            .as_deref()
                            .map(parse_expectation)
                            .transpose()?
                            .into_iter()
                            .collect(),
                        reply_contains: delivery
                            .assert
                            .as_deref()
                            .map(parse_reply_contains)
                            .transpose()?
                            .into_iter()
                            .collect(),
                    });
                }
            }
            _ => {}
        }
    }

    let has_placeholder = spec
        .steps
        .iter()
        .any(|s| matches!(s, SpecStep::ConversationPlaceholder));
    let has_conversation = has_placeholder || !deliveries.is_empty();
    if has_conversation
        && spec
            .steps
            .iter()
            .any(|s| matches!(s, SpecStep::Prompt { .. }))
    {
        return Err("conversation steps cannot be mixed with top-level prompt steps; put each prompt in its own delivery".into());
    }
    if has_placeholder && !deliveries.is_empty() {
        return Err(
            "an interactive conversation cannot be mixed with predefined deliveries".into(),
        );
    }
    if has_conversation && (engages_egress(spec) || engages_observation(spec)) {
        return Err("conversations do not yet support egress containment or side-effect observation; refusing to start an unprotected process".into());
    }

    Ok(Plan {
        driver,
        env,
        prompt,
        mocks: mocks_of(spec),
        strict: spec.strict,
        tool_calls,
        forbidden,
        reply_contains,
        deliveries,
        allow,
        allow_unresolved,
        assert_no_egress,
        engages_egress: engages_egress(spec),
        no_side_effects,
        observes: engages_observation(spec),
        secret_leaks,
    })
}

pub(super) fn parse_expectation(text: &str) -> Result<ToolCallExpectation, String> {
    flowproof_agent::agent_steps::parse(text).map_err(|e| e.to_string())
}

// These tests live in `tests/unit/agent_flow/plan.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/agent_flow/plan.rs"]
mod tests;
