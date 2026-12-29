//! The authoring loop: ask the model for a step's actions, ground them, and retry with the correction when a reply is refused.

use super::*;

/// Why a `previous_step_incomplete` report on a pixels-only screen is NOT
/// believed, or `None` when the screen bears it out. A report has to quote
/// something the previous step left behind, so it is refused when:
///
/// - no step has run on this screen yet - nothing can have been left;
/// - the screen does not show the quoted words at all - a report quotes the
///   page's own words, and a paraphrase or a guess cannot be checked;
/// - the quoted words were already showing before the previous step began -
///   a standing message, not that step's doing (#846).
///
/// Compared as OCR text is everywhere else ([`flowproof_driver::ocr_text_contains`]):
/// the model quotes the screenshot, OCR reads the screen, and on a thin
/// terminal font the two disagree on umlauts, `0`/`O`, `1`/`l` and spacing. Matching
/// them exactly let the same status line through as new text.
pub(super) fn refused_report(readings: &ScreenReadings<'_>, evidence: &str) -> Option<String> {
    if readings.first_step {
        return Some(format!(
            "no step has run before this one, so none can have left \"{evidence}\" behind: it \
             is how the screen starts. Author the current step"
        ));
    }
    if !flowproof_driver::ocr_text_contains(readings.now, evidence) {
        return Some(format!(
            "the screen does not show \"{evidence}\": a previous_step_incomplete report must \
             quote the screen's own words, exactly as it shows them. Author the current step"
        ));
    }
    flowproof_driver::ocr_text_contains(readings.before_previous, evidence).then(|| {
        format!(
            "\"{evidence}\" was already on the screen before the previous step ran, so that step \
             did not leave it behind: it is a message this screen shows all along, not a \
             rejection. Author the current step"
        )
    })
}

/// Refused reports the model gets to answer for, on top of the normal retry:
/// a refusal must not use up the attempt a grounding correction needs.
pub(super) const REPORT_REFUSALS: usize = 2;

/// Split a trailing `step_continues` off a reply, if present.
///
/// The sentinel is not an action and never grounds; it is the model saying
/// "this screen had no more of the step on it". Legal only as the LAST
/// element, so it cannot be used to skip work in the middle of a sequence.
pub(super) fn split_continuation(reply: &str) -> (String, bool) {
    let trimmed = strip_code_fence(reply);
    let Ok(serde_json::Value::Array(mut items)) = serde_json::from_str(trimmed) else {
        return (reply.to_string(), false);
    };
    let continues = items
        .last()
        .and_then(|item| item["action"].as_str())
        .is_some_and(|action| action == "step_continues");
    if !continues {
        return (reply.to_string(), false);
    }
    items.pop();
    (
        serde_json::to_string(&items).unwrap_or_else(|_| reply.to_string()),
        true,
    )
}

/// Author one step. One retry with the failure appended, then a clear error.
pub fn author_steps<C: ModelClient>(
    client: &mut C,
    ctx: &AuthorContext<'_>,
) -> Result<Vec<ResolvedAction>, AgentError> {
    author_steps_inner(client, ctx, false).map(|(actions, _)| actions)
}

/// Author one step, reporting whether the model says it has more to do once
/// the screen changes. [`author_steps`] is the same thing without the flag.
pub fn author_steps_continuable<C: ModelClient>(
    client: &mut C,
    ctx: &AuthorContext<'_>,
) -> Result<(Vec<ResolvedAction>, bool), AgentError> {
    author_steps_inner(client, ctx, false)
}

/// Translate a natural-language check without permitting side effects.
pub fn author_checks<C: ModelClient>(
    client: &mut C,
    ctx: &AuthorContext<'_>,
) -> Result<(Vec<ResolvedAction>, bool), AgentError> {
    author_steps_inner(client, ctx, true)
}

pub(super) fn is_read_only_check(action: &ResolvedAction) -> bool {
    matches!(
        action,
        ResolvedAction::AssertText { .. }
            | ResolvedAction::AssertPresence { .. }
            | ResolvedAction::AssertChecked { .. }
            | ResolvedAction::AssertCount { .. }
            | ResolvedAction::AssertEnabled { .. }
            | ResolvedAction::AssertAttribute { .. }
            | ResolvedAction::AssertStyle { .. }
            | ResolvedAction::AssertCaptured { .. }
    )
}

/// `Click "X"` whose first click is on something else while X is on the
/// screen (#913). Recording the Fiori launchpad's `Click "Procurement
/// Overview"`, the model's first pick was the shell title button ("Home -
/// Show All My Apps"), which opened a menu; the continuation pressed Escape
/// and only then clicked the tile. All three actions were kept, so replay
/// opened and closed a menu before every real click, and exporters could not
/// carry the step. Asked once, before anything runs, the model either clicks
/// the named element or stands by its pick - a menu that must be opened
/// first is fine, because then X is not on the screen yet.
///
/// Only a step that is one click on one quoted label (`Click`, `Press`,
/// `Tap` or `Open`, then a single `"…"`), only its first action, and only
/// when the chosen element is labelled at all: an unlabelled icon may well
/// be X.
pub(super) fn detour_past_named_target(
    intent: &str,
    scene: &str,
    actions: &[ResolvedAction],
) -> Option<String> {
    let norm = |s: &str| {
        s.replace('\u{ad}', "")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    // The quote follows the verb directly (`Click "X"`, `Press the "X"
    // button`, `Tap on "X"`): a step that describes a way there (`Open the
    // app list, then "X"`) asks for the detour itself.
    let lead = intent.split('"').next().unwrap_or_default();
    let lead = lead
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let verb_only = ["click", "press", "tap", "open"].iter().any(|verb| {
        ["", " on", " the", " on the"]
            .iter()
            .any(|rest| lead == format!("{verb}{rest}"))
    });
    if !verb_only {
        return None;
    }
    let mut quoted = intent.split('"').skip(1).step_by(2);
    let (Some(named), None) = (quoted.next(), quoted.next()) else {
        return None;
    };
    let named = norm(named);
    if named.is_empty() || intent.matches('"').count() != 2 {
        return None;
    }
    let Some(ResolvedAction::Press { label, .. }) = actions.first() else {
        return None;
    };
    let chosen = norm(label);
    if chosen.is_empty() || chosen.contains(&named) {
        return None;
    }
    let matching: Vec<String> = serde_json::from_str::<Vec<serde_json::Value>>(scene)
        .unwrap_or_default()
        .iter()
        .filter(|element| element["actionable"].as_bool().unwrap_or(true))
        .filter(|element| {
            ["label", "text"].iter().any(|key| {
                element[*key]
                    .as_str()
                    .is_some_and(|text| norm(text).contains(&named))
            })
        })
        .filter_map(|element| {
            element["target"]
                .as_str()
                .map(str::to_string)
                .or_else(|| element["css"].as_str().map(|css| format!("css:{css}")))
        })
        .collect();
    if matching.is_empty() {
        return None;
    }
    Some(format!(
        "the step names \"{named}\" and the screen already shows it ({}), but the first \
         click was on \"{chosen}\". Click the element the step names directly; open \
         something else first only when the named element is not on the screen",
        matching.join(", ")
    ))
}

pub(super) fn author_steps_inner<C: ModelClient>(
    client: &mut C,
    ctx: &AuthorContext<'_>,
    checks_only: bool,
) -> Result<(Vec<ResolvedAction>, bool), AgentError> {
    let targets = scene_targets(ctx.scene);
    if let Some(name) = ctx.captures.iter().find(|name| !valid_capture_name(name)) {
        return Err(AgentError::Authoring {
            step: ctx.intent.to_string(),
            reason: format!(
                "capture '{name}' in the authoring context is not a safe name matching [a-z][a-z0-9_]*"
            ),
        });
    }
    let mut prompt = user_prompt(ctx);
    if checks_only {
        prompt.push_str("\nThis is a CHECK, not an action. Translate the user's expected outcome into read-only assertions. Never change the page to make it pass. Never replace the user's expected value with the current value. Return only assert_text, assert_visible, assert_checked, or assert_count. No step_continues.");
    }
    // Survives the retry: a value the model stands by after being
    // challenged is grounded, not challenged again.
    let mut challenged: std::collections::BTreeSet<(String, String)> =
        std::collections::BTreeSet::new();
    let mut last_error = String::new();
    // How much of the last rejected sequence had already grounded. `None` for
    // a single action, or for a sequence whose very first action was wrong:
    // in neither case is there a correct prefix to stand on.
    let mut kept: Option<(usize, usize)> = None;
    let mut attempts = 2;
    let mut refused = 0;
    let mut attempt = 0;
    // A first click past the step's named target is challenged once; the
    // reply after that is taken as the model's considered answer.
    let mut detour_challenged = false;
    // Set when the attempt just made was refused as made-up data, so a
    // model that insists ends the step with that reason, in the person's
    // words, rather than with the correction it was sent.
    let mut made_up: Option<DataNotSupplied> = None;
    while attempt < attempts {
        let first = attempt == 0;
        attempt += 1;
        made_up = None;
        let user = if first {
            prompt.clone()
        } else if let Some((grounded, total)) = kept {
            format!(
                "{prompt}\n\nYour previous reply was rejected: {last_error}. \
                 The first {grounded} of those {total} actions were correct — repeat them \
                 unchanged, then correct the rest. Every action in the sequence has to ground \
                 or the whole step is refused, so do not drop the remaining ones. \
                 Reply again with ONLY the corrected JSON array."
            )
        } else {
            format!("{prompt}\n\nYour previous reply was rejected: {last_error}. Reply again with ONLY the corrected JSON object.")
        };
        let reply = client.complete(SYSTEM_PROMPT, &user)?;
        let (reply, continues) = split_continuation(&reply);
        match parse_and_ground(
            &reply,
            &targets,
            ctx.scene,
            ctx.app,
            ctx.intent,
            ctx.captures,
            &mut challenged,
        ) {
            Ok(actions)
                if checks_only
                    && (continues
                        || actions.is_empty()
                        || !actions.iter().all(is_read_only_check)) =>
            {
                last_error = "a check must contain only read-only assertions, without actions or continuation".into();
                kept = None;
            }
            Ok(actions) => {
                if !checks_only && !detour_challenged {
                    if let Some(reason) = detour_past_named_target(ctx.intent, ctx.scene, &actions)
                    {
                        detour_challenged = true;
                        last_error = reason;
                        kept = None;
                        continue;
                    }
                }
                return Ok((actions, continues));
            }
            Err(GroundingError::CaptureAmbiguity(ambiguity)) => {
                return Err(AgentError::Authoring {
                    step: ctx.intent.to_string(),
                    reason: ambiguity.reason(),
                })
            }
            // The model has said what is missing; only the person can supply
            // it or agree to made-up data.
            Err(GroundingError::DataNotSupplied(missing)) => {
                return Err(AgentError::Authoring {
                    step: ctx.intent.to_string(),
                    reason: missing.reason(),
                })
            }
            Err(GroundingError::Invented { field }) => {
                last_error = GroundingError::Invented {
                    field: field.clone(),
                }
                .to_string();
                kept = None;
                made_up = Some(DataNotSupplied::new(vec![field]));
            }
            // Retrying would only ask the same question of the same screen.
            // This is a report about the step BEFORE this one, and the
            // recorder has to hear it intact.
            // The previous step cannot have left behind what was on the
            // screen before it began. Ask again rather than end the recording
            // on a message the screen shows all along.
            Err(GroundingError::PreviousStepIncomplete(evidence))
                if ctx
                    .readings
                    .as_ref()
                    .and_then(|readings| refused_report(readings, &evidence))
                    .is_some() =>
            {
                last_error = ctx
                    .readings
                    .as_ref()
                    .and_then(|readings| refused_report(readings, &evidence))
                    .unwrap_or_default();
                kept = None;
                if refused < REPORT_REFUSALS {
                    refused += 1;
                    attempts += 1;
                }
            }
            Err(GroundingError::PreviousStepIncomplete(evidence)) => {
                return Err(AgentError::PreviousStepIncomplete {
                    step: ctx.intent.to_string(),
                    evidence,
                })
            }
            Err(GroundingError::Sequence {
                reason,
                grounded,
                total,
            }) => {
                last_error = reason;
                kept = (grounded > 0).then_some((grounded, total));
            }
            Err(reason) => {
                last_error = reason.to_string();
                kept = None;
            }
        }
    }
    Err(AgentError::Authoring {
        step: ctx.intent.to_string(),
        reason: made_up.map_or(last_error, |missing| missing.reason()),
    })
}

/// Backward-compatible single-action authoring API. Recording uses
/// [`author_steps`] so deterministic grammar expansions can persist as a
/// sequence, while callers of this older surface still get one action.
pub fn author_step<C: ModelClient>(
    client: &mut C,
    ctx: &AuthorContext<'_>,
) -> Result<ResolvedAction, AgentError> {
    let mut actions = author_steps(client, ctx)?;
    if actions.len() != 1 {
        return Err(AgentError::Authoring {
            step: ctx.intent.to_string(),
            reason: format!(
                "authored step expanded to {} actions; use author_steps",
                actions.len()
            ),
        });
    }
    Ok(actions.remove(0))
}

// These tests live in `tests/unit/author/steps.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/author/steps.rs"]
mod tests;
