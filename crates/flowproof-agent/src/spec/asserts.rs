//! The out-of-band assertion steps: screenshot, SQL, API and spreadsheet.

use super::*;

/// ```yaml
/// - assert_screenshot:
///     name: dashboard                  # baseline PNG name (no extension)
///     mask: ["css:.clock", "Sync"]     # selectors blanked before compare
///     threshold: 0.001                 # fraction of pixels allowed to differ
/// ```
/// Record mints (or refreshes) the masked baseline; replay captures with
/// the SAME masks and compares. Masks are the tool for timestamps,
/// avatars, and other legitimately-volatile regions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenshotAssertSpec {
    /// Baseline name — the file `<name>.png` in the trace's sibling
    /// baselines directory.
    pub name: String,
    /// Selectors (text anchor / `css:` / `id:`) whose element rects are
    /// blanked before compare, at record and replay alike.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mask: Vec<String>,
    /// Fraction of pixels allowed to differ (default 0: exact match).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
}

/// ```yaml
/// - assert_sql:
///     connection: reporting            # env FLOWPROOF_SQL_REPORTING
///     query: SELECT count(*) FROM templates WHERE name = 'X'
///     equals: "2"                      # first column of first row, as text
/// ```
/// The connection NAME travels in the trace; the connection string only
/// ever lives in the environment. `query`/`equals` may carry `${VAR}` refs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SqlAssertSpec {
    pub connection: String,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<String>,
    /// Auto-wait bound override (default 10s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
}

/// ```yaml
/// - assert_api:
///     request: POST ${DM_API}/connections/test
///     headers:                         # optional; values may be ${VAR} refs
///       Authorization: Bearer ${DM_SESSION_TOKEN}
///     body:                            # optional JSON (mapping or string);
///       provider: postgres             # ${VAR} refs resolve in string leaves
///     status: 200                      # optional; default = any 2xx
///     body_contains: TestTemplate      # optional
///     body_json: results.0.balance     # optional; a dotted response path
///     equals: 150953                   # optional; requires body_json
///     capture:                         # optional; name -> dotted response path
///       balance: results.0.balance     # later steps use ${captured.balance}
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiAssertSpec {
    /// `METHOD url` — the url may carry `${VAR}` refs (base URLs, tokens).
    pub request: String,
    /// Request headers (e.g. Authorization). Values may carry `${VAR}`
    /// refs — the trace stores the raw reference, never the token.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub headers: std::collections::BTreeMap<String, String>,
    /// Request body: any YAML (mapping/list/string), sent as JSON. `${VAR}`
    /// refs inside string values resolve at probe time. POST/PUT/PATCH only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_contains: Option<String>,
    /// A dotted path into the JSON response body (object keys and decimal
    /// array indices, e.g. `results.0.balance`). Alone it is an existence
    /// check (the path must resolve to a scalar leaf); with `equals` the
    /// leaf must match. Coexists with `body_contains`. One per step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_json: Option<String>,
    /// Expected value at `body_json` (string/number/bool). Requires
    /// `body_json`; `equals` without it is a parse-time error. A string may
    /// carry a `${VAR}` ref; the trace keeps the raw ref, never the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<serde_json::Value>,
    /// A response-header NAME (case-insensitive). Alone it is an existence
    /// check (the header must be present); with `header_equals` or
    /// `header_contains` the value must match. Coexists with `body_contains`
    /// and `body_json`. One header per step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// Exact expected value for `header` (case-sensitive). Requires `header`;
    /// `header_equals` without it is a parse-time error. Mutually exclusive
    /// with `header_contains`. May carry a `${VAR}` ref (kept raw in the trace).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_equals: Option<String>,
    /// Expected substring for `header` (case-sensitive). Requires `header`;
    /// `header_contains` without it is a parse-time error. Mutually exclusive
    /// with `header_equals`. May carry a `${VAR}` ref (kept raw in the trace).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_contains: Option<String>,
    /// Auto-wait bound override (default 10s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    /// The path from `body_json` must resolve to an array with exactly this
    /// many elements. Requires `body_json`; mutually exclusive with `equals`
    /// and `count_at_least`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    /// Like `count`, but the array must hold AT LEAST this many elements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count_at_least: Option<u64>,
    /// Override the method-derived retry policy. Auto-wait re-sends a
    /// failing probe until the expectation holds, which is right for a read
    /// and wrong for a write (the probe IS the mutation), so only GET and
    /// HEAD are retried by default. `retry: true` polls a write anyway;
    /// `retry: false` sends a read exactly once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<bool>,
    /// Values to keep from the response once the step passes: capture name
    /// (`[a-z][a-z0-9_]*`) -> dotted path to a scalar leaf, same grammar as
    /// `body_json`. Later steps read them as `${captured.<name>}`, exactly
    /// like a remembered on-screen value; the trace stores the paths only.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub capture: std::collections::BTreeMap<String, String>,
}

/// ```yaml
/// - assert_spreadsheet:
///     path: ${captured.pir_export}     # may carry ${captured.x} / ${VAR}
///     sheet: Sheet1                    # optional; first sheet if absent
///     at: B2                           # OR column + row_contains, not both
///     column: Net Price                # header text (first row)
///     row_contains: "100-100"          # anchor: unique row containing it
///     equals: "12.50"                  # optional; cell text, exact
/// ```
/// Reads the file directly (`calamine`) — not through UI Automation over
/// Excel's grid, which is untested and known-flaky. The cell is addressed
/// EITHER by `at` alone OR by `column`+`row_contains` together; mixing the
/// two, or setting neither, is a parse-time error (see `resolve_step_inner`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpreadsheetAssertSpec {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_contains: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contains: Option<String>,
    /// Auto-wait bound override (default 10s) — a just-finished download
    /// may still be mid-write when the first poll fires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
}
