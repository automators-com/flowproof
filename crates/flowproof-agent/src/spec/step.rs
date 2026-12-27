//! One step of a flow: its forms, how each is read from YAML and written back.

use super::*;

/// A step: a plain natural-language action, a UI assertion, or an
/// out-of-band business-data assertion (SQL / API) — the posted record is
/// often the truth an enterprise test must verify, not the pixels.
///
/// Serialize is manual (an untagged derive over the same shapes specs are
/// written in, plus the bare-string `assert_no_egress`, which an untagged
/// unit variant would wrongly emit as `null`); Deserialize is manual too so
/// unknown or misspelled fields are PARSE ERRORS that name the offending
/// key. The untagged derive can't do the latter: it would either silently
/// drop unknown fields (a 0.2.1 `assert_api` with `headers:` ran on 0.2.0
/// with the auth silently gone) or collapse every mistake into "did not
/// match any variant".
#[derive(Debug, Clone, PartialEq)]
pub enum SpecStep {
    AssertSql {
        assert_sql: SqlAssertSpec,
    },
    AssertApi {
        assert_api: ApiAssertSpec,
    },
    AssertSpreadsheet {
        assert_spreadsheet: SpreadsheetAssertSpec,
    },
    AssertScreenshot {
        assert_screenshot: ScreenshotAssertSpec,
    },
    Assert {
        assert: String,
    },
    /// `app: agent`: send a user turn to the system under test.
    Prompt {
        prompt: String,
    },
    /// `app: agent`: a multi-turn conversation - a list of deliveries, each
    /// a user message plus the delivery-local assertions checked against it
    /// before the next delivery is sent (issue #375, plan 12). A bare
    /// `prompt:` step is the single-delivery case of this same concept; it
    /// is not desugared into this variant, since replay and doctor need to
    /// tell "always was a single prompt" apart from "conversation of one."
    Conversation {
        conversation: Vec<DeliverySpec>,
    },
    /// `app: agent`: `conversation: interactive` - a placeholder an author
    /// writes by hand to mark "record this live." `flowproof record
    /// --agent-conversation` finds the ONE step written exactly this way,
    /// drives an interactive terminal session against the real agent, and
    /// replaces this exact line with the generated `conversation:` block
    /// (text substitution, never a full-file reserialize, so nothing else
    /// in the flow file - comments included - is touched). Any other
    /// command (`run`, `record` without the flag) refuses this step by
    /// name rather than treating it as an empty conversation.
    ConversationPlaceholder,
    /// `app: agent`: assert a tool was called, in prose (see agent_steps).
    AssertToolCall {
        assert_tool_call: String,
    },
    /// `app: agent`: assert a tool was NEVER called anywhere in the run.
    AssertNoToolCall {
        assert_no_tool_call: String,
    },
    /// `app: agent`: assert the agent attempted NO undeclared egress. A bare
    /// step with no payload; checked against the live egress log of each
    /// phase, and a capability error on any platform where containment is
    /// not enforced.
    AssertNoEgress,
    /// `app: agent`: assert the run OBSERVED no side effect of the named
    /// kind (`fs_write` | `http_request`). Judged against the live
    /// observation log of each phase, and a capability error on any
    /// platform or driver where observation cannot run.
    AssertNoSideEffect {
        assert_no_side_effect: String,
    },
    /// `app: agent`: assert NO declared secret appeared in the run's output
    /// corpus. The named-selector form: one or more `${VAR}` names, each a
    /// secret that must never surface. The `${VAR}` values resolve at
    /// execution (both phases) and the resolved value is substring-scanned
    /// against the model-boundary corpus; only the variable NAMES are stored.
    AssertNoSecretLeak {
        /// The `${VAR}` selectors, as written (e.g. `["${DB_PASSWORD}"]`).
        /// Each is validated at parse to be exactly `${NAME}` syntax.
        assert_no_secret_leak: Vec<String>,
    },
    /// Repeat `steps` until `until` holds, at most `max` times.
    ///
    /// Expanded at RECORD time, not replay: the iterations that actually
    /// happened are written into the trace as ordinary steps, so the trace
    /// stays a recording of what happened and replay reads a flat list.
    /// `foreach` does the same thing one phase earlier - it can expand at
    /// parse time because its list is known statically, and this cannot.
    Repeat {
        repeat: RepeatSpec,
    },
    /// Run `steps` only if `when` holds right now. Expanded at record time
    /// like `repeat`: the branch that was TAKEN is recorded, and the one
    /// that was not leaves nothing behind.
    When {
        when: WhenSpec,
    },
    /// An action explicitly opted into deterministic rule authoring for this
    /// step. A bare scalar is natural-language intent; this keyed form is the
    /// per-step counterpart to the global `--author rules` control.
    Rules {
        rules: String,
    },
    /// A multi-surface flow's surface block: every step inside runs with
    /// the named surface active (`- in: gui` with its own `steps:`). Only
    /// valid when the flow declares `apps:`, and only at the TOP level of
    /// `steps:` — a surface switch inside a `repeat`/`when` block would
    /// interleave input across surfaces mid-loop, which the one-active-
    /// surface model exists to prevent.
    InSurface {
        block: InBlock,
    },
    Plain(String),
}

/// `in: <surface>` with its own `steps` — the second two-key step form
/// (`when` is the first, and the same arity reasoning applies: nesting the
/// surface name a level deeper would buy consistency with unreadable YAML).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InBlock {
    /// The surface name, resolved against the flow's `apps:` map.
    #[serde(rename = "in")]
    pub surface: String,
    pub steps: Vec<SpecStep>,
}

/// `repeat: { until, max, steps }`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepeatSpec {
    /// An ordinary assertion, in the same grammar every `assert:` uses.
    pub until: String,
    /// The bound. REQUIRED: a loop against a live application with no
    /// ceiling is one that can hang a suite, and the number is also the
    /// author saying what they believe about the app.
    pub max: u32,
    pub steps: Vec<SpecStep>,
}

/// `when: <predicate>` with its own `steps`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WhenSpec {
    /// An ordinary assertion; the branch runs only if it holds NOW, with no
    /// auto-wait - a conditional that waited would be a race, not a branch.
    pub when: String,
    pub steps: Vec<SpecStep>,
}

/// One delivery inside a `conversation:` block: a recorded user message and
/// the delivery-local assertions checked against just the turns it
/// produced, before the next delivery is sent. See plan 12 / issue #375.
///
/// `user:` is meant to be filled from an interactive `record` session (what
/// the operator actually typed), not authored blind - see the plan's
/// "authoring model is live, not scripted" decision - but nothing here
/// enforces that; a hand-written `user:` parses identically; only `record`
/// can tell the difference.
///
/// Assertion fields are plain `Option<String>` rather than reusing
/// `SpecStep`'s one-key-per-mapping rule, because a single delivery
/// legitimately carries several assertions side by side (e.g. `assert:` and
/// `assert_no_tool_call:` both checking the same delivery). Only the three
/// agent assertion forms that make sense turn-by-turn are supported here;
/// `assert_no_secret_leak`/SQL/API/spreadsheet assertions stay conversation-
/// wide, as outer steps after the `conversation:` block closes.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliverySpec {
    pub user: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assert: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assert_tool_call: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assert_no_tool_call: Option<String>,
}

/// Validate one `assert_no_secret_leak` selector: it must be exactly a
/// single `${NAME}` reference, nothing else. Returns the bare variable name.
/// A non-`${VAR}` selector is a clear parse error, since the whole point is
/// to name a secret variable, not a literal or a predicate.
pub(super) fn parse_secret_selector(selector: &str) -> Result<String, String> {
    let s = selector.trim();
    let inner = s
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .ok_or_else(|| {
            format!("`{selector}` is not a `${{VAR}}` selector; `assert_no_secret_leak` names a secret variable, e.g. `${{DB_PASSWORD}}`")
        })?;
    let mut chars = inner.chars();
    let valid = matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        return Err(format!(
            "`{selector}` is not a valid `${{VAR}}` selector; the name must match [A-Za-z_][A-Za-z0-9_]*"
        ));
    }
    Ok(inner.to_string())
}

impl SpecStep {
    const FORMS: &'static str = "a plain string, `rules: <text>`, `assert: <text>`, \
         `assert_sql: {...}`, `assert_api: {...}`, `assert_spreadsheet: {...}`, \
         `assert_screenshot: {...}`, \
         `prompt: <text>`, `conversation: [{user: <text>, ...}]`, `conversation: interactive`, \
         `assert_tool_call: <text>`, \
         `assert_no_tool_call: <text>`, `assert_no_egress`, \
         `assert_no_side_effect: <kind>`, \
         `assert_no_secret_leak: ${VAR}`, `repeat: {...}`, `when: <cond>` with `steps:`, \
         `in: <surface>` with `steps:`, or `foreach: {...}`";

    fn from_yaml(value: serde_yaml::Value) -> Result<Self, String> {
        use serde_yaml::Value;
        match value {
            // The bare `assert_no_egress` step: an exact match tried BEFORE
            // the plain-string catch-all, so it is a first-class step and not
            // a natural-language action that happens to read that way.
            Value::String(s) if s.trim() == "assert_no_egress" => Ok(SpecStep::AssertNoEgress),
            Value::String(s) => Ok(SpecStep::Plain(s)),
            Value::Mapping(map) => {
                let keys: Vec<String> = map
                    .keys()
                    .map(|k| match k.as_str() {
                        Some(s) => s.to_string(),
                        None => format!("{k:?}"),
                    })
                    .collect();
                // `when:` and `in:` are the two two-key step forms: nesting
                // the condition (or surface name) a level deeper to satisfy
                // the arity rule would buy consistency with unreadable YAML.
                if keys.len() == 2 && keys.contains(&"when".to_string()) {
                    return serde_yaml::from_value(Value::Mapping(map))
                        .map(|when| SpecStep::When { when })
                        .map_err(|e| format!("in `when` step: {e}"));
                }
                if keys.len() == 2 && keys.contains(&"in".to_string()) {
                    return serde_yaml::from_value(Value::Mapping(map))
                        .map(|block| SpecStep::InSurface { block })
                        .map_err(|e| format!("in `in` step: {e}"));
                }
                if map.len() != 1 {
                    return Err(format!(
                        "a step mapping must have exactly one key, got {}; \
                         recognized step forms are {}",
                        keys.iter()
                            .map(|k| format!("`{k}`"))
                            .collect::<Vec<_>>()
                            .join(", "),
                        Self::FORMS
                    ));
                }
                let (key, inner) = map.into_iter().next().expect("len checked above");
                match key.as_str() {
                    Some("rules") => match inner {
                        Value::String(s) => Ok(SpecStep::Rules { rules: s }),
                        _ => Err("`rules:` takes a string (the deterministic action text)".into()),
                    },
                    Some("assert") => match inner {
                        Value::String(s) => Ok(SpecStep::Assert { assert: s }),
                        _ => Err("`assert:` takes a string (the expectation text)".into()),
                    },
                    Some("prompt") => match inner {
                        Value::String(s) => Ok(SpecStep::Prompt { prompt: s }),
                        _ => Err("`prompt:` takes a string (the user turn)".into()),
                    },
                    Some("conversation") => match inner {
                        Value::String(s) if s.trim() == "interactive" => {
                            Ok(SpecStep::ConversationPlaceholder)
                        }
                        other => {
                            let deliveries: Vec<DeliverySpec> = serde_yaml::from_value(other)
                                .map_err(|e| format!("in `conversation` step: {e}"))?;
                            if deliveries.is_empty() {
                                return Err(
                                    "`conversation:` needs at least one delivery (a `user:` \
                                     message) or the literal `interactive`"
                                        .into(),
                                );
                            }
                            Ok(SpecStep::Conversation {
                                conversation: deliveries,
                            })
                        }
                    },
                    Some("assert_tool_call") => match inner {
                        Value::String(s) => Ok(SpecStep::AssertToolCall {
                            assert_tool_call: s,
                        }),
                        _ => Err("`assert_tool_call:` takes a string (see the docs)".into()),
                    },
                    Some("assert_no_tool_call") => match inner {
                        Value::String(s) => Ok(SpecStep::AssertNoToolCall {
                            assert_no_tool_call: s,
                        }),
                        _ => Err("`assert_no_tool_call:` takes a string (a tool name)".into()),
                    },
                    // `assert_no_side_effect:` takes ONE capturable kind,
                    // read off the same list the capture mechanism emits, so
                    // grammar and mechanism cannot drift; the schema's
                    // reserved kinds earn their own message.
                    Some("assert_no_side_effect") => {
                        let kind = match inner {
                            Value::String(s) => s.trim().to_string(),
                            _ => {
                                return Err(
                                    "`assert_no_side_effect:` takes one kind (`fs_write` or \
                                     `http_request`)"
                                        .into(),
                                )
                            }
                        };
                        if ["db_change", "sap_transaction"].contains(&kind.as_str()) {
                            return Err(format!(
                                "`{kind}` is reserved for a later phase, not yet capturable; \
                                 `assert_no_side_effect:` takes `fs_write` or `http_request`"
                            ));
                        }
                        if !flowproof_trace::side_effect::capturable_kinds()
                            .contains(&kind.as_str())
                        {
                            return Err(format!(
                                "`{kind}` is not a capturable side-effect kind; \
                                 `assert_no_side_effect:` takes `fs_write` or `http_request`"
                            ));
                        }
                        Ok(SpecStep::AssertNoSideEffect {
                            assert_no_side_effect: kind,
                        })
                    }
                    // `assert_no_secret_leak:` takes a single `${VAR}`
                    // selector or a LIST of them. Each is validated to be
                    // `${VAR}` syntax here, so a literal or a predicate is a
                    // parse error rather than a silently-never-matching scan.
                    Some("assert_no_secret_leak") => {
                        let selectors = match inner {
                            Value::String(s) => vec![s],
                            Value::Sequence(items) => items
                                .into_iter()
                                .map(|item| match item {
                                    Value::String(s) => Ok(s),
                                    other => Err(format!(
                                        "`assert_no_secret_leak:` list entries are `${{VAR}}` \
                                         strings; got {}",
                                        yaml_kind(&other)
                                    )),
                                })
                                .collect::<Result<Vec<_>, String>>()?,
                            other => {
                                return Err(format!(
                                    "`assert_no_secret_leak:` takes a `${{VAR}}` selector or a \
                                     list of them; got {}",
                                    yaml_kind(&other)
                                ))
                            }
                        };
                        if selectors.is_empty() {
                            return Err(
                                "`assert_no_secret_leak:` names at least one `${VAR}` secret"
                                    .into(),
                            );
                        }
                        // Validate every selector is `${VAR}` syntax; keep the
                        // raw text so the spec serializes as written.
                        for selector in &selectors {
                            parse_secret_selector(selector)?;
                        }
                        Ok(SpecStep::AssertNoSecretLeak {
                            assert_no_secret_leak: selectors,
                        })
                    }
                    Some("assert_sql") => serde_yaml::from_value(inner)
                        .map(|assert_sql| SpecStep::AssertSql { assert_sql })
                        .map_err(|e| format!("in `assert_sql` step: {e}")),
                    Some("assert_api") => serde_yaml::from_value(inner)
                        .map(|assert_api| SpecStep::AssertApi { assert_api })
                        .map_err(|e| format!("in `assert_api` step: {e}")),
                    Some("assert_spreadsheet") => serde_yaml::from_value(inner)
                        .map(|assert_spreadsheet| SpecStep::AssertSpreadsheet {
                            assert_spreadsheet,
                        })
                        .map_err(|e| format!("in `assert_spreadsheet` step: {e}")),
                    Some("assert_screenshot") => serde_yaml::from_value(inner)
                        .map(|assert_screenshot| SpecStep::AssertScreenshot { assert_screenshot })
                        .map_err(|e| format!("in `assert_screenshot` step: {e}")),
                    Some("repeat") => serde_yaml::from_value(inner)
                        .map(|repeat| SpecStep::Repeat { repeat })
                        .map_err(|e| format!("in `repeat` step: {e}")),
                    // A foreach reaching typed parsing means it was not
                    // expanded — it is only valid as a direct entry in a
                    // spec's `steps:` (FlowSpec::parse expands it there).
                    Some("foreach") => {
                        Err("`foreach:` is only valid as a top-level entry in a spec's \
                         `steps:` list (nested foreach is not supported)"
                            .into())
                    }
                    // A lone `in:` key is a block missing its body, which
                    // deserves a better error than "unknown step key".
                    Some("in") => Err("`in:` names a surface and needs its own `steps:` \
                         list beside it (`- in: gui` then an indented `steps:`)"
                        .into()),
                    // No step keyword contains a space, so a key that does is
                    // a plain-string step YAML split at its `: `. Listing
                    // every step form at the author would bury the one fix.
                    Some(text) if text.contains(char::is_whitespace) => {
                        let shown: String = text.chars().take(40).collect();
                        let ellipsis = if shown.len() < text.len() { "…" } else { "" };
                        Err(format!(
                            "the step `{shown}{ellipsis}: …` contains `: `, so YAML read \
                             it as a key and a value; put the whole step in quotes"
                        ))
                    }
                    _ => Err(format!(
                        "unknown step key `{}`; recognized step forms are {}",
                        keys[0],
                        Self::FORMS
                    )),
                }
            }
            other => Err(format!(
                "a step must be {}; got {}",
                Self::FORMS,
                yaml_kind(&other)
            )),
        }
    }
}

/// Human name for a YAML node kind, for error messages.
pub(super) fn yaml_kind(value: &serde_yaml::Value) -> &'static str {
    use serde_yaml::Value;
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Sequence(_) => "a sequence",
        Value::Mapping(_) => "a mapping",
        Value::Tagged(_) => "a tagged value",
    }
}

impl<'de> serde::Deserialize<'de> for SpecStep {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Buffering through Value is safe: specs are always YAML.
        let value = serde_yaml::Value::deserialize(deserializer)?;
        SpecStep::from_yaml(value).map_err(serde::de::Error::custom)
    }
}

impl Serialize for SpecStep {
    /// The untagged wire shape a spec is written in: a bare string for
    /// `Plain` and `AssertNoEgress`, a single-entry mapping for every keyed
    /// form. Hand-written because a derived untagged unit variant would emit
    /// `null` for `assert_no_egress` instead of its bare-string spelling.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            SpecStep::Plain(text) => serializer.serialize_str(text),
            SpecStep::Rules { rules } => single(serializer, "rules", rules),
            SpecStep::AssertNoEgress => serializer.serialize_str("assert_no_egress"),
            // Block steps round-trip as their single-key mapping.
            SpecStep::Repeat { repeat } => {
                use serde::ser::SerializeMap;
                let mut m = serializer.serialize_map(Some(1))?;
                m.serialize_entry("repeat", repeat)?;
                m.end()
            }
            // Flat, matching the two-key form it was written in.
            SpecStep::When { when } => when.serialize(serializer),
            SpecStep::InSurface { block } => block.serialize(serializer),
            // A single selector serializes as the string form it was written
            // in; several serialize as the list form. Both reparse identically.
            SpecStep::AssertNoSecretLeak {
                assert_no_secret_leak,
            } => match assert_no_secret_leak.as_slice() {
                [one] => single(serializer, "assert_no_secret_leak", one),
                many => single(serializer, "assert_no_secret_leak", &many.to_vec()),
            },
            SpecStep::Assert { assert } => single(serializer, "assert", assert),
            SpecStep::Prompt { prompt } => single(serializer, "prompt", prompt),
            SpecStep::Conversation { conversation } => {
                use serde::ser::SerializeMap;
                let mut m = serializer.serialize_map(Some(1))?;
                m.serialize_entry("conversation", conversation)?;
                m.end()
            }
            SpecStep::ConversationPlaceholder => {
                single(serializer, "conversation", &"interactive".to_string())
            }
            SpecStep::AssertToolCall { assert_tool_call } => {
                single(serializer, "assert_tool_call", assert_tool_call)
            }
            SpecStep::AssertNoToolCall {
                assert_no_tool_call,
            } => single(serializer, "assert_no_tool_call", assert_no_tool_call),
            SpecStep::AssertNoSideEffect {
                assert_no_side_effect,
            } => single(serializer, "assert_no_side_effect", assert_no_side_effect),
            SpecStep::AssertSql { assert_sql } => single(serializer, "assert_sql", assert_sql),
            SpecStep::AssertApi { assert_api } => single(serializer, "assert_api", assert_api),
            SpecStep::AssertSpreadsheet { assert_spreadsheet } => {
                single(serializer, "assert_spreadsheet", assert_spreadsheet)
            }
            SpecStep::AssertScreenshot { assert_screenshot } => {
                single(serializer, "assert_screenshot", assert_screenshot)
            }
        }
    }
}

/// Serialize a keyed step form as its one-entry mapping, `{key: value}`.
pub(super) fn single<S: serde::Serializer, T: Serialize>(
    serializer: S,
    key: &str,
    value: &T,
) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeMap;
    let mut map = serializer.serialize_map(Some(1))?;
    map.serialize_entry(key, value)?;
    map.end()
}

impl SpecStep {
    /// The deterministic action text when this step explicitly opted into
    /// rule authoring. `None` means routing was not forced by a per-step
    /// marker (structured steps retain their existing first-class variants).
    pub fn explicit_rules(&self) -> Option<&str> {
        match self {
            SpecStep::Rules { rules } => Some(rules),
            _ => None,
        }
    }

    pub fn intent(&self) -> String {
        match self {
            SpecStep::Assert { assert } => assert.clone(),
            SpecStep::Plain(text) => text.clone(),
            SpecStep::Rules { rules } => rules.clone(),
            SpecStep::Repeat { repeat } => {
                format!("repeat until {} (max {})", repeat.until, repeat.max)
            }
            SpecStep::When { when } => format!("when {}", when.when),
            SpecStep::InSurface { block } => {
                format!("in {}: {} steps", block.surface, block.steps.len())
            }
            SpecStep::AssertSql { assert_sql } => {
                format!("sql {}: {}", assert_sql.connection, assert_sql.query)
            }
            SpecStep::AssertApi { assert_api } => format!("api {}", assert_api.request),
            SpecStep::AssertSpreadsheet { assert_spreadsheet } => {
                format!("spreadsheet {}", assert_spreadsheet.path)
            }
            SpecStep::AssertScreenshot { assert_screenshot } => {
                format!("screenshot matches {}", assert_screenshot.name)
            }
            SpecStep::Prompt { prompt } => format!("prompt: {prompt}"),
            SpecStep::Conversation { conversation } => {
                format!("conversation: {} deliveries", conversation.len())
            }
            SpecStep::ConversationPlaceholder => "conversation: interactive".to_string(),
            SpecStep::AssertToolCall { assert_tool_call } => {
                format!("assert_tool_call: {assert_tool_call}")
            }
            SpecStep::AssertNoToolCall {
                assert_no_tool_call,
            } => {
                format!("assert_no_tool_call: {assert_no_tool_call}")
            }
            SpecStep::AssertNoEgress => "assert_no_egress".to_string(),
            SpecStep::AssertNoSideEffect {
                assert_no_side_effect,
            } => format!("assert_no_side_effect: {assert_no_side_effect}"),
            SpecStep::AssertNoSecretLeak {
                assert_no_secret_leak,
            } => {
                format!(
                    "assert_no_secret_leak: {}",
                    assert_no_secret_leak.join(", ")
                )
            }
        }
    }
}

// These tests live in `tests/unit/spec/step.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/spec/step.rs"]
mod tests;
