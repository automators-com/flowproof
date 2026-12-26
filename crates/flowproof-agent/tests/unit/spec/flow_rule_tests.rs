//! Unit tests for `src/spec.rs`. Compiled as that file's `flow_rule_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! Flow-level settings checked when a spec is read: the window, the pinned
//! clock, the control id, and the suite file beside the flow.

use super::*;

fn refusal(yaml: &str) -> String {
    FlowSpec::parse(yaml)
        .expect_err("the flow is malformed")
        .to_string()
}

#[test]
fn an_app_id_given_as_owned_text_is_the_same_app() {
    assert_eq!(AppSpec::from(String::from("calc")), AppSpec::from("calc"));
}

#[test]
fn an_app_is_shown_by_its_id() {
    assert_eq!(AppSpec::from("web").to_string(), "web");
    let launched = AppSpec::Launch {
        command: "notepad.exe".into(),
        window_title: "Untitled".into(),
    };
    assert_eq!(launched.to_string(), "windows");
}

#[test]
fn a_pinned_timezone_must_be_written_out() {
    let with_timezone = |timezone: &str| {
        format!(
            "name: n\napp: web\nurl: http://x\nbrowser:\n  clock:\n    at: \"2026-01-15T09:00:00Z\"\n    timezone: \"{timezone}\"\nsteps:\n  - Type 5\n"
        )
    };
    let variable = refusal(&with_timezone("${TZ}"));
    assert!(
        variable.contains("`timezone` is a literal IANA id, never a `${VAR}`"),
        "{variable}"
    );
    let blank = refusal(&with_timezone("  "));
    assert!(
        blank.contains("`timezone` is empty; omit it or give an IANA id"),
        "{blank}"
    );
    FlowSpec::parse(&with_timezone("Europe/Berlin")).expect("a literal timezone is accepted");
}

#[test]
fn a_window_position_needs_both_x_and_y() {
    let message = refusal(
        "name: n\napp: vision\nwindow: {title: Citrix, width: 800, height: 600, x: 10}\nsteps:\n  - Type 5\n",
    );
    assert!(
        message.contains("x and y go together: give both or neither"),
        "{message}"
    );
}

#[test]
fn a_window_title_on_a_web_or_sap_flow_names_the_right_setting() {
    let web =
        refusal("name: n\napp: web\nurl: http://x\nwindow: {title: Shop}\nsteps:\n  - Type 5\n");
    assert!(
        web.contains("a web flow has no window title: the flow's `url:` selects the page"),
        "{web}"
    );
    let sap = refusal("name: n\napp: sap\nwindow: {title: SAP Easy Access}\nsteps:\n  - Type 5\n");
    assert!(
        sap.contains("a sap flow attaches by `connection:`, not a window title"),
        "{sap}"
    );
}

/// An empty `window:` mapping asks for nothing, so there is nothing to refuse.
#[test]
fn an_empty_window_mapping_on_a_web_or_sap_flow_is_accepted() {
    FlowSpec::parse("name: n\napp: web\nurl: http://x\nwindow: {}\nsteps:\n  - Type 5\n")
        .expect("a web flow with an empty window mapping parses");
    FlowSpec::parse("name: n\napp: sap\nwindow: {}\nsteps:\n  - Type 5\n")
        .expect("a sap flow with an empty window mapping parses");
}

#[test]
fn a_control_id_must_be_present_and_unpadded() {
    let with_id = |id: &str| {
        format!("name: n\napp: web\nurl: http://x\ncontrol:\n  id: \"{id}\"\nsteps:\n  - Type 5\n")
    };
    let empty = refusal(&with_id(""));
    assert!(
        empty.contains("`control.id` is required and must not be empty"),
        "{empty}"
    );
    let padded = refusal(&with_id(" access.login "));
    assert!(
        padded.contains("`control.id` ` access.login ` has leading or trailing whitespace"),
        "{padded}"
    );
}

/// A secret named by two checks is scanned for once.
#[test]
fn a_secret_named_by_two_leak_checks_is_listed_once() {
    let flow = FlowSpec::parse(
        "name: n\napp: web\nurl: http://x\nsteps:\n  - Type 5\n  - assert_no_secret_leak: \"${A}\"\n  - assert_no_secret_leak: [\"${A}\", \"${B}\"]\n",
    )
    .expect("parses");
    assert_eq!(flow.secret_leak_selectors(), vec!["${A}", "${B}"]);
}

#[test]
fn a_named_session_in_a_suite_with_no_identities_says_none_are_declared() {
    let mut flow = FlowSpec::parse(
        "name: n\napp: web\nurl: http://x\nsession: admin\nsteps:\n  - assert: page shows x\n",
    )
    .expect("parses");
    let err = flow
        .dereference_session(&std::collections::BTreeMap::new(), true)
        .expect_err("the suite declares no identity");
    assert!(err.contains("declared identities: none declared"), "{err}");
}

/// A `suite.yaml` that exists but cannot be read as a file is reported
/// with its path, not treated as "no suite".
#[test]
fn a_suite_file_that_cannot_be_read_is_reported_with_its_path() {
    let dir = std::env::temp_dir().join(format!(
        "flowproof-spec-unreadable-suite-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(dir.join("suite.yaml")).expect("a directory named suite.yaml");
    let result = SuiteManifest::load_from_dir(&dir);
    std::fs::remove_dir_all(&dir).ok();
    match result {
        Err(SpecError::Io { path, .. }) => assert!(path.ends_with("suite.yaml"), "{path}"),
        Err(other) => panic!("expected a read error, got {other}"),
        Ok(_) => panic!("a directory is not a readable suite file"),
    }
}
