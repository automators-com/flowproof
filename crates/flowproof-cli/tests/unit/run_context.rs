//! Unit tests for `src/run_context.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn values_context_loads_sibling_file_and_inline_overrides() {
    let dir = std::env::temp_dir().join(format!("flowproof-values-context-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).expect("temp dir");
    let spec = dir.join("case.flow.yaml");
    std::fs::write(&spec, "name: case\napp: api\nsteps: []\n").expect("spec");
    std::fs::write(
        dir.join("case.values.yaml"),
        "FP_VALUES_A_MATERIAL: M-10092\nFP_VALUES_A_SUPPLIER: 45000031\nFP_VALUES_A_ACTIVE: true\n",
    )
    .expect("values");
    std::env::remove_var("FP_VALUES_A_MATERIAL");
    std::env::remove_var("FP_VALUES_A_SUPPLIER");
    std::env::remove_var("FP_VALUES_A_ACTIVE");
    {
        let _overlay = apply_values_context(
            &spec,
            &ValuesArgs {
                vars_file: None,
                vars: vec!["FP_VALUES_A_MATERIAL=M-99999".into()],
            },
        )
        .expect("values apply");
        assert_eq!(
            std::env::var("FP_VALUES_A_MATERIAL").as_deref(),
            Ok("M-99999")
        );
        assert_eq!(
            std::env::var("FP_VALUES_A_SUPPLIER").as_deref(),
            Ok("45000031")
        );
        assert_eq!(std::env::var("FP_VALUES_A_ACTIVE").as_deref(), Ok("true"));
    }
    assert!(
        std::env::var_os("FP_VALUES_A_MATERIAL").is_none(),
        "values overlay restores the caller env"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn explicit_values_file_overrides_the_default_sibling_file() {
    let dir =
        std::env::temp_dir().join(format!("flowproof-values-explicit-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).expect("temp dir");
    let spec = dir.join("case.flow.yaml");
    let explicit = dir.join("qa.values.yaml");
    std::fs::write(&spec, "name: case\napp: api\nsteps: []\n").expect("spec");
    std::fs::write(
        dir.join("case.values.yaml"),
        "FP_VALUES_B_MATERIAL: DEFAULT\n",
    )
    .expect("default");
    std::fs::write(&explicit, "FP_VALUES_B_MATERIAL: QA\n").expect("explicit");
    std::env::remove_var("FP_VALUES_B_MATERIAL");
    {
        let _overlay = apply_values_context(
            &spec,
            &ValuesArgs {
                vars_file: Some(explicit),
                vars: Vec::new(),
            },
        )
        .expect("values apply");
        assert_eq!(std::env::var("FP_VALUES_B_MATERIAL").as_deref(), Ok("QA"));
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn parse_env_lines_is_dotenv_ish_and_strict() {
    let pairs = parse_env_lines(
        "# minted by datamaker\nMATERIAL=100-100\n\nNET_PRICE=123.45\n  PLANT=1010\n",
    )
    .expect("well-formed output parses");
    assert_eq!(
        pairs,
        vec![
            ("MATERIAL".to_string(), "100-100".to_string()),
            ("NET_PRICE".to_string(), "123.45".to_string()),
            ("PLANT".to_string(), "1010".to_string()),
        ]
    );
    // Values are verbatim — an equals sign inside the value survives.
    let pairs = parse_env_lines("QUERY=a=b\n").expect("parses");
    assert_eq!(pairs[0].1, "a=b");

    let err = parse_env_lines("MATERIAL=1\nnot key value\n").expect_err("malformed fails");
    assert!(err.contains("line 2"), "names the line: {err}");
    let err = parse_env_lines("2BAD=x\n").expect_err("bad name fails");
    assert!(err.contains("invalid name"), "{err}");
}
