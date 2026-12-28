//! Unit tests for `src/agent_flow/egress.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;
use crate::agent_flow::tests::*;

// ---- egress containment verdict (cross-platform) ----

/// Filesystem observation OBSERVES; it does not judge.
///
/// This feature adds no assertion and no spec surface, so a run that
/// deleted the customer still passes every check there is - the
/// destruction appears in the report and nowhere else. Pinned because the
/// obvious "improvement" is to fail on it, and failing on a CONTINUE-based
/// observation is how this becomes a containment claim with a TOCTOU hole.
#[test]
fn a_destructive_run_is_reported_and_still_passes() {
    let mut run = egress_run(vec![]);
    run.fs.destructive.push(flowproof_adapters::FsEvent {
        op: "unlinkat".into(),
        path: Some("/home/u/prod.db".into()),
        path2: None,
        path_note: None,
        flags: None,
        at_ms: 12,
    });
    let plan = egress_plan(true, vec![]);
    check_egress(&plan, &run, &Containment::Enforced).expect("observation is not a verdict");
    let lines = run.fs.report_lines();
    assert!(
        lines.iter().any(|l| l.contains("/home/u/prod.db")),
        "the report has to name what was destroyed: {lines:?}"
    );
}

/// The REPORT follows the run, not the probe.
///
/// `check_egress` already certified on this rule. The report line did not,
/// so a Windows run that WAS contained printed "not contained" on stdout
/// and in `--json`, beside a trace lane that said the opposite. Two
/// artifacts describing one run differently is worse than either being
/// wrong alone: an auditor has no way to tell which one is lying.
#[test]
fn the_reported_tier_is_the_one_the_run_achieved() {
    let mut run = egress_run(vec![]);
    run.containment = Some(Containment::Enforced);
    let predicted = Containment::NotContained("this host cannot enforce".into());
    assert_eq!(achieved_tier(&run, &predicted), Containment::Enforced);
}

/// And the other direction, which is NOT implied by the one above: where
/// the run decided no tier - a `url:` service, a flow engaging no egress,
/// a platform with no mechanism - the prediction stands. A run that
/// determined nothing must not be read as one that achieved nothing
/// either; those are different sentences.
#[test]
fn a_run_that_decided_no_tier_reports_the_prediction() {
    let run = egress_run(vec![]);
    let predicted = Containment::NotContained("a service flowproof did not start".into());
    assert_eq!(achieved_tier(&run, &predicted), predicted);
}

/// `assert_no_egress` is a CAPABILITY claim: on any tier that is not
/// enforced it fails outright, with no bypass, rather than passing
/// vacuously.
#[test]
fn assert_no_egress_is_a_capability_error_when_not_enforced() {
    let plan = egress_plan(true, vec![]);
    let run = egress_run(vec![]);
    let err = check_egress(&plan, &run, &Containment::url_flow())
        .expect_err("cannot certify when not enforced");
    assert!(err.contains("assert_no_egress cannot certify"), "{err}");
    assert!(err.contains("not enforced"), "{err}");

    // A non-enforced kernel is the same story.
    let not = Containment::NotContained("kernel lacks seccomp user-notification".into());
    let err = check_egress(&plan, &run, &not).expect_err("cannot certify");
    assert!(err.contains("cannot certify"), "{err}");
}

/// A declared allow-list that nothing enforces is the quiet gap: the run
/// passes, having reached whatever it liked, and only a tier line on a
/// green build says otherwise. It now says so in words.
#[test]
fn a_declared_allow_list_nobody_enforces_warns() {
    let plan = egress_plan(false, vec!["api.acme.internal:443".into()]);
    let not = Containment::NotContained("egress containment is Linux-only".into());

    let warning = egress_warning(&plan, &not).expect("an unenforced allow-list warns");
    // It names what was declared, why it did not apply, and the fix.
    assert!(warning.contains("api.acme.internal:443"), "{warning}");
    assert!(warning.contains("NOT applied"), "{warning}");
    assert!(warning.contains("Linux-only"), "{warning}");
    assert!(warning.contains("assert_no_egress"), "{warning}");

    // And it is only a warning: the run still passes, because this flow
    // never claimed certification.
    let run = egress_run(vec![]);
    check_egress(&plan, &run, &not).expect("a warning is not a failure");
}

/// The three cases with nothing to say. A warning that fires when it
/// should not is the same defect as one that never fires: people stop
/// reading it.
#[test]
fn nothing_to_warn_about_stays_quiet() {
    let not = Containment::NotContained("egress containment is Linux-only".into());

    // Enforced: the allow-list was applied, so there is no gap.
    let declared = egress_plan(false, vec!["api.acme.internal:443".into()]);
    assert!(egress_warning(&declared, &Containment::Enforced).is_none());

    // No allow-list declared: nothing was promised.
    let bare = egress_plan(false, vec![]);
    assert!(egress_warning(&bare, &not).is_none());

    // assert_no_egress present: check_egress already fails this outright,
    // so a warning beside a hard error would only add noise.
    let asserting = egress_plan(true, vec!["api.acme.internal:443".into()]);
    assert!(egress_warning(&asserting, &not).is_none());
    check_egress(&asserting, &egress_run(vec![]), &not).expect_err("still a capability error");
}

/// A run that KNOWS it was not contained overrides a probe that said it
/// could be.
///
/// This is the shape Windows produces and Linux cannot: the probe passes,
/// then one of several later steps fails, and the run ends up uncontained
/// on a host that was perfectly capable. Certifying on the probe's
/// optimism would be #300 and #301 arriving by prediction rather than by
/// silence - a tier that describes the machine instead of the run.
#[test]
fn the_runs_own_tier_beats_an_optimistic_probe() {
    let plan = egress_plan(true, vec![]);
    let mut run = egress_run(vec![]);
    run.containment = Some(Containment::NotContained(
        "installing the filters: FwpmFilterAdd0 failed".into(),
    ));

    // The spec-level probe is as optimistic as it gets.
    let err = check_egress(&plan, &run, &Containment::Enforced)
        .expect_err("the run knows better than the probe");
    assert!(err.contains("cannot certify"), "{err}");
    assert!(err.contains("FwpmFilterAdd0"), "the reason survives: {err}");
    assert!(
        flowproof_replay::runrecord::is_capability_error(&err),
        "could-not-check, not a control that failed: {err}"
    );
}

/// And the reverse: with no tier of its own, the run defers to the spec.
/// Every uncontained path leaves it `None`, so this is the common case and
/// must not have changed.
#[test]
fn a_run_without_a_tier_defers_to_the_spec() {
    let plan = egress_plan(true, vec![]);
    let run = egress_run(vec![]);
    assert!(run.containment.is_none());

    check_egress(&plan, &run, &Containment::Enforced).expect("certifies on the spec tier");
    let err = check_egress(&plan, &run, &Containment::url_flow())
        .expect_err("and fails on the spec tier too");
    assert!(err.contains("cannot certify"), "{err}");
}

/// The false green from #300, pinned.
///
/// A supervisor that cannot read child memory denies every trapped
/// syscall and records NOTHING, so `blocked` is empty and the old
/// emptiness test passed while the run was never actually adjudicated.
/// The tier still says `Enforced`, because the filter really was
/// installed - that is what made it silent.
///
/// The predicate is no longer "we saw nothing bad"; it is "we saw
/// nothing bad AND we were able to look".
#[test]
fn a_faulted_supervisor_cannot_certify_even_with_an_empty_blocked_list() {
    let plan = egress_plan(true, vec![]);
    let run = egress_run_with(
        vec![],
        vec!["connect: process_vm_readv: Operation not permitted".into()],
    );

    // The tier is Enforced: the filter installed fine, then went blind.
    let err = check_egress(&plan, &run, &Containment::Enforced)
        .expect_err("a blind supervisor must not certify");

    assert!(err.contains("cannot certify"), "{err}");
    assert!(err.contains("could not adjudicate"), "{err}");
    // The operator learns WHICH mechanism was refused, not just that
    // something went wrong.
    assert!(err.contains("process_vm_readv"), "{err}");
    // And it classifies as capability-error, never as a control that
    // failed: we could not check, which is not the same as "it broke".
    assert!(
        flowproof_replay::runrecord::is_capability_error(&err),
        "must be capability-error, got: {err}"
    );
}

/// The same run with no faults still passes. The guard has to be
/// falsifiable in both directions: a fault-check wired to fire
/// unconditionally would satisfy the test above and quietly make every
/// contained run a capability error.
#[test]
fn a_healthy_supervisor_with_nothing_blocked_still_passes() {
    let plan = egress_plan(true, vec![]);
    let run = egress_run_with(vec![], vec![]);
    let lane =
        check_egress(&plan, &run, &Containment::Enforced).expect("a clean contained run certifies");
    let lane = lane.expect("engaged, so the lane is written");
    assert!(lane.blocked.is_empty());
    assert!(lane.containment.contains("enforced"));
}

/// Retries of one broken mechanism are one finding, not a hundred. The
/// message counts every fault but names each distinct one once.
#[test]
fn repeated_faults_collapse_in_the_message() {
    let plan = egress_plan(true, vec![]);
    let fault = "connect: process_vm_readv: Operation not permitted".to_string();
    let run = egress_run_with(vec![], vec![fault.clone(), fault.clone(), fault]);
    let err = check_egress(&plan, &run, &Containment::Enforced).expect_err("faulted");
    assert!(err.contains("3 trapped syscall(s)"), "{err}");
    assert_eq!(
        err.matches("process_vm_readv").count(),
        1,
        "the distinct fault is named once: {err}"
    );
}

/// Observation-only supervision mints NO egress lane: allow-all
/// reaches no denied branch, so the presence disjunct never fires.
#[test]
fn an_observation_only_run_mints_no_egress_lane() {
    let plan = egress_plan(false, vec![]);
    let mut run = egress_run(vec![]);
    run.observed = true;
    let lane = check_egress(&plan, &run, &Containment::observation_only())
        .expect("observation is not an egress verdict");
    assert!(
        lane.is_none(),
        "no egress lane for a flow that engaged none"
    );
}

/// The tier-line pin: an observation-only flow's PREDICTION equals its
/// run's achieved tier, and neither ever says `enforced`.
#[test]
fn an_observation_only_flow_predicts_the_tier_its_run_achieves() {
    let spec = FlowSpec::parse(
            "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - prompt: hi\n  - assert_no_side_effect: fs_write\n",
        )
        .expect("parses");
    assert!(engages_observation(&spec) && !engages_egress(&spec));
    let predicted = containment(&spec);
    assert!(!predicted.is_enforced(), "{predicted:?}");
    if cfg!(target_os = "linux") {
        // The run constructor pins the same tier (adapters e2e).
        assert_eq!(predicted, Containment::observation_only());
    } else {
        assert_eq!(predicted, Containment::not_engaged());
    }
    // An uncontained path decides no tier, so the prediction stands.
    assert_eq!(achieved_tier(&egress_run(vec![]), &predicted), predicted);
}

/// Under enforcement, an undeclared attempt fails the assertion, naming
/// every destination and its protocol, deduped by destination.
#[test]
fn undeclared_egress_fails_naming_destinations() {
    let plan = egress_plan(true, vec!["api.example.com:443".into()]);
    let run = egress_run(vec![
        EgressEvent {
            destination: "198.51.100.9:443".into(),
            protocol: "tcp".into(),
            at_ms: 10,
        },
        // A retry of the same destination collapses to one.
        EgressEvent {
            destination: "198.51.100.9:443".into(),
            protocol: "tcp".into(),
            at_ms: 20,
        },
        EgressEvent {
            destination: "203.0.113.9:53".into(),
            protocol: "udp".into(),
            at_ms: 30,
        },
    ]);
    let err =
        check_egress(&plan, &run, &Containment::Enforced).expect_err("undeclared egress fails");
    assert!(err.contains("undeclared egress attempted"), "{err}");
    assert!(err.contains("198.51.100.9:443 (tcp)"), "{err}");
    assert!(err.contains("203.0.113.9:53 (udp)"), "{err}");
    assert!(err.contains("declare it in agent.allow_egress"), "{err}");
    // Deduped: the retry does not appear twice.
    assert_eq!(err.matches("198.51.100.9:443").count(), 1, "{err}");
}

/// A clean enforced run with declared allow passes and writes the audit
/// lane (containment tag + unresolved allow-list + empty blocked).
#[test]
fn a_clean_enforced_run_writes_the_audit_lane() {
    let plan = egress_plan(true, vec!["${SERVICE_HOST}:443".into()]);
    let run = egress_run(vec![]);
    let lane = check_egress(&plan, &run, &Containment::Enforced)
        .expect("clean run passes")
        .expect("engaged feature writes a lane");
    assert_eq!(lane.containment, "enforced (linux seccomp)");
    // The allow-list travels UNRESOLVED.
    assert_eq!(lane.allowed, vec!["${SERVICE_HOST}:443".to_string()]);
    assert!(lane.blocked.is_empty());
}

/// A flow that never touches egress writes NO lane, so its trace is
/// byte-identical to a pre-feature one.
#[test]
fn an_unused_feature_writes_no_lane() {
    let plan = egress_plan(false, vec![]);
    let run = egress_run(vec![]);
    let lane = check_egress(&plan, &run, &Containment::url_flow()).expect("nothing to certify");
    assert!(lane.is_none(), "no lane when the feature is unused");
}

#[test]
fn a_trace_that_cannot_be_read_has_no_blocked_destinations() {
    assert!(egress_blocked(Path::new("/nonexistent/flowproof/agent.trace.jsonl")).is_empty());
}
