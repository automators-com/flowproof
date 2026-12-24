//! Unit tests for `src/spec.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

const CALC_SPEC: &str = "\
name: Add two numbers
app: calc
steps:
  - Type 5
  - Press plus
  - Type 3
  - Press equals
  - assert: display shows 8
";

// A6 / A4 regression guard: the YAML parser must REFUSE a maliciously
// crafted document rather than expand it, so a hostile flow spec cannot
// exhaust memory or the stack. These protect the DoS defences that let us
// close A4, and prove they survive the serde_yaml -> serde_norway
// migration (`serde_yaml::` resolves to serde_norway via a workspace
// package rename). If a future dependency swap drops these limits, these
// tests fail (or the process dies) instead of shipping the regression.
#[test]
fn yaml_alias_bomb_is_refused_not_expanded() {
    // The canonical "billion laughs": nine levels, nine aliases each, so
    // ~9^9 nodes if expanded. serde_yaml/serde_norway cut this off with a
    // repetition limit rather than materialising it.
    let bomb = "\
a: &a ~
b: &b [*a,*a,*a,*a,*a,*a,*a,*a,*a]
c: &c [*b,*b,*b,*b,*b,*b,*b,*b,*b]
d: &d [*c,*c,*c,*c,*c,*c,*c,*c,*c]
e: &e [*d,*d,*d,*d,*d,*d,*d,*d,*d]
f: &f [*e,*e,*e,*e,*e,*e,*e,*e,*e]
g: &g [*f,*f,*f,*f,*f,*f,*f,*f,*f]
h: &h [*g,*g,*g,*g,*g,*g,*g,*g,*g]
i: &i [*h,*h,*h,*h,*h,*h,*h,*h,*h]
";
    let err = serde_yaml::from_str::<serde_yaml::Value>(bomb)
        .expect_err("alias bomb must be refused, not expanded");
    assert!(
        err.to_string().to_lowercase().contains("limit"),
        "expected a repetition-limit error, got: {err}"
    );
}

#[test]
fn yaml_deeply_nested_input_is_refused() {
    // A deeply nested flow sequence ([[[ ... ]]]) must hit the recursion
    // limit rather than recursing until the stack overflows. Depth far
    // exceeds the parser's default limit.
    let depth = 2_000;
    let nested = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
    let err = serde_yaml::from_str::<serde_yaml::Value>(&nested)
        .expect_err("deeply nested input must be refused");
    assert!(
        err.to_string().to_lowercase().contains("limit"),
        "expected a recursion-limit error, got: {err}"
    );
}

#[test]
fn parses_the_calc_spec() {
    let spec = FlowSpec::parse(CALC_SPEC).expect("spec parses");
    assert_eq!(spec.name, "Add two numbers");
    assert_eq!(spec.app.id(), "calc");
    assert_eq!(spec.steps.len(), 5);
    assert_eq!(spec.steps[0], SpecStep::Plain("Type 5".into()));
    assert_eq!(
        spec.steps[4],
        SpecStep::Assert {
            assert: "display shows 8".into()
        }
    );
}

#[test]
fn rules_marker_is_explicit_and_plain_scalars_remain_natural_language() {
    let spec = FlowSpec::parse(
            "name: x\napp: web\nsteps:\n  - Type Ada into the name field\n  - rules: Type other into the \"Name\" field\n",
        )
        .expect("rules marker parses");

    assert_eq!(
        spec.steps[0],
        SpecStep::Plain("Type Ada into the name field".into()),
        "a plain scalar remains natural-language intent"
    );
    assert_eq!(spec.steps[0].explicit_rules(), None);

    assert_eq!(
        spec.steps[1],
        SpecStep::Rules {
            rules: "Type other into the \"Name\" field".into()
        }
    );
    assert_eq!(
        spec.steps[1].explicit_rules(),
        Some("Type other into the \"Name\" field")
    );
    assert_eq!(spec.steps[1].intent(), "Type other into the \"Name\" field");
}

#[test]
fn rules_marker_round_trips_and_rejects_non_string_payloads() {
    let spec = FlowSpec::parse(
            "name: x\napp: web\nsteps:\n  - rules: Press the \"Save\" button\n  - assert: page shows Saved\n",
        )
        .expect("rules marker parses");
    let yaml = serde_yaml::to_string(&spec.steps).expect("serializes");
    let back: Vec<SpecStep> = serde_yaml::from_str(&yaml).expect("reparses");
    assert_eq!(back, spec.steps);
    assert!(
        yaml.contains("rules: Press the"),
        "keeps the explicit marker: {yaml}"
    );

    let err = FlowSpec::parse("name: x\napp: web\nsteps:\n  - rules:\n      action: Press Save\n")
        .expect_err("rules payload must be text");
    let message = err.to_string();
    assert!(message.contains("rules:"), "names the marker: {message}");
    assert!(
        message.contains("string"),
        "names the required type: {message}"
    );
}

#[test]
fn explicit_rules_drag_keeps_the_assertion_guard() {
    let err = FlowSpec::parse("name: x\napp: web\nsteps:\n  - rules: Drag \"a\" onto \"b\"\n")
        .expect_err("an explicit unasserted drag must still be refused");
    assert!(
        err.to_string().contains("must be followed by an assertion"),
        "{err}"
    );
}

#[test]
fn foreach_scalar_values_expand_flat_in_order() {
    let spec = FlowSpec::parse(
            "name: x\napp: api\nsteps:\n  - Type start\n  - foreach:\n      values: [mysql, mssql, oracle]\n      steps:\n        - assert_api:\n            request: POST ${API}/connections/test\n            body:\n              type: \"${each}\"\n  - Type end\n",
        )
        .expect("parses");
    assert_eq!(spec.steps.len(), 5, "1 + 3 expanded + 1");
    assert_eq!(spec.steps[0], SpecStep::Plain("Type start".into()));
    for (i, ty) in ["mysql", "mssql", "oracle"].iter().enumerate() {
        let SpecStep::AssertApi { assert_api } = &spec.steps[i + 1] else {
            panic!("expected expanded assert_api at {}", i + 1);
        };
        assert_eq!(assert_api.body.as_ref().expect("body")["type"], *ty);
        // Non-token text is untouched.
        assert_eq!(assert_api.request, "POST ${API}/connections/test");
    }
    assert_eq!(spec.steps[4], SpecStep::Plain("Type end".into()));
}

#[test]
fn foreach_mapping_values_substitute_keys_and_preserve_types() {
    let spec = FlowSpec::parse(
            "name: x\napp: api\nsteps:\n  - foreach:\n      values:\n        - {path: health, status: 200}\n        - {path: missing, status: 404}\n      steps:\n        - assert_api:\n            request: GET ${API}/${each.path}\n            status: ${each.status}\n",
        )
        .expect("parses");
    assert_eq!(spec.steps.len(), 2);
    let SpecStep::AssertApi { assert_api } = &spec.steps[1] else {
        panic!("expected assert_api");
    };
    assert_eq!(assert_api.request, "GET ${API}/missing");
    // Whole-string token: the NODE was replaced, number stays a number.
    assert_eq!(assert_api.status, Some(404));
}

#[test]
fn foreach_rejects_nested_foreach_and_names_errors() {
    let err = FlowSpec::parse(
            "name: x\napp: api\nsteps:\n  - foreach:\n      values: [a]\n      steps:\n        - foreach:\n            values: [b]\n            steps: [Type 1]\n",
        )
        .expect_err("nested must fail");
    assert!(err.to_string().contains("nested"), "{err}");

    let err = FlowSpec::parse(
            "name: x\napp: api\nsteps:\n  - foreach:\n      values: [{a: 1}]\n      steps:\n        - Type ${each.missing}\n",
        )
        .expect_err("missing key must fail");
    assert!(err.to_string().contains("missing"), "{err}");

    let err = FlowSpec::parse(
        "name: x\napp: api\nsteps:\n  - foreach:\n      values: []\n      steps: [Type 1]\n",
    )
    .expect_err("empty values must fail");
    assert!(err.to_string().contains("values"), "{err}");

    let err = FlowSpec::parse(
        "name: x\napp: api\nsteps:\n  - foreach:\n      value: [a]\n      steps: [Type 1]\n",
    )
    .expect_err("typo'd foreach field must fail");
    assert!(err.to_string().contains("value"), "{err}");

    // ${each} against a mapping value is ambiguous — must be named.
    let err = FlowSpec::parse(
            "name: x\napp: api\nsteps:\n  - foreach:\n      values: [{a: 1}]\n      steps:\n        - Type prefix ${each}\n",
        )
        .expect_err("interpolating a mapping must fail");
    assert!(err.to_string().contains("${each.<key>}"), "{err}");
}

#[test]
fn specs_without_foreach_are_untouched() {
    // The fast path (no Value round-trip) and the semantic no-op.
    let spec = FlowSpec::parse("name: x\napp: web\nsteps:\n  - Type hello\n").expect("parses");
    assert_eq!(spec.steps.len(), 1);
}

#[test]
fn skip_unless_env_gates_on_unset_and_empty() {
    let spec: FlowSpec = FlowSpec::parse(
        "name: x\napp: web\nskip_unless_env: [SUE_FLAG_A, SUE_FLAG_B]\nsteps:\n  - Type 1\n",
    )
    .expect("parses");
    std::env::remove_var("SUE_FLAG_A");
    std::env::set_var("SUE_FLAG_B", "");
    let reason = spec.skip_reason().expect("both missing/empty");
    assert!(
        reason.contains("SUE_FLAG_A") && reason.contains("SUE_FLAG_B"),
        "names all missing vars: {reason}"
    );
    std::env::set_var("SUE_FLAG_A", "1");
    let reason = spec.skip_reason().expect("one still empty");
    assert!(!reason.contains("SUE_FLAG_A") && reason.contains("SUE_FLAG_B"));
    std::env::set_var("SUE_FLAG_B", "yes");
    assert!(spec.skip_reason().is_none(), "satisfied gate runs");
    std::env::remove_var("SUE_FLAG_A");
    std::env::remove_var("SUE_FLAG_B");
}

#[test]
fn unknown_top_level_field_is_a_named_parse_error() {
    let err = FlowSpec::parse("name: x\napp: web\nurll: http://x\nsteps:\n  - Type 1\n")
        .expect_err("typo'd field must fail");
    let msg = err.to_string();
    assert!(msg.contains("urll"), "names the field: {msg}");
}

#[test]
fn browser_block_parses_and_rejects_typos() {
    let spec = FlowSpec::parse(
            "name: x\napp: web\nurl: http://x\nbrowser:\n  viewport:\n    width: 390\n    height: 844\n    mobile: true\n  user_agent: probe\n  args: [\"--lang=fr-FR\"]\nsteps:\n  - Type 1\n",
        )
        .expect("browser block parses");
    let browser = spec.browser.expect("browser present");
    assert_eq!(browser.viewport.as_ref().map(|v| v.width), Some(390));
    assert_eq!(browser.args, vec!["--lang=fr-FR"]);

    // A dropped emulation field would change what the flow tests —
    // typos inside browser: are parse errors naming the field.
    let err = FlowSpec::parse(
            "name: x\napp: web\nurl: http://x\nbrowser:\n  viewport:\n    width: 390\n    height: 844\n    mobil: true\nsteps:\n  - Type 1\n",
        )
        .expect_err("typo'd viewport field must fail");
    assert!(err.to_string().contains("mobil"), "names the field: {err}");

    // Suite manifests accept the same block.
    let manifest: SuiteManifest =
        serde_yaml::from_str("browser:\n  user_agent: probe\n").expect("manifest parses");
    assert_eq!(
        manifest.browser.and_then(|b| b.user_agent).as_deref(),
        Some("probe")
    );
}

#[test]
fn typoed_assert_api_field_error_names_field_and_step_kind() {
    let err = FlowSpec::parse(
            "name: x\napp: api\nsteps:\n  - assert_api:\n      request: GET http://x\n      statuss: 200\n",
        )
        .expect_err("typo'd inner field must fail");
    let msg = err.to_string();
    assert!(msg.contains("statuss"), "names the field: {msg}");
    assert!(msg.contains("assert_api"), "names the step kind: {msg}");
}

#[test]
fn typoed_assert_spreadsheet_field_error_names_field_and_step_kind() {
    let err = FlowSpec::parse(
        "name: x\napp: web\nsteps:\n  - assert_spreadsheet:\n      path: out.xlsx\n      \
             at: B2\n      equalz: '1'\n",
    )
    .expect_err("typo'd inner field must fail");
    let msg = err.to_string();
    assert!(msg.contains("equalz"), "names the field: {msg}");
    assert!(
        msg.contains("assert_spreadsheet"),
        "names the step kind: {msg}"
    );
}

#[test]
fn assert_spreadsheet_round_trips_through_yaml() {
    let spec = FlowSpec::parse(
        "name: x\napp: web\nsteps:\n  - assert_spreadsheet:\n      path: out.xlsx\n      \
             column: Net Price\n      row_contains: \"100-100\"\n      equals: \"12.50\"\n",
    )
    .expect("parses");
    let SpecStep::AssertSpreadsheet {
        assert_spreadsheet, ..
    } = &spec.steps[0]
    else {
        panic!("expected AssertSpreadsheet");
    };
    assert_eq!(assert_spreadsheet.path, "out.xlsx");
    assert_eq!(assert_spreadsheet.column.as_deref(), Some("Net Price"));
    let text = serde_yaml::to_string(&spec.steps[0]).expect("serializes");
    let reparsed: SpecStep = serde_yaml::from_str(&text).expect("reparses");
    assert_eq!(reparsed, spec.steps[0]);
}

#[test]
fn unknown_step_key_error_names_key_and_lists_forms() {
    let err = FlowSpec::parse("name: x\napp: web\nsteps:\n  - assert_apy:\n      request: x\n")
        .expect_err("unknown step key must fail");
    let msg = err.to_string();
    assert!(msg.contains("assert_apy"), "names the key: {msg}");
    assert!(msg.contains("assert_api"), "lists recognized forms: {msg}");
}

#[test]
fn unquoted_step_with_colon_says_to_quote_it() {
    let err = FlowSpec::parse(
        "name: x\napp: vision\nsteps:\n  - Calculate 5+3 using only mouse clicks on the \
             calculator’s on-screen buttons: click 5, then +, then 3, then =.\n",
    )
    .expect_err("an unquoted `: ` splits the step into a mapping");
    let msg = err.to_string();
    assert!(msg.contains("put the whole step in quotes"), "{msg}");
    assert!(msg.contains("Calculate 5+3"), "names the step: {msg}");
    assert!(!msg.contains("assert_sql"), "no list of every form: {msg}");
    assert!(msg.len() < 200, "stays short: {msg}");

    let spec = FlowSpec::parse(
        "name: x\napp: vision\nsteps:\n  - \"Calculate 5+3 using only mouse clicks on the \
             calculator’s on-screen buttons: click 5, then +, then 3, then =.\"\n",
    )
    .expect("the quoted step parses");
    assert!(
        matches!(&spec.steps[0], SpecStep::Plain(s) if s.contains("buttons: click 5")),
        "{:?}",
        spec.steps[0]
    );
}

#[test]
fn multi_key_step_mapping_names_all_keys() {
    let err =
        FlowSpec::parse("name: x\napp: web\nsteps:\n  - assert: page shows X\n    timeout: 3\n")
            .expect_err("two-key step mapping must fail");
    let msg = err.to_string();
    assert!(msg.contains("exactly one key"), "{msg}");
    assert!(
        msg.contains("assert") && msg.contains("timeout"),
        "names both keys: {msg}"
    );
}

#[test]
fn non_string_non_mapping_step_is_rejected() {
    let err =
        FlowSpec::parse("name: x\napp: web\nsteps:\n  - 42\n").expect_err("numeric step must fail");
    assert!(err.to_string().contains("a number"), "{err}");
}

#[test]
fn spec_step_serializes_and_reparses_identically() {
    // Serialize stays derived-untagged; manual Deserialize must accept
    // exactly that wire shape.
    let spec = FlowSpec::parse(
            "name: x\napp: api\nsteps:\n  - Type 1\n  - assert: page shows X\n  - assert_api:\n      request: GET http://x\n      status: 200\n",
        )
        .expect("parses");
    let yaml = serde_yaml::to_string(&spec.steps).expect("serializes");
    let back: Vec<SpecStep> = serde_yaml::from_str(&yaml).expect("round-trips");
    assert_eq!(back, spec.steps);
}

#[test]
fn repeat_and_when_survive_a_round_trip() {
    let spec = FlowSpec::parse(
        "name: x\napp: web\nsteps:\n\
             \x20 - repeat:\n      until: page shows Done\n      max: 3\n\
             \x20     steps:\n        - Press go\n\
             \x20 - when: page shows ERROR\n    steps:\n      - Press reset\n",
    )
    .expect("parses");
    let SpecStep::Repeat { repeat } = &spec.steps[0] else {
        panic!("expected a repeat, got {:?}", spec.steps[0]);
    };
    assert_eq!((repeat.max, repeat.steps.len()), (3, 1));
    // A `when` must serialize back FLAT, not nested a level deeper.
    let yaml = serde_yaml::to_string(&spec.steps).expect("serializes");
    let back: Vec<SpecStep> = serde_yaml::from_str(&yaml).expect("round-trips");
    assert_eq!(back, spec.steps);
}

#[test]
fn a_repeat_needs_both_its_bound_and_its_condition() {
    let body = "\n      steps:\n        - Press go\n";
    for (bad, wanted) in [
        (
            format!("  - repeat:\n      until: page shows Done{body}"),
            "missing field",
        ),
        (format!("  - repeat:\n      max: 3{body}"), "missing field"),
        // A `when` with no steps is a one-key mapping, so it reaches the
        // unknown-key path - which names the shape it should have had.
        (
            "  - when: page shows X\n".to_string(),
            "`when: <cond>` with `steps:`",
        ),
    ] {
        let err = FlowSpec::parse(&format!("name: x\napp: web\nsteps:\n{bad}"))
            .expect_err("must be rejected");
        assert!(err.to_string().contains(wanted), "{err}");
    }
}

#[test]
fn a_drag_must_be_followed_by_an_assertion() {
    let bare = "name: x\napp: web\nsteps:\n  - Drag \"a\" onto \"b\"\n";
    let err = FlowSpec::parse(bare).expect_err("an unasserted drag must be refused");
    assert!(
        err.to_string().contains("must be followed by an assertion"),
        "{err}"
    );
    // A following step that is not an assertion is no better.
    let after = "name: x\napp: web\nsteps:\n  - Drag \"a\" onto \"b\"\n  - Press go\n";
    assert!(
        FlowSpec::parse(after).is_err(),
        "a non-assert successor is not enough"
    );
    // Asserted, it parses.
    let ok = "name: x\napp: web\nsteps:\n  - Drag \"a\" onto \"b\"\n  - assert: page shows Done\n";
    FlowSpec::parse(ok).expect("an asserted drag parses");
}

#[test]
fn a_drag_inside_a_block_needs_the_assertion_inside_it() {
    // The drop happened in the block, so that is where the claim about
    // it belongs - an assertion after the whole loop would not say which
    // pass moved anything.
    let inner = "name: x\napp: web\nsteps:\n  \
                     - repeat:\n      until: page shows Done\n      max: 3\n      steps:\n        \
                     - Drag \"a\" onto \"b\"\n  \
                     - assert: page shows Done\n";
    let err = FlowSpec::parse(inner).expect_err("a drag in a block must be asserted in it");
    assert!(
        err.to_string().contains("must be followed by an assertion"),
        "{err}"
    );
}

#[test]
fn version_triples_parse_strictly() {
    assert_eq!(parse_version_triple("0.2.1").expect("ok"), (0, 2, 1));
    assert_eq!(parse_version_triple("10.20.30").expect("ok"), (10, 20, 30));
    for bad in ["1.2", "v1.2.3", "1.2.3.4", "1.x.3", "", "1..3"] {
        assert!(parse_version_triple(bad).is_err(), "{bad} must be rejected");
    }
}

#[test]
fn min_version_gate_compares_triples() {
    let manifest: SuiteManifest = serde_yaml::from_str("min_version: \"0.3.0\"\n").expect("parses");
    manifest.check_min_version("0.3.0").expect("equal passes");
    manifest.check_min_version("0.10.0").expect("newer passes");
    let err = manifest
        .check_min_version("0.2.1")
        .expect_err("older engine must be refused");
    assert!(err.contains("0.3.0") && err.contains("0.2.1"), "{err}");
    // No min_version = no gate.
    assert!(SuiteManifest::default().check_min_version("0.0.1").is_ok());
}

#[test]
fn unknown_suite_manifest_field_is_rejected() {
    let err = serde_yaml::from_str::<SuiteManifest>("env_form: echo A=1\n")
        .expect_err("typo'd manifest key must fail");
    assert!(err.to_string().contains("env_form"), "{err}");
}

#[test]
fn parses_a_suite_manifest() {
    let yaml = "\
env:
  DM_BASE_URL: http://localhost:3000
before_each: pnpm seed
after_each: pnpm cleanup
order:
  - smoke/login.flow.yaml
  - templates/list.flow.yaml
";
    let manifest: SuiteManifest = serde_yaml::from_str(yaml).expect("manifest parses");
    assert_eq!(
        manifest.env.get("DM_BASE_URL").map(String::as_str),
        Some("http://localhost:3000")
    );
    assert_eq!(manifest.before_each.as_deref(), Some("pnpm seed"));
    assert_eq!(manifest.after_each.as_deref(), Some("pnpm cleanup"));
    assert_eq!(manifest.order.len(), 2);
}

#[test]
fn empty_manifest_fields_are_all_optional() {
    // A suite.yaml with just env, or an empty one, is valid.
    let manifest: SuiteManifest = serde_yaml::from_str("env: {}\n").expect("parses");
    assert!(manifest.before_each.is_none() && manifest.order.is_empty());
    assert!(manifest.env_from.is_none());
}

#[test]
fn env_from_parses_and_is_optional() {
    let manifest: SuiteManifest =
        serde_yaml::from_str("env_from: datamaker sap pick --format env\n").expect("parses");
    assert_eq!(
        manifest.env_from.as_deref(),
        Some("datamaker sap pick --format env")
    );
}

#[test]
fn discover_finds_the_nearest_manifest_walking_up() {
    let root = std::env::temp_dir().join("flowproof-suite-discover");
    let nested = root.join("smoke").join("deep");
    std::fs::create_dir_all(&nested).expect("dirs");
    std::fs::write(root.join("suite.yaml"), "env: {A: '1'}\n").expect("outer manifest");
    let spec = nested.join("x.flow.yaml");
    std::fs::write(&spec, "name: x\napp: web\nsteps:\n  - Type 1\n").expect("spec");

    let (found, dir) = SuiteManifest::discover(&spec)
        .expect("no error")
        .expect("manifest found from nested spec");
    assert_eq!(found.env.get("A").map(String::as_str), Some("1"));
    assert!(dir.ends_with("flowproof-suite-discover"));

    // Nearest wins: a manifest closer to the spec shadows the outer one.
    std::fs::write(nested.join("suite.yaml"), "env: {A: '2'}\n").expect("inner manifest");
    let (found, _) = SuiteManifest::discover(&spec)
        .expect("no error")
        .expect("manifest found");
    assert_eq!(found.env.get("A").map(String::as_str), Some("2"));
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn rejects_empty_steps() {
    let err = FlowSpec::parse("name: x\napp: calc\nsteps: []\n").expect_err("must fail");
    assert!(matches!(err, SpecError::Empty));
}
