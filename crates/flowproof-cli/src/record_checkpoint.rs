//! The saved state of a recording that stopped part-way: the steps that
//! passed, the step it is stuck on, and the notes given to the model.

use crate::repair_loop::without_full_stop;
use flowproof_agent::FlowSpec;
use std::path::{Path, PathBuf};

/// Sibling checkpoint path for a trace, e.g. `flow.trace.jsonl` ->
/// `flow.checkpoint.json`: where a failed recording leaves the steps it got
/// through for `record --resume`.
pub(crate) fn checkpoint_path(out: &Path) -> PathBuf {
    let name = out
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("flow.trace.jsonl");
    let stem = name
        .strip_suffix(".trace.jsonl")
        .or_else(|| name.strip_suffix(".jsonl"))
        .unwrap_or(name);
    out.with_file_name(format!("{stem}.checkpoint.json"))
}

/// What a failed recording got through. Deliberately not a trace: it has no
/// header and nothing loads it as one, so a half recording cannot be replayed
/// as if it were the flow.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Checkpoint {
    /// The flow step the recording failed on, 1-based, as the live progress
    /// line numbered it.
    pub(crate) failed_at: Option<usize>,
    pub(crate) steps: Vec<flowproof_trace::Step>,
    /// What is remembered about the step the recording stopped at. Absent
    /// in a checkpoint written before this existed, and when the failure was
    /// not at a step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) stuck: Option<Stuck>,
}

/// The step a recording stopped at and what has been tried and said about
/// it since, across every recording that stopped there: the next `record
/// --resume` hands it to the model, so that step is not worked on as if
/// nobody had seen it before.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Stuck {
    /// The step's wording in the flow file.
    pub(crate) intent: String,
    /// Oldest first.
    pub(crate) history: Vec<Turn>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Turn {
    pub(crate) kind: TurnKind,
    pub(crate) text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum TurnKind {
    /// How a recording stopped at the step. One per recording that stopped
    /// there; the latest is the failure that recording reported.
    Stopped,
    /// What repair answered, and what running the flow again came to.
    Tried,
    /// A `--note` from the person recording.
    Said,
}

/// The most turns a checkpoint keeps for one step; the latest are kept.
pub(crate) const MAX_TURNS: usize = 24;

/// The most characters of one turn: an error can quote a whole screen.
pub(crate) const MAX_TURN_CHARS: usize = 600;

/// The most characters `--note` takes.
pub(crate) const MAX_NOTE_CHARS: usize = 2000;

/// `--note`: trimmed, not empty, and short enough to be a note.
pub(crate) fn note_arg(raw: &str) -> Result<String, String> {
    let note = raw.trim();
    if note.is_empty() {
        return Err("the note is empty".to_string());
    }
    if note.chars().count() > MAX_NOTE_CHARS {
        return Err(format!(
            "the note is longer than {MAX_NOTE_CHARS} characters"
        ));
    }
    Ok(note.to_string())
}

impl Turn {
    /// One line, bounded, so neither the checkpoint nor a prompt built from
    /// it grows with what an error happened to quote.
    pub(crate) fn new(kind: TurnKind, text: &str) -> Self {
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let text = if line.chars().count() > MAX_TURN_CHARS {
            let cut: String = line.chars().take(MAX_TURN_CHARS).collect();
            format!("{cut}…")
        } else {
            line
        };
        Self { kind, text }
    }
}

impl Stuck {
    /// What the model is given when this step is authored again, with the
    /// note the person passed to this run, if any.
    pub(crate) fn guidance(&self, note: Option<&str>) -> flowproof_agent::StepGuidance {
        flowproof_agent::StepGuidance {
            intent: self.intent.clone(),
            earlier: self
                .history
                .iter()
                .map(|turn| match turn.kind {
                    TurnKind::Stopped | TurnKind::Tried => turn.text.clone(),
                    TurnKind::Said => format!("The person recording said: \"{}\"", turn.text),
                })
                .collect(),
            note: note.map(str::to_string),
        }
    }
}

/// What to remember about the step a recording just stopped at. History
/// carries over only while it is the same step: `earlier` and the `note`
/// given to this run are about that step and no other. `report` is the
/// repair loop's, when it ran. `None` when the failure is not at a step.
pub(crate) fn stuck_after(
    earlier: Option<&Stuck>,
    note: Option<&str>,
    err: &flowproof_agent::LocatedRecordError,
    report: Option<&flowproof_agent::RepairReport>,
) -> Option<Stuck> {
    let intent = err.at.step.as_ref()?.intent.clone();
    let mut history = match earlier {
        Some(stuck) if stuck.intent == intent => {
            let mut history = stuck.history.clone();
            if let Some(note) = note {
                history.push(Turn::new(TurnKind::Said, note));
            }
            history
        }
        _ => Vec::new(),
    };
    // Repair attempts on this step, each with what the model answered. The
    // first one holds the failure repair started from.
    let attempts: Vec<&flowproof_agent::RepairAttempt> = report
        .map(|report| {
            report
                .attempts
                .iter()
                .filter(|a| a.failing_intent.as_deref() == Some(intent.as_str()))
                .collect()
        })
        .unwrap_or_default();
    let stopped = attempts
        .first()
        .map_or_else(|| err.error.to_string(), |a| a.error_detail.clone());
    history.push(Turn::new(
        TurnKind::Stopped,
        &format!("Stopped at this step: {stopped}"),
    ));
    for attempt in attempts {
        let Some(rationale) = &attempt.rationale else {
            continue;
        };
        let answer = without_full_stop(rationale);
        history.push(Turn::new(
            TurnKind::Tried,
            &if attempt.applied {
                format!("Changed the step and ran the flow again, and it stopped again: {answer}.")
            } else {
                format!("{answer}. Ran the flow again without changing it, and it stopped again.")
            },
        ));
    }
    let from = history.len().saturating_sub(MAX_TURNS);
    Some(Stuck {
        intent,
        history: history.split_off(from),
    })
}

/// What the last recording remembered about the step it stopped at.
pub(crate) fn stuck_step(out: &Path) -> Option<Stuck> {
    let raw = std::fs::read_to_string(checkpoint_path(out)).ok()?;
    serde_json::from_str::<Checkpoint>(&raw).ok()?.stuck
}

/// Leave a failed recording's passed steps for `record --resume`, with what
/// is remembered about the step it stopped at (`stuck`), or clear a stale
/// checkpoint when there is neither. A flow that asserts
/// `assert_no_secret_leak` gets none: its trace is only written once the
/// whole run's leak scan has passed, and a checkpoint written before it
/// would store what that scan exists to refuse. Best-effort - a checkpoint
/// that cannot be written costs a resume, not the failure report.
pub(crate) fn keep_checkpoint(
    out: &Path,
    spec: &FlowSpec,
    err: &flowproof_agent::LocatedRecordError,
    stuck: Option<Stuck>,
) {
    if (err.completed.is_empty() && stuck.is_none()) || !spec.secret_leak_assertions().is_empty() {
        discard_checkpoint(out);
        return;
    }
    let checkpoint = Checkpoint {
        failed_at: err.at.step.as_ref().map(|step| step.number),
        steps: err.completed.clone(),
        stuck,
    };
    let path = checkpoint_path(out);
    let written = serde_json::to_string_pretty(&checkpoint)
        .map_err(|e| e.to_string())
        .and_then(|json| std::fs::write(&path, json).map_err(|e| e.to_string()));
    if let Err(e) = written {
        eprintln!(
            "WARNING: cannot keep a checkpoint at {}: {e}",
            path.display()
        );
    }
}

pub(crate) fn discard_checkpoint(out: &Path) {
    let _ = std::fs::remove_file(checkpoint_path(out));
}

/// The steps `record --resume` replays: a failed recording's checkpoint when
/// there is one (it is always newer than the trace - a finished recording
/// removes it), else the existing trace's. `None` = nothing to resume from.
pub(crate) fn resume_steps(out: &Path) -> Option<(Vec<flowproof_trace::Step>, &'static str)> {
    if let Ok(raw) = std::fs::read_to_string(checkpoint_path(out)) {
        match serde_json::from_str::<Checkpoint>(&raw) {
            Ok(checkpoint) if !checkpoint.steps.is_empty() => {
                return Some((checkpoint.steps, "checkpoint"))
            }
            Ok(_) => {}
            Err(e) => eprintln!("WARNING: ignoring an unreadable checkpoint: {e}"),
        }
    }
    flowproof_replay::load_trace(out)
        .ok()
        .map(|(_, steps)| (steps, "trace"))
        .filter(|(steps, _)| !steps.is_empty())
}

#[cfg(test)]
#[path = "../tests/unit/record_checkpoint.rs"]
mod tests;
