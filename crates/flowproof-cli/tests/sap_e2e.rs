//! End-to-end against a REAL SAP GUI session: on the self-hosted `sap`
//! runner via .github/workflows/sap-e2e.yml (see #32), or maintainer-run
//! locally with Windows, SAP GUI installed, logged in, scripting enabled
//! (`sapgui/user_scripting = TRUE`), and FLOWPROOF_E2E_SAP=1.
//!
//! The flow only navigates and reads — it types a transaction code and
//! asserts on the status/title, touching no business data.

#![cfg(windows)]

use flowproof_adapters::sap_com::SapAppDriver;
use flowproof_agent::FlowSpec;
use flowproof_driver::{AppDriver, UiaSelector};

/// A logged-in session already exists on every machine this test runs on
/// today (attach-only, `connection` omitted). SAP_CONNECTION lets an
/// unattended nightly run open one instead, should the runner ever come up
/// without one — the value is carried as `${VAR}` and resolved at launch
/// time, so it never reaches the trace.
///
/// A prior CI run can leave the session mid-transaction (a cancelled job,
/// or simply the last replayed flow not returning to Easy Access) — from
/// some of those screens SAP refuses `/nSMEN` outright ("Cannot start
/// transaction SMEN"), confirmed live and reproduced 4/4 times whenever the
/// session wasn't already sitting on a clean screen. `/n` alone is SAP's
/// unconditional "cancel out of whatever's active" command, unlike `/nSMEN`
/// which names a specific target - lead with it so this test doesn't depend
/// on what the previous run left behind.
fn spec_yaml() -> String {
    let mut spec = String::from("name: Navigate to session status\napp: sap\n");
    if std::env::var("SAP_CONNECTION").is_ok() {
        spec.push_str("connection: ${SAP_CONNECTION}\n");
    }
    spec.push_str("steps:\n  - Go to /n\n  - Go to SMEN\n  - assert: page shows SAP Easy Access\n");
    spec
}

#[test]
fn navigates_a_real_sap_session() {
    if std::env::var("FLOWPROOF_E2E_SAP").as_deref() != Ok("1") {
        eprintln!(
            "skipping SAP E2E: set FLOWPROOF_E2E_SAP=1 on a machine with a logged-in SAP GUI"
        );
        return;
    }

    let dir = std::env::temp_dir().join("flowproof-sap-e2e");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let trace_path = dir.join("session.trace.jsonl");

    let spec = FlowSpec::parse(&spec_yaml()).expect("spec parses");

    let mut driver = SapAppDriver::new().expect("COM engine");
    flowproof_agent::record(&spec, &mut driver, &trace_path).expect("records against live SAP");
    drop(driver);

    let mut driver = SapAppDriver::new().expect("COM engine");
    let (report, _run_dir) =
        flowproof_replay::run_trace(&trace_path, &mut driver).expect("replay runs");
    assert!(report.passed, "sap flow must replay: {report:#?}");

    // The flow ends on Easy Access. What the real session says about a
    // control there is what a recorded step carries as its fingerprint: the
    // control's type and the caption of the window it is in.
    let seen = driver
        .fingerprint(&UiaSelector {
            automation_id: Some("wnd[0]/tbar[0]/okcd".into()),
            ..Default::default()
        })
        .expect("the session answers")
        .expect("the command field is on every screen");
    assert_eq!(seen.kind.as_deref(), Some("GuiOkCodeField"), "{seen:?}");
    assert!(
        seen.title
            .as_deref()
            .is_some_and(|title| title.contains("SAP Easy Access")),
        "the window's caption is the screen's title: {seen:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}
