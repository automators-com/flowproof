//! Unit tests for `src/args.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;
use crate::record_checkpoint::MAX_NOTE_CHARS;

#[test]
fn cli_definition_is_valid() {
    use clap::CommandFactory;
    Cli::command().debug_assert();
}

#[test]
fn a_note_needs_resume_and_something_to_say() {
    let record = |extra: &[&str]| {
        let mut args = vec!["flowproof", "record", "insurance.flow.yaml"];
        args.extend_from_slice(extra);
        Cli::try_parse_from(args)
    };
    assert!(matches!(
        record(&["--resume", "--note", "  the green banner  "])
            .expect("parses")
            .command,
        Command::Record { note: Some(note), .. } if note == "the green banner"
    ));
    assert!(
        record(&["--note", "the green banner"]).is_err(),
        "a note is about a recording that is being resumed"
    );
    assert!(record(&["--resume", "--note", "   "]).is_err());
    let long = "x".repeat(MAX_NOTE_CHARS + 1);
    assert!(record(&["--resume", "--note", long.as_str()]).is_err());
}

#[test]
fn author_from_video_checks_alone_but_drafts_only_with_app_name_and_out() {
    assert!(Cli::try_parse_from(["flowproof", "author-from-video", "demo.mp4", "--check"]).is_ok());
    assert!(Cli::try_parse_from(["flowproof", "author-from-video", "demo.mp4"]).is_err());
    assert!(Cli::try_parse_from([
        "flowproof",
        "author-from-video",
        "demo.mp4",
        "--app",
        "web",
        "--name",
        "Order",
        "--out",
        "order.flow.yaml",
        "--url",
        "https://shop.example.test/",
    ])
    .is_ok());
}

#[test]
fn author_from_video_writes_frames_alone_and_never_with_check() {
    let frames = |extra: &[&str]| {
        let mut args = vec![
            "flowproof",
            "author-from-video",
            "demo.mp4",
            "--frames-out",
            "f",
        ];
        args.extend_from_slice(extra);
        Cli::try_parse_from(args)
    };
    assert!(frames(&[]).is_ok());
    assert!(frames(&["--json"]).is_ok());
    assert!(frames(&["--check"]).is_err());
}

#[test]
fn frames_dir_drafts_without_a_video_and_never_with_one() {
    let draft = ["--app", "web", "--name", "N", "--out", "n.flow.yaml"];
    let mut args = vec!["flowproof", "author-from-video", "--frames-dir", "f"];
    args.extend_from_slice(&draft);
    assert!(Cli::try_parse_from(&args).is_ok());
    args.push("demo.mp4");
    assert!(Cli::try_parse_from(&args).is_err());
    assert!(Cli::try_parse_from([
        "flowproof",
        "author-from-video",
        "--frames-dir",
        "f",
        "--check"
    ])
    .is_err());
}

#[test]
fn resume_and_reuse_do_not_combine() {
    assert!(Cli::try_parse_from(["flowproof", "record", "a.flow.yaml", "--resume"]).is_ok());
    assert!(
        Cli::try_parse_from(["flowproof", "record", "a.flow.yaml", "--resume", "--reuse"]).is_err()
    );
}

#[test]
fn keep_open_is_explicit_on_record_and_run() {
    let record = Cli::try_parse_from(["flowproof", "record", "insurance.flow.yaml", "--keep-open"])
        .expect("record flag parses");
    assert!(matches!(
        record.command,
        Command::Record {
            keep_open: true,
            ..
        }
    ));

    let run = Cli::try_parse_from(["flowproof", "run", "insurance.flow.yaml", "--keep-open"])
        .expect("run flag parses");
    assert!(matches!(
        run.command,
        Command::Run {
            keep_open: true,
            ..
        }
    ));

    let default = Cli::try_parse_from(["flowproof", "record", "insurance.flow.yaml"])
        .expect("default parses");
    assert!(matches!(
        default.command,
        Command::Record {
            keep_open: false,
            ..
        }
    ));

    assert!(
        Cli::try_parse_from([
            "flowproof",
            "record",
            "insurance.flow.yaml",
            "--keep-open",
            "--json",
        ])
        .is_err(),
        "interactive waiting and machine-readable output must not mix"
    );
}

#[test]
fn repair_attempts_is_bounded_and_excludes_no_repair() {
    let record = |extra: &[&str]| {
        let mut args = vec!["flowproof", "record", "insurance.flow.yaml"];
        args.extend_from_slice(extra);
        Cli::try_parse_from(args)
    };
    assert!(matches!(
        record(&["--repair-attempts", "5"])
            .expect("in range")
            .command,
        Command::Record {
            repair_attempts: Some(5),
            ..
        }
    ));
    assert!(matches!(
        record(&[]).expect("default parses").command,
        Command::Record {
            repair_attempts: None,
            ..
        }
    ));
    for out_of_range in ["0", "11"] {
        assert!(
            record(&["--repair-attempts", out_of_range]).is_err(),
            "{out_of_range} is outside 1-10"
        );
    }
    assert!(
        record(&["--repair-attempts", "2", "--no-repair"]).is_err(),
        "a budget for a loop that is switched off is a contradiction"
    );
}

/// Keeping a browser and showing it are separate: `--leave-open` and
/// `--attach` take `--headless`, which used to be refused.
#[test]
fn a_kept_browser_can_be_headless() {
    for kept in ["--leave-open", "--attach"] {
        for visibility in ["--headless", "--headed"] {
            assert!(
                Cli::try_parse_from([
                    "flowproof",
                    "run",
                    "shop.flow.yaml",
                    kept,
                    "shop.session.json",
                    visibility,
                ])
                .is_ok(),
                "{kept} must accept {visibility}"
            );
        }
    }
}

#[test]
fn headed_and_headless_flags_are_mutually_exclusive() {
    assert!(
        Cli::try_parse_from([
            "flowproof",
            "record",
            "insurance.flow.yaml",
            "--headed",
            "--headless",
        ])
        .is_err(),
        "record must reject contradictory visibility flags"
    );
    assert!(
        Cli::try_parse_from([
            "flowproof",
            "run",
            "insurance.flow.yaml",
            "--headed",
            "--headless",
        ])
        .is_err(),
        "run must reject contradictory visibility flags"
    );
}

#[test]
fn headless_conflicts_with_keep_open() {
    assert!(
        Cli::try_parse_from([
            "flowproof",
            "run",
            "insurance.flow.yaml",
            "--headless",
            "--keep-open",
        ])
        .is_err(),
        "keep-open implies a visible browser, so --headless contradicts it"
    );
}

/// `--agent`, `--sap`, `--fiori`, and `--ai` are mutually exclusive on
/// `doctor`, enforced by clap before any handler runs.
#[test]
fn doctor_agent_conflicts_with_sap() {
    assert!(
        Cli::try_parse_from(["flowproof", "doctor", "--agent", "./start-agent", "--sap"]).is_err(),
        "--agent and --sap answer different questions and must not combine"
    );
}

#[test]
fn doctor_agent_conflicts_with_fiori() {
    assert!(
        Cli::try_parse_from(["flowproof", "doctor", "--agent", "./start-agent", "--fiori"])
            .is_err()
    );
}

#[test]
fn doctor_sap_conflicts_with_fiori() {
    assert!(Cli::try_parse_from(["flowproof", "doctor", "--sap", "--fiori"]).is_err());
}

#[test]
fn doctor_ai_conflicts_with_the_other_modes() {
    assert!(Cli::try_parse_from(["flowproof", "doctor", "--ai", "--sap"]).is_err());
    assert!(Cli::try_parse_from(["flowproof", "doctor", "--ai", "--fiori"]).is_err());
    assert!(
        Cli::try_parse_from(["flowproof", "doctor", "--ai", "--agent", "./start-agent"]).is_err()
    );
}

/// The documented onboarding invocation
/// (`docs/agent-testing.md:139`) must keep parsing exactly as it always
/// has - `--agent` moved from required to optional to make room for
/// `--sap`/`--fiori`, and that move must not disturb this.
#[test]
fn doctor_agent_alone_still_parses() {
    assert!(Cli::try_parse_from(["flowproof", "doctor", "--agent", "./start-agent"]).is_ok());
}

#[test]
fn doctor_sap_alone_parses() {
    assert!(Cli::try_parse_from(["flowproof", "doctor", "--sap"]).is_ok());
}

#[test]
fn doctor_fiori_alone_parses() {
    assert!(Cli::try_parse_from(["flowproof", "doctor", "--fiori"]).is_ok());
}

#[test]
fn doctor_ai_alone_parses() {
    assert!(Cli::try_parse_from(["flowproof", "doctor", "--ai"]).is_ok());
}

#[test]
fn cli_accepts_opt_in_video_with_low_detail() {
    let cli = Cli::try_parse_from([
        "flowproof",
        "run",
        "demo.flow.yaml",
        "--recording-detail",
        "low",
        "--video",
        "--highlight-cursor",
    ])
    .expect("recording controls parse");
    match cli.command {
        Command::Run {
            recording_detail,
            video,
            highlight_cursor,
            ..
        } => {
            assert_eq!(recording_detail, RecordingDetailArg::Low);
            assert!(video);
            assert!(highlight_cursor);
        }
        _ => panic!("expected run command"),
    }

    let default = Cli::try_parse_from(["flowproof", "run", "demo.flow.yaml"])
        .expect("default recording controls parse");
    assert!(matches!(default.command, Command::Run { video: false, .. }));
}
