//! Unit tests for `src/lib.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn default_values_path_mirrors_the_trace_path_convention() {
    let spec = Path::new("/tmp/example/display.flow.yaml");
    assert_eq!(
        default_values_path(spec),
        PathBuf::from("/tmp/example/display.values.yaml")
    );
}

#[test]
fn keep_open_rejects_suites_and_retries_before_execution() {
    let dir = std::env::temp_dir().join("flowproof-keep-open-suite-test");
    std::fs::create_dir_all(&dir).expect("temp directory");
    assert_eq!(
        run_cli(["run", &dir.to_string_lossy(), "--keep-open"]),
        EXIT_ERROR,
        "a suite must not pause once per flow"
    );
    std::fs::remove_dir_all(&dir).ok();

    assert_eq!(
        run_cli([
            "run",
            "insurance.flow.yaml",
            "--keep-open",
            "--retries",
            "1",
        ]),
        EXIT_ERROR,
        "inspection is one final attempt, not every retry"
    );
}

#[test]
fn record_defaults_headed_run_defaults_headless() {
    const KEY: &str = "FLOWPROOF_HEADED";
    let restore = std::env::var_os(KEY);
    std::env::remove_var(KEY);

    assert!(
        resolve_headed(false, false, true),
        "record's default is headed"
    );
    assert!(
        !resolve_headed(false, false, false),
        "run's default stays headless"
    );

    match restore {
        Some(value) => std::env::set_var(KEY, value),
        None => std::env::remove_var(KEY),
    }
}

/// With no flag a kept browser is shown, as it always was; `--headless`
/// hides it.
#[test]
fn a_kept_browser_is_shown_unless_headless_is_asked_for() {
    // Neither answer depends on an ambient FLOWPROOF_HEADED, so this
    // leaves the environment alone.
    let kept = true;
    assert!(
        resolve_headed(false, false, kept),
        "a kept browser's default is shown"
    );
    assert!(
        !resolve_headed(false, true, kept),
        "--headless must hide a kept browser"
    );
}

#[test]
fn explicit_flag_overrides_ambient_env_and_default() {
    const KEY: &str = "FLOWPROOF_HEADED";
    let restore = std::env::var_os(KEY);
    std::env::set_var(KEY, "1");

    assert!(
        !resolve_headed(false, true, true),
        "--headless must win over an ambient FLOWPROOF_HEADED and a headed default"
    );
    assert!(
        resolve_headed(true, false, false),
        "--headed must win even against run's headless default"
    );

    match restore {
        Some(value) => std::env::set_var(KEY, value),
        None => std::env::remove_var(KEY),
    }
}

/// clap accepts `doctor` with none of the four - that's deliberate
/// (there is no natural default among them), so the "pick one" error is
/// `run_cli`'s job, not clap's. Covered separately below.
#[test]
fn doctor_with_none_of_the_four_parses_but_run_cli_rejects_it() {
    assert!(Cli::try_parse_from(["flowproof", "doctor"]).is_ok());
    assert_eq!(
        run_cli(["doctor"]),
        EXIT_ERROR,
        "run_cli must name the missing choice rather than panic or silently no-op"
    );
}

#[test]
fn headed_mode_environment_is_scoped_to_the_command() {
    const KEY: &str = "FLOWPROOF_HEADED";
    let restore = std::env::var_os(KEY);

    std::env::remove_var(KEY);
    let visible_inside = with_headed_mode(true, || std::env::var_os(KEY).is_some());
    assert!(visible_inside, "the adapter sees the scoped flag");
    assert!(
        std::env::var_os(KEY).is_none(),
        "the flag is restored after"
    );

    std::env::set_var(KEY, "1");
    let hidden_inside = with_headed_mode(false, || std::env::var_os(KEY).is_some());
    assert!(
        !hidden_inside,
        "an explicit headless resolution must force-remove an ambient flag"
    );
    assert_eq!(
        std::env::var_os(KEY).as_deref(),
        Some(std::ffi::OsStr::new("1")),
        "the prior ambient value is restored after"
    );

    match restore {
        Some(value) => std::env::set_var(KEY, value),
        None => std::env::remove_var(KEY),
    }
}

#[test]
fn keep_open_environment_is_scoped_to_the_command() {
    const KEY: &str = "FLOWPROOF_KEEP_BROWSER_OPEN";
    let restore = std::env::var_os(KEY);
    std::env::remove_var(KEY);
    let visible_inside = with_keep_browser_open(true, || std::env::var_os(KEY).is_some());
    assert!(visible_inside, "the adapter sees the scoped flag");
    assert!(
        std::env::var_os(KEY).is_none(),
        "the flag is restored after"
    );
    if let Some(value) = restore {
        std::env::set_var(KEY, value);
    }
}

#[test]
fn default_trace_path_strips_flow_suffix() {
    assert_eq!(
        default_trace_path(Path::new("flows/calc.flow.yaml")),
        PathBuf::from("flows/calc.trace.jsonl")
    );
    assert_eq!(
        default_trace_path(Path::new("other.yaml")),
        PathBuf::from("other.trace.jsonl")
    );
}

#[test]
fn missing_trace_is_a_clean_error() {
    let code = run_cli(["run", "/nonexistent/calc.flow.yaml"]);
    assert_eq!(code, EXIT_ERROR);
}

#[test]
fn help_exits_zero() {
    assert_eq!(run_cli(["--help"]), EXIT_PASS);
}
