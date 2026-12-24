//! Windows apps over UI Automation: the shared grammar, minus what the adapter cannot do.

use super::*;

pub(super) fn resolve(step: &SpecStep) -> Result<Vec<ResolvedAction>, RulesError> {
    match step {
        SpecStep::Plain(text) => resolve_plain(text),
        other => {
            let actions = sap::resolve(other)?;
            for action in &actions {
                reject_unsupported(&other.intent(), action)?;
            }
            Ok(actions)
        }
    }
}

/// The generic action grammar, performed through UI Automation. This is
/// the whole vocabulary any UIA-driven app gets — `calc` and `notepad`
/// fall back here too (#67), so their sugar is an alias layer, not a
/// cage.
pub(super) fn resolve_plain(text: &str) -> Result<Vec<ResolvedAction>, RulesError> {
    let actions = web::resolve_plain(text)?;
    for action in &actions {
        reject_unsupported(text.trim(), action)?;
    }
    Ok(actions)
}

/// v1 scope. Everything rejected here is additive later; saying "not
/// implemented" is honest, quietly doing something else is not.
fn reject_unsupported(intent: &str, action: &ResolvedAction) -> Result<(), RulesError> {
    let not_yet = |what: &str| {
        Err(unresolvable(
            intent,
            format!("{what} is not implemented for windows apps yet"),
        ))
    };
    match action {
        ResolvedAction::ContextClick { .. } => return not_yet("right-click"),
        ResolvedAction::DoubleClick { .. } => return not_yet("double-click"),
        ResolvedAction::Hover { .. } => return not_yet("hover"),
        ResolvedAction::Upload { .. } => return not_yet("upload"),
        ResolvedAction::Navigate { .. } => return not_yet("`Go to`"),
        ResolvedAction::Reload => return not_yet("`Reload the page`"),
        _ => {}
    }
    // A `css:` target is a web-ism: a UIA tree has no CSS. Catching it
    // at parse time beats failing to resolve it against a live app.
    if let Some(target) = action_target(action) {
        if target_uses_css(target) {
            return Err(unresolvable(
                intent,
                "`css:` selectors are web-only; address a windows control by its \
                     visible label, or `id:<AutomationId>`",
            ));
        }
    }
    Ok(())
}
