//! `flowproof export`: write a recorded flow in another tool's format.

use crate::args::ExportFormat;
use crate::{default_trace_path, EXIT_PASS};
use std::path::Path;

/// `flowproof export <trace|spec>`: convert a trace to another tool's test
/// format. Warnings go to stderr so stdout stays a clean document to pipe.
pub(crate) fn cmd_export(
    path: &Path,
    format: ExportFormat,
    out: Option<&Path>,
) -> Result<u8, String> {
    let is_spec = path.extension().is_some_and(|e| e == "yaml" || e == "yml");
    let trace = if is_spec {
        default_trace_path(path)
    } else {
        path.to_path_buf()
    };
    let (header, steps) = flowproof_replay::load_trace(&trace).map_err(|e| e.to_string())?;
    let ExportFormat::ToscaJson = format;
    let export = flowproof_trace::tosca::export(&header, &steps)?;
    for warning in &export.warnings {
        eprintln!("warning: {warning}");
    }
    let rendered = serde_json::to_string_pretty(&export.testcase).map_err(|e| e.to_string())?;
    match out {
        Some(out) => std::fs::write(out, rendered + "\n")
            .map_err(|e| format!("cannot write {}: {e}", out.display()))?,
        None => println!("{rendered}"),
    }
    Ok(EXIT_PASS)
}
