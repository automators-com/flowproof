//! Picking and starting the driver for a flow's app, for recording and
//! for replay, and replaying a flow with retries.

use crate::agent_surface;
use flowproof_agent::FlowSpec;
use flowproof_driver::{AppDriver, UiaAppDriver};
use std::path::{Path, PathBuf};

/// Pick the driver implementation for an app id — the browser driver for
/// `web`, SAP GUI Scripting for `sap`, the platform UIA driver otherwise.
pub fn driver_for(app: &str) -> Result<Box<dyn AppDriver>, String> {
    if app == "web" {
        let driver = flowproof_adapters::WebAppDriver::new().map_err(|e| e.to_string())?;
        return Ok(Box::new(driver));
    }
    if app == "sap" {
        #[cfg(windows)]
        {
            let driver = flowproof_adapters::SapAppDriver::new().map_err(|e| e.to_string())?;
            return Ok(Box::new(driver));
        }
        #[cfg(not(windows))]
        return Err("app 'sap' needs SAP GUI Scripting (COM), which exists only on Windows".into());
    }
    if app == "vision" {
        #[cfg(windows)]
        {
            let driver = flowproof_adapters::VisionAppDriver::new().map_err(|e| e.to_string())?;
            return Ok(Box::new(driver));
        }
        #[cfg(not(windows))]
        return Err(
            "app 'vision' captures and injects input natively, which exists only on Windows \
             today"
                .into(),
        );
    }
    if app == "windows" {
        #[cfg(windows)]
        {
            let driver = UiaAppDriver::new().map_err(|e| e.to_string())?;
            return Ok(Box::new(driver));
        }
        #[cfg(not(windows))]
        return Err(
            "app: {command, window_title} drives a Windows program through UI Automation, \
             which exists only on Windows"
                .into(),
        );
    }
    if app == "api" {
        // No UI: out-of-band assertions run without a driver. Works on
        // every platform.
        return Ok(Box::new(flowproof_driver::NoOpDriver::new()));
    }
    let driver = UiaAppDriver::new().map_err(|e| e.to_string())?;
    Ok(Box::new(driver))
}

/// Replay a trace, re-running a FAILED attempt up to `retries` extra times
/// with a fresh driver each time. Deterministic replay should be stable,
/// but the infrastructure under it (a dropped CDP frame, a momentarily
/// slow backend) is not — a flow that passes on a second look should not
/// A single-surface recording is made as `header.app.login_user`; replaying
/// it as someone else replays a walkthrough recorded under another user's
/// authorisations. A header with no user (no login at record, or a recording
/// from before 0.14) is not checked.
pub(crate) fn check_replay_login(
    spec: &FlowSpec,
    header: &flowproof_trace::Header,
) -> Result<(), String> {
    match &header.app.login_user {
        Some(recorded) if spec.login.as_ref().map(|l| &l.user) != Some(recorded) => {
            Err("The login changed. Record this flow again.".into())
        }
        _ => Ok(()),
    }
}

pub(crate) fn stage_replay_surface_logins(
    driver: &mut dyn AppDriver,
    spec: &FlowSpec,
    header: &flowproof_trace::Header,
) -> Result<(), String> {
    for (name, recorded) in &header.apps {
        let login = spec.apps.get(name).and_then(|s| s.login.as_ref());
        if recorded.login_user.as_ref() != login.map(|l| &l.user) {
            return Err(format!(
                "The login for surface '{name}' changed. Record this flow again."
            ));
        }
    }
    for (name, surface) in &spec.apps {
        if let Some(login) = &surface.login {
            let recorded = header.apps.get(name).ok_or_else(|| {
                format!("Surface '{name}' is not in the recording. Record this flow again.")
            })?;
            if recorded.name != "sap" {
                return Err(format!(
                    "Surface '{name}' was not recorded as SAP. Record this flow again."
                ));
            }
            driver
                .stage_surface_credentials(name, login.resolved().map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// fail the suite.
///
/// The driver a REPLAY gets: the trace's single app's driver, or — for a
/// `multi` header — a `SurfaceRegistry` rebuilt from the header's own
/// surface map; agent segments additionally use the current spec configuration. Config was
/// stored as WRITTEN; `${VAR}` urls and connections resolve here, fresh,
/// at every replay.
pub(crate) fn replay_driver(
    header: &flowproof_trace::Header,
    spec: &FlowSpec,
) -> Result<Box<dyn AppDriver>, String> {
    if header.app.name != "multi" {
        return driver_for(&header.app.name);
    }
    let targets = replay_surface_targets(header)?;
    let surfaces: std::collections::BTreeMap<_, _> = header
        .apps
        .iter()
        .map(|(n, info)| (n.clone(), (info.name.clone(), info.browser.clone())))
        .collect();
    let segment_spec = spec.clone();
    let factory: flowproof_driver::surface::SurfaceFactory = Box::new(move |name| {
        let (kind, browser) = surfaces.get(name).ok_or_else(|| {
            flowproof_driver::DriverError::Uia(format!("surface '{name}' is not in the header"))
        })?;
        let mut driver: Box<dyn AppDriver> = if kind == "agent" {
            Box::new(agent_surface::AgentSurface::new(
                segment_spec.clone(),
                name.to_string(),
            ))
        } else {
            driver_for(kind).map_err(flowproof_driver::DriverError::Uia)?
        };
        stage_surface_browser(driver.as_mut(), browser.as_ref())?;
        Ok(driver)
    });
    Ok(Box::new(flowproof_driver::surface::SurfaceRegistry::new(
        targets,
        factory,
        std::time::Duration::from_secs(15),
    )))
}

/// Each recorded surface's launch target, from the header alone —
/// `${VAR}` refs resolve NOW, so credentials and hosts come from this
/// run's environment exactly as a single-surface replay resolves its url.
pub(crate) fn replay_surface_targets(
    header: &flowproof_trace::Header,
) -> Result<Vec<(String, flowproof_driver::AppTarget)>, String> {
    header
        .apps
        .iter()
        .map(|(name, info)| {
            let resolve = |v: &Option<String>| -> Result<String, String> {
                match v {
                    Some(raw) => {
                        flowproof_trace::secret::resolve_refs(raw).map_err(|e| e.to_string())
                    }
                    None => Ok(String::new()),
                }
            };
            let target = match info.name.as_str() {
                "web" => {
                    if info.url.is_none() {
                        return Err(format!("web surface '{name}' has no url in the header"));
                    }
                    flowproof_driver::AppTarget {
                        command: resolve(&info.url)?,
                        window_name: String::new(),
                    }
                }
                "sap" => flowproof_driver::AppTarget {
                    command: resolve(&info.url)?,
                    window_name: "SAP".into(),
                },
                // Left RAW, unlike every other arm here: the header stores
                // `command`/`window_title` exactly as written (comment on
                // `AppInfo::command`), and a `${captured.x}` inside can only
                // resolve once the block that captures it has replayed —
                // `SurfaceRegistry::activate` resolves it, and any `${VAR}`
                // alongside it, fresh at the surface's actual activation.
                "agent" | "api" => flowproof_driver::AppTarget {
                    command: String::new(),
                    window_name: String::new(),
                },
                "windows" => flowproof_driver::AppTarget {
                    command: info.command.clone().unwrap_or_default(),
                    window_name: info.window_title.clone().unwrap_or_default(),
                },
                // Pixels mode re-attaches to the window the header recorded.
                "vision" => {
                    if info.window_title.is_none() {
                        return Err(format!(
                            "vision surface '{name}' has no window title in the header"
                        ));
                    }
                    flowproof_driver::AppTarget {
                        command: String::new(),
                        window_name: resolve(&info.window_title)?,
                    }
                }
                id => flowproof_driver::resolve_app(id)
                    .ok_or_else(|| format!("surface '{name}': unknown app '{id}'"))?,
            };
            Ok((name.clone(), target))
        })
        .collect()
}

/// Stage a surface's `browser:` config on its freshly built driver —
/// called by BOTH factories (record from the spec, replay from the
/// header), between the driver's construction and the launch its first
/// activation performs, which is the only window where staging can land.
pub(crate) fn stage_surface_browser(
    driver: &mut dyn AppDriver,
    browser: Option<&flowproof_trace::format::BrowserSetup>,
) -> Result<(), flowproof_driver::DriverError> {
    let Some(browser) = browser.filter(|b| !b.is_empty()) else {
        return Ok(());
    };
    // `downloads_dir` is the one field here resolved from `${VAR}` — see
    // `secret::resolve_downloads_dir`.
    let downloads_dir = flowproof_trace::secret::resolve_downloads_dir(&browser.downloads_dir)
        .map_err(|e| flowproof_driver::DriverError::Uia(e.to_string()))?;
    let mut config = flowproof_driver::WebBrowserConfig::from_setup_parts(
        browser
            .viewport
            .as_ref()
            .map(|v| (v.width, v.height, v.device_scale_factor, v.mobile, v.touch)),
        browser.user_agent.as_deref(),
        &browser.args,
        browser.clock.as_ref().map(|c| flowproof_driver::WebClock {
            at: c.at.clone(),
            timezone: c.timezone.clone(),
        }),
        browser
            .random
            .as_ref()
            .map(|r| flowproof_driver::WebRandom { seed: r.seed }),
        downloads_dir,
    );
    config.reject_consent = browser.consent == Some(flowproof_trace::format::Consent::Reject);
    driver.stage_browser(config)
}

/// The driver a RECORDING run gets: the single app's driver, or — for a
/// multi-surface flow — a `SurfaceRegistry` over `driver_for`, one driver
/// per surface, launched lazily at each surface's first `in:` block.
pub(crate) fn record_driver(spec: &FlowSpec) -> Result<Box<dyn AppDriver>, String> {
    if spec.apps.is_empty() {
        return driver_for(spec.app.id());
    }
    let targets = flowproof_agent::surface_targets(spec).map_err(|e| e.to_string())?;
    let surfaces: std::collections::BTreeMap<_, _> = spec
        .apps
        .iter()
        .map(|(n, s)| (n.clone(), (s.app.id().to_string(), s.browser.clone())))
        .collect();
    let segment_spec = spec.clone();
    let factory: flowproof_driver::surface::SurfaceFactory = Box::new(move |name| {
        let (kind, browser) = surfaces.get(name).ok_or_else(|| {
            flowproof_driver::DriverError::Uia(format!("surface '{name}' is not declared"))
        })?;
        let mut driver: Box<dyn AppDriver> = if kind == "agent" {
            Box::new(agent_surface::AgentSurface::new(
                segment_spec.clone(),
                name.to_string(),
            ))
        } else {
            driver_for(kind).map_err(flowproof_driver::DriverError::Uia)?
        };
        stage_surface_browser(driver.as_mut(), browser.as_ref())?;
        Ok(driver)
    });
    Ok(Box::new(flowproof_driver::surface::SurfaceRegistry::new(
        targets,
        factory,
        std::time::Duration::from_secs(15),
    )))
}

/// fail the suite. Returns the first passing report, else the last
/// failure, with the attempt count.
/// One stderr line per finished step, in the shape of the human verdict
/// lines but live. Only `--json` runs ask for it: their stdout is the
/// report and must stay pure, and without this a long replay is silent
/// until it ends.
fn print_step_progress(step: &flowproof_replay::StepResult) {
    eprintln!("{}", step_progress_line(step));
}

/// A step that only passed on a fallback rung says so live, with the same
/// suffix as the human verdict line.
pub(crate) fn step_progress_line(step: &flowproof_replay::StepResult) -> String {
    let mark = match step.status {
        flowproof_replay::StepStatus::Passed => "PASS",
        flowproof_replay::StepStatus::Failed => "FAIL",
        flowproof_replay::StepStatus::Skipped => "SKIP",
        flowproof_replay::StepStatus::Errored => "ERROR",
    };
    let mut line = format!("  [{mark}] {} {}", step.id, step.intent);
    if step.status != flowproof_replay::StepStatus::Skipped {
        line.push_str(&format!(" ({} ms)", step.duration_ms));
    }
    if step.degraded {
        let tier = step.selector_tier.as_deref().unwrap_or("fallback");
        line.push_str(&format!(" (matched via {tier} fallback)"));
    }
    line
}

/// What a replay says while it runs. `Human` announces retries on stdout;
/// `Json` keeps stdout for the report and streams step progress to stderr;
/// `Quiet` is a suite flow under `--json`, whose verdict lines the suite
/// prints itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReplayOutput {
    Human,
    Json,
    Quiet,
}

#[allow(clippy::too_many_arguments)] // internal plumbing fn; grouping would obscure it
pub(crate) fn replay_with_retries(
    trace_path: &Path,
    header: &flowproof_trace::Header,
    retries: u8,
    output: ReplayOutput,
    secret_scan: &flowproof_replay::SecretScan,
    recording: flowproof_driver::RecordingOptions,
    exports: &std::collections::BTreeMap<String, String>,
    spec: &FlowSpec,
    selection: Option<&flowproof_replay::TraceSelection>,
) -> Result<
    (
        flowproof_replay::RunReport,
        PathBuf,
        u32,
        flowproof_replay::ResolvedExports,
    ),
    String,
> {
    check_replay_login(spec, header)?;
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let mut driver = replay_driver(header, spec)?;
        // Credentials are SPEC-driven, like the secret-leak scan: the
        // password is not a header field, so it cannot come from the trace,
        // and every `run` has the spec in hand. `${VAR}`s resolve here, on
        // this replay, not at record.
        if let Some(login) = &spec.login {
            driver
                .stage_credentials(login.resolved().map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        }
        stage_replay_surface_logins(driver.as_mut(), spec, header)?;
        let (report, run_dir, resolved) = flowproof_replay::run_trace_selected(
            trace_path,
            &mut driver,
            secret_scan,
            recording,
            exports,
            selection,
            |step| {
                if output == ReplayOutput::Json {
                    print_step_progress(step);
                }
            },
        )
        .map_err(|e| e.to_string())?;
        if report.passed || attempt > u32::from(retries) {
            return Ok((report, run_dir, attempt, resolved));
        }
        if output == ReplayOutput::Human {
            println!(
                "  retry {attempt}/{retries}: '{}' failed, re-running",
                report.name
            );
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/drivers.rs"]
mod tests;
