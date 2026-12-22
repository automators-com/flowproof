//! Unit tests for `src/drivers.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn a_live_step_line_says_when_a_fallback_found_the_target() {
    let step: flowproof_replay::StepResult = serde_json::from_str(
        r#"{"id":"s0002","intent":"Press plus","status":"passed","duration_ms":118}"#,
    )
    .expect("valid step result");
    assert_eq!(
        step_progress_line(&step),
        "  [PASS] s0002 Press plus (118 ms)"
    );
    let fell_back = flowproof_replay::StepResult {
        selector_tier: Some("structural".into()),
        degraded: true,
        ..step
    };
    assert_eq!(
        step_progress_line(&fell_back),
        "  [PASS] s0002 Press plus (118 ms) (matched via structural fallback)"
    );
}

#[test]
fn surface_replay_refuses_a_removed_or_changed_identity() {
    let header: flowproof_trace::Header = serde_json::from_str(r#"{"format":"flowproof-trace","version":1,"trace_id":"t","recorded_at":"2026-08-05T00:00:00Z","app":{"name":"multi","adapter":"multi"},"apps":{"gui":{"name":"sap","adapter":"sap-com","url":"QA","login_user":"clerk"}},"env":{"os":"macos","resolution":[1,1]}}"#).expect("valid login test fixture");
    let mut driver = flowproof_driver::mock::MockAppDriver::new(&[]);
    for login in ["", ", login: {user: approver, password: private}"] {
        let spec = FlowSpec::parse(&format!("name: x\napps:\n  gui: {{app: sap, connection: QA{login}}}\nsteps:\n  - in: gui\n    steps: [Go to /nVA01]\n")).expect("valid login test fixture");
        let error = stage_replay_surface_logins(&mut driver, &spec, &header)
            .expect_err("changed identity must fail");
        assert!(error.contains("Record this flow again"));
        assert!(!error.contains("private"));
    }
}

#[test]
fn single_surface_replay_refuses_a_removed_or_changed_identity() {
    let header = |user: &str| -> flowproof_trace::Header {
        serde_json::from_str(&format!(r#"{{"format":"flowproof-trace","version":1,"trace_id":"t","recorded_at":"2026-08-05T00:00:00Z","app":{{"name":"sap","adapter":"sap-com","url":"QA"{user}}},"env":{{"os":"macos","resolution":[1,1]}}}}"#)).expect("valid login test fixture")
    };
    let spec = |login: &str| {
        FlowSpec::parse(&format!(
            "name: x\napp: sap\nconnection: QA\n{login}steps:\n  - Go to /nVA01\n"
        ))
        .expect("valid login test fixture")
    };
    let clerk = header(r#","login_user":"clerk""#);
    for login in ["", "login: {user: approver, password: private}\n"] {
        let error =
            check_replay_login(&spec(login), &clerk).expect_err("changed identity must fail");
        assert_eq!(error, "The login changed. Record this flow again.");
    }
    check_replay_login(&spec("login: {user: clerk, password: new-one}\n"), &clerk)
        .expect("same user, new password");
    // No user in the header: recorded without a login, or before 0.14.
    check_replay_login(&spec("login: {user: clerk, password: p}\n"), &header(""))
        .expect("unchecked");
    check_replay_login(&spec(""), &header("")).expect("no login either side");
}

/// A surface's `browser:` config stages on its freshly built driver —
/// the window between construction and first-activation launch is the
/// only place staging can land, and BOTH factories (record and replay)
/// go through this one helper, so the two executions stage identically.
#[test]
fn a_surfaces_browser_config_stages_before_its_launch() {
    let setup: flowproof_trace::format::BrowserSetup = serde_yaml::from_str(
            "viewport:\n  width: 390\n  height: 844\n  mobile: true\n  touch: true\nuser_agent: fp-test\n",
        )
        .expect("setup parses");
    let mut mock = flowproof_driver::mock::MockAppDriver::new(&[]);
    stage_surface_browser(&mut mock, Some(&setup)).expect("stages");
    let staged = mock.staged_browser.expect("browser staged");
    let vp = staged.viewport.expect("viewport staged");
    assert_eq!((vp.width, vp.height), (390, 844));
    assert!(vp.mobile && vp.touch);
    assert_eq!(staged.user_agent.as_deref(), Some("fp-test"));
    // No config, no call: an empty setup must not disturb the driver.
    let mut untouched = flowproof_driver::mock::MockAppDriver::new(&[]);
    stage_surface_browser(&mut untouched, None).expect("no-op");
    assert!(untouched.staged_browser.is_none());
}

/// A multi-surface replay rebuilds its launch targets from the header
/// alone — `${VAR}` config resolves at replay time from THIS run's
/// environment, and a header missing what a surface needs errors
/// naming the surface, not a bare unwrap.
#[test]
fn replay_surface_targets_resolve_from_the_header_alone() {
    let header: flowproof_trace::Header = serde_json::from_str(
            r#"{"format":"flowproof-trace","version":1,"trace_id":"t","recorded_at":"2026-08-05T00:00:00Z",
                "app":{"name":"multi","adapter":"multi"},
                "apps":{"gui":{"name":"sap","adapter":"sap-com","url":"${FP_TEST_SAP_CONN}"},
                        "portal":{"name":"web","adapter":"web","url":"https://portal.test/orders"}},
                "env":{"os":"macos","resolution":[1,1]}}"#,
        )
        .expect("header parses");
    std::env::set_var("FP_TEST_SAP_CONN", "S4 DEV");
    let targets = replay_surface_targets(&header).expect("targets resolve");
    assert_eq!(targets[0].0, "gui");
    assert_eq!(targets[0].1.command, "S4 DEV", "the ${{VAR}} resolved NOW");
    assert_eq!(targets[1].1.command, "https://portal.test/orders");

    let mut broken = header.clone();
    broken.apps.get_mut("portal").expect("portal").url = None;
    let err = replay_surface_targets(&broken).expect_err("web needs a url");
    std::env::remove_var("FP_TEST_SAP_CONN");
    assert!(
        err.contains("portal") && err.contains("no url"),
        "names the surface and the gap: {err}"
    );
}
