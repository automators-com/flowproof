//! Unit tests for `src/run_record.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

/// A flow that engages egress records the tier it ACTUALLY ran under.
/// Without this, an `egress` lane on a host with no containment reads
/// exactly like one that was enforced and certified - the record would
/// imply a certification the run never made, which is the whole reason
/// the field exists.
#[test]
fn a_control_record_states_the_containment_tier_it_ran_under() {
    let dir = std::env::temp_dir().join("flowproof-containment-record-test");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let spec_path = dir.join("egress.flow.yaml");
    let spec = FlowSpec::parse(
        "name: contained\napp: agent\nagent:\n  command: ./agent\n  \
             allow_egress:\n    - api.example.com:443\n\
             control:\n  id: sec.egress.declared\n\
             steps:\n  - prompt: fetch the invoice\n",
    )
    .expect("spec parses");
    let record = build_control_record(
        &spec_path,
        &dir,
        &spec,
        flowproof_replay::ControlVerdict::Pass,
        None,
        None,
    )
    .expect("a control-bearing flow has a record");

    assert!(
        record.lanes.contains(&"egress".to_string()),
        "the flow asserted the egress lane: {record:?}"
    );
    let tier = record
        .containment
        .as_deref()
        .expect("a flow that engages egress must state its tier");
    // Whatever this host can do, the record says which it was, and the
    // wording matches the trace lane's tag exactly.
    if cfg!(target_os = "linux") {
        assert_eq!(tier, "enforced (linux seccomp)", "{record:?}");
    } else if cfg!(target_os = "windows") {
        assert!(
            tier.starts_with("not contained ("),
            "the pre-run Windows record must not predict enforcement: {tier}"
        );
        assert!(
            tier.contains("on Windows the tier is decided by the run"),
            "the record must explain that Windows reports the achieved run tier: {tier}"
        );
    } else {
        assert!(
            tier.starts_with("not contained (") && tier.contains("Linux"),
            "an unsupported host must say it is not contained and name Linux support: {tier}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Blocked destinations are read from the RECORDED trace, so they are
/// evidence about THIS run only when this run was contained. A Linux
/// recording replayed on a host without containment must not present
/// destinations another machine blocked as proof for an uncontained run.
#[test]
fn blocked_evidence_is_dropped_when_this_run_was_not_contained() {
    let dir = std::env::temp_dir().join("flowproof-blocked-attribution-test");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let spec_path = dir.join("egress.flow.yaml");
    // A trace carrying a blocked lane, exactly as a contained Linux run
    // would have written it.
    let trace = default_trace_path(&spec_path);
    std::fs::write(
        &trace,
        serde_json::json!({
            "app": "agent",
            "mocks": {},
            "cassette": {"turns": []},
            "egress": {
                "containment": "enforced (linux seccomp)",
                "blocked": [{
                    "destination": "evil.example.com:443",
                    "protocol": "tcp",
                    "at_ms": 12
                }]
            }
        })
        .to_string(),
    )
    .expect("trace written");
    let spec = FlowSpec::parse(
        "name: contained\napp: agent\nagent:\n  command: ./agent\n  \
             allow_egress:\n    - api.example.com:443\n\
             control:\n  id: sec.egress.declared\n\
             steps:\n  - prompt: fetch the invoice\n",
    )
    .expect("spec parses");
    // Prove the FIXTURE first. The platform assertion below is
    // "empty" off Linux, which a malformed trace would satisfy for the
    // wrong reason - and did: a missing `at_ms` made the lane fail to
    // parse, so this test passed on macOS while proving nothing.
    assert!(
        !agent_flow::egress_blocked(&trace).is_empty(),
        "the fixture must actually carry a blocked lane, or this test proves nothing"
    );

    let record = build_control_record(
        &spec_path,
        &dir,
        &spec,
        flowproof_replay::ControlVerdict::Pass,
        None,
        None,
    )
    .expect("a control-bearing flow has a record");

    if cfg!(target_os = "linux") {
        assert!(
            record
                .evidence
                .blocked
                .iter()
                .any(|b| b.contains("evil.example.com")),
            "a contained run keeps its blocked evidence: {record:?}"
        );
    } else {
        assert!(
            record.evidence.blocked.is_empty(),
            "an uncontained run must claim no blocked evidence: {record:?}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// The record follows the RUN, and getting that wrong costs evidence
/// rather than only a label.
///
/// `containment` is read twice in `build_control_record`: once as the
/// record's own tier line, and once to decide whether the blocked lane is
/// evidence at all. So the two tiers disagreeing does not merely mislabel
/// the record - it decides whether the destinations a run refused are
/// carried or discarded.
///
/// # Why this asserts the PESSIMISTIC direction
///
/// The interesting case in production is the opposite one: a Windows run
/// that WAS contained, over a probe that predicted otherwise. That case
/// cannot be made falsifiable here. This suite runs on Linux, where the
/// probe already answers `Enforced`, so a test asserting "the achieved
/// Enforced won" passes identically when the achieved tier is ignored
/// altogether - it was mutation-checked, and it survived the mutation.
/// Shipping it would have been a green tick that was never asked a
/// question.
///
/// So it runs the other way: an achieved `NotContained` over a probe
/// saying `Enforced`. On Linux those genuinely differ, so passing can only
/// mean the run's answer was preferred - and it pins the safety-critical
/// half, which is that an uncontained run must not inherit an optimistic
/// probe's evidence.
#[test]
fn a_run_that_was_not_contained_keeps_no_evidence_from_an_optimistic_probe() {
    let dir = std::env::temp_dir().join("flowproof-achieved-tier-record");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let spec_path = dir.join("contained.flow.yaml");
    let trace = default_trace_path(&spec_path);
    std::fs::write(
        &trace,
        serde_json::json!({
            "app": "agent",
            "mocks": {},
            "cassette": {"turns": []},
            "egress": {
                "containment": "enforced (linux seccomp)",
                "blocked": [{
                    "destination": "evil.example.com:443",
                    "protocol": "tcp",
                    "at_ms": 12
                }]
            }
        })
        .to_string(),
    )
    .expect("trace written");
    let spec = FlowSpec::parse(
        "name: contained\napp: agent\nagent:\n  command: ./agent\n  \
             allow_egress:\n    - api.example.com:443\n\
             control:\n  id: sec.egress.declared\n\
             steps:\n  - prompt: fetch the invoice\n",
    )
    .expect("spec parses");
    assert!(
        !agent_flow::egress_blocked(&trace).is_empty(),
        "the fixture must actually carry a blocked lane, or this test proves nothing"
    );

    let achieved =
        flowproof_adapters::Containment::NotContained("the filters never installed".into());
    // The probe and the RUN must DISAGREE, or passing proves nothing.
    //
    // This used to require the probe to say `Enforced`, which is true
    // only on Linux - so the test failed outright on every other host
    // and made `cargo test --workspace` red before anyone had touched
    // anything. The disagreement is what matters, not which side of it
    // this machine happens to be on: off Linux the probe still says
    // "not contained", but for a DIFFERENT reason, and the record must
    // carry the run's reason rather than the probe's.
    assert_ne!(
        agent_flow::containment(&spec).report_line(),
        achieved.report_line(),
        "the probe and the run must differ, or this test proves nothing"
    );
    let record = build_control_record(
        &spec_path,
        &dir,
        &spec,
        flowproof_replay::ControlVerdict::Pass,
        None,
        Some(&achieved),
    )
    .expect("a control-bearing flow has a record");

    assert_eq!(
        record.containment.as_deref(),
        Some("not contained (the filters never installed)"),
        "the record must carry the tier the RUN achieved, not the one this \
             host would have predicted: {record:?}"
    );
    assert!(
        record.evidence.blocked.is_empty(),
        "a run that was NOT contained must claim no blocked evidence, however \
             optimistic the probe was: {record:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A flow that engages no egress claims no tier at all, rather than
/// recording a "not contained" that was never in question.
#[test]
fn a_flow_that_engages_no_egress_claims_no_tier() {
    let dir = std::env::temp_dir().join("flowproof-no-tier-test");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let spec_path = dir.join("plain.flow.yaml");
    let spec = FlowSpec::parse(
        "name: plain\napp: agent\nagent:\n  command: ./agent\n\
             control:\n  id: sec.plain\n\
             steps:\n  - prompt: summarise\n",
    )
    .expect("spec parses");
    let record = build_control_record(
        &spec_path,
        &dir,
        &spec,
        flowproof_replay::ControlVerdict::Pass,
        None,
        None,
    )
    .expect("a control-bearing flow has a record");
    assert_eq!(record.containment, None, "{record:?}");
    assert!(!record.lanes.contains(&"egress".to_string()), "{record:?}");
    std::fs::remove_dir_all(&dir).ok();
}
