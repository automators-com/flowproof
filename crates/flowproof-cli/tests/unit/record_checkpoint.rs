//! Unit tests for `src/record_checkpoint.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

fn checkpoint_step(id: &str, intent: &str) -> flowproof_trace::Step {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "intent": intent,
        "action": {"type": "click", "params": {}},
        "selectors": [{"tier": "native_id", "provenance": "web", "payload": {"css": "#greet"}}],
        "sync": {"pre": [], "post": []},
        "artifacts": {},
    }))
    .expect("a minimal step")
}

fn failure_after(steps: Vec<flowproof_trace::Step>) -> flowproof_agent::LocatedRecordError {
    flowproof_agent::LocatedRecordError {
        error: flowproof_agent::RecordError::ElementNotFound {
            intent: "Click reset".into(),
            selector: "id:reset-button".into(),
            hint: None,
        },
        at: Box::new(flowproof_agent::FailurePoint {
            step: Some(flowproof_agent::FailedStep {
                number: 3,
                id: "s0003".into(),
                intent: "Click reset".into(),
            }),
            screen: None,
        }),
        completed: steps,
    }
}

#[test]
fn a_checkpoint_sits_beside_the_trace() {
    assert_eq!(
        checkpoint_path(Path::new("flows/greet.trace.jsonl")),
        Path::new("flows/greet.checkpoint.json")
    );
}

/// The round trip `--resume` depends on: a failure leaves its passed
/// steps, resume prefers them to the trace, and a finished recording
/// clears them.
#[test]
fn resume_prefers_the_checkpoint_and_a_finished_recording_clears_it() {
    let dir = std::env::temp_dir().join("flowproof-resume-checkpoint");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let out = dir.join("greet.trace.jsonl");
    let spec = FlowSpec::parse(
        "name: Greet\napp: web\nurl: https://example.test\nsteps:\n  - Press the greet button\n",
    )
    .expect("spec parses");
    assert!(resume_steps(&out).is_none(), "nothing to resume from");

    keep_checkpoint(
        &out,
        &spec,
        &failure_after(vec![
            checkpoint_step("s0001", "Type Ada into the name field"),
            checkpoint_step("s0002", "Press the greet button"),
        ]),
        None,
    );
    let (steps, from) = resume_steps(&out).expect("the checkpoint resumes");
    assert_eq!(from, "checkpoint");
    assert_eq!(steps.len(), 2);
    let saved: Checkpoint = serde_json::from_str(
        &std::fs::read_to_string(checkpoint_path(&out)).expect("the checkpoint was written"),
    )
    .expect("the checkpoint reads back");
    assert_eq!(saved.failed_at, Some(3));

    // Nothing passed this time: the old checkpoint is stale, not kept.
    keep_checkpoint(&out, &spec, &failure_after(Vec::new()), None);
    assert!(!checkpoint_path(&out).exists());

    keep_checkpoint(
        &out,
        &spec,
        &failure_after(vec![checkpoint_step("s0001", "x")]),
        None,
    );
    discard_checkpoint(&out);
    assert!(
        !checkpoint_path(&out).exists(),
        "a finished recording clears it"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_flow_that_scans_for_secret_leaks_keeps_no_checkpoint() {
    let dir = std::env::temp_dir().join("flowproof-resume-no-leak-checkpoint");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let out = dir.join("login.trace.jsonl");
    let spec = FlowSpec::parse(
        "name: Login\napp: web\nurl: https://example.test\nsteps:\n  - Sign in\n  \
             - assert_no_secret_leak: ${DB_PASSWORD}\n",
    )
    .expect("spec parses");
    keep_checkpoint(
        &out,
        &spec,
        &failure_after(vec![checkpoint_step("s0001", "Sign in")]),
        None,
    );
    assert!(
        !checkpoint_path(&out).exists(),
        "its trace waits for the leak scan, so a checkpoint must too"
    );
    // What is remembered about the stuck step quotes the same screens.
    let failure = failure_after(vec![checkpoint_step("s0001", "Sign in")]);
    let stuck = stuck_after(None, None, &failure, None);
    assert!(stuck.is_some());
    keep_checkpoint(&out, &spec, &failure, stuck);
    assert!(!checkpoint_path(&out).exists());
    std::fs::remove_dir_all(&dir).ok();
}

fn repair_attempt(intent: &str, rationale: &str, applied: bool) -> flowproof_agent::RepairAttempt {
    flowproof_agent::RepairAttempt {
        attempt: 1,
        category: "missing-target".into(),
        failing_intent: Some(intent.into()),
        error_detail: "no element matched id:reset-button".into(),
        rationale: Some(rationale.into()),
        applied,
    }
}

/// What a stuck step's history is made of: how the recording stopped,
/// what repair answered, and on a later run the person's note, in the
/// order they happened.
#[test]
fn a_stuck_step_remembers_what_was_tried_and_what_the_person_said() {
    let failure = failure_after(vec![checkpoint_step("s0001", "Sign in")]);
    let report = flowproof_agent::RepairReport {
        attempts: vec![
            repair_attempt("Click reset", "The button is named Clear.", true),
            repair_attempt("Click reset", "AI proposed no change", false),
            repair_attempt("Another step", "Not about this step.", true),
        ],
        outcome: flowproof_agent::RepairOutcome::BudgetExhausted {
            last_error: "x".into(),
        },
    };
    let first = stuck_after(None, None, &failure, Some(&report)).expect("failed at a step");
    assert_eq!(first.intent, "Click reset");
    let texts: Vec<&str> = first.history.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(
            texts,
            [
                "Stopped at this step: no element matched id:reset-button",
                "Changed the step and ran the flow again, and it stopped again: The button is named Clear.",
                "AI proposed no change. Ran the flow again without changing it, and it stopped again.",
            ]
        );
    let kinds: Vec<TurnKind> = first.history.iter().map(|t| t.kind).collect();
    assert_eq!(kinds, [TurnKind::Stopped, TurnKind::Tried, TurnKind::Tried]);

    // The next run was given a note and stopped at the same step.
    let second = stuck_after(
        Some(&first),
        Some("It is in the More menu."),
        &failure,
        None,
    )
    .expect("failed at a step");
    assert_eq!(second.history.len(), 5);
    assert_eq!(second.history[3].kind, TurnKind::Said);
    assert_eq!(second.history[4].kind, TurnKind::Stopped);
    assert_eq!(second.history[3].text, "It is in the More menu.");
    assert!(second.history[4].text.starts_with("Stopped at this step: "));

    // The model hears the person's earlier words as theirs.
    let guidance = second.guidance(Some("Open More first."));
    assert_eq!(guidance.intent, "Click reset");
    assert_eq!(
        guidance.earlier[3],
        "The person recording said: \"It is in the More menu.\""
    );
    assert_eq!(guidance.note.as_deref(), Some("Open More first."));
}

#[test]
fn a_recording_that_stops_at_another_step_starts_its_history_again() {
    let earlier = Stuck {
        intent: "Sign in".into(),
        history: vec![Turn::new(
            TurnKind::Stopped,
            "Stopped at this step: no Sign in button",
        )],
    };
    let failure = failure_after(Vec::new());
    let stuck = stuck_after(Some(&earlier), Some("a note about Sign in"), &failure, None)
        .expect("failed at a step");
    assert_eq!(stuck.intent, "Click reset");
    assert_eq!(
        stuck.history.len(),
        1,
        "neither the old history nor its note"
    );
    assert_eq!(stuck.history[0].kind, TurnKind::Stopped);
}

#[test]
fn a_failure_that_is_not_at_a_step_remembers_nothing() {
    let mut failure = failure_after(Vec::new());
    failure.at.step = None;
    assert!(stuck_after(None, None, &failure, None).is_none());
}

#[test]
fn a_turn_is_one_bounded_line() {
    let turn = Turn::new(
        TurnKind::Tried,
        &format!("first line\n  second {}", "x".repeat(900)),
    );
    assert!(turn.text.starts_with("first line second xxx"));
    assert_eq!(turn.text.chars().count(), MAX_TURN_CHARS + 1);
    assert!(turn.text.ends_with('…'));
    let long = Stuck {
        intent: "Click reset".into(),
        history: (0..40)
            .map(|n| Turn::new(TurnKind::Tried, &format!("turn {n}")))
            .collect(),
    };
    let kept =
        stuck_after(Some(&long), None, &failure_after(Vec::new()), None).expect("failed at a step");
    assert_eq!(kept.history.len(), MAX_TURNS);
    assert_eq!(kept.history[0].text, "turn 17");
}

/// The stuck step outlives the process in the checkpoint: kept even when
/// no step passed, read back by the next `--resume`, and absent from a
/// checkpoint written before it existed.
#[test]
fn the_checkpoint_keeps_the_stuck_step_for_the_next_resume() {
    let dir = std::env::temp_dir().join("flowproof-resume-stuck-step");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let out = dir.join("greet.trace.jsonl");
    let spec = FlowSpec::parse(
        "name: Greet\napp: web\nurl: https://example.test\nsteps:\n  - Click reset\n",
    )
    .expect("spec parses");
    assert!(stuck_step(&out).is_none(), "no checkpoint yet");

    let failure = failure_after(Vec::new());
    keep_checkpoint(
        &out,
        &spec,
        &failure,
        stuck_after(None, None, &failure, None),
    );
    let stuck = stuck_step(&out).expect("kept though no step passed");
    assert_eq!(stuck.intent, "Click reset");
    assert!(
        resume_steps(&out).is_none(),
        "but there are no steps to replay"
    );

    std::fs::write(checkpoint_path(&out), r#"{"failed_at":2,"steps":[]}"#)
        .expect("an older checkpoint");
    assert!(stuck_step(&out).is_none());
    std::fs::remove_dir_all(&dir).ok();
}
