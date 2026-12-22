//! The end of a recording: what happens to the steps once the last one has
//! run, and how the trace reaches disk. `record_steps` calls these in order;
//! nothing here drives the app.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;

use flowproof_driver::{AppTarget, Recording};
use flowproof_trace::format::{AppInfo, Header, Step, WindowGeometry};

use super::{surface_app_info, RecordError};
use crate::spec::FlowSpec;

/// Stamps each step with its window of the screen recording, matched by the
/// step id both sides minted while the actions ran. Does nothing when the run
/// was not recorded.
pub(super) fn join_recording_times(steps: &mut [Step], recording: Option<&Recording>) {
    if let Some(recording) = recording {
        for step in steps {
            if let Some(timing) = recording.steps.iter().find(|t| t.id == step.id) {
                step.artifacts.recording = Some(flowproof_trace::format::StepRecording {
                    start_ms: timing.start_ms,
                    end_ms: timing.end_ms,
                });
            }
        }
    }
}

/// The steps without the superseded ones, renumbered so the ids stay
/// consecutive. `superseded` holds positions in `steps`.
pub(super) fn drop_superseded(steps: Vec<Step>, superseded: &BTreeSet<usize>) -> Vec<Step> {
    let mut kept = Vec::with_capacity(steps.len());
    for (index, mut step) in steps.into_iter().enumerate() {
        if superseded.contains(&index) {
            continue;
        }
        step.id = format!("s{:04}", kept.len() + 1);
        kept.push(step);
    }
    kept
}

/// The header's `app` block for a flow that drives one app.
pub(super) fn app_info(
    spec: &FlowSpec,
    target: &AppTarget,
    applied_geometry: Option<WindowGeometry>,
) -> AppInfo {
    AppInfo {
        name: spec.app.id().to_string(),
        adapter: match spec.app.id() {
            "web" => flowproof_trace::format::Adapter::Web,
            "sap" => flowproof_trace::format::Adapter::SapCom,
            "vision" => flowproof_trace::format::Adapter::Vision,
            "api" => flowproof_trace::format::Adapter::Api,
            _ => flowproof_trace::format::Adapter::Uia,
        },
        // THE header slot for a window title, whichever spec key
        // supplied it. A mapping-form `app:` stores its title RAW so a
        // `${VAR}` resolves again at replay; the registry path keeps
        // recording the resolved target name it always did.
        window_title: match spec.app.launch_parts() {
            Some((_, window_title)) => Some(window_title.to_string()),
            None => (!target.window_name.is_empty()).then(|| target.window_name.to_string()),
        },
        command: spec
            .app
            .launch_parts()
            .map(|(command, _)| command.to_string()),
        // What was APPLIED, not what was asked for: a spec that gave
        // no position still pins the one the window actually got.
        geometry: applied_geometry,
        // If the spec URL (or SAP connection) carries `${VAR}` refs, the
        // header stores them RAW (resolved again at each replay);
        // otherwise the resolved launch value (absolute file:// paths
        // included). For `app: sap` this field carries the connection
        // description — how replay reaches the same system.
        url: match spec.app.id() {
            "web" => Some(
                spec.url
                    .as_ref()
                    .filter(|u| flowproof_trace::secret::has_refs(u))
                    .cloned()
                    .unwrap_or_else(|| target.command.clone()),
            ),
            "sap" => spec
                .connection
                .as_ref()
                .filter(|c| flowproof_trace::secret::has_refs(c))
                .cloned()
                .or_else(|| (!target.command.is_empty()).then(|| target.command.clone())),
            _ => None,
        },
        // RAW, like every other header identity: a `${VAR}` stays a
        // reference so it resolves fresh at replay. The password has no
        // header field at all — it never leaves the spec.
        login_user: spec.login.as_ref().map(|login| login.user.clone()),
        // Single-surface flows keep the header-level `browser` field.
        browser: None,
        version: None,
    }
}

/// The header's `apps` map for a flow that drives several apps: each surface
/// as the spec wrote it, with the geometry it got at its first activation.
pub(super) fn surface_apps(
    spec: &FlowSpec,
    surface_geometry: &BTreeMap<String, WindowGeometry>,
) -> BTreeMap<String, AppInfo> {
    spec.apps
        .iter()
        .map(|(name, s)| {
            let mut info = surface_app_info(s);
            // What was APPLIED at the surface's first activation.
            info.geometry = surface_geometry.get(name).cloned();
            (name.clone(), info)
        })
        .collect()
}

/// Writes the trace: the header, then one line per step. Creates the folder
/// `out` sits in when it is missing.
pub(super) fn write_trace(out: &Path, header: &Header, steps: &[Step]) -> Result<(), RecordError> {
    let io_err = |source: std::io::Error| RecordError::Io {
        path: out.display().to_string(),
        source,
    };
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(io_err)?;
    }
    let mut file = std::fs::File::create(out).map_err(io_err)?;
    writeln!(file, "{}", serde_json::to_string(header)?).map_err(io_err)?;
    for step in steps {
        writeln!(file, "{}", serde_json::to_string(step)?).map_err(io_err)?;
    }
    Ok(())
}
