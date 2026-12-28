//! The MCP boundary of an agent flow: standing in for each declared server at record and at replay.

use super::*;

/// How long to wait for a stand-in's out file after the agent exits. The
/// agent closing its side prompts the stand-in to write and exit, but the
/// stand-in is a grandchild that may flush a beat later, so the read polls
/// briefly rather than racing the rename.
pub(super) const MCP_OUT_WAIT: Duration = Duration::from_secs(10);

/// The MCP boundary set up for one phase, across both transports.
///
/// A stdio server uses the file contract: the per-run temp dir holds the
/// `<server>.plan.json` the stand-in reads and the `<server>.out.json` it
/// writes. An http server has NO plan/out files - flowproof hosts an
/// in-process [`McpHttpServer`] and reads its verdict from shared memory
/// after the agent exits. Both inject one env var pointing the agent's MCP
/// config at flowproof instead of the real server.
///
/// `None` when the spec declares no `mcp:` servers, so an mcp-less flow is
/// byte-for-byte the flow it always was.
pub(super) struct McpContext {
    pub(super) dir: PathBuf,
    pub(super) mode: &'static str,
    /// stdio servers: (server name, `FLOWPROOF_MCP_SERVER_<NAME>`).
    pub(super) stdio: Vec<(String, String)>,
    /// http servers: (server name, `FLOWPROOF_MCP_URL_<NAME>`, the live
    /// in-process listener whose captured/served/divergence is read after
    /// the run).
    pub(super) http: Vec<(String, String, McpHttpServer)>,
}

impl McpContext {
    /// Prepare the boundary for `mode` (`"record"` or `"replay"`): make the
    /// run dir and write each server's plan. In replay the plan carries the
    /// recorded lane from `trace_mcp`. Returns `None` for an mcp-less flow.
    pub(super) fn setup(
        spec: &FlowSpec,
        mode: &'static str,
        trace_mcp: &BTreeMap<String, McpServerTrace>,
    ) -> Result<Option<Self>, String> {
        if spec.mcp.is_empty() {
            return Ok(None);
        }
        // A per-setup nonce so record and replay in one process get distinct
        // dirs and a re-run starts clean.
        let dir = std::env::temp_dir().join(format!(
            "flowproof-mcp-{}-{}-{mode}",
            std::process::id(),
            mcp_nonce()
        ));
        std::fs::create_dir_all(&dir).map_err(|e| format!("creating MCP run dir: {e}"))?;

        let mut stdio = Vec::new();
        let mut http = Vec::new();
        for server in &spec.mcp {
            // MCP mocks are the per-server tools with a non-null result -
            // the same "a name-only entry is a declaration" rule the model
            // boundary uses.
            let mocks = server_mocks(server);
            let (calls, events) = if mode == "replay" {
                trace_mcp
                    .get(&server.name)
                    .map(|t| (t.calls.clone(), t.events.clone()))
                    .unwrap_or_default()
            } else {
                (Vec::new(), Vec::new())
            };
            // Exactly one transport (the spec validator guaranteed the
            // choice): a stdio `command:` flowproof stands in as, or a
            // streamable-HTTP `url:` flowproof hosts a listener for.
            match (&server.command, &server.url) {
                (Some(command), _) => {
                    let command = flowproof_trace::secret::resolve_refs(command)
                        .map_err(|e| e.to_string())?;
                    let plan = McpPlan {
                        mode: mode.to_string(),
                        command,
                        mocks,
                        calls,
                        events,
                    };
                    let plan_path = dir.join(format!("{}.plan.json", server.name));
                    std::fs::write(
                        &plan_path,
                        serde_json::to_string(&plan).map_err(|e| e.to_string())?,
                    )
                    .map_err(|e| format!("writing {}: {e}", plan_path.display()))?;
                    stdio.push((server.name.clone(), stdio_env_var_name(&server.name)));
                }
                (None, Some(url)) => {
                    // Ephemeral (0) by default; a fixed `port:` for a flow
                    // whose agent cannot be handed the port at launch.
                    let port = server.port.unwrap_or(0);
                    let listener = if mode == "replay" {
                        McpHttpServer::replay(calls, events, mocks, port)
                    } else {
                        let url = flowproof_trace::secret::resolve_refs(url)
                            .map_err(|e| e.to_string())?;
                        McpHttpServer::record(&url, mocks, port)
                    }
                    .map_err(|e| {
                        format!("starting the MCP HTTP listener for `{}`: {e}", server.name)
                    })?;
                    http.push((
                        server.name.clone(),
                        url_env_var_name(&server.name),
                        listener,
                    ));
                }
                // The validator rejects a server naming neither transport,
                // so this is unreachable in practice; fail loudly rather
                // than skip it silently if that ever changes.
                (None, None) => {
                    return Err(format!(
                        "mcp server `{}` names no transport (should have been rejected at parse)",
                        server.name
                    ));
                }
            }
        }
        Ok(Some(McpContext {
            dir,
            mode,
            stdio,
            http,
        }))
    }

    /// The env the agent's process needs: the run dir and mode (for the
    /// stdio stand-in), one `FLOWPROOF_MCP_SERVER_<NAME>` per stdio server
    /// pointing at this executable's `mcp-stdio` subcommand, and one
    /// `FLOWPROOF_MCP_URL_<NAME>` per http server pointing at its in-process
    /// listener. The SUT's MCP config points each server at its variable -
    /// the documented contract.
    pub(super) fn env_vars(&self) -> Result<BTreeMap<String, String>, String> {
        let mut env = BTreeMap::new();
        env.insert(
            "FLOWPROOF_MCP_DIR".to_string(),
            self.dir.display().to_string(),
        );
        env.insert("FLOWPROOF_MCP_MODE".to_string(), self.mode.to_string());

        if !self.stdio.is_empty() {
            // `current_exe()` is the flowproof binary in production. An
            // explicit `FLOWPROOF_MCP_EXE` overrides it for the cases where
            // it is not: a wrapper on PATH, or a test harness driving
            // `run_cli` in-process (where `current_exe()` is the test binary,
            // not flowproof). Only the stdio transport spawns a subprocess,
            // so an http-only flow never needs the exe.
            let exe = match std::env::var("FLOWPROOF_MCP_EXE") {
                Ok(path) if !path.trim().is_empty() => path,
                _ => std::env::current_exe()
                    .map_err(|e| format!("finding the flowproof executable for mcp-stdio: {e}"))?
                    .display()
                    .to_string(),
            };
            for (name, var) in &self.stdio {
                // The exe path is quoted so an argv splitter survives spaces
                // in it; the agent spawns this command as its MCP server.
                env.insert(var.clone(), format!("\"{exe}\" mcp-stdio --server {name}"));
            }
        }

        for (_name, var, listener) in &self.http {
            // The listener's own endpoint URL, `http://127.0.0.1:<port>/mcp`.
            env.insert(var.clone(), listener.url());
        }
        Ok(env)
    }

    /// After a RECORD run: read each server's out file, enforce the progress
    /// guard (a declared server the agent never contacted), and fold the
    /// captured calls plus the snapshotted mocks into the trace.
    pub(super) fn collect_record(
        &self,
        spec: &FlowSpec,
    ) -> Result<BTreeMap<String, McpServerTrace>, String> {
        let mut out = BTreeMap::new();
        // stdio servers: read the out file the stand-in wrote.
        for (name, _var) in &self.stdio {
            let out_path = self.dir.join(format!("{name}.out.json"));
            let parsed =
                read_out(&out_path).ok_or_else(|| stdio_missing_out_guard(name, &out_path))?;
            if let Some(err) = &parsed.error {
                return Err(format!("recording the MCP server `{name}` failed: {err}"));
            }
            // A real MCP client handshakes with `initialize`, so an empty
            // lane means something went wrong AFTER the stand-in ran - a
            // different fact from the stand-in never running at all.
            if parsed.calls.is_empty() {
                return Err(stdio_empty_lane_guard(name, &out_path));
            }
            out.insert(
                name.clone(),
                McpServerTrace {
                    mocks: server_mocks_by_name(spec, name),
                    calls: parsed.calls,
                    events: parsed.events,
                },
            );
        }
        // http servers: read the captured lane straight from the live
        // in-process listener (no out file).
        for (name, _var, listener) in &self.http {
            // A named record failure (a server-initiated request mid-response)
            // is surfaced with its own message, not swallowed.
            if let Some(err) = &listener.log().record_error {
                return Err(format!("recording the MCP server `{name}` failed: {err}"));
            }
            let calls = listener.captured();
            if calls.is_empty() {
                return Err(http_wiring_guard(name));
            }
            out.insert(
                name.clone(),
                McpServerTrace {
                    mocks: server_mocks_by_name(spec, name),
                    calls,
                    events: listener.events(),
                },
            );
        }
        Ok(out)
    }

    /// After a REPLAY run: a divergence on any lane fails the run with its
    /// reason; fewer served than recorded on any lane fails it too (the
    /// `reproduced` analog for the MCP boundary).
    pub(super) fn check_replay(
        &self,
        _spec: &FlowSpec,
        trace_mcp: &BTreeMap<String, McpServerTrace>,
    ) -> Result<(), String> {
        let expected = |name: &str| trace_mcp.get(name).map(|t| t.calls.len()).unwrap_or(0);
        // stdio servers: read the out file the stand-in wrote.
        for (name, _var) in &self.stdio {
            let out_path = self.dir.join(format!("{name}.out.json"));
            let parsed =
                read_out(&out_path).ok_or_else(|| stdio_missing_out_guard(name, &out_path))?;
            if let Some(div) = &parsed.divergence {
                return Err(format!(
                    "the MCP server `{name}` diverged at call {}: {}",
                    div.index + 1,
                    div.detail
                ));
            }
            let served = parsed.served.unwrap_or(0);
            if served != expected(name) {
                return Err(format!(
                    "the agent made {served} MCP calls to `{name}`, the recording has {}",
                    expected(name)
                ));
            }
        }
        // http servers: read the verdict straight from the live listener.
        for (name, _var, listener) in &self.http {
            let log = listener.log();
            if let Some(div) = &log.divergence {
                return Err(format!(
                    "the MCP server `{name}` diverged at call {}: {}",
                    div.index + 1,
                    div.detail
                ));
            }
            if log.served != expected(name) {
                return Err(format!(
                    "the agent made {} MCP calls to `{name}`, the recording has {}",
                    log.served,
                    expected(name)
                ));
            }
        }
        Ok(())
    }
}

impl Drop for McpContext {
    fn drop(&mut self) {
        // The run dir is scratch: plans in, outs out, nothing to keep.
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The stdio record-time guard when NO out file appeared: the stand-in
/// either never ran or died before writing.
///
/// This used to be shared with the empty-lane case below and asserted a
/// single cause - "its config still points at the real server" - as fact.
/// An adopter proved that wrong the expensive way: their agent HAD spawned
/// the stand-in (verified by the real server logging its parent process as
/// `flowproof mcp-stdio --server files`), calls went through it, and the
/// message still sent them to debug wiring that was already correct. So
/// these now say what was OBSERVED and offer causes as possibilities.
pub(super) fn stdio_missing_out_guard(server: &str, out_path: &Path) -> String {
    format!(
        "no recording appeared for the MCP server `{server}`: flowproof's stand-in wrote \
         nothing to {}.\n\
         Most likely its config still points at the real server, so the stand-in never ran \
         (point it at ${{FLOWPROOF_MCP_SERVER_{}}}). If the stand-in DID run, it was killed \
         before it could write - check whether the agent terminates its MCP servers abruptly.",
        out_path.display(),
        env_suffix(server)
    )
}

/// The stdio record-time guard when the out file EXISTS but is empty: the
/// stand-in ran, so the wiring is right, and something else is wrong.
/// Saying "you never spawned it" here is simply false.
pub(super) fn stdio_empty_lane_guard(server: &str, out_path: &Path) -> String {
    format!(
        "flowproof's MCP stand-in for `{server}` ran and wrote {}, but captured no calls - \
         not even the `initialize` handshake every MCP client sends.\n\
         The wiring is therefore NOT the obvious suspect: the stand-in was reached. Either \
         the agent connected and disconnected without handshaking, or it spawned a SECOND \
         copy for the calls it actually made. Recording stops here because an empty lane \
         would replay as a boundary that proves nothing.",
        out_path.display()
    )
}

/// The http record-time wiring guard: an empty captured lane means the
/// agent never dialed flowproof's in-process listener.
pub(super) fn http_wiring_guard(server: &str) -> String {
    format!(
        "the agent never contacted flowproof's MCP listener for `{server}`; its config still \
         points at the real server (point it at ${{FLOWPROOF_MCP_URL_{}}})",
        env_suffix(server)
    )
}

/// The per-server mocks: tools with a non-null `result:`. The same
/// "a name-only entry is a declaration" rule the model boundary uses.
pub(super) fn server_mocks(
    server: &flowproof_agent::McpServerSpec,
) -> BTreeMap<String, serde_json::Value> {
    server
        .tools
        .iter()
        .filter(|t| !t.result.is_null())
        .map(|t| (t.name.clone(), t.result.clone()))
        .collect()
}

/// The mocks for the server named `name` in the spec, snapshotted into the
/// trace. Absent name yields empty (the caller only asks for a declared one).
pub(super) fn server_mocks_by_name(
    spec: &FlowSpec,
    name: &str,
) -> BTreeMap<String, serde_json::Value> {
    spec.mcp
        .iter()
        .find(|s| s.name == name)
        .map(server_mocks)
        .unwrap_or_default()
}

/// Poll for a stand-in's out file after the agent exits: the atomic rename
/// means a present file is complete, so a successful read is the whole file.
pub(super) fn read_out(path: &Path) -> Option<McpOut> {
    let deadline = Instant::now() + MCP_OUT_WAIT;
    loop {
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(parsed) = serde_json::from_str::<McpOut>(&raw) {
                return Some(parsed);
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A monotonic-ish nonce so two `setup`s in one process get distinct dirs.
pub(super) fn mcp_nonce() -> u128 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    u128::from(COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// The uppercase, `_`-sanitized suffix of a server name for its env var.
pub(super) fn env_suffix(server: &str) -> String {
    server
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// The full `FLOWPROOF_MCP_SERVER_<NAME>` env var name for a stdio server.
pub(super) fn stdio_env_var_name(server: &str) -> String {
    format!("FLOWPROOF_MCP_SERVER_{}", env_suffix(server))
}

/// The full `FLOWPROOF_MCP_URL_<NAME>` env var name for an http server.
pub(super) fn url_env_var_name(server: &str) -> String {
    format!("FLOWPROOF_MCP_URL_{}", env_suffix(server))
}

// These tests live in `tests/unit/agent_flow/mcp.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/agent_flow/mcp.rs"]
mod tests;
