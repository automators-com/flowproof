//! What the replayer reports when a check made outside the app cannot be
//! made: a database that is not configured or not reachable, a request or
//! a spreadsheet path that names something never remembered or never set,
//! and a spreadsheet that is not there.

mod support;

use flowproof_replay::{run_trace, ReplayError, RunReport};
use serde_json::{json, Value};
use support::{failure, step, web_trace, Page};

fn run(test: &str, params: Value) -> Result<RunReport, ReplayError> {
    let assertion = json!({"type": "assert", "params": params});
    let trace = web_trace(test, &[step("s1", assertion, json!([]))]);
    run_trace(&trace, &mut Page::default()).map(|(report, _)| report)
}

fn reason(test: &str, params: Value) -> String {
    let report = run(test, params).expect("replay runs");
    failure(&report)
}

fn error(test: &str, params: Value) -> String {
    run(test, params)
        .expect_err("the run must end with an error")
        .to_string()
}

#[test]
fn a_database_check_without_a_configured_connection_names_the_variable() {
    let message = error(
        "sql-unconfigured",
        json!({"kind": "sql", "connection": "failpath-unset", "query": "SELECT 1",
               "expect": {"equals": "1", "timeout_ms": 0}}),
    );
    assert!(
        message.contains("FLOWPROOF_SQL_FAILPATH_UNSET"),
        "{message}"
    );
}

#[test]
fn a_database_that_cannot_be_reached_fails_the_step() {
    std::env::set_var(
        "FLOWPROOF_SQL_FAILPATH_DOWN",
        "host=127.0.0.1 port=9 user=nobody connect_timeout=2",
    );
    let reason = reason(
        "sql-unreachable",
        json!({"kind": "sql", "connection": "failpath-down", "query": "SELECT 1",
               "expect": {"timeout_ms": 0}}),
    );
    assert!(reason.contains("connecting to 'failpath-down'"), "{reason}");
}

#[test]
fn a_database_query_naming_an_unset_variable_ends_the_run_by_name() {
    let message = error(
        "sql-unset-query",
        json!({"kind": "sql", "connection": "failpath-unset",
               "query": "SELECT ${FLOWPROOF_FAILPATH_UNSET_QUERY}"}),
    );
    assert!(
        message.contains("FLOWPROOF_FAILPATH_UNSET_QUERY"),
        "{message}"
    );
}

#[test]
fn a_request_naming_something_never_remembered_fails_the_step() {
    let reason = reason(
        "api-unknown-capture",
        json!({"kind": "api", "status": 200,
               "request": {"method": "GET", "url": "http://127.0.0.1:9/orders",
                           "headers": {"X-Order": "${captured.order}"}}}),
    );
    assert!(reason.contains("order"), "{reason}");
}

#[test]
fn a_request_naming_an_unset_variable_ends_the_run_by_name() {
    let message = error(
        "api-unset-url",
        json!({"kind": "api", "status": 200,
               "request": {"method": "GET",
                           "url": "${FLOWPROOF_FAILPATH_UNSET_API}/orders"}}),
    );
    assert!(
        message.contains("FLOWPROOF_FAILPATH_UNSET_API"),
        "{message}"
    );
}

#[test]
fn a_spreadsheet_path_naming_something_never_remembered_fails_the_step() {
    let reason = reason(
        "sheet-unknown-capture",
        json!({"kind": "spreadsheet", "path": "${captured.report}", "at": "A1",
               "expect": {"equals": "Total", "timeout_ms": 0}}),
    );
    assert!(reason.contains("report"), "{reason}");
}

#[test]
fn a_spreadsheet_path_naming_an_unset_variable_ends_the_run_by_name() {
    let message = error(
        "sheet-unset-path",
        json!({"kind": "spreadsheet", "path": "${FLOWPROOF_FAILPATH_UNSET_SHEET}",
               "at": "A1"}),
    );
    assert!(
        message.contains("FLOWPROOF_FAILPATH_UNSET_SHEET"),
        "{message}"
    );
}

#[test]
fn a_spreadsheet_that_is_not_there_fails_the_step_after_its_wait() {
    let reason = reason(
        "sheet-missing",
        json!({"kind": "spreadsheet", "path": "no-such-report.xlsx", "at": "A1",
               "expect": {"contains": "Total", "timeout_ms": 0}}),
    );
    assert!(reason.contains("opening 'no-such-report.xlsx'"), "{reason}");
}
