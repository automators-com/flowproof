//! What a failed step carries, and the hints added to it: the nearest text
//! on screen, a container that was not named, and the debug files captured.

use super::*;

/// Why a step failed: the sentence the report prints, and - when the step
/// compared a reading against the flow - the two sides on their own, for
/// `StepResult::expected` / `found`. Both sides follow the sentence's
/// masking: the raw `${VAR}` reference, never its value.
#[derive(Debug)]
pub(super) struct Failure {
    pub(super) reason: String,
    pub(super) expected: Option<String>,
    pub(super) found: Option<String>,
}

impl Failure {
    pub(super) fn mismatch(
        reason: String,
        expected: impl Into<String>,
        found: impl Into<String>,
    ) -> Self {
        Self {
            reason,
            expected: Some(expected.into()),
            found: Some(found.into()),
        }
    }
}

impl From<String> for Failure {
    fn from(reason: String) -> Self {
        Self {
            reason,
            expected: None,
            found: None,
        }
    }
}

pub(super) type Verdict = Result<(), Failure>;

/// On the run's first failure, enrich the failure `reason` and the run
/// bundle with what a human would look for next: nearest live text anchors
/// ("did you mean …?") when an anchored element wasn't found, and the
/// driver's debug bundle (DOM snapshot, console tail) written under
/// `<run_dir>/debug/`. Everything here is best-effort — diagnostics must
/// never turn one failure into two.
pub(super) fn augment_failure<D: AppDriver>(
    driver: &mut D,
    step: &flowproof_trace::format::Step,
    run_dir: &Path,
    failure: Failure,
) -> Failure {
    let Failure {
        mut reason,
        mut expected,
        mut found,
    } = failure;
    // Both element-miss phrasings: direct resolution failure ("not
    // found") and the sync precondition timing out ("did not appear").
    if reason.contains("not found") || reason.contains("did not appear") {
        let wanted = step.selectors.iter().find_map(|s| {
            (s.tier == SelectorTier::TextAnchor)
                .then(|| s.payload.get("text").or_else(|| s.payload.get("name")))
                .flatten()
                .and_then(|v| v.as_str())
        });
        if let Some(wanted) = wanted {
            let mut seen = "not found".to_string();
            if let Ok(Some(scene)) = driver.scene() {
                let hints = nearest_anchor_hints(wanted, &scene);
                if !hints.is_empty() {
                    let list = hints
                        .iter()
                        .map(|h| format!("'{h}'"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    reason.push_str(&format!(" — did you mean {list}?"));
                    seen = format!("not found; closest on screen: {list}");
                }
            }
            // A check that already named both sides keeps its own.
            if expected.is_none() && found.is_none() {
                expected = Some(format!("'{wanted}'"));
                found = Some(seen);
            }
        }
    }
    // A scoped target that timed out has one miss worth naming: the anchor
    // IS on the surface, but it sits in no container the closed `item` list
    // covers. "not found" would send the author looking for a typo; this
    // says what to write instead.
    for selector in &step.selectors {
        let Some(uia) = selector_to_uia(selector) else {
            continue;
        };
        let Some(scope) = uia.scope.clone() else {
            continue;
        };
        if let Ok(Some(hints)) = driver.scope_hints(&uia) {
            if hints.anchor_without_container {
                reason.push_str(&format!(
                    " - '{}' is visible but sits in no list item - name the container with \
                     \"css:…\"",
                    scope.anchor
                ));
            }
        }
        break;
    }
    if let Ok(Some(bundle)) = driver.debug_bundle() {
        let debug_dir = run_dir.join("debug");
        if std::fs::create_dir_all(&debug_dir).is_ok() {
            let mut wrote = Vec::new();
            if let Some(dom) = &bundle.dom_html {
                if std::fs::write(debug_dir.join("dom.html"), dom).is_ok() {
                    wrote.push("debug/dom.html");
                }
            }
            if !bundle.console.is_empty() {
                let text = bundle.console.join("\n") + "\n";
                if std::fs::write(debug_dir.join("console.log"), text).is_ok() {
                    wrote.push("debug/console.log");
                }
            }
            if !wrote.is_empty() {
                reason.push_str(&format!(" (captured: {})", wrote.join(", ")));
            }
        }
    }
    Failure {
        reason,
        expected,
        found,
    }
}

/// The closest visible text anchors to `wanted`, from the driver's scene:
/// candidates whose (case-insensitive) edit distance is small relative to
/// the anchor's length, best first, at most three. Exact matches are
/// excluded — if the exact text is on screen, "not found" means something
/// else (ordinal, visibility), and a same-text hint would only confuse.
pub(super) fn nearest_anchor_hints(wanted: &str, scene_json: &str) -> Vec<String> {
    let entries: Vec<serde_json::Value> = serde_json::from_str(scene_json).unwrap_or_default();
    let wanted_lower = wanted.to_lowercase();
    let budget = (wanted.chars().count() / 3).max(2);
    let mut scored: Vec<(usize, String)> = entries
        .iter()
        .flat_map(|e| {
            ["label", "text", "name"]
                .into_iter()
                .filter_map(|k| e[k].as_str())
        })
        .filter(|c| !c.is_empty() && c.to_lowercase() != wanted_lower)
        .map(|c| {
            (
                edit_distance(&wanted_lower, &c.to_lowercase()),
                c.to_string(),
            )
        })
        .filter(|(d, _)| *d <= budget)
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    scored.dedup_by(|a, b| a.1 == b.1);
    scored.into_iter().take(3).map(|(_, c)| c).collect()
}

/// Plain Levenshtein distance — tiny inputs (labels), no dependency needed.
pub(super) fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let sub = prev[j] + usize::from(ca != cb);
            cur[j + 1] = sub.min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

// These tests live in `tests/unit/failure.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/failure.rs"]
mod tests;
