//! The start of a recording: what happens before the first step runs.
//! `record_steps` calls these in order.

use std::collections::HashMap;
use std::path::Path;

use flowproof_driver::{AppDriver, AppTarget, RecordingOptions, RunRecorder};
use flowproof_trace::format::WindowGeometry;

use super::{
    recorded_browser, spec_templates, web_browser_from_setup, web_mock_from_rule, RecordError,
    LAUNCH_TIMEOUT,
};
use crate::spec::FlowSpec;

/// Refuses a secret-leak scan the recorder cannot run: on a multi-surface
/// flow, or on an app kind with no output the scan can read. `scan_secrets`
/// says whether the flow asks for the scan at all.
pub(super) fn refuse_unscannable(
    spec: &FlowSpec,
    scan_secrets: bool,
    multi: bool,
) -> Result<(), RecordError> {
    if scan_secrets && multi {
        // Which surfaces' output makes up the corpus is undecided design
        // (docs/multi-surface.md) — refused, never a vacuous pass.
        return Err(RecordError::SecretLeak(
            "multi-surface flows have no defined secret-leak corpus yet; assert it in a \
             single-surface flow of the suite"
                .into(),
        ));
    }
    if scan_secrets && !flowproof_trace::secret_scan::has_readable_corpus(spec.app.id()) {
        return Err(RecordError::SecretLeak(
            flowproof_trace::secret_scan::capability_error(spec.app.id()),
        ));
    }
    Ok(())
}

/// Hands the driver what it needs before launch: the session, the logins, the
/// mocks and the browser settings.
pub(super) fn stage<D: AppDriver>(driver: &mut D, spec: &FlowSpec) -> Result<(), RecordError> {
    // The session is an inline mapping by now: a `session: <name>` ref is
    // dereferenced to its identity's inline setup at flow load, so record
    // never sees an unresolved name.
    if let Some(setup) = spec.session.as_ref().and_then(|s| s.inline()) {
        let (cookies, local_storage) = setup.resolved()?;
        driver.stage_session(flowproof_driver::WebSession {
            cookies,
            local_storage,
        })?;
    }
    // Who this flow logs in as. Resolved here and again at every replay, so
    // a `${VAR}` password is never frozen into the recording — and a literal
    // one stays in the spec file, which is the only place it appears.
    if let Some(login) = &spec.login {
        driver.stage_credentials(login.resolved()?)?;
    }
    for (name, surface) in &spec.apps {
        if let Some(login) = &surface.login {
            driver.stage_surface_credentials(name, login.resolved()?)?;
        }
    }
    if !spec.mock.is_empty() {
        driver.stage_mocks(spec.mock.iter().map(web_mock_from_rule).collect())?;
    }
    if let Some(browser) = &recorded_browser(spec) {
        if !browser.is_empty() {
            driver.stage_browser(web_browser_from_setup(browser)?)?;
        }
    }
    Ok(())
}

/// Launches the app, or for a multi-surface flow activates the surface of its
/// first block.
pub(super) fn launch<D: AppDriver>(
    driver: &mut D,
    spec: &FlowSpec,
    multi: bool,
    target: &AppTarget,
    captures: &HashMap<String, String>,
) -> Result<(), RecordError> {
    if multi {
        // Lazy launch means the FIRST block's surface starts now anyway —
        // activating it here (its block re-activates, an attach) gives env
        // resolution below a real screen to read.
        if let Some(crate::spec::SpecStep::InSurface { block }) = spec.steps.first() {
            driver.activate_surface(&block.surface, captures)?;
        }
    } else {
        driver
            .launch(&target.command, &target.window_name, LAUNCH_TIMEOUT)
            .map_err(|e| e.masked(&[&spec_templates(spec)]))?;
    }
    Ok(())
}

/// Applies the flow's `window:` size and position, when it gives both a width
/// and a height. Returns the geometry the window actually got.
pub(super) fn apply_window_geometry<D: AppDriver>(
    driver: &mut D,
    spec: &FlowSpec,
) -> Result<Option<WindowGeometry>, RecordError> {
    let applied_geometry = match spec.window.as_ref().map(|w| w.config()) {
        Some(config) => match (config.width, config.height) {
            (Some(w), Some(h)) => {
                let position = config.x.zip(config.y);
                let (w, h, x, y) = driver.set_window_geometry(w, h, position)?;
                Some(flowproof_trace::format::WindowGeometry {
                    width: w,
                    height: h,
                    x,
                    y,
                })
            }
            _ => None,
        },
        None => None,
    };
    Ok(applied_geometry)
}

/// Starts the screen recording of this run in its bundle folder beside `out`,
/// when recording is on. `None` when it is off or could not start.
pub(super) fn start_recorder(
    out: &Path,
    bundle_rel: &str,
    spec: &FlowSpec,
    recording_options: RecordingOptions,
) -> Option<RunRecorder> {
    let bundle_base = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join(bundle_rel);
    recording_options
        .enabled()
        .then(|| {
            flowproof_driver::RunRecorder::with_options(
                &bundle_base,
                spec.redact.clone(),
                recording_options,
            )
            .ok()
        })
        .flatten()
}
