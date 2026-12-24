//! Unit tests for `src/web/locator.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::{looks_generated, native_css};

#[test]
fn text_xpath_ladder_orders_exact_label_prefix_then_case_insensitive() {
    let rungs = super::text_xpaths("Close Account");
    assert_eq!(rungs.len(), 8);
    let soft = "\u{00ad}";
    // Rung 1: exact own-text after dropping layout-only soft hyphens.
    assert!(rungs[0].contains(&format!(
        "text()[normalize-space(translate(., '{soft}', ''))='Close Account']"
    )));
    // Rung 3: label association — wrapping form and for/id pairing.
    assert!(rungs[2].contains(&format!(
        "//label[normalize-space(translate(., '{soft}', ''))='Close Account']//input"
    )));
    assert!(rungs[2].contains(&format!(
        "//input[@id = //label[normalize-space(translate(., '{soft}', ''))='Close Account']/@for]"
    )));
    assert!(rungs[2].contains("//select"));
    // Rung 6: label prefix — `Name` finds the field labelled `Name:`.
    assert!(rungs[5].contains(&format!(
        "starts-with(normalize-space(translate(., '{soft}', '')), 'Close Account')"
    )));
    // Rungs 7-8: case-insensitive fallbacks compare lowercased text.
    assert!(rungs[6].contains(&format!(
            "translate(normalize-space(translate(., '{soft}', '')), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz')='close account'"
        )));
    assert!(rungs[6].contains("translate(translate(@aria-label"));
    assert!(rungs[7].contains("starts-with(translate(normalize-space(translate(."));
    // No case-sensitive rung performs case folding: exact still wins
    // before the lowercased fallback rungs.
    for rung in &rungs[..6] {
        assert!(
            !rung.contains("ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
            "case-sensitive rung performs case folding: {rung}"
        );
    }
}

#[test]
fn text_xpath_ladder_matches_button_type_inputs_by_value() {
    let rungs = super::text_xpaths("Login");
    let soft = "\u{00ad}";
    const TYPES: &str = "(@type='submit' or @type='button' or @type='reset')";
    // Exact rungs (1-2): @value equality, gated to button-type inputs.
    for rung in [&rungs[0], &rungs[1]] {
        assert!(
            rung.contains(&format!(
                "//input[{TYPES} and translate(@value, '{soft}', '')='Login']"
            )),
            "exact rung missing value branch: {rung}"
        );
    }
    // Prefix rungs (4-5): starts-with on @value.
    for rung in [&rungs[3], &rungs[4]] {
        assert!(
            rung.contains(&format!(
                "//input[{TYPES} and starts-with(translate(@value, '{soft}', ''), 'Login')]"
            )),
            "prefix rung missing value branch: {rung}"
        );
    }
    // CI rungs (7-8): soft-hyphen-stripped, translate()-lowered @value comparison.
    assert!(rungs[6].contains(&format!(
            "//input[{TYPES} and translate(translate(@value, '{soft}', ''), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz')='login']"
        )));
    assert!(rungs[7].contains(&format!(
            "//input[{TYPES} and starts-with(translate(translate(@value, '{soft}', ''), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz'), 'login')]"
        )));
    // Label-association rungs (3, 6) never consult @value.
    assert!(!rungs[2].contains("@value"));
    assert!(!rungs[5].contains("@value"));
    // The gate is exactly the three button-ish types: no text inputs by
    // value, no input[type=image]/@alt.
    for rung in &rungs {
        assert!(
            !rung.contains("@type='image'"),
            "image input leaked: {rung}"
        );
        assert!(!rung.contains("@alt"), "alt matching leaked: {rung}");
    }
}

fn bare_locator() -> super::WebLocator {
    super::WebLocator {
        css: None,
        text: None,
        nth: None,
        cell: None,
        scope: None,
        role: None,
    }
}

/// A locator's text is what a "no element for ..." failure shows, so each
/// shape has to name what was looked for in the words the flow used.
#[test]
fn a_locator_names_what_it_looks_for() {
    let css = super::WebLocator {
        css: Some("#order".into()),
        nth: Some(2),
        ..bare_locator()
    };
    assert_eq!(css.to_string(), "css '#order' (match #2)");

    let text = super::WebLocator {
        text: Some("Greet".into()),
        ..bare_locator()
    };
    assert_eq!(text.to_string(), "text 'Greet'");

    assert_eq!(bare_locator().to_string(), "empty locator");
}

#[test]
fn a_cell_locator_names_its_column_and_row() {
    let cell = super::WebLocator {
        cell: Some(flowproof_driver::CellQuery {
            column: "Total".into(),
            anchor: "Order 7".into(),
            also: Vec::new(),
            column_field: None,
            row_id: None,
        }),
        ..bare_locator()
    };
    assert_eq!(
        cell.to_string(),
        "the \"Total\" column of the row containing \"Order 7\""
    );
}

/// The inner target of a scoped locator is named by its css, then its id,
/// then its text, the same order the driver resolves it in.
#[test]
fn a_scoped_locator_names_its_inner_target_and_container() {
    let scope = |inner_id: Option<&str>, inner_text: Option<&str>| super::WebLocator {
        scope: Some(flowproof_driver::ScopeQuery {
            container: "card".into(),
            anchor: "Order 7".into(),
            also: Vec::new(),
            inner_css: None,
            inner_id: inner_id.map(str::to_string),
            inner_text: inner_text.map(str::to_string),
            container_id: None,
        }),
        ..bare_locator()
    };
    assert_eq!(
        scope(Some("pay"), Some("Pay now")).to_string(),
        "the \"#pay\" in the card containing \"Order 7\""
    );
    assert_eq!(
        scope(None, Some("Pay now")).to_string(),
        "the \"Pay now\" in the card containing \"Order 7\""
    );
}

#[test]
fn an_a11y_locator_names_its_role_name_and_ancestor() {
    let role = |ancestor: Option<&str>| super::WebLocator {
        role: Some(super::A11yLocator {
            role: "button".into(),
            name: "Save".into(),
            ancestor_name: ancestor.map(str::to_string),
            ancestor_role: None,
        }),
        ..bare_locator()
    };
    assert_eq!(role(None).to_string(), "a11y role 'button' name 'Save'");
    assert_eq!(
        role(Some("Billing")).to_string(),
        "a11y role 'button' name 'Save' inside 'Billing'"
    );
}

/// XPath 1.0 has no escape for a quote inside a string literal: text with
/// one kind of quote is wrapped in the other, and text with both is joined
/// from pieces.
#[test]
fn xpath_literals_survive_both_kinds_of_quote() {
    assert_eq!(super::xpath_literal("Save"), "'Save'");
    assert_eq!(super::xpath_literal("Don't save"), "\"Don't save\"");
    assert_eq!(
        super::xpath_literal("Don't \"save\""),
        "concat('Don', \"'\", 't \"save\"')"
    );
}

fn report(id: &str, id_unique: bool, name: &str, name_unique: bool) -> serde_json::Value {
    serde_json::json!({
        "id": id, "id_css": if id.is_empty() { String::new() } else { format!("#{id}") },
        "id_unique": id_unique,
        "name": name,
        "name_css": if name.is_empty() { String::new() } else { format!("input[name=\"{name}\"]") },
        "name_unique": name_unique,
    })
}

/// The Fiori login page from #907: its fields carry stable ids.
#[test]
fn a_unique_stable_id_is_the_native_selector() {
    assert_eq!(
        native_css(&report("USERNAME_FIELD-inner", true, "sap-user", true)),
        Some("#USERNAME_FIELD-inner".into())
    );
}

#[test]
fn a_generated_or_shared_id_falls_back_to_a_unique_name() {
    let want = Some("input[name=\"sap-user\"]".to_string());
    assert_eq!(
        native_css(&report("__xmlview0--user", true, "sap-user", true)),
        want
    );
    assert_eq!(native_css(&report("user", false, "sap-user", true)), want);
    assert_eq!(native_css(&report("", false, "sap-user", true)), want);
}

#[test]
fn nothing_unique_and_stable_records_nothing() {
    assert_eq!(native_css(&report("", false, "", false)), None);
    assert_eq!(native_css(&report("M0:46:::1:34", true, "q", false)), None);
    assert_eq!(native_css(&report("ember1234", true, "", false)), None);
}

#[test]
fn framework_ids_look_generated() {
    for id in [
        "__xmlview0--loginButton",
        "__button3",
        "__text6-__clone0",
        "M0:46:::1:34",
        ":r1:",
        "ember1234",
        "input-1683",
    ] {
        assert!(looks_generated(id), "{id}");
    }
    for id in [
        "USERNAME_FIELD-inner",
        "LOGIN_LINK",
        "sap-user",
        "application-Shell-home-component---app--table",
        "email",
        "step2",
    ] {
        assert!(!looks_generated(id), "{id}");
    }
}
