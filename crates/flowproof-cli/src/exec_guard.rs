//! Consent before flowproof runs a command somebody else wrote: a suite's
//! shell (`env_from`, `before_each`, `after_each`) or a program named in a
//! flow spec (`agent.command`, an MCP server, a Windows `app.command`).
//! Refused unless the process was started with `--allow-exec` or
//! `FLOWPROOF_ALLOW_EXEC` is set.

use flowproof_agent::FlowSpec;

/// Process-wide consent for running suite-authored shell. A `suite.yaml`'s
/// `env_from`, `before_each` and `after_each` are executed through `sh -c`,
/// so a flow run inside an untrusted directory tree would otherwise run that
/// suite's shell just by being replayed near it (the nearest ancestor
/// `suite.yaml` is discovered automatically). Default deny.
static SUITE_EXEC_ALLOWED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Opt this process in to running suite-authored shell. The CLI calls this
/// for `--allow-exec`; trusted embedders (the Python binding, tests) that own
/// the suite they are running call it too. `FLOWPROOF_ALLOW_EXEC=1` is an
/// equal opt-in for non-interactive callers (CI) that cannot answer a prompt.
pub fn allow_suite_exec() {
    SUITE_EXEC_ALLOWED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether an env-var value opts in: `1` or `true` (any case). Kept pure so
/// the parse is testable on its own. Non-UTF-8 values never opt in.
pub(crate) fn exec_env_opt_in(value: Option<std::ffi::OsString>) -> bool {
    match value.as_deref().and_then(|v| v.to_str()) {
        Some(v) => v == "1" || v.eq_ignore_ascii_case("true"),
        None => false,
    }
}

/// The consent decision, pure so it is testable without global state: either
/// the process opted in, or the environment did.
pub(crate) fn decide_suite_exec(process_opted_in: bool, env_opted_in: bool) -> bool {
    process_opted_in || env_opted_in
}

fn suite_exec_allowed() -> bool {
    decide_suite_exec(
        SUITE_EXEC_ALLOWED.load(std::sync::atomic::Ordering::Relaxed),
        exec_env_opt_in(std::env::var_os("FLOWPROOF_ALLOW_EXEC")),
    )
}

/// The refusal shown when suite-authored shell is blocked. Pure so a test can
/// assert it names the command, its source, and both ways to allow it.
pub(crate) fn suite_exec_refusal(phase: &str, command: &str, source: &str) -> String {
    format!(
        "refusing to run the suite's {phase} command without consent.\n\
         It comes from {source} and would execute this shell:\n    {command}\n\
         flowproof does not run suite-authored shell by default: a flow run \
         inside an untrusted folder would otherwise execute its suite.yaml. \
         If you trust this suite, re-run with --allow-exec (or set \
         FLOWPROOF_ALLOW_EXEC=1)."
    )
}

/// Gate a suite shell surface (`env_from`, `before_each`, `after_each`).
/// `Ok(())` only when the process or environment has consented; otherwise a
/// refusal naming the exact command and the file it came from.
pub(crate) fn guard_suite_exec(phase: &str, command: &str, source: &str) -> Result<(), String> {
    if suite_exec_allowed() {
        Ok(())
    } else {
        Err(suite_exec_refusal(phase, command, source))
    }
}

/// The refusal shown when a spec-authored program is blocked. Pure so a test
/// can assert it names the command and both ways to allow it.
pub(crate) fn spec_exec_refusal(what: &str, command: &str) -> String {
    format!(
        "refusing to run {what} without consent.\n\
         It would execute this program, authored in the flow spec:\n    {command}\n\
         flowproof does not run a spec's agent.command or MCP server command by \
         default: recording a flow from an untrusted source would otherwise run \
         its author's program. If you trust this flow, re-run with --allow-exec \
         (or set FLOWPROOF_ALLOW_EXEC=1)."
    )
}

/// Gate a program authored in the flow spec that `record` spawns as a real
/// process — an `agent.command` or an `mcp.*.command`. A spec is executable
/// code, so recording a flow from an untrusted source would otherwise run its
/// author's program. Same consent as the suite shell (`--allow-exec` /
/// `FLOWPROOF_ALLOW_EXEC`); only `record` reaches this, never replay.
pub(crate) fn guard_spec_exec(what: &str, command: &str) -> Result<(), String> {
    if suite_exec_allowed() {
        Ok(())
    } else {
        Err(spec_exec_refusal(what, command))
    }
}

/// Refuse the arbitrary program a flow's `app: { command, window_title }`
/// (Windows launch driver) would start on record, unless consented — the same
/// gate and `--allow-exec` consent as `agent.command` (audit A2). Covers the
/// top-level `app:` and every surface's `app:`. Record-only; a windows flow's
/// command also launches on replay from the trace header, gated separately
/// (tracked follow-up).
pub(crate) fn guard_launch_exec(spec: &FlowSpec) -> Result<(), String> {
    if let Some((command, _)) = spec.app.launch_parts() {
        guard_spec_exec("the app command", command)?;
    }
    for surface in spec.apps.values() {
        if let Some((command, _)) = surface.app.launch_parts() {
            guard_spec_exec("the app command", command)?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/unit/exec_guard.rs"]
mod tests;
