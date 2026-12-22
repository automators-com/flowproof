//! `flowproof author-from-doc`, `author-from-video` and
//! `author-from-code`: draft a flow from a document, a video or code.

use crate::{config, EXIT_ERROR, EXIT_FAIL, EXIT_PASS};
use flowproof_agent::code_author;
use std::path::{Path, PathBuf};

pub(crate) fn cmd_author_from_doc(
    doc: PathBuf,
    app: Option<String>,
    name: Option<String>,
    out: Option<PathBuf>,
    test_case: Vec<String>,
    check: bool,
    json: bool,
) -> Result<u8, String> {
    use flowproof_agent::doc_author;
    if check {
        let found = doc_author::inspect_doc(&doc).map_err(|e| e.to_string())?;
        let steps: usize = found.iter().map(|c| c.steps).sum();
        let with_expected: usize = found.iter().map(|c| c.with_expected).sum();
        if json {
            let cases: Vec<_> = found
                .iter()
                .map(|c| {
                    serde_json::json!({ "name": c.name, "run_id": c.run_id,
                        "steps": c.steps, "with_expected": c.with_expected })
                })
                .collect();
            let report = serde_json::json!({ "steps": steps, "with_expected": with_expected,
                "test_cases": cases });
            println!("{report}");
        } else if found.len() == 1 {
            println!("{steps} steps, {with_expected} with an expected result");
        } else {
            println!(
                "{} test cases, {steps} steps, {with_expected} with an expected result \
                 (choose with --test-case <number>, repeated, or all)",
                found.len()
            );
            for (i, c) in found.iter().enumerate() {
                let name = c.name.as_deref().unwrap_or("(unnamed)");
                let s = if c.steps == 1 { "" } else { "s" };
                println!("{:>3}. {name} ({} step{s})", i + 1, c.steps);
            }
        }
        return Ok(EXIT_PASS);
    }
    // Like record and heal, drafting must see credentials saved by config ai.
    config::seed_env();
    let (Some(app), Some(out)) = (app, out) else {
        return Err("--app and --out are required to draft".into());
    };
    let several = test_case.len() > 1
        || test_case
            .iter()
            .any(|c| c.trim().eq_ignore_ascii_case("all"));
    if several {
        if name.is_some() {
            return Err(
                "--name names one flow; with several test cases each is named after its test case"
                    .into(),
            );
        }
        let opts = doc_author::DocBatchOptions {
            doc,
            app,
            out_dir: out,
            test_cases: test_case,
        };
        return draft_many_from_doc(&opts, json);
    }
    let Some(name) = name else {
        return Err("--name is required to draft one test case".into());
    };
    let opts = doc_author::DocAuthorOptions {
        doc,
        app,
        name,
        out,
        test_case: test_case.into_iter().next(),
    };
    let result = doc_author::author_from_doc_with_progress(&opts, &mut |done, total| {
        eprintln!("drafting step {} of {total}", done + 1);
    })
    .map_err(|e| e.to_string())?;
    if json {
        println!("{}", doc_draft_json(&result));
        return Ok(EXIT_PASS);
    }
    println!(
        "draft spec written to {} — DRAFT; review every step (a flagged one needs \
         the live app to resolve it, an assert is a light translation of the \
         document's own wording), then `flowproof record`",
        result.flow.display()
    );
    if let Some(values) = result.values {
        println!(
            "business-data values written to {} — review them; secrets still belong in `flowproof config`",
            values.display()
        );
    }
    Ok(EXIT_PASS)
}

pub(crate) fn cmd_author_from_video(
    video: PathBuf,
    app: Option<String>,
    name: Option<String>,
    url: Option<String>,
    out: Option<PathBuf>,
    check: bool,
    json: bool,
) -> Result<u8, String> {
    use flowproof_adapters::video_frames;
    use flowproof_agent::video_author;
    if check {
        let info = video_frames::probe(&video).map_err(|e| e.to_string())?;
        if json {
            let report = serde_json::json!({ "duration_ms": info.duration_ms,
                "width": info.width, "height": info.height });
            println!("{report}");
        } else {
            println!(
                "{:.1} s, {}x{} — readable; frames are chosen when drafting",
                info.duration_ms as f64 / 1000.0,
                info.width,
                info.height
            );
        }
        return Ok(EXIT_PASS);
    }
    // Like record and heal, drafting must see credentials saved by config ai.
    config::seed_env();
    let (Some(app), Some(name), Some(out)) = (app, name, out) else {
        return Err("--app, --name and --out are required to draft".into());
    };
    let (info, frames) = video_frames::extract(
        &video,
        &video_frames::FrameOptions::default(),
        &mut |done, total| eprintln!("finding frames: sample {} of {total}", done + 1),
    )
    .map_err(|e| e.to_string())?;
    if let Some(k) = info.kept {
        eprintln!(
            "trimmed still edges of the screen, keeping {}x{} at {},{}",
            k.width, k.height, k.x, k.y
        );
    }
    let frames: Vec<video_author::Frame> = frames
        .into_iter()
        .map(|f| video_author::Frame {
            at_ms: f.at_ms,
            jpeg: f.jpeg,
        })
        .collect();
    let opts = video_author::VideoAuthorOptions {
        video,
        app,
        name,
        out,
        url,
        duration_ms: info.duration_ms,
    };
    let kept = info
        .kept
        .map(|k| serde_json::json!({ "x": k.x, "y": k.y, "width": k.width, "height": k.height }));
    draft_from_video_frames(&opts, &frames, kept, json)
}

/// `author-from-video --frames-dir`: the same draft, from the JPEGs and
/// `manifest.json` that `--frames-out` wrote.
pub(crate) fn cmd_author_from_frames_dir(
    dir: &Path,
    app: Option<String>,
    name: Option<String>,
    url: Option<String>,
    out: Option<PathBuf>,
    json: bool,
) -> Result<u8, String> {
    use flowproof_agent::video_author;
    config::seed_env();
    let (Some(app), Some(name), Some(out)) = (app, name, out) else {
        return Err("--app, --name and --out are required to draft".into());
    };
    let manifest_path = dir.join("manifest.json");
    let manifest: serde_json::Value = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("{}: {e}", manifest_path.display()))
        .and_then(|text| {
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", manifest_path.display()))
        })?;
    let listed = manifest["frames"]
        .as_array()
        .ok_or_else(|| format!("{} lists no frames", manifest_path.display()))?;
    let mut frames = Vec::new();
    for entry in listed {
        let (Some(file), Some(at_ms)) = (entry["file"].as_str(), entry["at_ms"].as_u64()) else {
            return Err(format!(
                "{}: a frame needs a file and an at_ms",
                manifest_path.display()
            ));
        };
        // Only a file name: a manifest never reaches outside its folder.
        if file.contains(['/', '\\']) || file.starts_with('.') {
            return Err(format!(
                "{}: {file} is not a file in that folder",
                manifest_path.display()
            ));
        }
        let jpeg = std::fs::read(dir.join(file))
            .map_err(|e| format!("{}: {e}", dir.join(file).display()))?;
        frames.push(video_author::Frame { at_ms, jpeg });
    }
    let opts = video_author::VideoAuthorOptions {
        video: dir.to_path_buf(),
        app,
        name,
        out,
        url,
        duration_ms: manifest["duration_ms"].as_u64().unwrap_or_default(),
    };
    let kept = Some(manifest["kept"].clone()).filter(|k| !k.is_null());
    draft_from_video_frames(&opts, &frames, kept, json)
}

/// The model call and the report, shared by a video and a frames folder.
fn draft_from_video_frames(
    opts: &flowproof_agent::video_author::VideoAuthorOptions,
    frames: &[flowproof_agent::video_author::Frame],
    kept: Option<serde_json::Value>,
    json: bool,
) -> Result<u8, String> {
    use flowproof_agent::video_author;
    eprintln!("reading {} frames", frames.len());
    let result = video_author::author_from_frames(opts, frames).map_err(|e| e.to_string())?;
    if json {
        let mut report = draft_steps_json(&result.lines);
        report["flow"] = serde_json::json!(result.flow);
        report["frames"] = frames.len().into();
        report["duration_ms"] = opts.duration_ms.into();
        if let Some(kept) = kept {
            report["kept"] = kept;
        }
        println!("{report}");
        return Ok(EXIT_PASS);
    }
    println!(
        "draft spec written to {} from {} frames — DRAFT; review every step (a flagged \
         one needs the live app to resolve it) and add at least one assert, then \
         `flowproof record`",
        result.flow.display(),
        frames.len()
    );
    Ok(EXIT_PASS)
}

/// `author-from-video --frames-out`: the frames a draft would be made from,
/// written as `001.jpg`, `002.jpg`, … beside a `manifest.json` that says when
/// each was taken, what part of the screen was kept, and how many changed
/// moments there were before `max_frames` capped them.
pub(crate) fn cmd_video_frames_out(video: &Path, dir: &Path, json: bool) -> Result<u8, String> {
    use flowproof_adapters::video_frames;
    if std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!(
            "{} is not empty; --frames-out writes into a new or empty folder so \
             frames from two videos never mix",
            dir.display()
        ));
    }
    let opts = video_frames::FrameOptions::default();
    let (info, frames) = video_frames::extract(video, &opts, &mut |done, total| {
        eprintln!("finding frames: sample {} of {total}", done + 1)
    })
    .map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut listed = Vec::new();
    for (i, frame) in frames.iter().enumerate() {
        let file = format!("{:03}.jpg", i + 1);
        std::fs::write(dir.join(&file), &frame.jpeg)
            .map_err(|e| format!("{}: {e}", dir.join(&file).display()))?;
        listed.push(serde_json::json!({ "file": file, "at_ms": frame.at_ms }));
    }
    let frame_width = info.width.min(opts.max_width).max(1);
    let frame_height = ((info.height as f64) * (frame_width as f64) / (info.width.max(1) as f64))
        .round()
        .max(1.0) as u32;
    let manifest = serde_json::json!({
        "duration_ms": info.duration_ms,
        "width": info.width,
        "height": info.height,
        "frame_width": frame_width,
        "frame_height": frame_height,
        "kept": info.kept.map(|k| serde_json::json!(
            { "x": k.x, "y": k.y, "width": k.width, "height": k.height })),
        "samples": info.samples,
        "changes": info.changes,
        "max_frames": opts.max_frames,
        "frames": listed,
    });
    let text = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("manifest.json"), text + "\n")
        .map_err(|e| format!("{}: {e}", dir.join("manifest.json").display()))?;
    if json {
        println!("{manifest}");
    } else {
        let dropped = info.changes.saturating_sub(frames.len());
        println!(
            "{} frames written to {}{}",
            frames.len(),
            dir.display(),
            if dropped > 0 {
                format!(
                    " ({dropped} more changed moments were past the {}-frame budget)",
                    opts.max_frames
                )
            } else {
                String::new()
            }
        );
    }
    Ok(EXIT_PASS)
}

/// `{"steps": [...]}`: every drafted line with its kind, the shape
/// `author-from-doc --json` and `author-from-video --json` share.
fn draft_steps_json(lines: &[flowproof_agent::draft_assembly::DraftLine]) -> serde_json::Value {
    use flowproof_agent::draft_assembly::DraftLine;
    let steps: Vec<_> = lines
        .iter()
        .map(|line| {
            let kind = match line {
                DraftLine::Action(_) => "action",
                DraftLine::Assert(_) => "assert",
                DraftLine::Flagged(_) => "flagged",
                DraftLine::OutOfScope(_) => "out_of_scope",
            };
            let mut step = serde_json::json!({ "kind": kind, "text": line.step_text() });
            if let DraftLine::Flagged(observed) | DraftLine::OutOfScope(observed) = line {
                step["observed"] = observed.clone().into();
            }
            step
        })
        .collect();
    serde_json::json!({ "steps": steps })
}

/// One drafted test case as `author-from-doc --json` reports it: the files
/// written and every drafted step with its kind.
fn doc_draft_json(result: &flowproof_agent::doc_author::DocAuthorResult) -> serde_json::Value {
    let mut report = draft_steps_json(&result.lines);
    report["flow"] = serde_json::json!(result.flow);
    report["values"] = serde_json::json!(result.values);
    report["test_case"] = serde_json::json!(result.test_case);
    report
}

/// Several test cases, each into its own flow. Exits 1 when some failed
/// and the rest were drafted, 2 when none were.
fn draft_many_from_doc(
    opts: &flowproof_agent::doc_author::DocBatchOptions,
    json: bool,
) -> Result<u8, String> {
    use flowproof_agent::doc_author;
    let entries =
        doc_author::author_many_from_doc_with_progress(opts, &mut |case, cases, done, total| {
            eprintln!(
                "drafting test case {} of {cases}, step {} of {total}",
                case + 1,
                done + 1
            );
        })
        .map_err(|e| e.to_string())?;
    let (drafted, failed): (Vec<_>, Vec<_>) = entries.iter().partition(|e| e.outcome.is_ok());
    if json {
        let drafts: Vec<_> = drafted
            .iter()
            .filter_map(|e| e.outcome.as_ref().ok())
            .map(doc_draft_json)
            .collect();
        let failed: Vec<_> = failed
            .iter()
            .filter_map(|e| e.outcome.as_ref().err().map(|err| (e, err)))
            .map(|(e, err)| serde_json::json!({ "test_case": e.test_case, "error": err.to_string() }))
            .collect();
        println!(
            "{}",
            serde_json::json!({ "drafts": drafts, "failed": failed })
        );
    } else {
        for entry in &entries {
            let name = entry.test_case.as_deref().unwrap_or("(unnamed)");
            match &entry.outcome {
                Ok(result) => println!("{name}: draft written to {}", result.flow.display()),
                Err(err) => println!("{name}: not drafted: {err}"),
            }
        }
        println!(
            "{} of {} test cases drafted — DRAFTS; review every step (a flagged one needs \
             the live app to resolve it), then `flowproof record` each",
            drafted.len(),
            entries.len()
        );
    }
    Ok(match (drafted.is_empty(), failed.is_empty()) {
        (_, true) => EXIT_PASS,
        (false, false) => EXIT_FAIL,
        (true, false) => EXIT_ERROR,
    })
}

pub(crate) fn cmd_author_from_code(
    opts: code_author::CodeAuthorOptions,
    json: bool,
) -> Result<u8, String> {
    use flowproof_agent::draft_assembly::DraftLine;
    // Like record and heal, drafting must see credentials saved by config ai.
    config::seed_env();
    let result = code_author::author_from_code_with_progress(&opts, &mut |event| match event {
        code_author::CodeAuthorEvent::Reading(file) => eprintln!("reading {file}"),
        code_author::CodeAuthorEvent::Drafting => eprintln!("drafting steps"),
    })
    .map_err(|e| e.to_string())?;
    if !json {
        println!(
            "draft spec written to {} - DRAFT; review every step against the code it \
             cites (a flagged one needs you or the live app), then `flowproof record`",
            result.flow.display()
        );
        return Ok(EXIT_PASS);
    }
    let steps: Vec<_> = result
        .lines
        .iter()
        .map(|l| {
            let kind = match &l.line {
                DraftLine::Action(_) => "action",
                DraftLine::Assert(_) => "assert",
                DraftLine::Flagged(_) => "flagged",
                DraftLine::OutOfScope(_) => "out_of_scope",
            };
            let mut step = serde_json::json!({ "kind": kind, "text": l.line.step_text() });
            if let DraftLine::Flagged(observed) | DraftLine::OutOfScope(observed) = &l.line {
                step["observed"] = observed.clone().into();
            }
            if let Some(src) = &l.source {
                step["source"] = serde_json::json!({ "file": src.file, "line": src.line });
            }
            step
        })
        .collect();
    println!(
        "{}",
        serde_json::json!({ "flow": result.flow, "steps": steps })
    );
    Ok(EXIT_PASS)
}

#[cfg(test)]
#[path = "../tests/unit/author.rs"]
mod tests;
