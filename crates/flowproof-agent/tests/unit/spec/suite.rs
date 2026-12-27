//! Unit tests for `src/spec/suite.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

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
