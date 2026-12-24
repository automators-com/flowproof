//! Deterministic replay of recorded traces. No LLM calls happen here, ever:
//! replay walks the selector ladder recorded in the trace and fails with a
//! structured report when a step cannot be resolved. Healing (which may call
//! a model) is a separate, explicit workflow that produces a reviewable diff.

pub mod report;
pub mod runrecord;

use std::path::Path;
use std::time::{Duration, Instant};

use flowproof_driver::{numeric_value, resolve_app, AppDriver, UiaSelector};
use flowproof_trace::format::{Action, Assertion, Condition, Header, Selector, Step};
use flowproof_trace::{SelectorTier, TraceLine};

mod run;
pub use run::{
    run_trace, run_trace_selected, run_trace_with_exports, run_trace_with_options,
    run_trace_with_progress, run_trace_with_secret_scan, run_trace_with_secret_scan_and_options,
    ResolvedExports, TraceSelection,
};

mod step;
use step::*;

mod action;
use action::*;

mod visual;
use visual::*;

mod assertion;
use assertion::*;

mod frame_check;
use frame_check::*;

mod expectations;
use expectations::*;

mod waits;
use waits::*;

mod target;
use target::*;

mod failure;
use failure::*;

pub use report::{RunReport, Selection, StepResult, StepStatus};
pub use runrecord::{
    ControlRecord, ControlVerdict, Evidence, FlowRecord, FlowStatus, RunDiff, RunEnv, RunRecord,
};

const LAUNCH_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(200);

/// How long a step's element is waited for past its own time while the page
/// is visibly still loading (a request in flight, a document not complete).
/// A page caught loading earns the patience; a quiet page that lacks the
/// element fails at the step's own time, as it always did. Stadtwerke
/// Flensburg's order portal showed a spinner for longer than the 5 s its
/// email field was recorded with, and went quiet for a moment (no request in
/// flight, document complete) while the spinner was still up: once a page is
/// caught loading, the patience runs to its end.
const LOADING_PATIENCE_MS: u64 = 30_000;
/// Auto-wait bound for asserts in traces recorded before timeouts existed.
const DEFAULT_ASSERT_TIMEOUT_MS: u64 = 10_000;

/// The `assert_no_secret_leak` scan to run on this replay, derived from the
/// SPEC (the trace stores no secret-leak steps; the feature is additive). A
/// replay re-observes the same corpus as record and scans it by the same
/// shared mechanism, so an unchanged system replays the same verdict. Empty
/// `assertions` means the flow does not use the feature: no corpus is
/// captured and replay behaves exactly as it always has.
#[derive(Debug, Clone, Default)]
pub struct SecretScan {
    pub assertions: Vec<flowproof_trace::secret_scan::LeakAssertion>,
}

impl SecretScan {
    /// A flow that does not assert `assert_no_secret_leak`: no capture, no
    /// scan, behaviour identical to before the feature existed.
    pub fn disabled() -> Self {
        Self::default()
    }

    fn enabled(&self) -> bool {
        !self.assertions.is_empty()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    #[error("cannot read trace {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("invalid trace: {0}")]
    Trace(#[from] flowproof_trace::TraceError),
    #[error("trace has no header line")]
    MissingHeader,
    #[error("unknown app '{0}' in trace header")]
    UnknownApp(String),
    #[error("driver error: {0}")]
    Driver(#[from] flowproof_driver::DriverError),
    #[error(transparent)]
    Secret(#[from] flowproof_trace::secret::MissingSecret),
    /// A condition whose `${VAR}` arrived blank: it would decide its branch
    /// or loop without reading the app at all.
    #[error("condition: {0}")]
    BlankRefs(#[from] flowproof_trace::secret::BlankRefs),
    #[error("{0}")]
    Selection(String),
}

/// Parse a trace file into its header and steps.
pub fn load_trace(path: &Path) -> Result<(Header, Vec<Step>), ReplayError> {
    let contents = std::fs::read_to_string(path).map_err(|source| ReplayError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let mut lines = contents.lines().filter(|l| !l.trim().is_empty());
    let header = match lines.next() {
        Some(line) => match TraceLine::parse(line)? {
            TraceLine::Header(header) => header,
            TraceLine::Step(_) => return Err(ReplayError::MissingHeader),
        },
        None => return Err(ReplayError::MissingHeader),
    };
    let mut steps = Vec::new();
    for line in lines {
        match TraceLine::parse(line)? {
            TraceLine::Step(step) => steps.push(step),
            TraceLine::Header(_) => return Err(ReplayError::MissingHeader),
        }
    }
    Ok((header, steps))
}

// These tests live in `tests/unit/lib.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/lib.rs"]
mod failure_hint_tests;
