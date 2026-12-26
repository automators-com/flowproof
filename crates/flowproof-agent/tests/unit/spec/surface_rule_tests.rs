//! Unit tests for `src/spec.rs`. Compiled as that file's `surface_rule_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! A multi-surface flow whose `apps:` entries or `in:` blocks are wrong,
//! and the sentence that names where the mistake is.

use super::*;

/// The refusal for a flow with these `apps:` entries and one block on
/// `surface` holding `steps` (a YAML flow list).
fn surface_error(apps: &str, surface: &str, steps: &str) -> String {
    FlowSpec::parse(&format!(
        "name: n\napps:\n{apps}steps:\n  - in: {surface}\n    steps: {steps}\n"
    ))
    .expect_err("the surfaces are malformed")
    .to_string()
}

#[test]
fn a_surface_entry_that_cannot_be_a_surface_is_refused_by_name() {
    for (apps, surface, expected) in [
        (
            "  Gui: {app: sap}\n",
            "Gui",
            "surface name `Gui` must match [a-z][a-z0-9_-]*",
        ),
        ("  gui: {app: \"\"}\n", "gui", "surface `gui` names no app"),
        (
            "  svc: {app: api, window: {width: 800, height: 600}}\n",
            "svc",
            "surface `svc` has no window",
        ),
        (
            "  portal: {app: web, url: 'http://x', connection: QA}\n",
            "portal",
            "`connection:` on surface `portal` means nothing for `app: web`",
        ),
        (
            "  pad: {app: notepad, window: {title: Untitled}}\n",
            "pad",
            "`window.title` on surface `pad` is the vision ATTACH selector",
        ),
        (
            "  pad: {app: notepad, window: {width: 800, height: 600, x: 10}}\n",
            "pad",
            "surface `pad`: `x` and `y` go together and need a size",
        ),
    ] {
        let message = surface_error(apps, surface, "[Press Enter]");
        assert!(message.starts_with("invalid apps:"), "{message}");
        assert!(message.contains(expected), "'{apps}' -> {message}");
    }
}

/// A block is checked as the one-surface flow it stands for, so an agent
/// step in a block on a SAP surface gets the single-surface refusal.
#[test]
fn an_agent_step_in_a_block_on_another_kind_of_surface_is_refused() {
    let message = surface_error("  gui: {app: sap}\n", "gui", "[{prompt: hi}]");
    assert!(
        message.contains("`prompt` is an agent step, but this is `app: sap`"),
        "{message}"
    );
}

#[test]
fn a_block_on_an_agent_surface_takes_only_agent_steps() {
    let message = surface_error(
        "  bot: {app: agent, agent: {command: x}}\n",
        "bot",
        "[{prompt: hi}, Press Enter]",
    );
    assert!(
        message.contains(
            "Agent surface bot accepts prompts, scripted conversations and agent assertions"
        ),
        "{message}"
    );
}

#[test]
fn agent_settings_at_the_top_of_a_multi_surface_flow_are_refused() {
    let message = FlowSpec::parse(
        "name: n\nstrict: true\napps:\n  gui: {app: sap}\nsteps:\n  - in: gui\n    steps: [Press Enter]\n",
    )
    .expect_err("strict belongs to the agent surface")
    .to_string();
    assert!(
        message.contains("belong to an `app: agent` flow"),
        "{message}"
    );
    assert!(
        message.contains("put them inside its `apps:` entry"),
        "{message}"
    );
}

#[test]
fn a_flow_for_one_surface_cannot_be_made_for_a_surface_it_does_not_declare() {
    let flow = FlowSpec::parse(
        "name: n\napps:\n  gui: {app: sap}\nsteps:\n  - in: gui\n    steps: [Press Enter]\n",
    )
    .expect("parses");
    let message = flow
        .surface_flow("portal", Vec::new())
        .expect_err("no such surface")
        .to_string();
    assert_eq!(message, "invalid apps: Unknown surface portal");
}
