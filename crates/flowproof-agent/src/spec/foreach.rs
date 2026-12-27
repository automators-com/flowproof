//! `foreach:` expansion: a values matrix over a step template, expanded at parse time.

use super::*;

/// A `foreach:` entry in `steps:` — a values matrix over a step template,
/// removing the copy-paste class where one block repeats N times with a
/// single value changing:
///
/// ```yaml
/// steps:
///   - foreach:
///       values: [mysql, mssql, oracle]     # scalars, or mappings
///       steps:
///         - assert_api:
///             request: POST ${API}/connections/test
///             body: { type: "${each}" }
/// ```
///
/// Expansion happens at PARSE time, before typed deserialization and long
/// before any `${VAR}` env resolution — each iteration becomes ordinary
/// spec steps (`${each}` for scalar values, `${each.<key>}` for mapping
/// values), so recording, replay, traces, and step ids are untouched and
/// `${each}` can never collide with env secret resolution (leftovers are
/// rejected).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ForeachSpec {
    values: Vec<serde_yaml::Value>,
    steps: Vec<serde_yaml::Value>,
}

/// Render a YAML scalar as the text `${each}` interpolates to.
pub(super) fn scalar_text(value: &serde_yaml::Value) -> Option<String> {
    use serde_yaml::Value;
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Substitute `${each}` / `${each.<key>}` tokens in one string for one
/// iteration value. Whole-string tokens are handled by the caller (node
/// replacement, preserving YAML types); this does textual interpolation.
pub(super) fn substitute_each(text: &str, value: &serde_yaml::Value) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${each") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let Some(end) = after.find('}') else {
            return Err(format!("malformed `${{each` token in `{text}`"));
        };
        let token = &after[..=end];
        let key = &token[6..token.len() - 1]; // "" or ".key"
        let replacement = if key.is_empty() {
            scalar_text(value).ok_or_else(|| {
                format!(
                    "`${{each}}` needs a scalar iteration value, but got a mapping — \
                     use `${{each.<key>}}` (value: {value:?})"
                )
            })?
        } else if let Some(key) = key.strip_prefix('.') {
            let serde_yaml::Value::Mapping(map) = value else {
                return Err(format!(
                    "`{token}` needs a mapping iteration value, but got a scalar \
                     — use `${{each}}` (value: {value:?})"
                ));
            };
            let entry = map
                .get(serde_yaml::Value::String(key.to_string()))
                .ok_or_else(|| format!("`{token}`: iteration value has no key `{key}`"))?;
            scalar_text(entry).ok_or_else(|| format!("`{token}`: key `{key}` is not a scalar"))?
        } else {
            return Err(format!(
                "malformed token `{token}` (expected `${{each}}` or `${{each.<key>}}`)"
            ));
        };
        out.push_str(&replacement);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Deep-substitute one iteration value through a cloned template node.
/// A string that IS exactly one token is replaced by the value node itself
/// (numbers stay numbers — `status: ${each.status}` keeps its type).
pub(super) fn substitute_node(
    node: &serde_yaml::Value,
    value: &serde_yaml::Value,
) -> Result<serde_yaml::Value, String> {
    use serde_yaml::Value;
    Ok(match node {
        Value::String(s) => {
            let whole_each = s == "${each}";
            let whole_key = s.starts_with("${each.")
                && s.ends_with('}')
                && s.matches("${").count() == 1
                && !s[7..s.len() - 1].contains('}');
            if whole_each {
                value.clone()
            } else if whole_key {
                let key = &s[7..s.len() - 1];
                let Value::Mapping(map) = value else {
                    return Err(format!(
                        "`{s}` needs a mapping iteration value, but got a scalar (value: {value:?})"
                    ));
                };
                map.get(Value::String(key.to_string()))
                    .cloned()
                    .ok_or_else(|| format!("`{s}`: iteration value has no key `{key}`"))?
            } else if s.contains("${each") {
                Value::String(substitute_each(s, value)?)
            } else {
                node.clone()
            }
        }
        Value::Sequence(items) => Value::Sequence(
            items
                .iter()
                .map(|i| substitute_node(i, value))
                .collect::<Result<_, _>>()?,
        ),
        Value::Mapping(map) => Value::Mapping(
            map.iter()
                .map(|(k, v)| Ok((k.clone(), substitute_node(v, value)?)))
                .collect::<Result<_, String>>()?,
        ),
        other => other.clone(),
    })
}

/// Does any string in this node still carry an (unsubstituted) `${each` token?
pub(super) fn has_each_token(node: &serde_yaml::Value) -> bool {
    use serde_yaml::Value;
    match node {
        Value::String(s) => s.contains("${each"),
        Value::Sequence(items) => items.iter().any(has_each_token),
        Value::Mapping(map) => map.values().any(has_each_token),
        _ => false,
    }
}

/// Does the flow file's `steps:` use `foreach:`? Its entries are expanded at
/// parse time, so the parsed steps no longer line up with the file's.
pub fn uses_foreach(yaml: &str) -> bool {
    if !yaml.contains("foreach") {
        return false;
    }
    let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(yaml) else {
        return false;
    };
    doc.get("steps")
        .and_then(|s| s.as_sequence())
        .is_some_and(|steps| steps.iter().any(is_foreach_entry))
}

/// Is this node a single-key mapping keyed `foreach`?
pub(super) fn is_foreach_entry(node: &serde_yaml::Value) -> bool {
    matches!(node, serde_yaml::Value::Mapping(map)
        if map.len() == 1 && map.keys().next().and_then(|k| k.as_str()) == Some("foreach"))
}

/// Expand every `foreach:` entry in the document's `steps:` sequence into
/// flat, ordinary steps. Runs before typed deserialization.
pub(super) fn expand_foreach(doc: &mut serde_yaml::Value) -> Result<(), SpecError> {
    use serde_yaml::Value;
    let Some(steps) = doc
        .as_mapping_mut()
        .and_then(|m| m.get_mut(Value::String("steps".into())))
        .and_then(|s| s.as_sequence_mut())
    else {
        return Ok(()); // No steps sequence: the typed parse reports it.
    };
    let mut expanded: Vec<Value> = Vec::with_capacity(steps.len());
    for entry in steps.drain(..) {
        if !is_foreach_entry(&entry) {
            expanded.push(entry);
            continue;
        }
        let Value::Mapping(map) = entry else {
            unreachable!("is_foreach_entry checked the shape")
        };
        let inner = map.into_iter().next().expect("single key checked").1;
        let spec: ForeachSpec = serde_yaml::from_value(inner)
            .map_err(|e| SpecError::Foreach(format!("in `foreach` step: {e}")))?;
        if spec.values.is_empty() {
            return Err(SpecError::Foreach("`values` must not be empty".into()));
        }
        if spec.steps.is_empty() {
            return Err(SpecError::Foreach(
                "`steps` (the template) must not be empty".into(),
            ));
        }
        if spec.steps.iter().any(is_foreach_entry) {
            return Err(SpecError::Foreach(
                "nested foreach is not supported — flatten the matrix into one \
                 `values` list"
                    .into(),
            ));
        }
        for value in &spec.values {
            for template in &spec.steps {
                let step = substitute_node(template, value)
                    .map_err(|e| SpecError::Foreach(format!("for value {value:?}: {e}")))?;
                if has_each_token(&step) {
                    return Err(SpecError::Foreach(format!(
                        "unsubstituted `${{each...}}` token remains after expansion \
                         for value {value:?} — check the token spelling"
                    )));
                }
                expanded.push(step);
            }
        }
    }
    *steps = expanded;
    Ok(())
}

// These tests live in `tests/unit/spec/foreach.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/spec/foreach.rs"]
mod tests;
