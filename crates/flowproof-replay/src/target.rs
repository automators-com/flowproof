//! Turning a recorded selector into something a driver can look up, and
//! finding the first rung of a step's ladder that is live.

use super::*;

pub(super) fn selector_to_uia(selector: &Selector) -> Option<UiaSelector> {
    let get = |key: &str| {
        selector
            .payload
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    // A missing key is an EMPTY list, not an error: every trace written
    // before conjunction existed simply has no extra anchors.
    let get_list = |key: &str| -> Vec<String> {
        selector
            .payload
            .get(key)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let nth = selector
        .payload
        .get("nth")
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);
    let uia = match selector.tier {
        // Both deterministic element-property tiers share the same driver
        // query surface; they differ in what the payload anchors on.
        SelectorTier::NativeId | SelectorTier::Structural => UiaSelector {
            automation_id: get("automation_id").or_else(|| get("id")),
            name: get("name"),
            control_type: get("control_type"),
            css: get("css"),
            nth,
            relation: None,
            // A `kind: "cell"` structural payload decodes back into the
            // cell query the web adapter resolves by header text + row
            // anchor, carrying whatever hints record time harvested.
            cell: (get("kind").as_deref() == Some("cell")).then(|| flowproof_driver::CellQuery {
                column: get("column_text").unwrap_or_default(),
                anchor: get("row_anchor").unwrap_or_default(),
                // Absent in every trace written before conjunction, which
                // decodes to the single-anchor behaviour unchanged.
                also: get_list("row_anchor_also"),
                column_field: get("column_field"),
                row_id: get("row_id"),
            }),
            // A `kind: "scoped"` structural payload decodes into the
            // container query. Its inner keys are PREFIXED, so the
            // `automation_id`/`css` reads above see nothing: an engine that
            // predates this rung gets an EMPTY selector, skips the rung and
            // fails loudly, instead of resolving `inner_text` page-wide and
            // passing on the wrong element.
            // A `kind: "framed"` structural payload decodes into the frame
            // query. Its inner keys are PREFIXED for the same reason the
            // scoped rung prefixes them: an engine that predates this rung
            // sees an EMPTY selector and fails loudly instead of resolving
            // the inner target against the MAIN document.
            frame: (get("kind").as_deref() == Some("framed")).then(|| {
                flowproof_driver::FrameQuery {
                    frame: get("frame").unwrap_or_default(),
                    inner_css: get("inner_css"),
                    inner_id: get("inner_id"),
                    inner_text: get("inner_text"),
                }
            }),
            scope: (get("kind").as_deref() == Some("scoped")).then(|| {
                flowproof_driver::ScopeQuery {
                    container: get("container").unwrap_or_default(),
                    anchor: get("container_anchor").unwrap_or_default(),
                    also: get_list("anchor_also"),
                    inner_css: get("inner_css"),
                    inner_id: get("inner_id"),
                    inner_text: get("inner_text").or_else(|| get("inner_name")),
                    container_id: get("container_id"),
                }
            }),
            role: None,
            ancestor_name: None,
            ancestor_role: None,
        },
        // A text anchor resolves by visible label (UIA Name / element
        // text / OCR line). `relation` rides along for pixels-only
        // drivers, which act NEXT TO the anchor, not on it.
        SelectorTier::TextAnchor => UiaSelector {
            name: get("text").or_else(|| get("name")),
            css: get("css"),
            nth,
            relation: get("relation"),
            ..UiaSelector::default()
        },
        // `a11y` resolves through the browser's accessibility tree (CDP
        // `Accessibility.getFullAXTree` + `DOM.resolveNode`), not by css/
        // automation-id lookup — `role` (its own field, not `control_type`:
        // see `UiaSelector::role`'s doc comment for why) + `name` carry the
        // accessible role/name, `ancestor_name` disambiguates when that
        // pair alone isn't unique on the page.
        SelectorTier::A11y => UiaSelector {
            role: get("role"),
            name: get("name"),
            ancestor_name: get("ancestor_name"),
            ancestor_role: get("ancestor_role"),
            nth,
            ..UiaSelector::default()
        },
        // Visual matching needs the vision mode (not yet built); AI
        // relocation NEVER runs at replay time by design — it is the heal
        // workflow, which proposes a reviewable diff instead.
        SelectorTier::VisualTemplate | SelectorTier::AiRelocation => return None,
    };
    (!uia.is_empty()).then_some(uia)
}

/// Walk the recorded selector ladder and return the first rung that resolves
/// to a live element, with its index — index > 0 means the primary selector
/// no longer matches and the run is degraded (the app drifted; heal).
pub(super) fn resolve_target<D: AppDriver>(
    driver: &mut D,
    selectors: &[Selector],
) -> Result<Option<(UiaSelector, usize)>, ReplayError> {
    for (rung, selector) in selectors.iter().enumerate() {
        if let Some(uia) = selector_to_uia(selector) {
            if driver.element_exists(&uia)? {
                return Ok(Some((uia, rung)));
            }
        }
    }
    Ok(None)
}

// These tests live in `tests/unit/target.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/target.rs"]
mod tests;
