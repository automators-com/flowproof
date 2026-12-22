//! Variables and environment for a run: `--var` and `--vars`, a suite's
//! `env:` and `env_from`, the per-flow hooks, and the identity a flow
//! runs as.

use crate::exec_guard::guard_suite_exec;
use crate::{config, default_values_path};
use flowproof_agent::FlowSpec;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub(crate) struct ValuesArgs {
    pub(crate) vars_file: Option<PathBuf>,
    pub(crate) vars: Vec<String>,
}

/// Export the manifest's `env` to the process (inherited by every flow and
/// hook). Values may carry `${VAR}` references, resolved from the ambient
/// environment — so a suite can re-map or compose existing variables.
///
/// Resolution is LAZY per entry: an unresolvable value is skipped with a
/// warning instead of aborting, so a suite-wide var one flow needs never
/// blocks a flow that doesn't reference it (an `app: api` spec needing
/// only ${DM_API} must run with ${DM_BASE_URL} unset). Flows that DO
/// reference the skipped key still fail at moment-of-use, naming the
/// variable — record and replay both resolve per-use.
pub(crate) fn apply_suite_env(manifest: &flowproof_agent::SuiteManifest) {
    for (key, value) in &manifest.env {
        match flowproof_trace::secret::resolve_refs(value) {
            Ok(resolved) => std::env::set_var(key, resolved),
            Err(e) => eprintln!(
                "warning: suite env `{key}` not set — {e}; \
                 flows that reference ${{{key}}} will fail when they use it"
            ),
        }
    }
}

#[derive(Default)]
pub(crate) struct EnvOverlay {
    pub(crate) previous: Vec<(String, Option<std::ffi::OsString>)>,
}

impl EnvOverlay {
    pub(crate) fn set(&mut self, name: &str, value: &str) {
        if !self.previous.iter().any(|(key, _)| key == name) {
            self.previous
                .push((name.to_string(), std::env::var_os(name)));
        }
        std::env::set_var(name, value);
    }

    /// The names this overlay set, in the order they were first set.
    pub(crate) fn names(&self) -> Vec<String> {
        self.previous.iter().map(|(name, _)| name.clone()).collect()
    }
}

impl Drop for EnvOverlay {
    fn drop(&mut self) {
        for (name, previous) in self.previous.iter().rev() {
            match previous {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}

pub(crate) fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn value_file_scalar(path: &Path, key: &str, value: &serde_yaml::Value) -> Result<String, String> {
    match value {
        serde_yaml::Value::String(s) => Ok(s.clone()),
        serde_yaml::Value::Bool(b) => Ok(b.to_string()),
        serde_yaml::Value::Number(n) => Ok(n.to_string()),
        serde_yaml::Value::Null
        | serde_yaml::Value::Sequence(_)
        | serde_yaml::Value::Mapping(_)
        | serde_yaml::Value::Tagged(_) => Err(format!(
            "values file {} key `{key}` must be a string, number, or bool",
            path.display()
        )),
    }
}

fn apply_values_file(path: &Path, overlay: &mut EnvOverlay) -> Result<(), String> {
    let raw =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let value: serde_yaml::Value =
        serde_yaml::from_str(&raw).map_err(|e| format!("parsing {}: {e}", path.display()))?;
    let Some(mapping) = value.as_mapping() else {
        return Err(format!(
            "values file {} must be a YAML mapping",
            path.display()
        ));
    };
    for (key, value) in mapping {
        let Some(name) = key.as_str() else {
            return Err(format!(
                "values file {} has a non-string key",
                path.display()
            ));
        };
        if !valid_env_name(name) {
            return Err(format!(
                "values file {} key `{name}` is invalid \
                 (must match [A-Za-z_][A-Za-z0-9_]*)",
                path.display()
            ));
        }
        let scalar = value_file_scalar(path, name, value)?;
        overlay.set(name, &scalar);
    }
    Ok(())
}

fn parse_var_arg(raw: &str) -> Result<(&str, &str), String> {
    let Some((name, value)) = raw.split_once('=') else {
        return Err(format!("--var `{raw}` must be KEY=VALUE"));
    };
    if !valid_env_name(name) {
        return Err(format!(
            "--var `{raw}` has invalid key `{name}` \
             (must match [A-Za-z_][A-Za-z0-9_]*)"
        ));
    }
    Ok((name, value))
}

pub(crate) fn apply_values_context(
    spec_path: &Path,
    args: &ValuesArgs,
) -> Result<EnvOverlay, String> {
    let mut overlay = EnvOverlay::default();
    let sibling = default_values_path(spec_path);
    if args.vars_file.is_none() && sibling.exists() {
        apply_values_file(&sibling, &mut overlay)?;
    }
    if let Some(path) = &args.vars_file {
        apply_values_file(path, &mut overlay)?;
    }
    for raw in &args.vars {
        let (name, value) = parse_var_arg(raw)?;
        overlay.set(name, value);
    }
    Ok(overlay)
}

/// Parse a data command's stdout into env pairs. Dotenv-ish and strict:
/// blank lines and `#` comments are skipped; everything else must be
/// `NAME=VALUE` with a `${VAR}`-legal name; the value is taken verbatim
/// (no quote stripping). Anything else is an error naming the line —
/// running flows against half-seeded data is the failure mode to prevent.
pub(crate) fn parse_env_lines(stdout: &str) -> Result<Vec<(String, String)>, String> {
    let mut pairs = Vec::new();
    for (i, line) in stdout.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            return Err(format!("env_from output line {} is not NAME=VALUE", i + 1));
        };
        let name = name.trim();
        if !valid_env_name(name) {
            return Err(format!(
                "env_from output line {} has invalid name '{name}' \
                 (must match [A-Za-z_][A-Za-z0-9_]*)",
                i + 1
            ));
        }
        pairs.push((name.to_string(), value.to_string()));
    }
    Ok(pairs)
}

/// Run the manifest's `env_from` command (if any) and export its stdout as
/// env vars — the bridge from an external data CLI (DataMaker minting test
/// data from SAP) into `${VAR}` references. Runs via `sh -c` from the
/// suite directory, with stdout captured (`.output()` — the one thing
/// `before_each` hooks structurally cannot do). Fails closed on a non-zero
/// exit or malformed output. Runs BEFORE `env:` so declared env can
/// compose/override captured values. Gated by [`guard_suite_exec`].
pub(crate) fn apply_env_from(
    manifest: &flowproof_agent::SuiteManifest,
    dir: &Path,
) -> Result<(), String> {
    let Some(command) = &manifest.env_from else {
        return Ok(());
    };
    guard_suite_exec(
        "env_from",
        command,
        &dir.join("suite.yaml").display().to_string(),
    )?;
    // The data command SEES the suite's `env:`. Minting test data almost
    // always needs the suite's base URL and credentials, and before this
    // the command ran with none of them: a mint script reading $API_BASE
    // got an empty string and failed closed downstream, which cost real
    // diagnosis time in the field.
    //
    // Two orderings are easy to conflate, and only the second changes:
    //   1. which value wins for `${VAR}` at flow time - UNCHANGED, still
    //      process env < env_from output < `env:`;
    //   2. what the env_from CHILD PROCESS sees - now `env:` too.
    // Entries are resolved against the ambient process environment only,
    // and one that does not resolve yet is skipped rather than fatal: it
    // may reference this very command's output, and it gets its turn when
    // `env:` is applied afterwards.
    let mut child = std::process::Command::new("sh");
    child.arg("-c").arg(command).current_dir(dir);
    for (key, value) in &manifest.env {
        if let Ok(resolved) = flowproof_trace::secret::resolve_refs(value) {
            child.env(key, resolved);
        }
    }
    let output = child
        .output()
        .map_err(|e| format!("env_from command failed to start: {e}"))?;
    // The command's stderr is TEED, not swallowed and not merely inherited:
    // echoed so a mint script that explains itself is audible even when it
    // succeeds (half the field diagnosis cost was a script with no voice),
    // AND kept in the error below so a programmatic caller still gets the
    // reason. Inheriting alone would have made the failure message say only
    // "see above", which is useless to `--json`.
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        eprint!("{stderr}");
    }
    if !output.status.success() {
        return Err(format!(
            "env_from command exited with {}: {}",
            output.status.code().unwrap_or(-1),
            stderr.trim()
        ));
    }
    for (name, value) in parse_env_lines(&String::from_utf8_lossy(&output.stdout))? {
        std::env::set_var(name, value);
    }
    Ok(())
}

/// Apply the suite context governing a single spec: discover the nearest
/// `suite.yaml` walking up from the spec (nearest wins), run its
/// `env_from`, export its `env`. `record` and single-spec `run` call this
/// so a flow behaves the same alone as inside its suite — the data a
/// DataMaker CLI mints at suite level reaches `${VAR}` at record time AND
/// replay time. No manifest = no-op. Returns the manifest so callers can
/// apply its non-env defaults (e.g. `browser:`) to the spec.
///
/// Before any of that: seed `${VAR}`s from `flowproof config`'s file,
/// fill-gaps-only, so a bare single-flow run with no suite at all still has
/// something to fall back on (plans/001-credential-config.md, "How it
/// reaches the flow"). This runs unconditionally, ahead of the "no
/// suite.yaml" early return below, precisely because that's the case with
/// nothing else to seed from.
pub fn apply_suite_context(
    spec_path: &Path,
) -> Result<Option<flowproof_agent::SuiteManifest>, String> {
    config::seed_env();
    let Some((manifest, dir)) =
        flowproof_agent::SuiteManifest::discover(spec_path).map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    // Name the manifest so a surprising ancestor suite.yaml is visible.
    eprintln!(
        "using suite context from {}",
        dir.join("suite.yaml").display()
    );
    manifest.check_min_version(env!("CARGO_PKG_VERSION"))?;
    apply_env_from(&manifest, &dir)?;
    apply_suite_env(&manifest);
    Ok(Some(manifest))
}

/// Dereference a flow's `session: <name>` ref against its suite's
/// `identities:`, replacing it with the named identity's inline setup - a
/// load-time copy, so the trace stays self-contained. `manifest.is_some()`
/// is the "has a governing suite" signal: a bare name with no suite is a
/// load-time error naming the missing suite. A no-op for an inline `session:`
/// or a flow with no session.
pub(crate) fn dereference_identity(
    spec: &mut FlowSpec,
    manifest: Option<&flowproof_agent::SuiteManifest>,
) -> Result<(), String> {
    let empty = std::collections::BTreeMap::new();
    let identities = manifest.map(|m| &m.identities).unwrap_or(&empty);
    spec.dereference_session(identities, manifest.is_some())
}

/// Run a suite hook via `sh -c`, with the current spec path in
/// `FLOWPROOF_SPEC`. A non-zero exit aborts the suite: seed/cleanup that
/// silently failed is exactly the fragility the eval warned about.
pub(crate) fn run_hook(command: &str, spec_path: &Path, phase: &str) -> Result<(), String> {
    guard_suite_exec(
        phase,
        command,
        &format!("the suite.yaml governing {}", spec_path.display()),
    )?;
    // The hook's stdout goes to our stderr: our stdout is `--json`'s
    // report, and one `echo` from a hook in front of it made the output
    // unparseable for every caller (the desktop app, `flowproof mcp`, CI).
    // Still visible, like `env_from`'s stderr.
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .env("FLOWPROOF_SPEC", spec_path)
        .stdout(std::process::Stdio::from(std::io::stderr()))
        .status()
        .map_err(|e| format!("{phase} hook failed to start: {e}"))?;
    if !status.success() {
        return Err(format!(
            "{phase} hook exited with {} for {}",
            status.code().unwrap_or(-1),
            spec_path.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/unit/run_context.rs"]
mod tests;
