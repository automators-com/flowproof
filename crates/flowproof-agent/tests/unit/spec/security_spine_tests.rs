//! Unit tests for `src/spec.rs`. Compiled as that file's `security_spine_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

fn spec(yaml: &str) -> Result<FlowSpec, SpecError> {
    FlowSpec::parse(yaml)
}

// ---- assert_no_secret_leak ----

/// The named-selector form: one `${VAR}`, or a list of them.
#[test]
fn assert_no_secret_leak_parses_named_and_list_forms() {
    let flow = spec(
            "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - prompt: hi\n  - assert_no_secret_leak: ${DB_PASSWORD}\n",
        )
        .expect("single selector parses");
    assert!(matches!(
        &flow.steps[1],
        SpecStep::AssertNoSecretLeak { assert_no_secret_leak } if assert_no_secret_leak == &["${DB_PASSWORD}"]
    ));

    let flow = spec(
            "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - prompt: hi\n  - assert_no_secret_leak:\n      - ${DB_PASSWORD}\n      - ${API_TOKEN}\n",
        )
        .expect("list form parses");
    let SpecStep::AssertNoSecretLeak {
        assert_no_secret_leak,
    } = &flow.steps[1]
    else {
        panic!("expected assert_no_secret_leak");
    };
    assert_eq!(assert_no_secret_leak, &["${DB_PASSWORD}", "${API_TOKEN}"]);
    // The selectors surface for the audit report.
    assert_eq!(
        flow.secret_leak_selectors(),
        vec!["${DB_PASSWORD}".to_string(), "${API_TOKEN}".to_string()]
    );
}

/// A non-`${VAR}` selector is a clear parse error: the point is to name a
/// secret variable, not a literal or a predicate.
#[test]
fn assert_no_secret_leak_rejects_non_var_selectors() {
    for bad in [
            "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - prompt: hi\n  - assert_no_secret_leak: hunter2\n",
            "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - prompt: hi\n  - assert_no_secret_leak: ${1BAD}\n",
            "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - prompt: hi\n  - assert_no_secret_leak:\n      - ${OK}\n      - literal\n",
        ] {
            let err = spec(bad).expect_err("non-${VAR} selector must fail");
            assert!(
                err.to_string().contains("${VAR}") || err.to_string().contains("${"),
                "names the required form: {err}"
            );
        }
}

/// Web and api flows now carry `assert_no_secret_leak`: v1 extends the
/// corpus scan to their surface text and `assert_api` bodies, so the parse
/// gate that once made it agent-only is gone. The honesty for corpus-less
/// kinds moved to execution (a capability error), not parse.
#[test]
fn assert_no_secret_leak_parses_on_web_and_api_flows() {
    let web = spec(
        "name: n\napp: web\nurl: http://x\nsteps:\n  - assert_no_secret_leak: ${DB_PASSWORD}\n",
    )
    .expect("secret-leak on web now parses");
    assert_eq!(
        web.secret_leak_assertions(),
        vec![flowproof_trace::secret_scan::LeakAssertion {
            step_index: 1,
            selectors: vec!["${DB_PASSWORD}".into()],
        }]
    );
    spec("name: n\napp: api\nsteps:\n  - assert_no_secret_leak: ${API_TOKEN}\n")
        .expect("secret-leak on api now parses");
}

/// It round-trips through serialize/reparse: one selector as a string,
/// several as a list.
#[test]
fn assert_no_secret_leak_round_trips() {
    for yaml in [
            "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - prompt: hi\n  - assert_no_secret_leak: ${DB_PASSWORD}\n",
            "name: n\napp: agent\nagent:\n  command: x\nsteps:\n  - prompt: hi\n  - assert_no_secret_leak:\n      - ${A}\n      - ${B}\n",
        ] {
            let flow = spec(yaml).expect("parses");
            let text = serde_yaml::to_string(&flow.steps).expect("serializes");
            let back: Vec<SpecStep> = serde_yaml::from_str(&text).expect("round-trips");
            assert_eq!(back, flow.steps);
        }
}

// ---- control: block ----

#[test]
fn a_control_block_parses_with_id_and_optional_metadata() {
    let flow = spec(
            "name: n\napp: web\nurl: http://x\ncontrol:\n  id: ac.customers.delete.viewer-denied\n  title: Viewer is denied deletion\nsteps:\n  - assert: page shows x\n",
        )
        .expect("control parses");
    let control = flow.control.as_ref().expect("control present");
    assert_eq!(control.id, "ac.customers.delete.viewer-denied");
    assert_eq!(control.title.as_deref(), Some("Viewer is denied deletion"));
    assert_eq!(flow.control_id(), Some("ac.customers.delete.viewer-denied"));
}

#[test]
fn a_control_id_must_be_dotted_lowercase() {
    // Uppercase, spaces, and a missing id are all parse errors.
    let err = spec(
            "name: n\napp: web\nurl: http://x\ncontrol:\n  id: AC.Customers\nsteps:\n  - assert: page shows x\n",
        )
        .expect_err("uppercase id");
    assert!(err.to_string().contains("dotted lowercase"), "{err}");

    let err = spec(
            "name: n\napp: web\nurl: http://x\ncontrol:\n  id: \"has spaces\"\nsteps:\n  - assert: page shows x\n",
        )
        .expect_err("spaces in id");
    assert!(err.to_string().contains("[a-z0-9._-]"), "{err}");

    // A typo'd key inside control: is a named parse error (deny_unknown).
    let err = spec(
            "name: n\napp: web\nurl: http://x\ncontrol:\n  ident: x\nsteps:\n  - assert: page shows x\n",
        )
        .expect_err("unknown control key");
    assert!(err.to_string().contains("ident"), "{err}");
}

/// Per-suite control-id uniqueness is a suite-load property: a duplicate
/// names both flows.
#[test]
fn duplicate_control_ids_are_a_suite_load_error_naming_both() {
    let a = spec(
            "name: A\napp: web\nurl: http://x\ncontrol:\n  id: ac.dup\nsteps:\n  - assert: page shows x\n",
        )
        .expect("a parses");
    let b = spec(
            "name: B\napp: web\nurl: http://y\ncontrol:\n  id: ac.dup\nsteps:\n  - assert: page shows y\n",
        )
        .expect("b parses");
    let c = spec(
            "name: C\napp: web\nurl: http://z\ncontrol:\n  id: ac.other\nsteps:\n  - assert: page shows z\n",
        )
        .expect("c parses");
    // Unique ids pass.
    check_control_ids([("a.flow.yaml", &a), ("c.flow.yaml", &c)]).expect("unique ids pass");
    // A duplicate fails, naming both flows.
    let err =
        check_control_ids([("a.flow.yaml", &a), ("b.flow.yaml", &b)]).expect_err("dup id fails");
    assert!(err.contains("ac.dup"), "names the id: {err}");
    assert!(
        err.contains("a.flow.yaml") && err.contains("b.flow.yaml"),
        "names both flows: {err}"
    );
    // Flows without a control block are simply ignored.
    let plain = spec("name: P\napp: web\nurl: http://x\nsteps:\n  - assert: page shows x\n")
        .expect("plain parses");
    check_control_ids([("a.flow.yaml", &a), ("p.flow.yaml", &plain)])
        .expect("control-less flows are ignored");
}

// ---- identities + untagged session ----

#[test]
fn a_bare_session_string_is_an_identity_name_and_a_mapping_is_inline() {
    let named = spec(
        "name: n\napp: web\nurl: http://x\nsession: viewer\nsteps:\n  - assert: page shows x\n",
    )
    .expect("named session parses");
    assert_eq!(
        named.session.as_ref().and_then(|s| s.name()),
        Some("viewer")
    );
    assert!(named.session.as_ref().and_then(|s| s.inline()).is_none());

    let inline = spec(
            "name: n\napp: web\nurl: http://x\nsession:\n  cookies:\n    - name: app.session\n      value: ${VIEWER_COOKIE}\nsteps:\n  - assert: page shows x\n",
        )
        .expect("inline session parses");
    let setup = inline
        .session
        .as_ref()
        .and_then(|s| s.inline())
        .expect("inline setup");
    assert_eq!(setup.cookies[0].value, "${VIEWER_COOKIE}");
}

#[test]
fn a_named_session_dereferences_against_suite_identities() {
    let mut flow = spec(
        "name: n\napp: web\nurl: http://x\nsession: viewer\nsteps:\n  - assert: page shows x\n",
    )
    .expect("parses");
    let manifest: SuiteManifest = serde_yaml::from_str(
            "identities:\n  viewer:\n    cookies:\n      - name: app.session\n        value: ${VIEWER_COOKIE}\n",
        )
        .expect("manifest with identities parses");
    assert!(manifest.identities.contains_key("viewer"));
    flow.dereference_session(&manifest.identities, true)
        .expect("dereferences");
    // The named ref is now the identity's inline setup, copied in.
    let setup = flow
        .session
        .as_ref()
        .and_then(|s| s.inline())
        .expect("dereferenced to inline");
    assert_eq!(setup.cookies[0].name, "app.session");
    assert_eq!(setup.cookies[0].value, "${VIEWER_COOKIE}");
}

#[test]
fn a_named_session_with_no_suite_is_a_load_time_error_naming_the_missing_suite() {
    let mut flow = spec(
        "name: n\napp: web\nurl: http://x\nsession: viewer\nsteps:\n  - assert: page shows x\n",
    )
    .expect("parses");
    let empty = std::collections::BTreeMap::new();
    let err = flow
        .dereference_session(&empty, false)
        .expect_err("no governing suite");
    assert!(err.contains("suite.yaml"), "names the missing suite: {err}");
    assert!(err.contains("viewer"), "names the identity: {err}");
}

#[test]
fn an_unknown_identity_name_lists_the_declared_ones() {
    let mut flow = spec(
        "name: n\napp: web\nurl: http://x\nsession: admin\nsteps:\n  - assert: page shows x\n",
    )
    .expect("parses");
    let manifest: SuiteManifest = serde_yaml::from_str(
        "identities:\n  viewer:\n    cookies:\n      - name: c\n        value: ${V}\n",
    )
    .expect("manifest parses");
    let err = flow
        .dereference_session(&manifest.identities, true)
        .expect_err("unknown identity");
    assert!(err.contains("admin"), "names the missing identity: {err}");
    assert!(err.contains("viewer"), "lists the declared ones: {err}");
}

/// An inline `session:` mapping (or no session) is untouched by
/// dereference - the shipped behavior is unchanged.
#[test]
fn dereference_is_a_noop_for_inline_and_absent_sessions() {
    let empty = std::collections::BTreeMap::new();
    let mut inline = spec(
            "name: n\napp: web\nurl: http://x\nsession:\n  cookies:\n    - name: c\n      value: ${V}\nsteps:\n  - assert: page shows x\n",
        )
        .expect("parses");
    inline
        .dereference_session(&empty, false)
        .expect("inline needs no suite");
    assert!(inline.session.as_ref().and_then(|s| s.inline()).is_some());

    let mut none = spec("name: n\napp: web\nurl: http://x\nsteps:\n  - assert: page shows x\n")
        .expect("parses");
    none.dereference_session(&empty, false).expect("no session");
    assert!(none.session.is_none());
}

#[test]
fn a_suite_identities_block_parses_with_the_session_shape() {
    let manifest: SuiteManifest = serde_yaml::from_str(
            "identities:\n  admin:\n    cookies:\n      - name: app.session\n        value: ${ADMIN_COOKIE}\n    local_storage:\n      role: admin\n",
        )
        .expect("identities parse");
    let admin = manifest.identities.get("admin").expect("admin identity");
    assert_eq!(admin.cookies[0].value, "${ADMIN_COOKIE}");
    assert_eq!(
        admin.local_storage.get("role").map(String::as_str),
        Some("admin")
    );
}

/// A flow using NONE of the new fields (no control, inline session) is
/// unchanged by this feature: no `control` key appears when serialized.
#[test]
fn a_flow_without_new_fields_omits_the_control_key() {
    let flow = spec("name: n\napp: web\nurl: http://x\nsteps:\n  - assert: page shows x\n")
        .expect("parses");
    assert!(flow.control.is_none());
    let yaml = serde_yaml::to_string(&flow).expect("serializes");
    assert!(!yaml.contains("control"), "no control key: {yaml}");
}

#[test]
fn exports_parse_and_a_flow_without_them_omits_the_key() {
    let flow = spec(
        "name: n\napp: web\nurl: http://x\nsteps:\n  - assert: page shows x\n\
             exports:\n  ORDER_NO: ${captured.order}\n  PORTAL_HINT: order ${captured.order}\n",
    )
    .expect("parses");
    assert_eq!(
        flow.exports.get("ORDER_NO").map(String::as_str),
        Some("${captured.order}")
    );
    let bare = spec("name: n\napp: web\nurl: http://x\nsteps:\n  - assert: page shows x\n")
        .expect("parses");
    let yaml = serde_yaml::to_string(&bare).expect("serializes");
    assert!(!yaml.contains("exports"), "no exports key: {yaml}");
}

/// The key becomes an env var for the rest of the suite, so a name the
/// environment cannot hold is a parse error naming the rule — not a
/// downstream flow failing over a variable that silently never set.
#[test]
fn an_export_name_that_is_not_a_legal_env_name_is_refused() {
    let err = spec(
        "name: n\napp: web\nurl: http://x\nsteps:\n  - assert: page shows x\n\
             exports:\n  order-no: ${captured.order}\n",
    )
    .expect_err("dash is not a legal env name");
    assert!(
        err.to_string().contains("order-no") && err.to_string().contains("environment variable"),
        "names the key and the rule: {err}"
    );
}

/// An agent flow has no captures, so `exports:` on one could never
/// resolve — refusing at parse beats a vocabulary that is a trap.
#[test]
fn exports_on_an_agent_flow_are_refused_at_parse() {
    let err = spec(
        "name: n\napp: agent\nagent:\n  command: run-it\nsteps:\n  - prompt: do the thing\n\
             exports:\n  OUT: ${captured.x}\n",
    )
    .expect_err("agent flows cannot export");
    assert!(
        err.to_string().contains("agent") && err.to_string().contains("captures"),
        "says why: {err}"
    );
}

const MULTI: &str = "\
name: Order across GUI and portal
apps:
  gui: {app: sap, connection: \"${SAP_CONNECTION}\"}
  portal: {app: web, url: \"${PORTAL_URL}\"}
steps:
  - in: gui
    steps:
      - Go to /nVA01
      - Remember the \"id:wnd[0]/usr/ctxtVBAK-VBELN\" as order
  - in: portal
    steps:
      - Type ${captured.order} into the \"Search\" field
      - assert: page shows ${captured.order}
";

/// The shape the feature exists for: a flow that names its own user and
/// needs nothing set in the environment.
#[test]
fn a_sap_flow_carries_its_own_login() {
    let flow = spec(
        "name: n\napp: sap\nconnection: TS3\nlogin:\n  user: obeva\n  \
             password: ${TS3_PASSWORD}\n  client: '100'\nsteps:\n  - Go to /nVA01\n",
    )
    .expect("parses");
    let login = flow.login.expect("login block");
    assert_eq!(login.user, "obeva");
    assert_eq!(login.client.as_deref(), Some("100"));
    assert_eq!(login.language, None);
}

/// A literal password is allowed on purpose — a flow must be runnable
/// with no environment at all — and it stays in the spec: `resolved()`
/// is the only thing that ever sees a value.
#[test]
fn a_login_takes_a_literal_or_a_reference() {
    std::env::set_var("SPEC_LOGIN_PW", "from-env");
    let referenced = spec(
        "name: n\napp: sap\nconnection: TS3\nlogin:\n  user: obeva\n  \
             password: ${SPEC_LOGIN_PW}\nsteps:\n  - Go to /nVA01\n",
    )
    .expect("parses")
    .login
    .expect("login")
    .resolved()
    .expect("resolves");
    assert_eq!(referenced.password, "from-env");
    std::env::remove_var("SPEC_LOGIN_PW");

    let literal = spec(
        "name: n\napp: sap\nconnection: TS3\nlogin:\n  user: obeva\n  \
             password: typed-in-the-file\nsteps:\n  - Go to /nVA01\n",
    )
    .expect("parses")
    .login
    .expect("login")
    .resolved()
    .expect("a literal needs no environment");
    assert_eq!(literal.password, "typed-in-the-file");
}

/// `login:` without `connection:` would attach to whatever session is
/// open — which may be a different user than the one named, the exact
/// silent-wrong-identity failure this feature prevents.
#[test]
fn a_login_without_a_connection_is_refused() {
    let err = spec(
        "name: n\napp: sap\nlogin:\n  user: obeva\n  password: pw\nsteps:\n  - Go to /nVA01\n",
    )
    .expect_err("refused");
    assert!(
        err.to_string().contains("connection:") && err.to_string().contains("different user"),
        "names the missing key and why it matters: {err}"
    );
}

#[test]
fn a_login_on_a_non_sap_flow_is_refused() {
    let err = spec(
        "name: n\napp: web\nurl: http://x\nlogin:\n  user: a\n  password: b\nsteps:\n  - Type 1\n",
    )
    .expect_err("refused");
    assert!(
        err.to_string().contains("sap config") && err.to_string().contains("session:"),
        "names where a web flow's authentication goes instead: {err}"
    );
}

#[test]
fn half_a_login_is_refused() {
    let err = spec(
        "name: n\napp: sap\nconnection: TS3\nlogin:\n  user: obeva\n  password: '  '\n\
             steps:\n  - Go to /nVA01\n",
    )
    .expect_err("refused");
    assert!(err.to_string().contains("both"), "{err}");
}

/// The vocabulary a same-system two-user case wants. It parses and
/// validates today; the multi-surface ENGINE still refuses to run it.
#[test]
fn a_surface_carries_its_own_login() {
    let flow = spec(
        "name: n\napps:\n  clerk: {app: sap, connection: TS3, login: {user: a, password: p}}\n\
             \x20 approver: {app: sap, connection: TS3, login: {user: b, password: q}}\n\
             steps:\n  - in: clerk\n    steps: [Go to /nVA01]\n  - in: approver\n    \
             steps: [Go to /nVA02]\n",
    )
    .expect("parses");
    assert_eq!(flow.apps["clerk"].login.as_ref().expect("login").user, "a");
    assert_eq!(
        flow.apps["approver"].login.as_ref().expect("login").user,
        "b"
    );
}

#[test]
fn a_login_on_a_non_sap_surface_is_refused() {
    let err = spec(
        "name: n\napps:\n  gui: {app: sap, connection: TS3}\n  \
             portal: {app: web, url: 'http://x', login: {user: a, password: p}}\n\
             steps:\n  - in: gui\n    steps: [Go to /nVA01]\n",
    )
    .expect_err("refused");
    assert!(
        err.to_string().contains("portal"),
        "names the surface: {err}"
    );
}

#[test]
fn a_multi_surface_flow_parses_and_round_trips() {
    let flow = spec(MULTI).expect("parses");
    assert!(flow.app.is_unset());
    assert_eq!(flow.apps.len(), 2);
    assert_eq!(flow.apps["gui"].app.id(), "sap");
    assert_eq!(flow.apps["portal"].url.as_deref(), Some("${PORTAL_URL}"));
    let SpecStep::InSurface { block } = &flow.steps[0] else {
        panic!("first step is an in-block: {:?}", flow.steps[0]);
    };
    assert_eq!(block.surface, "gui");
    assert_eq!(block.steps.len(), 2);
    // Round trip: serialize and reparse identically, in-blocks intact.
    let yaml = serde_yaml::to_string(&flow).expect("serializes");
    let back = spec(&yaml).expect("reparses");
    assert_eq!(back, flow);
}

#[test]
fn app_and_apps_are_exactly_one_of() {
    let both = spec(
            "name: n\napp: web\nurl: x\napps:\n  gui: {app: sap}\nsteps:\n  - in: gui\n    steps: [Press Enter]\n",
        )
        .expect_err("both given");
    assert!(both.to_string().contains("mutually exclusive"), "{both}");
    let neither = spec("name: n\nsteps:\n  - assert: page shows x\n").expect_err("neither given");
    assert!(
        neither.to_string().contains("`app:`") && neither.to_string().contains("`apps:`"),
        "names both spellings: {neither}"
    );
}

#[test]
fn in_blocks_bind_to_declared_surfaces_only() {
    let undeclared = spec(
        "name: n\napps:\n  gui: {app: sap}\nsteps:\n  - in: portal\n    steps: [Press Enter]\n",
    )
    .expect_err("undeclared surface");
    assert!(
        undeclared.to_string().contains("portal")
            && undeclared.to_string().contains("declared: gui"),
        "names the declared surfaces: {undeclared}"
    );
    let without_apps =
        spec("name: n\napp: web\nurl: x\nsteps:\n  - in: gui\n    steps: [Press Enter]\n")
            .expect_err("in-block without apps");
    assert!(
        without_apps.to_string().contains("needs `apps:`"),
        "{without_apps}"
    );
}

#[test]
fn multi_surface_steps_all_live_inside_blocks_and_blocks_do_not_nest() {
    let bare = spec("name: n\napps:\n  gui: {app: sap}\nsteps:\n  - Press Enter\n")
        .expect_err("bare step at top level");
    assert!(bare.to_string().contains("inside an `in:` block"), "{bare}");
    let nested = spec(
            "name: n\napps:\n  gui: {app: sap}\nsteps:\n  - in: gui\n    steps:\n      - in: gui\n        steps: [Press Enter]\n",
        )
        .expect_err("nested block");
    assert!(nested.to_string().contains("cannot nest"), "{nested}");
    let hidden = spec(
            "name: n\napps:\n  gui: {app: sap}\nsteps:\n  - in: gui\n    steps:\n      - repeat:\n          until: page shows Done\n          max: 2\n          steps:\n            - in: gui\n              steps: [Press Enter]\n",
        )
        .expect_err("block inside repeat");
    assert!(hidden.to_string().contains("cannot nest"), "{hidden}");
    let empty = spec("name: n\napps:\n  gui: {app: sap}\nsteps:\n  - in: gui\n    steps: []\n")
        .expect_err("empty block");
    assert!(empty.to_string().contains("no steps"), "{empty}");
}

/// A vision surface is a real surface now: its `window: {title}` attach
/// selector is required, geometry composes, and `window:` on a web
/// surface names the right spelling instead.
#[test]
fn surface_window_config_attaches_vision_and_pins_geometry() {
    let flow = spec(
            "name: n\napps:\n  citrix:\n    app: vision\n    window: {title: \"Citrix Receiver\", width: 1280, height: 720}\nsteps:\n  - in: citrix\n    steps: [Press Enter]\n",
        )
        .expect("vision surface with a title parses");
    let w = flow.apps["citrix"].window.as_ref().expect("window kept");
    assert_eq!(w.title(), Some("Citrix Receiver"));
    let bare = spec(
            "name: n\napps:\n  citrix: {app: vision}\nsteps:\n  - in: citrix\n    steps: [Press Enter]\n",
        )
        .expect_err("vision needs its attach title");
    assert!(bare.to_string().contains("needs `window:"), "{bare}");
    let web = spec(
            "name: n\napps:\n  portal:\n    app: web\n    url: http://x\n    window: {width: 800, height: 600}\nsteps:\n  - in: portal\n    steps: [Press Enter]\n",
        )
        .expect_err("window on web");
    assert!(web.to_string().contains("browser: viewport"), "{web}");
    let lopsided = spec(
            "name: n\napps:\n  gui:\n    app: sap\n    window: {width: 800}\nsteps:\n  - in: gui\n    steps: [Press Enter]\n",
        )
        .expect_err("width without height");
    assert!(lopsided.to_string().contains("go together"), "{lopsided}");
}

/// Each refused surface kind names its reason and its alternative —
/// a vocabulary that parses but cannot run would be a trap.
#[test]
fn invalid_non_ui_surface_configuration_is_refused_by_name() {
    for (kind, expect) in [
        ("agent", "needs an `agent:` block"),
        ("api", "accepts assert_api"),
    ] {
        let err = spec(&format!(
            "name: n\napps:\n  s: {{app: {kind}}}\nsteps:\n  - in: s\n    steps: [Press Enter]\n"
        ))
        .expect_err("refused kind");
        assert!(
            err.to_string().contains(expect),
            "`{kind}` names its reason: {err}"
        );
    }
}

#[test]
fn surface_config_sits_on_the_right_surface() {
    let no_url = spec(
        "name: n\napps:\n  portal: {app: web}\nsteps:\n  - in: portal\n    steps: [Press Enter]\n",
    )
    .expect_err("web needs url");
    assert!(no_url.to_string().contains("needs `url:`"), "{no_url}");
    let misplaced = spec(
            "name: n\napps:\n  gui: {app: sap, url: http://x}\nsteps:\n  - in: gui\n    steps: [Press Enter]\n",
        )
        .expect_err("url on sap");
    assert!(
        misplaced.to_string().contains("web surface config"),
        "{misplaced}"
    );
    // Flow-level surface config is refused, naming where it goes.
    let flow_level = spec(
            "name: n\nurl: http://x\napps:\n  gui: {app: sap}\nsteps:\n  - in: gui\n    steps: [Press Enter]\n",
        )
        .expect_err("flow-level url");
    assert!(
        flow_level
            .to_string()
            .contains("moves into the web surface"),
        "{flow_level}"
    );
    // `assert_screenshot` PARSES in a multi-surface flow now: the
    // recorder qualifies each baseline with its surface.
    spec(
            "name: n\napps:\n  gui: {app: sap}\nsteps:\n  - in: gui\n    steps:\n      - assert_screenshot:\n          name: x\n",
        )
        .expect("screenshot in multi parses");
}

/// `browser:` is web surface config: it parses on a web surface and is
/// refused by kind elsewhere, like `url:` before it.
#[test]
fn surface_browser_config_sits_on_web_surfaces_only() {
    let flow = spec(
            "name: n\napps:\n  portal:\n    app: web\n    url: http://x\n    browser:\n      viewport: {width: 390, height: 844}\nsteps:\n  - in: portal\n    steps: [Press Enter]\n",
        )
        .expect("parses on web");
    let vp = flow.apps["portal"]
        .browser
        .as_ref()
        .and_then(|b| b.viewport.as_ref())
        .expect("viewport kept");
    assert_eq!((vp.width, vp.height), (390, 844));
    let err = spec(
            "name: n\napps:\n  gui:\n    app: sap\n    browser:\n      user_agent: x\nsteps:\n  - in: gui\n    steps: [Press Enter]\n",
        )
        .expect_err("browser on sap");
    assert!(err.to_string().contains("web surface config"), "{err}");
}

/// A lone `in:` key (block missing its `steps:`) gets a better error
/// than "unknown step key".
#[test]
fn a_bodyless_in_step_says_what_is_missing() {
    let err =
        spec("name: n\napps:\n  gui: {app: sap}\nsteps:\n  - in: gui\n").expect_err("bodyless in");
    assert!(err.to_string().contains("needs its own `steps:`"), "{err}");
}
