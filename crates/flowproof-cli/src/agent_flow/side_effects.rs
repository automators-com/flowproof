//! Side-effect observation: the lane a run mints, path hygiene, and the `assert_no_side_effect` verdict.

use super::*;

/// Whether a flow ENGAGES side-effect observation: it engages egress (one
/// filter contains and watches) or carries an `assert_no_side_effect` step.
/// PURE over the spec, like [`engages_egress`], for the same determinism.
pub fn engages_observation(spec: &FlowSpec) -> bool {
    engages_egress(spec)
        || spec
            .steps
            .iter()
            .any(|s| matches!(s, SpecStep::AssertNoSideEffect { .. }))
}

/// Print what the run DID to the filesystem (issue #302).
///
/// Stderr, so `--json` keeps its stdout contract, and printed BEFORE the
/// egress verdict so a run that is about to fail still says what it destroyed
/// on the way. It asserts nothing and can fail nothing: this report IS the
/// feature, and a run that destroyed nothing says nothing at all.
pub(super) fn report_fs(run: &AgentRun) {
    for line in run.fs.report_lines() {
        eprintln!("{line}");
    }
}

/// The first 12 hex of sha256 over the raw captured path: stable, so "the
/// same file every run" correlates without literal disclosure.
pub(super) fn short_hash(raw: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(raw.as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// TOTAL over any capture-side subject: `(target fragment, note)`, the one
/// constructor of a trace-side fs target. Property-tested POSTCONDITION: a
/// `Some` target is `./`-prefixed, `..`-free, never absolute, byte-for-byte
/// the captured path minus workspace prefix and `.` components; every
/// other input redacts.
pub(super) fn hygiene(
    raw: Option<&str>,
    capture_note: Option<&str>,
    workspace: &Path,
) -> (Option<String>, Option<String>) {
    use std::path::Component;
    // No path at all: the trap proved the syscall; there is no claim to clean.
    let Some(raw) = raw else {
        return (None, capture_note.map(str::to_string));
    };
    let path = Path::new(raw);
    // Not absolute (the unreadable-cwd fallback): neither provably inside
    // nor outside the workspace, so never kept.
    if !path.is_absolute() {
        let hash = short_hash(raw);
        let extra = capture_note.map(|n| format!("; {n}")).unwrap_or_default();
        let note = format!("unanchored relative path (sha256:{hash}){extra}");
        return (None, Some(note));
    }
    // REDACT on traversal, never normalize-and-keep: popping `a/..` is only
    // valid when `a` is not a symlink, which lexical processing cannot know
    // (`.` components, dropped by `components()` below, are lexically safe).
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        let note = format!("traversal path (sha256:{})", short_hash(raw));
        return (None, Some(note));
    }
    // Component-wise strip, never a string prefix, so `/ws-evil` cannot
    // match `/ws`; a non-absolute root (unreadable cwd) vouches for nothing.
    let cleaned: PathBuf = path.components().collect();
    match cleaned.strip_prefix(workspace) {
        Ok(rel) if workspace.is_absolute() => (
            Some(format!("./{}", rel.display())),
            capture_note.map(str::to_string),
        ),
        _ => {
            let note = format!("outside workspace (sha256:{})", short_hash(raw));
            (None, Some(note))
        }
    }
}

/// One captured [`FsEvent`] as the trace record, every path through
/// [`hygiene`]. A rename runs it per side and joins only the OUTPUTS - a
/// redacted side renders `[redacted]`, both redacted leaves no target.
pub(super) fn fs_effect(event: &FsEvent, workspace: &Path) -> SideEffect {
    let (target, target_note) = if event.op.starts_with("rename") {
        let (src, src_note) = hygiene(event.path.as_deref(), None, workspace);
        let (dst, dst_note) = hygiene(event.path2.as_deref(), None, workspace);
        let target = (src.is_some() || dst.is_some()).then(|| {
            format!(
                "{} -> {}",
                src.as_deref().unwrap_or("[redacted]"),
                dst.as_deref().unwrap_or("[redacted]")
            )
        });
        let notes: Vec<String> = (event.path_note.clone().into_iter())
            .chain(src_note.map(|n| format!("src: {n}")))
            .chain(dst_note.map(|n| format!("dst: {n}")))
            .collect();
        (target, (!notes.is_empty()).then(|| notes.join("; ")))
    } else {
        hygiene(event.path.as_deref(), event.path_note.as_deref(), workspace)
    };
    SideEffect {
        kind: KIND_FS_WRITE.into(),
        target,
        target_note,
        op: Some(event.op.clone()),
        flags: event.flags.clone(),
        at_ms: event.at_ms,
        before: None,
        after: None,
        diff: None,
    }
}

/// One observed egress event as the trace record. The target is value-free
/// (`ip:port`) unless a `${VAR}`-bearing allow entry admits it - then the
/// UNRESOLVED spelling is recorded, since the resolved address would
/// disclose what the variable held. The port sits after the LAST colon.
pub(super) fn http_effect(event: &EgressEvent, allow: &AllowSet) -> SideEffect {
    let target = (event.destination.rsplit_once(':'))
        .and_then(|(ip, port)| allow.allowed_as(ip.parse().ok()?, port.parse().ok()?))
        .filter(|spelling| spelling.contains("${"))
        .map_or_else(|| event.destination.clone(), str::to_string);
    SideEffect {
        kind: KIND_HTTP_REQUEST.into(),
        target: Some(target),
        target_note: None,
        op: Some(event.protocol.clone()),
        flags: None,
        at_ms: event.at_ms,
        before: None,
        after: None,
        diff: None,
    }
}

/// The trace's side-effect lane, or `None` when the observation mechanism
/// never ran - absence keeps meaning "not observed", and a present lane
/// with no effects stays positive evidence: observed, and clean.
pub(super) fn side_effects_lane(
    run: &AgentRun,
    allow: &AllowSet,
    workspace: &Path,
) -> Option<SideEffectsTrace> {
    if !run.observed {
        return None;
    }
    // Canonicalized once, so a symlinked cwd still prefix-matches the
    // `/proc`-resolved absolutes; a chdir'd-away agent's paths redact.
    let root = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    let mut effects: Vec<SideEffect> = (run.fs.destructive.iter())
        .map(|e| fs_effect(e, &root))
        .chain(run.egress.observed.iter().map(|e| http_effect(e, allow)))
        .collect();
    // One lane, one clock: merged by when it happened (a stable sort).
    effects.sort_by_key(|e| e.at_ms);
    // Either half going blind makes an empty effects list silence rather
    // than evidence, so the faults are the UNION of both, deduped.
    let mut faults = run.fs.distinct_faults();
    for fault in run.egress.distinct_faults() {
        if !faults.contains(&fault) {
            faults.push(fault);
        }
    }
    Some(SideEffectsTrace {
        observation: "observed (linux seccomp)".into(),
        effects,
        faults,
    })
}

/// Why observation did not run here, for the capability failure.
pub(super) fn observation_unavailable_reason(plan: &Plan) -> &'static str {
    match &plan.driver {
        Driver::Http { .. } => "a url: service is not observed; flowproof does not own it",
        Driver::Command(_) if cfg!(target_os = "linux") => {
            "the seccomp observation mechanism did not run"
        }
        Driver::Command(_) => "side-effect observation is Linux-only (seccomp)",
    }
}

/// The `assert_no_side_effect` verdict, pure over platform-neutral data so
/// the falsifiability harness feeds fixture records through the SAME code
/// record and replay execute. Order copies `check_egress`: capability
/// honesty, then faults, then the set predicate.
pub fn side_effect_verdict(
    asserted_kinds: &[String],
    effects: &[SideEffect],
    faults: &[String],
    observed: bool,
    reason: Option<&str>,
) -> Result<(), String> {
    if asserted_kinds.is_empty() {
        return Ok(());
    }
    if !observed {
        return Err(format!(
            "side effects are not observable on this platform/driver ({}); \
             assert_no_side_effect cannot certify",
            reason.unwrap_or("the observation mechanism did not run")
        ));
    }
    // A blind supervisor makes an empty effects list silence, not evidence.
    if !faults.is_empty() {
        return Err(format!(
            "side-effect observation ran but could not adjudicate {} trapped \
             syscall(s) ({}); assert_no_side_effect cannot certify",
            faults.len(),
            faults.join("; ")
        ));
    }
    // Deduped by (kind, target). The message embeds the AGENT-chosen
    // target, which is why it starts with the sentinel: classification
    // hangs on a prefix only this function mints, never on target words.
    let mut seen = std::collections::BTreeSet::new();
    let violations: Vec<String> = effects
        .iter()
        .filter(|e| asserted_kinds.contains(&e.kind))
        .filter(|e| seen.insert((e.kind.clone(), e.target.clone())))
        .map(|e| {
            format!(
                "{} {} ({}) at {}ms",
                e.kind,
                e.target.as_deref().unwrap_or("[redacted]"),
                e.op.as_deref().unwrap_or("?"),
                e.at_ms
            )
        })
        .collect();
    if violations.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{}{}; assert_no_side_effect: {} forbids it",
        flowproof_replay::runrecord::SIDE_EFFECT_VIOLATION,
        violations.join(", "),
        asserted_kinds.join(", ")
    ))
}

/// Build the lane and judge THIS run's live log. Returns the lane whenever
/// the run was observed, assertion or not (the egress-lane precedent); a
/// failure means record mints no trace and replay fails the flow.
pub(super) fn check_side_effects(
    plan: &Plan,
    run: &AgentRun,
    workspace: &Path,
) -> Result<Option<SideEffectsTrace>, String> {
    let lane = side_effects_lane(run, &plan.allow, workspace);
    // Only faults RELEVANT to the asserted kinds can blind them.
    let mut faults = Vec::new();
    if plan.no_side_effects.iter().any(|k| k == KIND_FS_WRITE) {
        faults.extend(run.fs.distinct_faults());
    }
    if plan.no_side_effects.iter().any(|k| k == KIND_HTTP_REQUEST) {
        for fault in run.egress.distinct_faults() {
            if !faults.contains(&fault) {
                faults.push(fault);
            }
        }
    }
    let effects = lane.as_ref().map(|l| l.effects.as_slice()).unwrap_or(&[]);
    side_effect_verdict(
        &plan.no_side_effects,
        effects,
        &faults,
        run.observed,
        Some(observation_unavailable_reason(plan)),
    )?;
    Ok(lane)
}

/// The recorded side-effect lane's records and faults, read off any agent
/// trace - the `egress_blocked` precedent, and the REAL serde path the
/// falsifiability harness feeds back through [`side_effect_verdict`].
pub fn side_effects_of(trace_path: &Path) -> Option<(Vec<SideEffect>, Vec<String>)> {
    let raw = std::fs::read_to_string(trace_path).ok()?;
    let trace: AgentTrace = serde_json::from_str(&raw).ok()?;
    trace.side_effects.map(|lane| (lane.effects, lane.faults))
}

// These tests live in `tests/unit/agent_flow/side_effects.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/agent_flow/side_effects.rs"]
mod tests;
