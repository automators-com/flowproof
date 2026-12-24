//! Unit tests for `src/rules.rs`. Compiled as that file's `out_of_band_step_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! Steps that never reach an app's own grammar: an API check, a
//! screenshot check, and the refusal an app grammar gives if one arrives.

use super::*;

fn why(result: Result<Vec<ResolvedAction>, RulesError>) -> String {
    match result {
        Err(RulesError::Unresolvable { reason, .. }) => reason,
        other => panic!("expected a step the rules do not understand, got {other:?}"),
    }
}

fn api(yaml: &str) -> SpecStep {
    SpecStep::AssertApi {
        assert_api: serde_yaml::from_str(yaml).expect("spec parses"),
    }
}

#[test]
fn an_api_request_needs_a_method_and_a_url() {
    let reason = why(resolve_step("web", &api("request: GET\n")));
    assert!(
        reason.starts_with("assert_api request must be '<METHOD> <url>'"),
        "{reason}"
    );
}

#[test]
fn an_api_capture_needs_a_lowercase_name_and_a_path() {
    let reason = why(resolve_step(
        "web",
        &api("request: GET ${API}/orders\ncapture:\n  Total: data.total\n"),
    ));
    assert!(
        reason.starts_with("assert_api capture 'Total' needs a name matching"),
        "{reason}"
    );
}

#[test]
fn a_screenshot_name_may_not_be_a_path() {
    let step = SpecStep::AssertScreenshot {
        assert_screenshot: crate::spec::ScreenshotAssertSpec {
            name: "shots/home".into(),
            mask: Vec::new(),
            threshold: None,
        },
    };
    let reason = why(resolve_step("web", &step));
    assert_eq!(
        reason,
        "assert_screenshot name must be a plain file name (no path separators)"
    );
}

/// These steps are answered before an app is chosen. If one reaches an
/// app's grammar anyway, each grammar refuses it instead of guessing.
#[test]
fn every_app_grammar_refuses_a_step_that_is_not_its_own() {
    let step = SpecStep::AssertNoEgress;
    for result in [
        calc::resolve(&step),
        notepad::resolve(&step),
        sap::resolve(&step),
        web::resolve(&step),
    ] {
        assert_eq!(why(result), "handled before app dispatch");
    }
}
