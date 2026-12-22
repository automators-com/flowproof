//! `flowproof` CLI logic, exposed as a library so both the Rust binary and
//! the Python entry point (via PyO3) share one implementation.

mod agent_flow;
mod agent_surface;
mod args;
mod audit;
mod author;
mod capture;
pub mod config;
mod doctor;
mod drivers;
mod exec_guard;
mod export;
mod heal;
mod mcp_codex;
mod mcp_install;
mod mcp_server;
mod mcp_tools;
mod record;
mod record_checkpoint;
mod repair_loop;
mod run;
mod run_context;
mod run_record;
mod suite;
mod suite_checkpoint;
mod suite_inputs;
mod suite_journal;
mod suite_run;
mod update_check;

// The falsifiability harness feeds committed fixture records through the
// SAME reader and verdict record and replay execute, so they are public.
pub use agent_flow::{side_effect_verdict, side_effects_of};

pub use args::Cli;
#[cfg(test)]
use args::RecordingDetailArg;
use args::{recording_options, Command, ConfigAction, McpAction, SessionAction};
use audit::cmd_audit;
use author::{
    cmd_author_from_code, cmd_author_from_doc, cmd_author_from_frames_dir, cmd_author_from_video,
    cmd_video_frames_out,
};
pub use drivers::driver_for;
#[cfg(test)]
use drivers::{
    check_replay_login, record_driver, replay_driver, replay_surface_targets,
    stage_replay_surface_logins, stage_surface_browser, step_progress_line,
};
pub use exec_guard::allow_suite_exec;
pub(crate) use exec_guard::guard_spec_exec;
#[cfg(test)]
use exec_guard::{decide_suite_exec, exec_env_opt_in, spec_exec_refusal, suite_exec_refusal};
use export::cmd_export;
#[cfg(test)]
use heal::only_steps;
use heal::{cmd_heal, cmd_heal_apply_proposal, cmd_heal_fallbacks};
use record::{cmd_record, RecordOptions};
#[cfg(test)]
use record::{failure_hint, failure_kind, record_failure_json, setup_failure_json};
#[cfg(test)]
use record_checkpoint::{
    checkpoint_path, discard_checkpoint, keep_checkpoint, resume_steps, stuck_after, stuck_step,
    Checkpoint, Stuck, Turn, TurnKind, MAX_NOTE_CHARS, MAX_TURNS, MAX_TURN_CHARS,
};
#[cfg(test)]
use repair_loop::{
    discard_repair_report, next_run, passed_intents, without_full_stop, write_repair_report,
    NextRun, RepairBudget,
};
#[cfg(test)]
use run::step_detail_suffix;
use run::{cmd_run, RunOptions};
pub use run_context::apply_suite_context;
#[cfg(test)]
use run_context::parse_env_lines;
pub(crate) use run_context::{apply_values_context, valid_env_name, ValuesArgs};
#[cfg(test)]
use run_record::build_control_record;
#[cfg(test)]
use suite_run::order_specs;
pub use suite_run::{run_suite, MissingTrace};

use std::path::{Path, PathBuf};

use clap::Parser;
use flowproof_agent::code_author;
#[cfg(test)]
use flowproof_agent::FlowSpec;

/// Process exit codes: 0 = pass, 1 = test failure, 2 = error.
pub const EXIT_PASS: u8 = 0;
pub const EXIT_FAIL: u8 = 1;
pub const EXIT_ERROR: u8 = 2;

/// Scope the adapter's interactive browser lifetime to one CLI invocation.
/// The adapter reads this at launch and again when its driver is dropped.
fn with_keep_browser_open<T>(enabled: bool, action: impl FnOnce() -> T) -> T {
    if !enabled {
        return action();
    }
    const KEY: &str = "FLOWPROOF_KEEP_BROWSER_OPEN";
    let previous = std::env::var_os(KEY);
    std::env::set_var(KEY, "1");
    let result = action();
    match previous {
        Some(value) => std::env::set_var(KEY, value),
        None => std::env::remove_var(KEY),
    }
    result
}

/// Scope `run --leave-open` / `--attach` to one CLI invocation: the web
/// adapter reads the variable when it builds its driver.
fn with_kept_browser<T>(
    leave_open: Option<&Path>,
    attach: Option<&Path>,
    action: impl FnOnce() -> T,
) -> T {
    use flowproof_adapters::kept_browser::{ATTACH_ENV, LEAVE_OPEN_ENV};
    let (key, path) = match (attach, leave_open) {
        (Some(path), _) => (ATTACH_ENV, path),
        (None, Some(path)) => (LEAVE_OPEN_ENV, path),
        (None, None) => return action(),
    };
    let previous = std::env::var_os(key);
    std::env::set_var(key, path);
    let result = action();
    match previous {
        Some(value) => std::env::set_var(key, value),
        None => std::env::remove_var(key),
    }
    result
}

/// Whether this invocation runs in a kept browser (`--leave-open`/`--attach`).
fn kept_browser_requested() -> bool {
    use flowproof_adapters::kept_browser::{ATTACH_ENV, LEAVE_OPEN_ENV};
    std::env::var_os(LEAVE_OPEN_ENV).is_some() || std::env::var_os(ATTACH_ENV).is_some()
}

/// Resolve whether this invocation should show the browser: an explicit
/// `--headed`/`--headless` flag wins outright, then an ambient
/// `FLOWPROOF_HEADED` someone already set in their shell, then the command's
/// own default (`record` watches by default; `run` stays headless — see
/// `with_headed_mode`).
fn resolve_headed(headed: bool, headless: bool, default_headed: bool) -> bool {
    if headed {
        true
    } else if headless {
        false
    } else {
        std::env::var_os("FLOWPROOF_HEADED").is_some() || default_headed
    }
}

/// Scope `FLOWPROOF_HEADED` — the same variable `flowproof-adapters` already
/// reads — to one CLI invocation, so the resolved headed/headless decision
/// reaches the adapter without it needing to know which command is running.
/// Unlike `with_keep_browser_open`, this must be able to force the variable
/// *off* as well as on: an explicit `--headless` has to win even when
/// `FLOWPROOF_HEADED` is already set in the caller's environment.
fn with_headed_mode<T>(headed: bool, action: impl FnOnce() -> T) -> T {
    const KEY: &str = "FLOWPROOF_HEADED";
    let previous = std::env::var_os(KEY);
    if headed {
        std::env::set_var(KEY, "1");
    } else {
        std::env::remove_var(KEY);
    }
    let result = action();
    match previous {
        Some(value) => std::env::set_var(KEY, value),
        None => std::env::remove_var(KEY),
    }
    result
}

/// Default trace path for a spec: `calc.flow.yaml` → `calc.trace.jsonl`.
pub fn default_trace_path(spec: &Path) -> PathBuf {
    let stem = spec
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let base = stem.strip_suffix(".flow.yaml").unwrap_or_else(|| {
        stem.strip_suffix(".yaml")
            .or_else(|| stem.strip_suffix(".yml"))
            .unwrap_or(&stem)
    });
    spec.with_file_name(format!("{base}.trace.jsonl"))
}

pub fn default_values_path(spec: &Path) -> PathBuf {
    let stem = spec
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let base = stem.strip_suffix(".flow.yaml").unwrap_or_else(|| {
        stem.strip_suffix(".yaml")
            .or_else(|| stem.strip_suffix(".yml"))
            .unwrap_or(&stem)
    });
    spec.with_file_name(format!("{base}.values.yaml"))
}

/// Run the CLI against `args` (excluding the program name) and return the
/// process exit code. Never panics on user error.
pub fn run_cli<I, T>(args: I) -> u8
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    run_cli_for_engine(args, None)
}

/// Embeddings identify their loaded native engine image for checkpoint
/// compatibility checks. Ordinary binaries use `run_cli` and current_exe.
pub fn run_cli_with_engine<I, T>(args: I, engine_path: PathBuf) -> u8
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    run_cli_for_engine(args, Some(engine_path))
}

fn run_cli_for_engine<I, T>(args: I, engine_path: Option<PathBuf>) -> u8
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    // Force-terminates the shared Chromium process (if `web`-adapter code
    // ever launched one) when this function returns by any path - see
    // `SharedBrowserGuard`'s own doc comment for why this is needed at all
    // (a `static`-held browser has no destructor on normal process exit,
    // and even a graceful CDP close silently swallows failure).
    let _shared_browser_guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut cli = match Cli::try_parse_from(
        std::iter::once(std::ffi::OsString::from("flowproof"))
            .chain(args.into_iter().map(Into::into)),
    ) {
        Ok(cli) => cli,
        Err(e) => {
            // Clap handles --help/--version as "errors" with exit code 0.
            let code = if e.use_stderr() {
                EXIT_ERROR
            } else {
                EXIT_PASS
            };
            let _ = e.print();
            return code;
        }
    };

    // `SharedBrowserGuard`'s `Drop` above only runs on a normal unwind - a
    // `SIGTERM` (a CI job's timeout, a user's `kill`, a stuck-process cleanup
    // script) or a plain Ctrl-C's default disposition terminates the process
    // immediately without one, so the guard never fires and the shared
    // Chrome process tree leaks exactly as before #593/#594. Install an
    // explicit handler for the ordinary standalone binary (not an embedding
    // like the Python bindings, which own the host process's signal
    // handling - see `engine_path`'s doc comment) skipping `capture`, which
    // already installs its own Ctrl-C handler to drain its listener loop
    // cleanly and never touches the shared browser at all; `ctrlc` allows
    // only one handler per process, and capture's takes precedence when it
    // runs.
    if engine_path.is_none() && !matches!(cli.command, Command::Capture { .. }) {
        let _ = ctrlc::set_handler(|| {
            flowproof_adapters::shutdown_shared_browser();
            // 128 + SIGTERM: ctrlc's handler API does not say which signal
            // fired, and SIGTERM is this handler's primary target.
            std::process::exit(143);
        });
    }

    let embedded = engine_path.is_some();
    if let Command::Run { recovery, .. } = &mut cli.command {
        recovery.engine_path = engine_path;
    }
    let is_mcp_stdio = matches!(cli.command, Command::McpStdio { .. } | Command::Mcp { .. });
    let result = match cli.command {
        Command::Config { action } => match action {
            ConfigAction::Sap {
                user,
                password,
                client,
                language,
                connection,
                clear_user,
                clear_password,
                clear_client,
                clear_language,
                clear_connection,
                clear_all,
            } => config::cmd_sap(
                config::SharedArgs {
                    user,
                    password,
                    client,
                    language,
                    clear_user,
                    clear_password,
                    clear_client,
                    clear_language,
                },
                connection,
                clear_connection,
                clear_all,
            ),
            ConfigAction::Fiori {
                user,
                password,
                client,
                language,
                base_url,
                clear_user,
                clear_password,
                clear_client,
                clear_language,
                clear_base_url,
                clear_all,
            } => config::cmd_fiori(
                config::SharedArgs {
                    user,
                    password,
                    client,
                    language,
                    clear_user,
                    clear_password,
                    clear_client,
                    clear_language,
                },
                base_url,
                clear_base_url,
                clear_all,
            ),
            ConfigAction::Ai {
                provider,
                api_key,
                model,
                workspace_id,
                clear_api_key,
                clear_model,
                clear_workspace_id,
            } => config::cmd_ai(config::AiArgs {
                provider,
                api_key,
                model,
                workspace_id,
                clear_api_key,
                clear_model,
                clear_workspace_id,
            }),
            ConfigAction::Show => config::cmd_show(),
            ConfigAction::Path => config::cmd_path(),
            ConfigAction::Skill {
                claude,
                agents,
                dir,
                force,
            } => config::cmd_skill(claude, agents, dir, force),
        },
        Command::Record {
            spec,
            out,
            vars,
            var,
            json,
            author,
            reuse,
            resume,
            note,
            verify,
            keep_open,
            headed,
            headless,
            recording_detail,
            video,
            highlight_cursor,
            no_repair,
            repair_attempts,
            agent_conversation,
            allow_exec,
            invent_data,
        } => {
            if allow_exec {
                allow_suite_exec();
            }
            with_headed_mode(resolve_headed(headed, headless, true), || {
            with_keep_browser_open(keep_open, || {
                cmd_record(
                    &spec,
                    RecordOptions {
                        out,
                        values: ValuesArgs {
                            vars_file: vars,
                            vars: var,
                        },
                        json,
                        author,
                        reuse,
                        resume,
                        note,
                        verify,
                        recording: recording_options(recording_detail, video, highlight_cursor),
                        no_repair,
                        repair_attempts,
                        agent_conversation,
                        invent_data,
                    },
                )
            })
            })
        }
        Command::Run {
            spec,
            trace,
            vars,
            var,
            json,
            retries,
            from,
            until,
            leave_open,
            attach,
            record_missing,
            recovery,
            author,
            strict,
            keep_open,
            headed,
            headless,
            recording_detail,
            video,
            highlight_cursor,
            allow_exec,
        } => {
            if allow_exec {
                allow_suite_exec();
            }
            if keep_open && spec.is_dir() {
                Err("--keep-open accepts one flow, not a suite directory".to_string())
            } else if keep_open && retries > 0 {
                Err("--keep-open cannot be combined with --retries; inspect one final run at a time"
                    .to_string())
            } else if (from.is_some() || until.is_some()) && spec.is_dir() {
                Err("--from/--until select steps of one flow, not a suite directory".to_string())
            } else if (from.is_some() || until.is_some()) && retries > 0 {
                Err("--from/--until cannot be combined with --retries".to_string())
            } else if (leave_open.is_some() || attach.is_some()) && spec.is_dir() {
                Err("--leave-open/--attach keep one flow's browser, not a suite's".to_string())
            } else if (leave_open.is_some() || attach.is_some()) && retries > 0 {
                Err("--leave-open/--attach cannot be combined with --retries".to_string())
            } else {
                let missing = if record_missing {
                    MissingTrace::Record
                } else if strict {
                    MissingTrace::Error
                } else {
                    MissingTrace::Skip
                };
                // A kept browser is shown unless the run says `--headless`:
                // keeping it and showing it are separate choices, and a
                // caller that wants it hidden (a desktop app with its
                // browser turned off) says so. An attached run's browser is
                // as `--leave-open` started it, whatever is resolved here.
                let kept = leave_open.is_some() || attach.is_some();
                with_headed_mode(resolve_headed(headed, headless, kept), || {
                    with_kept_browser(leave_open.as_deref(), attach.as_deref(), || {
                    with_keep_browser_open(keep_open, || {
                        cmd_run(
                            &spec,
                            RunOptions {
                                trace,
                                json,
                                retries,
                                from,
                                until,
                                missing,
                                author,
                                recovery,
                                values: ValuesArgs {
                                    vars_file: vars,
                                    vars: var,
                                },
                                recording: recording_options(
                                    recording_detail,
                                    video,
                                    highlight_cursor,
                                ),
                            },
                        )
                    })
                    })
                })
            }
        }
        Command::Session { action } => match action {
            SessionAction::Close { file } => {
                flowproof_adapters::kept_browser::close(&file).map(|()| EXIT_PASS)
            }
        },
        Command::Audit {
            dir,
            json,
            run,
            since,
        } => cmd_audit(&dir, json, run, since),
        Command::Capture { port, out, json } => capture::cmd_capture(port, Some(out), json),
        Command::Doctor {
            agent,
            sap,
            fiori,
            ai,
            timeout,
            prompt,
            json,
        } => match (agent, sap, fiori, ai) {
            (Some(agent), false, false, false) => {
                agent_flow::cmd_doctor_agent(&agent, timeout, &prompt, json)
            }
            (None, true, false, false) => doctor::cmd_doctor_sap(json),
            (None, false, true, false) => doctor::cmd_doctor_fiori(timeout, json),
            (None, false, false, true) => doctor::cmd_doctor_ai(json),
            (None, false, false, false) => {
                Err("specify one of --agent <command>, --sap, --fiori, or --ai".to_string())
            }
            _ => unreachable!(
                "clap's conflicts_with_all on --agent/--sap/--fiori/--ai already rejects any other combination"
            ),
        },
        Command::AuthorFromDoc {
            doc,
            app,
            name,
            out,
            test_case,
            check,
            json,
        } => cmd_author_from_doc(doc, app, name, out, test_case, check, json),
        Command::AuthorFromVideo {
            video,
            app,
            name,
            url,
            out,
            check,
            frames_out,
            frames_dir,
            json,
        } => match (video, frames_out, frames_dir) {
            (_, _, Some(dir)) => cmd_author_from_frames_dir(&dir, app, name, url, out, json),
            (Some(video), Some(dir), None) => cmd_video_frames_out(&video, &dir, json),
            (Some(video), None, None) => {
                cmd_author_from_video(video, app, name, url, out, check, json)
            }
            (None, _, None) => Err("name a video, or --frames-dir".into()),
        },
        Command::AuthorFromCode {
            repo,
            goal,
            app,
            name,
            url,
            out,
            json,
        } => cmd_author_from_code(code_author::CodeAuthorOptions {
            repo,
            goal,
            app,
            name,
            url,
            out,
        }, json),
        Command::Export { path, format, out } => cmd_export(&path, format, out.as_deref()),
        Command::Heal {
            spec,
            trace,
            apply,
            apply_proposal,
            vars,
            var,
            headed,
            headless,
            json,
            author,
            from_run,
            steps,
        } => match from_run {
            _ if apply_proposal => cmd_heal_apply_proposal(&spec, trace, json),
            Some(run) => cmd_heal_fallbacks(&spec, trace, &run, &steps, apply, json),
            None => with_headed_mode(resolve_headed(headed, headless, false), || {
                let values = ValuesArgs {
                    vars_file: vars,
                    vars: var,
                };
                cmd_heal(&spec, trace, values, apply, json, author)
            }),
        },
        // The stand-in speaks JSON-RPC on stdout, so it must print NOTHING
        // else there; any error goes to stderr and a non-zero exit, which
        // the orchestrator sees as a missing/short out file.
        Command::McpStdio { server } => {
            flowproof_adapters::mcp_stdio::run_stand_in(&server).map(|()| EXIT_PASS)
        }
        // Same stdout contract as the stand-in: JSON-RPC and nothing else.
        Command::Mcp { action: None } => mcp_server::serve(embedded).map(|()| EXIT_PASS),
        Command::Mcp {
            action:
                Some(McpAction::Install {
                    claude,
                    cursor,
                    gemini,
                    claude_desktop,
                    codex,
                    print,
                    force,
                    command,
                    remove,
                }),
        } => mcp_install::cmd_install(
            &mcp_install::Clients {
                claude,
                cursor,
                gemini,
                claude_desktop,
                codex,
            },
            &mcp_install::Options {
                print,
                force,
                remove,
                command: command.as_deref(),
            },
        ),
    };
    // Skipped for mcp-stdio and mcp: those commands' contract is stdout
    // speaks JSON-RPC and nothing else, and their stderr is read by a
    // client that has no use for a human upgrade notice.
    if !is_mcp_stdio {
        update_check::notify_if_outdated(env!("CARGO_PKG_VERSION"));
    }
    match result {
        Ok(code) => code,
        Err(message) => {
            eprintln!("error: {message}");
            EXIT_ERROR
        }
    }
}

// These tests live in `tests/unit/lib.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/lib.rs"]
mod tests;
