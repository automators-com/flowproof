//! Unit tests for `src/rules.rs`. Compiled as that file's `spreadsheet_assertion_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn assert_spreadsheet_by_at_threads_through() {
    let spec: crate::spec::SpreadsheetAssertSpec = serde_yaml::from_str(
        "path: ${captured.pir_export}\nsheet: Sheet1\nat: B2\nequals: \"12.50\"\n",
    )
    .expect("spec parses");
    let step = SpecStep::AssertSpreadsheet {
        assert_spreadsheet: spec,
    };
    let actions = resolve_step("web", &step).expect("resolves");
    let ResolvedAction::AssertSpreadsheet {
        path,
        sheet,
        at,
        column,
        row_contains,
        equals,
        ..
    } = &actions[0]
    else {
        panic!("expected AssertSpreadsheet");
    };
    // A raw ref passes through untouched — resolution is probe-time only.
    assert_eq!(path, "${captured.pir_export}");
    assert_eq!(sheet.as_deref(), Some("Sheet1"));
    assert_eq!(at.as_deref(), Some("B2"));
    assert_eq!(column, &None);
    assert_eq!(row_contains, &None);
    assert_eq!(equals.as_deref(), Some("12.50"));
}

#[test]
fn assert_spreadsheet_by_column_and_row_contains_threads_through() {
    let spec: crate::spec::SpreadsheetAssertSpec = serde_yaml::from_str(
        "path: pir.xlsx\ncolumn: Net Price\nrow_contains: \"100-100\"\ncontains: \"12\"\n",
    )
    .expect("spec parses");
    let actions = resolve_step(
        "web",
        &SpecStep::AssertSpreadsheet {
            assert_spreadsheet: spec,
        },
    )
    .expect("resolves");
    let ResolvedAction::AssertSpreadsheet {
        at,
        column,
        row_contains,
        contains,
        ..
    } = &actions[0]
    else {
        panic!("expected AssertSpreadsheet");
    };
    assert_eq!(at, &None);
    assert_eq!(column.as_deref(), Some("Net Price"));
    assert_eq!(row_contains.as_deref(), Some("100-100"));
    assert_eq!(contains.as_deref(), Some("12"));
}

#[test]
fn assert_spreadsheet_neither_at_nor_anchor_is_a_spec_error() {
    let spec: crate::spec::SpreadsheetAssertSpec =
        serde_yaml::from_str("path: pir.xlsx\n").expect("parses");
    let err = resolve_step(
        "web",
        &SpecStep::AssertSpreadsheet {
            assert_spreadsheet: spec,
        },
    )
    .expect_err("no cell address at all must fail early");
    assert!(
        err.to_string().contains("`at`") && err.to_string().contains("row_contains"),
        "names both forms: {err}"
    );
}

#[test]
fn assert_spreadsheet_both_at_and_anchor_is_a_spec_error() {
    let spec: crate::spec::SpreadsheetAssertSpec =
        serde_yaml::from_str("path: pir.xlsx\nat: B2\ncolumn: Net Price\nrow_contains: x\n")
            .expect("parses");
    let err = resolve_step(
        "web",
        &SpecStep::AssertSpreadsheet {
            assert_spreadsheet: spec,
        },
    )
    .expect_err("at and column/row_contains together is a contradiction");
    assert!(err.to_string().contains("not both"), "{err}");
}

#[test]
fn assert_spreadsheet_column_without_row_contains_is_a_spec_error() {
    let spec: crate::spec::SpreadsheetAssertSpec =
        serde_yaml::from_str("path: pir.xlsx\ncolumn: Net Price\n").expect("parses");
    let err = resolve_step(
        "web",
        &SpecStep::AssertSpreadsheet {
            assert_spreadsheet: spec,
        },
    )
    .expect_err("a header alone cannot name a row");
    assert!(err.to_string().contains("together"), "{err}");
}

#[test]
fn assert_spreadsheet_both_equals_and_contains_is_a_spec_error() {
    let spec: crate::spec::SpreadsheetAssertSpec =
        serde_yaml::from_str("path: pir.xlsx\nat: A1\nequals: x\ncontains: y\n").expect("parses");
    let err = resolve_step(
        "web",
        &SpecStep::AssertSpreadsheet {
            assert_spreadsheet: spec,
        },
    )
    .expect_err("one question, two spellings");
    assert!(
        err.to_string().contains("at most one of equals/contains"),
        "{err}"
    );
}
