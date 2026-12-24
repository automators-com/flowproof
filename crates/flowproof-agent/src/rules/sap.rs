//! SAP GUI: the shared grammar as it is.

use super::*;

/// SAP GUI shares the generic plain-step grammar (quoted labels are
/// text anchors; `"id:wnd[0]/…"` addresses a scripting id directly)
/// and the shared assertion grammar. `Go to /nVA01` navigates by
/// transaction code — the sap-com driver types it into the command
/// field, exactly how a user navigates SAP.
pub(super) fn resolve(step: &SpecStep) -> Result<Vec<ResolvedAction>, RulesError> {
    match step {
        SpecStep::Plain(text) => web::resolve_plain(text),
        SpecStep::Assert { assert } => assertions::resolve(assert),
        // Out-of-band steps are dispatched before app resolution.
        other => Err(unresolvable(&other.intent(), "handled before app dispatch")),
    }
}
