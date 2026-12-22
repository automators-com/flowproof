//! Unit tests for `src/record.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn record_failure_json_keeps_the_clarification_payload() {
    let c = flowproof_agent::Clarification {
        step: "make required field changes".into(),
        step_index: 3,
        stage: flowproof_agent::ClarifyStage::NoModel,
        reason: "no model backend".into(),
        capture_reference: None,
        capture_candidates: vec![],
        rules_error: Some("no rule matches".into()),
        completed_steps: vec![],
        scene: vec![],
        hint: flowproof_agent::Clarification::HINT.into(),
    };
    let err = flowproof_agent::RecordError::NeedsClarification(Box::new(c)).into();
    let payload = record_failure_json(&err);
    assert_eq!(
        payload["needs_clarification"]["step"],
        "make required field changes"
    );
    assert_eq!(payload["needs_clarification"]["stage"], "no_model");
    assert_eq!(payload["failure"]["kind"], "needs_clarification");

    // Every other failure is structured too, never a bare stderr line.
    let other = flowproof_agent::RecordError::UnknownApp("oracle".into()).into();
    let payload = record_failure_json(&other);
    assert_eq!(payload["failure"]["kind"], "flow_setup");
    assert!(payload["error"]
        .as_str()
        .expect("error is a string")
        .contains("oracle"));
    assert!(payload.get("needs_clarification").is_none());
}

/// A missing browser reaches the CLI as a message, wrapped by whatever
/// built the driver; it must still come out as its own kind, with the
/// two ways to fix it, and every other setup failure must not.
#[test]
fn a_missing_browser_is_its_own_setup_failure() {
    let missing = flowproof_adapters::AdapterError::NoBrowser("none installed".into());
    let payload = setup_failure_json(&format!("opening the browser: {missing}"));
    assert_eq!(payload["failure"]["kind"], "no_browser");
    let hint = payload["failure"]["hint"]
        .as_str()
        .expect("hint is a string");
    assert!(
        hint.contains("Install") && hint.contains("CHROME"),
        "{hint}"
    );

    let other = setup_failure_json("spec has no url");
    assert_eq!(other["failure"]["kind"], "flow_setup");
}

/// The hint for a refused key points at the key, never at the step.
#[test]
fn a_refused_key_reports_model_auth_with_a_key_hint() {
    let err = flowproof_agent::RecordError::Agent(flowproof_agent::AgentError::ModelRefusedKey {
        provider: "Anthropic".into(),
        status: 401,
        detail: ": invalid x-api-key".into(),
    })
    .into();
    let payload = record_failure_json(&err);
    assert_eq!(payload["failure"]["kind"], "model_auth");
    let hint = payload["failure"]["hint"]
        .as_str()
        .expect("hint is a string");
    assert!(hint.contains("flowproof config ai"), "{hint}");
    assert!(!hint.contains("Name the field"), "{hint}");
}

#[test]
fn a_step_sap_refused_reports_sap_s_own_message() {
    let err = flowproof_agent::LocatedRecordError {
        error: flowproof_agent::RecordError::ElementNotFound {
            intent: "Enter the material".into(),
            selector: "id:wnd[0]/usr/ctxtRMMG1-MATNR".into(),
            hint: None,
        },
        completed: Vec::new(),
        at: Box::new(flowproof_agent::FailurePoint {
            step: Some(flowproof_agent::FailedStep {
                number: 4,
                id: "s0004".into(),
                intent: "Enter the material".into(),
            }),
            screen: Some(flowproof_driver::FailureScreen {
                title: Some("Create Material (Initial Screen)".into()),
                transaction: Some("MM01".into()),
                status: Some(flowproof_driver::StatusMessage {
                    severity: "error".into(),
                    text: "Material TEST-1 does not exist".into(),
                }),
                ..Default::default()
            }),
        }),
    };
    let payload = record_failure_json(&err);
    let failure = &payload["failure"];
    assert_eq!(failure["kind"], "rejected_by_app");
    assert_eq!(failure["step"]["id"], "s0004");
    assert_eq!(failure["screen"]["transaction"], "MM01");
    assert_eq!(
        failure["screen"]["status"]["text"],
        "Material TEST-1 does not exist"
    );
    assert!(failure["hint"]
        .as_str()
        .expect("hint is a string")
        .contains("Material TEST-1 does not exist"));
}

#[test]
fn a_missing_field_names_the_screen_or_the_popup_over_it() {
    let screen = flowproof_driver::FailureScreen {
        title: Some("Create Sales Order".into()),
        transaction: Some("VA01".into()),
        ..Default::default()
    };
    let hint = failure_hint("element_not_found", Some(&screen));
    assert!(hint.contains("\"Create Sales Order\" (VA01)"), "{hint}");

    let covered = flowproof_driver::FailureScreen {
        popup: Some(flowproof_driver::PopupText {
            title: "Information".into(),
            text: "Pricing date is in the past".into(),
        }),
        ..screen
    };
    let hint = failure_hint("element_not_found", Some(&covered));
    assert!(hint.contains("\"Information\""), "{hint}");
    // A warning on the status bar is not a refusal.
    assert_eq!(
        failure_kind("element_not_found", Some(&covered)),
        "element_not_found"
    );
}
