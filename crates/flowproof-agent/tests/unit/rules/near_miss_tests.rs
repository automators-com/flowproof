//! Unit tests for `src/rules.rs`. Compiled as that file's `near_miss_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! A step that starts like a known form but does not finish like one is
//! answered with that form, so the author sees what was expected.

use super::*;

fn plain(text: &str) -> Result<Vec<ResolvedAction>, RulesError> {
    resolve_step("web", &SpecStep::Plain(text.to_string()))
}

/// Why `result` was not understood.
fn reason(result: Result<Vec<ResolvedAction>, RulesError>) -> String {
    match result {
        Err(RulesError::Unresolvable { reason, .. }) => reason,
        other => panic!("expected a step the rules do not understand, got {other:?}"),
    }
}

/// Every step in `steps` is refused with a hint that starts with `hint`.
fn all_hint(steps: &[&str], hint: &str) {
    for step in steps {
        let why = reason(plain(step));
        assert!(why.starts_with(hint), "'{step}' -> {why}");
    }
}

#[test]
fn a_malformed_scroll_names_the_scroll_forms() {
    all_hint(
        &[r#"Scroll the "List" sideways"#, "Scroll sideways"],
        "expected 'Scroll the [2nd ]\"<target>\" to the top|bottom'",
    );
}

#[test]
fn a_malformed_type_names_the_type_forms() {
    all_hint(
        &[
            r#"Type abc into the "Name" box"#,
            "Type abc into the name box",
            "Type abc into the 2nd name field",
        ],
        "expected 'Type <text> into the [2nd ]\"<label>\" field'",
    );
}

#[test]
fn a_malformed_upload_names_the_upload_forms() {
    all_hint(
        &[
            r#"Upload a.txt into the "Avatar" box"#,
            "Upload a.txt into the avatar box",
            "Upload a.txt into the 2nd avatar field",
            "Upload a.txt",
        ],
        "expected 'Upload <path> into the [2nd ]\"<label>\" field'",
    );
}

#[test]
fn a_malformed_select_names_the_select_forms() {
    all_hint(
        &[
            r#"Select Admin from the "Role" menu"#,
            "Select Admin from the 2nd role field",
            "Select Admin",
        ],
        "expected 'Select <option> from the [2nd ]\"<label>\" field|dropdown'",
    );
}

#[test]
fn a_malformed_replace_names_the_replace_forms() {
    all_hint(
        &[
            r#"Replace the "Name" box with Ada"#,
            "Replace the 2nd name field with Ada",
        ],
        "expected 'Replace the [2nd ]\"<label>\" field with <text>'",
    );
}

#[test]
fn a_malformed_count_capture_names_its_form() {
    all_hint(
        &[
            "Remember how many rows appear as total",
            r#"Remember how many "Row" exist"#,
        ],
        "expected 'Remember how many \"<target>\" appear as <name>'",
    );
}

#[test]
fn a_malformed_capture_names_its_form() {
    all_hint(
        &[
            r#"Remember the "Total" for later"#,
            "Remember the total as amount",
        ],
        "expected 'Remember the [2nd ]\"<target>\" as <name>'",
    );
}

#[test]
fn a_capture_name_must_be_lowercase() {
    all_hint(
        &[
            r#"Remember the "Total" as Total"#,
            r#"Remember how many "Row" appear as Total"#,
        ],
        "a capture name must start with a lowercase letter",
    );
}

#[test]
fn a_malformed_clear_names_the_clear_forms() {
    all_hint(
        &[r#"Clear the "Name" box"#, "Clear the name box"],
        "expected 'Clear the [2nd ]\"<label>\" field'",
    );
}

#[test]
fn a_malformed_button_press_names_the_press_forms() {
    all_hint(
        &[r#"Press the "Save" link"#, "Press the save link"],
        "expected 'Press the [2nd ]\"<label>\" button'",
    );
}

#[test]
fn a_malformed_right_click_names_its_forms() {
    all_hint(
        &[r#"Right-click "Row" now"#, "Right-click Row"],
        "expected 'Right-click \"<text>\"'",
    );
}

#[test]
fn a_malformed_double_click_names_its_forms() {
    all_hint(
        &[r#"Double-click "Row" now"#, "Double-click Row"],
        "expected 'Double-click \"<text>\"'",
    );
}

#[test]
fn a_malformed_hover_names_its_forms() {
    all_hint(
        &[r#"Hover over "Menu" now"#, "Hover over Menu"],
        "expected 'Hover over \"<text>\"'",
    );
}

#[test]
fn a_malformed_drag_names_its_forms() {
    all_hint(
        &[
            r#"Drag Card onto "Done""#,
            r#"Drag "Card" to "Done""#,
            r#"Drag "Card" onto Done"#,
            r#"Drag "Card" onto "Done" slowly"#,
        ],
        "expected 'Drag \"<source>\" onto \"<target>\"'",
    );
}

#[test]
fn a_malformed_click_names_the_click_forms() {
    all_hint(
        &[
            r#"Click "Save" now"#,
            "Click Save",
            // Each of these starts like a click at a point inside the
            // element and is not one.
            r#"Click "Save" twice at 10%,20%"#,
            "Click Save at 10%,20%",
            r#"Click "Save" at 10,20"#,
            r#"Click "Save" at noon"#,
        ],
        "expected 'Click \"<text>\"'",
    );
}

/// `Check` has no hint of its own: a check step that is not a checkbox
/// form gets the general list of forms.
#[test]
fn a_malformed_check_gets_the_general_hint() {
    all_hint(
        &[
            r#"Check the "Remember me" box"#,
            "Check the remember box",
            "Uncheck the 2nd remember checkbox",
        ],
        "expected 'Type <text> into the <id>|\"<label>\" field'",
    );
}

/// A target whose quote is never closed is not a target, and an ordinal on
/// a bare id is not a form: each verb answers with its own hint.
#[test]
fn an_unclosed_quote_or_a_numbered_id_gets_the_hint_of_its_verb() {
    let general = "expected 'Type <text> into the <id>|\"<label>\" field'";
    for (step, hint) in [
        (r#"Scroll the "List"#, "expected 'Scroll the"),
        (
            r#"Type abc into the "Name"#,
            "expected 'Type <text> into the [2nd ]",
        ),
        (
            r#"Upload a.txt into the "Avatar"#,
            "expected 'Upload <path>",
        ),
        (
            r#"Select Admin from the "Role"#,
            "expected 'Select <option>",
        ),
        (r#"Remember how many "Row"#, "expected 'Remember how many"),
        (r#"Remember the "Total"#, "expected 'Remember the [2nd ]"),
        (r#"Check the "Remember me"#, general),
        (r#"Clear the "Name"#, "expected 'Clear the"),
        ("Clear the 2nd name field", "expected 'Clear the"),
        (r#"Press the "Save"#, "expected 'Press the [2nd ]"),
        ("Press the 2nd save button", "expected 'Press the [2nd ]"),
        (r#"Right-click "Row"#, "expected 'Right-click"),
        (r#"Double-click "Row"#, "expected 'Double-click"),
        (r#"Hover over "Menu"#, "expected 'Hover over"),
        (r#"Click "Save"#, "expected 'Click"),
        (r#"Click "Save at 10%,20%"#, "expected 'Click"),
    ] {
        let why = reason(plain(step));
        assert!(why.starts_with(hint), "'{step}' -> {why}");
    }
}
