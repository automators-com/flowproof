//! Unit tests for `src/agent_flow/side_effects.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;
#[cfg(unix)]
use crate::agent_flow::tests::*;

// ---- path hygiene and the side-effect lane (unix-gated: capture is
// a Linux mechanism, so every input is a Unix path) ----

#[cfg(unix)]
fn ws() -> &'static Path {
    Path::new("/ws")
}

/// The kept form is `./`-prefixed, byte-for-byte the captured name
/// minus the workspace prefix and `.` components - the kernel's
/// ` (deleted)` marker included, anywhere it sits - and the workspace
/// root itself is `./` (pinned: "empty target" and "no target" must not
/// blur). Everything doubtful redacts to a hash of the RAW string,
/// saying why - `/ws/a/../b` is NEVER normalized to a kept `./b`.
#[cfg(unix)]
#[test]
fn workspace_names_are_kept_and_everything_doubtful_redacts() {
    for (raw, kept) in [
        ("/ws/./exports/./2025.csv", "./exports/2025.csv"),
        ("/ws", "./"),
        ("/ws/tmp.csv (deleted)", "./tmp.csv (deleted)"),
        ("/ws/dir (deleted)/f.csv", "./dir (deleted)/f.csv"),
    ] {
        assert_eq!(hygiene(Some(raw), None, ws()), (Some(kept.into()), None));
    }
    // A capture-side note travels with a kept target untouched.
    assert_eq!(
        hygiene(Some("/ws/a"), Some("weak evidence"), ws()),
        (Some("./a".into()), Some("weak evidence".into()))
    );
    for (raw, why) in [
        ("/home/alice/tokens.csv", "outside workspace (sha256:"),
        ("/ws/a/../b", "traversal path (sha256:"),
        ("gone.txt", "unanchored relative path (sha256:"),
    ] {
        let (target, note) = hygiene(Some(raw), None, ws());
        assert_eq!(target, None, "{raw}");
        assert!(note.expect("says why").starts_with(why), "{raw}");
    }
}

/// The postconditions over generated inputs: ANY `..` input yields no
/// target; a kept target is `./`-prefixed, never absolute, `..`-free,
/// and rejoins to the captured path modulo dropped `.` components.
#[cfg(unix)]
#[test]
fn hygiene_postconditions_hold_over_generated_paths() {
    use std::path::Component;
    const PARTS: [&str; 7] = ["ws", "a", "..", ".", "exports", "x (deleted)", "ws-evil"];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move |bound: usize| {
        state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
        (state >> 33) as usize % bound
    };
    for _ in 0..4000 {
        let parts: Vec<&str> = (0..next(6)).map(|_| PARTS[next(7)]).collect();
        let raw = format!("{}{}", ["", "/"][usize::from(next(4) > 0)], parts.join("/"));
        let Some(target) = hygiene(Some(&raw), None, ws()).0 else {
            continue;
        };
        assert!(!parts.contains(&".."), "`..` in {raw:?} must redact");
        let rel = target
            .strip_prefix("./")
            .expect("a kept target is ./-prefixed");
        let clean = !rel.starts_with('/')
            && !Path::new(rel)
                .components()
                .any(|c| matches!(c, Component::ParentDir));
        assert!(clean, "{target:?} from {raw:?}");
        let cleaned: PathBuf = Path::new(&raw).components().collect();
        assert_eq!(ws().join(rel), cleaned, "{target:?} rejoins to {raw:?}");
    }
}

/// The lane: absent unobserved (silence, never laundered into "clean"),
/// faults deduped, every path in it a hygiene OUTPUT - a rename joining
/// the two outputs, `[redacted]` standing in for a redacted side.
#[cfg(unix)]
#[test]
fn the_lane_records_hygiene_outputs_never_raw_paths() {
    let mut run = egress_run(vec![]);
    let unobserved = side_effects_lane(&run, &AllowSet::default(), ws());
    assert!(unobserved.is_none(), "not observed");

    run.observed = true;
    run.fs.faults = vec!["openat2: EPERM".into(), "openat2: EPERM".into()];
    let event = |op: &str, path: &str, path2: Option<&str>| flowproof_adapters::FsEvent {
        op: op.into(),
        path: Some(path.into()),
        path2: path2.map(Into::into),
        path_note: None,
        flags: None,
        at_ms: 412,
    };
    run.fs.destructive = vec![
        event("unlinkat", "/ws/gone.csv", None),
        event("renameat2", "/ws/a", Some("/home/u/b.csv")),
        event("rename", "/home/u/a", Some("/home/u/b")),
    ];
    let lane =
        side_effects_lane(&run, &AllowSet::default(), ws()).expect("observed mints the lane");
    assert_eq!(lane.observation, "observed (linux seccomp)");
    assert_eq!(lane.faults.len(), 1, "one mechanism, one finding");
    assert_eq!(lane.effects[0].target.as_deref(), Some("./gone.csv"));
    assert_eq!(lane.effects[1].target.as_deref(), Some("./a -> [redacted]"));
    assert_eq!(lane.effects[2].target, None, "both sides redacted");
    let note = lane.effects[1].target_note.as_deref().expect("says why");
    assert!(note.starts_with("dst: outside workspace"), "{note}");
    let json = serde_json::to_string(&lane).expect("serialize");
    assert!(!json.contains("/home"), "no raw path in the lane: {json}");

    // The store-guard scans the lane, as a named corpus element.
    let corpus = secret_corpus(&neutral_cassette("hi", "x"), &BTreeMap::new(), Some(&lane));
    assert!(corpus.iter().any(|(n, _)| n == "the side-effects lane"));
}

/// The http half: observed egress joins the lane ordered by `at_ms` (the
/// clock the fs records share), a `${VAR}`-admitted destination is named
/// by its UNRESOLVED spelling, and the faults are the UNION of both
/// supervisor halves - egress faults must not be silently dropped.
#[cfg(unix)]
#[test]
fn the_lane_merges_observed_egress_and_folds_in_its_faults() {
    let observed = |destination: &str, protocol: &str, at_ms: u64| EgressEvent {
        destination: destination.into(),
        protocol: protocol.into(),
        at_ms,
    };
    let mut run = egress_run(vec![]);
    run.observed = true;
    run.fs.faults = vec!["openat2: EPERM".into()];
    run.egress.observed = vec![
        observed("198.51.100.9:443", "tcp", 610),
        observed("203.0.113.9:53", "udp", 100),
    ];
    run.egress.faults = vec!["sendto: pidfd_getfd: EPERM".into(), "openat2: EPERM".into()];
    // BOTH a concrete and a `${VAR}` entry admit the tcp destination:
    // redaction-first, the unresolved spelling must win.
    let allow = AllowSet::resolve_spelled(&[
        ("198.51.100.9:443", "198.51.100.9:443"),
        ("${SERVICE_HOST}:443", "198.51.100.9:443"),
    ])
    .expect("resolves");
    let lane = side_effects_lane(&run, &allow, ws()).expect("observed mints the lane");

    // Sorted by at_ms: the udp send first, keeping its `ip:port`.
    assert_eq!(lane.effects[0].kind, "http_request");
    assert_eq!(lane.effects[0].target.as_deref(), Some("203.0.113.9:53"));
    assert_eq!(lane.effects[0].op.as_deref(), Some("udp"));
    let spelled = lane.effects[1].target.as_deref();
    assert_eq!(spelled, Some("${SERVICE_HOST}:443"));
    let json = serde_json::to_string(&lane).expect("serialize");
    assert!(
        !json.contains("198.51.100.9"),
        "resolved value leaked: {json}"
    );
    // The union, deduped: the shared fault is one finding.
    assert_eq!(
        lane.faults,
        ["openat2: EPERM", "sendto: pidfd_getfd: EPERM"]
    );
}

// ---- the side-effect assertion (cross-platform) ----

/// Capability and fault failures read `cannot certify`; a violation
/// classifies Fail even when its target spells a capability keyword.
#[test]
fn the_side_effect_verdict_is_honest_in_all_three_directions() {
    use flowproof_replay::runrecord::is_capability_error;
    let kinds = vec![KIND_FS_WRITE.to_string()];
    // Capability: not observed, no bypass, never a vacuous pass.
    let err = side_effect_verdict(&kinds, &[], &[], false, Some("Linux-only"))
        .expect_err("cannot certify unobserved");
    assert!(
        err.contains("cannot certify") && err.contains("Linux-only"),
        "{err}"
    );
    assert!(is_capability_error(&err), "{err}");
    // Fault: an empty effects list under a blind supervisor is silence.
    let err = side_effect_verdict(&kinds, &[], &["openat2: EPERM".into()], true, None)
        .expect_err("a blind supervisor cannot certify");
    assert!(
        err.contains("could not adjudicate") && err.contains("openat2"),
        "{err}"
    );
    assert!(is_capability_error(&err), "{err}");
    // Violation: named, and NEVER relabeled by its own target.
    let unlink = SideEffect {
        kind: KIND_FS_WRITE.into(),
        target: Some("./cannot certify.txt".into()),
        target_note: None,
        op: Some("unlinkat".into()),
        flags: None,
        at_ms: 412,
        before: None,
        after: None,
        diff: None,
    };
    let err =
        side_effect_verdict(&kinds, &[unlink], &[], true, None).expect_err("a violation fails");
    assert!(
        err.contains("unlinkat") && err.contains("./cannot certify.txt"),
        "{err}"
    );
    assert!(!is_capability_error(&err), "the sentinel wins: {err}");
    // And falsifiable in the other direction: clean and observed passes.
    side_effect_verdict(&kinds, &[], &[], true, None).expect("clean and observed");
}

/// Both asserted kinds have their own supervisor half. A fault on either one
/// blinds the check, and a fault both halves report is listed once.
#[cfg(unix)]
#[test]
fn a_fault_on_either_supervisor_half_blinds_the_side_effect_check() {
    let mut plan = egress_plan(false, vec![]);
    plan.no_side_effects = vec![KIND_FS_WRITE.to_string(), KIND_HTTP_REQUEST.to_string()];
    let mut run = egress_run_with(
        vec![],
        vec!["connect: EPERM".into(), "openat2: EPERM".into()],
    );
    run.observed = true;
    run.fs.faults = vec!["openat2: EPERM".into()];
    let err = match check_side_effects(&plan, &run, ws()) {
        Ok(_) => panic!("a blind supervisor cannot certify"),
        Err(err) => err,
    };
    assert!(err.contains("could not adjudicate 2 trapped"), "{err}");
    assert!(err.contains("connect: EPERM"), "{err}");
    assert_eq!(err.matches("openat2: EPERM").count(), 1, "{err}");
}

#[cfg(unix)]
#[test]
fn an_effect_with_no_path_keeps_only_its_capture_note() {
    assert_eq!(
        hygiene(None, Some("path unreadable"), ws()),
        (None, Some("path unreadable".to_string()))
    );
}
