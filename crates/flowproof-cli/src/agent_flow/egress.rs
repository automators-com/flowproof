//! Egress containment: whether a flow engages it, the tier a run achieved, and the `assert_no_egress` verdict.

use super::*;

/// Whether a flow ENGAGES egress containment: it declares an `allow_egress`
/// set OR carries an `assert_no_egress` step. A PURE function of the spec, so
/// record and replay make the identical containment choice (a determinism
/// requirement) and so the SAME predicate drives both the containment decision
/// in [`Plan::drive`] and the tier reported by [`containment`]. When this is
/// false, no seccomp filter is installed and no containment tier is claimed;
/// `assert_no_egress` forces it true, which is exactly the certification.
pub fn engages_egress(spec: &FlowSpec) -> bool {
    let declares_allow = spec
        .agent
        .as_ref()
        .is_some_and(|a| !a.allow_egress.is_empty());
    let asserts_no_egress = spec
        .steps
        .iter()
        .any(|s| matches!(s, SpecStep::AssertNoEgress));
    declares_allow || asserts_no_egress
}

/// The egress destinations containment DENIED during the recorded run, read
/// from the trace's egress lane as value-free `destination (protocol)`
/// descriptors. Empty for a flow with no egress lane, an unreadable trace, or
/// a run that attempted no undeclared egress - so it is safe to call on any
/// agent trace. Feeds the run record's `evidence.blocked`.
pub fn egress_blocked(trace_path: &Path) -> Vec<String> {
    let Ok(raw) = std::fs::read_to_string(trace_path) else {
        return Vec::new();
    };
    let Ok(trace) = serde_json::from_str::<AgentTrace>(&raw) else {
        return Vec::new();
    };
    trace
        .egress
        .map(|e| {
            e.blocked
                .iter()
                .map(|ev| format!("{} ({})", ev.destination, ev.protocol))
                .collect()
        })
        .unwrap_or_default()
}

/// The containment tier a flow's run achieves, on this platform. Pure and
/// cheap (a kernel probe on Linux); computed both here, to print the report's
/// tier line, and inside record/replay, to gate `assert_no_egress` and build
/// the trace's egress lane. Containment is OPT-IN: a flow that does not engage
/// egress installs no filter and claims no tier.
pub fn containment(spec: &FlowSpec) -> Containment {
    if !engages_egress(spec) {
        // An observation-only Linux `command:` flow WILL run supervised, so
        // the prediction says what the run will: observed, not contained -
        // never `enforced` for a wildcard policy nobody declared.
        let command = spec.agent.as_ref().is_some_and(|a| a.command.is_some());
        if cfg!(target_os = "linux") && command && engages_observation(spec) {
            return Containment::observation_only();
        }
        return Containment::not_engaged();
    }
    match spec.agent.as_ref() {
        // A service flowproof did not start cannot be contained.
        Some(agent) if agent.url.is_some() => Containment::url_flow(),
        // A process flowproof starts: what this platform/kernel can enforce.
        _ => Containment::command_flow(),
    }
}

/// Check the run's egress against the flow's policy. Returns the trace's
/// egress lane to store (record) or discard (replay). Fails - so record mints
/// no trace and replay fails the flow - when `assert_no_egress` cannot be
/// certified or was violated.
/// The tier to REPORT: what the run ACHIEVED where it decided one, and the
/// pre-run prediction only where it did not.
///
/// One definition, used by the certification path and the reporting path
/// alike. Them disagreeing is the failure mode worth designing out: a report
/// that says "not contained" over a run `assert_no_egress` certified would
/// leave an auditor with two artifacts describing the same run differently,
/// and no way to tell which one is lying.
pub fn achieved_tier(run: &AgentRun, spec_tier: &Containment) -> Containment {
    run.containment.clone().unwrap_or_else(|| spec_tier.clone())
}

pub(super) fn check_egress(
    plan: &Plan,
    run: &AgentRun,
    spec_tier: &Containment,
) -> Result<Option<EgressTrace>, String> {
    // The RUN's tier wins where the run determined one. `spec_tier` is a
    // probe: it says what this host COULD enforce, taken before anything
    // started. On Linux the two agree by construction. Elsewhere a run can
    // fail to become contained after the probe said yes, and certifying on
    // the probe's optimism would be the false green of #300 and #301 arriving
    // by prediction rather than by silence.
    let containment = &achieved_tier(run, spec_tier);
    // `assert_no_egress` is a CAPABILITY claim: it can only certify where
    // containment is actually enforced. There is no bypass flag.
    if plan.assert_no_egress && !containment.is_enforced() {
        return Err(format!(
            "egress containment is not enforced on this platform/driver ({}); \
             assert_no_egress cannot certify",
            containment.reason().unwrap_or("not contained")
        ));
    }
    // A supervisor FAULT means the filter was installed and then could not do
    // its job: `process_vm_readv` or `pidfd_getfd` was refused, so trapped
    // syscalls were denied without ever being adjudicated. Nothing reached the
    // network, but nothing was observed either - so the emptiness of
    // `blocked` below proves nothing, and certifying on it would be a false
    // green of exactly the kind CHARTER §5 ranks first.
    //
    // Checked BEFORE the set predicate, because the set predicate is the
    // thing a fault invalidates.
    let faults = run.egress.distinct_faults();
    if plan.assert_no_egress && !faults.is_empty() {
        return Err(format!(
            "egress containment was installed but could not adjudicate {} trapped \
             syscall(s) ({}); the run is not contained and assert_no_egress cannot \
             certify",
            run.egress.faults.len(),
            faults.join("; ")
        ));
    }

    // The verdict is the SET predicate: the set of undeclared destinations
    // attempted is empty (deduped by destination, so retry-count variance is
    // irrelevant).
    let undeclared = run.egress.undeclared_destinations();
    if plan.assert_no_egress && !undeclared.is_empty() {
        return Err(egress_failure_message(&undeclared));
    }

    // The audit lane is written only when the feature is engaged, so a flow
    // that never touches egress serializes byte-identical to today. This is
    // the SAME pure predicate that gated containment (`plan.engages_egress`);
    // `run.egress.blocked` can only be non-empty when it was already true, so
    // the two decisions never disagree. Observation-only supervision keeps
    // the claim: allow-all reaches no denied branch, so `blocked` stays
    // empty and no egress lane is minted for a flow that engaged none.
    let engaged = plan.engages_egress || !run.egress.blocked.is_empty();
    if !engaged {
        return Ok(None);
    }
    Ok(Some(EgressTrace {
        containment: containment_tag(containment),
        allowed: plan.allow_unresolved.clone(),
        blocked: run.egress.blocked.clone(),
    }))
}

/// The warning a run earns by declaring an allow-list nothing will enforce.
///
/// `allow_egress` without `assert_no_egress` is the quiet case: the flow says
/// which destinations the agent may reach, the platform cannot enforce that,
/// and the run passes anyway having reached whatever it liked. Nothing here is
/// a bug - `assert_no_egress` is the certification claim and this flow makes
/// none - but declaring an allow-list IS a statement of intent, and silently
/// not enforcing it is the gap most likely to be discovered late.
///
/// So it warns rather than failing: turning it into an error would break every
/// existing macOS and Windows flow that passes today, and the flow never
/// claimed certification. The tier line is already printed on every agent run,
/// but a tier line on a green build is not something anyone reads.
///
/// Returns `None` when there is nothing to say: containment is enforced, the
/// flow declares no allow-list, or it carries `assert_no_egress` and has
/// therefore already been failed outright by [`check_egress`].
pub(super) fn egress_warning(plan: &Plan, containment: &Containment) -> Option<String> {
    if containment.is_enforced() || plan.assert_no_egress || plan.allow_unresolved.is_empty() {
        return None;
    }
    Some(format!(
        "warning: this flow declares allow_egress ({}) but egress containment is \
         not enforced here ({}), so the allow-list was NOT applied and the agent \
         could reach any destination. Add assert_no_egress to make this a hard \
         failure instead of a warning.",
        plan.allow_unresolved.join(", "),
        containment.reason().unwrap_or("not contained"),
    ))
}

/// The short containment tag stored in the trace lane (the parenthetical of
/// the report line): `enforced (linux seccomp)` or `not contained (<reason>)`.
/// The run record stores the SAME string, so the trace and the artifact an
/// auditor reads cannot describe the run differently.
pub fn containment_tag(containment: &Containment) -> String {
    containment
        .report_line()
        .strip_prefix("egress containment: ")
        .unwrap_or("")
        .to_string()
}

/// The failure naming the undeclared destinations, e.g.
/// `undeclared egress attempted: 198.51.100.9:443 (tcp), 203.0.113.9:53 (udp);
/// declare it in agent.allow_egress or remove it from the agent`.
pub(super) fn egress_failure_message(undeclared: &[EgressEvent]) -> String {
    let list = undeclared
        .iter()
        .map(|e| format!("{} ({})", e.destination, e.protocol))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "undeclared egress attempted: {list}; declare it in agent.allow_egress or remove it \
         from the agent"
    )
}

// These tests live in `tests/unit/agent_flow/egress.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/agent_flow/egress.rs"]
mod tests;
