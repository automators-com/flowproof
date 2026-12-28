//! The on-disk shape of an `app: agent` trace: the cassette and its MCP, egress and side-effect lanes.

use super::*;

/// The on-disk shape of an `app: agent` trace: a self-contained JSON
/// document. A new app kind gets a new trace shape rather than bending the
/// step-log format; old readers never open an agent trace.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct AgentTrace {
    /// Always `"agent"`, so a reader can tell this file apart.
    pub(super) app: String,
    /// The effective mocks, snapshotted so replay does not change behavior
    /// when the spec's mock is edited without re-recording - the same
    /// "rules travel in the trace" rule browser network mocks follow.
    #[serde(default)]
    pub(super) mocks: BTreeMap<String, serde_json::Value>,
    pub(super) cassette: Cassette,
    /// The recorded MCP lanes, one per stdio server. ADDITIVE and skipped
    /// when empty, so a v1/v2 trace and any mcp-less agent flow serialize
    /// byte-identical (no `mcp` key), and an old trace still deserializes
    /// (the field defaults to empty).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) mcp: BTreeMap<String, McpServerTrace>,
    /// The egress audit lane, written at record when containment is engaged.
    /// ADDITIVE and OMITTED entirely when there is nothing to say, so a flow
    /// that never uses the feature serializes BYTE-IDENTICAL to today. The
    /// allow-list is stored as UNRESOLVED `${VAR}` text (an audit record, not
    /// authority: enforcement always uses the CURRENT spec's set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) egress: Option<EgressTrace>,
    /// The side-effect audit lane, written at record when the run was
    /// observed. ADDITIVE and OMITTED when the mechanism never ran, so an
    /// unsupervised flow serializes BYTE-IDENTICAL to today; absence means
    /// "no observation mechanism", never "nothing happened".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) side_effects: Option<SideEffectsTrace>,
}

/// The trace's egress lane: the containment tier the recording ran under, the
/// declared allow-list (unresolved text), and the denied attempts observed.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct EgressTrace {
    /// The containment tier line, e.g. `enforced (linux seccomp)`.
    pub(super) containment: String,
    /// The spec's `allow_egress` entries, UNRESOLVED - an audit record of the
    /// policy in force, never resolved (which would leak the destination).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) allowed: Vec<String>,
    /// Undeclared destinations the agent attempted and containment denied.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) blocked: Vec<EgressEvent>,
}

/// The trace's side-effect lane. The tag speaks OBSERVATION vocabulary
/// (`observed`, never `enforced`) - nothing here was prevented. `faults`
/// is kept beside `effects` because an empty effects list under a blind
/// supervisor is silence, not evidence, and the lane must not launder one
/// into the other.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct SideEffectsTrace {
    /// The observation tag, e.g. `observed (linux seccomp)`.
    pub(super) observation: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) effects: Vec<SideEffect>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) faults: Vec<String>,
}

/// One MCP server's recorded lane: its mocks, snapshotted (travel-in-trace,
/// like `AgentTrace.mocks`), and the JSON-RPC calls captured in order.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct McpServerTrace {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) mocks: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) calls: Vec<McpCall>,
    /// Server-initiated notifications captured on this lane, re-emitted at
    /// replay. ADDITIVE and skipped when empty, so a v3.1/v3.2 lane with no
    /// `events` key deserializes (empty) and re-serializes byte-identical.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) events: Vec<McpServerEvent>,
}

// These tests live in `tests/unit/agent_flow/trace.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/agent_flow/trace.rs"]
mod tests;
