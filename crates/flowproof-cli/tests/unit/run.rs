//! Unit tests for `src/run.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn missing_sap_secret_detail_names_the_sap_config_command() {
    let suffix = step_detail_suffix("secret ${SAP_USER} is not set in the environment");
    assert!(
        suffix.contains("Run `flowproof config sap` to set it."),
        "{suffix}"
    );
    assert!(
        !suffix.contains("flowproof config fiori"),
        "SAP_* must not point at the Fiori profile: {suffix}"
    );
}

#[test]
fn missing_fiori_secret_detail_names_the_fiori_config_command() {
    let suffix = step_detail_suffix("secret ${FIORI_USER} is not set in the environment");
    assert!(
        suffix.contains("Run `flowproof config fiori` to set it."),
        "{suffix}"
    );
    assert!(
        !suffix.contains("flowproof config sap"),
        "FIORI_* must not point at the SAP profile: {suffix}"
    );
}

#[test]
fn unrelated_missing_secret_detail_gets_no_config_command() {
    let suffix = step_detail_suffix("secret ${MATERIAL} is not set in the environment");
    assert!(
        !suffix.contains("flowproof config"),
        "suite-minted data must not get credential-profile advice: {suffix}"
    );
}
