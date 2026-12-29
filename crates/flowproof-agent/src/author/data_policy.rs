//! The no-made-up-data rule: which variables a recording was given, whether the model may invent values, and the refusal when it may not.

use super::*;

/// Where a recording's business data may come from.
///
/// A step can need a value it does not give ("Fill in the registration
/// form"). The person may have supplied values for the flow (a values file,
/// `--var`), and the model is told their NAMES so it types a reference to
/// one rather than a value of its own. What is left is data nothing
/// supplies, and whether the model may make that up is the person's call,
/// not the model's: a made-up value is recorded as a literal, the checks
/// that expect the supplied one then fail, and nothing in the recording says
/// which values were whose (#943, #947).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataPolicy {
    /// Names of the business values supplied for this flow. Names only: a
    /// value never reaches the model.
    pub variables: Vec<String>,
    /// The person agreed that the model may make up a value the step does
    /// not give and nothing supplies.
    pub invent: bool,
}

impl Default for DataPolicy {
    /// What authoring did before there was a policy: nothing supplied, and
    /// the model fills in what a step leaves open. `flowproof record` sets
    /// its own, which asks first.
    fn default() -> Self {
        Self {
            variables: Vec::new(),
            invent: true,
        }
    }
}

pub(super) static DATA_POLICY: std::sync::RwLock<Option<DataPolicy>> = std::sync::RwLock::new(None);

/// Set the data policy for the recordings this process makes, and return the
/// one it replaces so a caller can put it back.
pub fn set_data_policy(policy: DataPolicy) -> DataPolicy {
    let mut current = DATA_POLICY
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    current.replace(policy).unwrap_or_default()
}

/// The data policy in force.
pub fn data_policy() -> DataPolicy {
    DATA_POLICY
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .unwrap_or_default()
}

/// Machine-readable reason emitted when a step needs data that nothing
/// supplies and the person has not agreed to the model making it up.
/// Serialized as the `AgentError::Authoring` reason, like
/// [`CaptureAmbiguity`], so the recorder can say it in words.
pub const DATA_NOT_SUPPLIED_KIND: &str = "data_not_supplied";

/// The words every refusal to make up data carries, so a caller that only
/// sees the message (the MCP server reading the CLI's output) can tell this
/// refusal from any other and ask the person.
pub const INVENT_CONSENT_MARKER: &str = "without consent to make up data";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataNotSupplied {
    pub kind: String,
    /// The fields the step gives no value for, as the screen names them.
    pub fields: Vec<String>,
}

impl DataNotSupplied {
    pub(super) fn new(fields: Vec<String>) -> Self {
        let mut named: Vec<String> = Vec::new();
        for field in fields {
            let field = field.trim().to_string();
            if !field.is_empty() && !named.contains(&field) {
                named.push(field);
            }
        }
        Self {
            kind: DATA_NOT_SUPPLIED_KIND.into(),
            fields: named,
        }
    }

    pub(super) fn reason(&self) -> String {
        serde_json::to_string(self).expect("missing data always serializes")
    }

    /// The refusal as a person reads it.
    pub fn message(&self) -> String {
        let fields = if self.fields.is_empty() {
            "a value the step does not give".to_string()
        } else {
            self.fields.join(", ")
        };
        format!(
            "this step needs data that nothing supplies: {fields}. Nothing was typed for it: \
             flowproof does not record a value the model made up {INVENT_CONSENT_MARKER}. \
             Either supply the data (name it in the step as ${{NAME}} and put the value in a \
             values file passed with --vars, or pass --var NAME=value), or record again with \
             --invent-data to let the model make it up; the result then lists what it made up."
        )
    }
}

/// An authoring failure's reason as a person reads it: the refusal to make
/// up data in words, anything else as it is.
pub fn readable_reason(reason: &str) -> String {
    serde_json::from_str::<DataNotSupplied>(reason)
        .ok()
        .filter(|missing| missing.kind == DATA_NOT_SUPPLIED_KIND)
        .map_or_else(|| reason.to_string(), |missing| missing.message())
}

/// The values these actions type that the step's wording does not give and
/// that are not references: what the model made up, for the record of a
/// recording the person allowed it in. Empty unless a policy that allows it
/// is in force.
pub(crate) fn made_up_values(intent: &str, actions: &[ResolvedAction]) -> Vec<String> {
    let policy = data_policy();
    if policy == DataPolicy::default() || !policy.invent {
        return Vec::new();
    }
    let mut values: Vec<String> = Vec::new();
    for action in actions {
        if let ResolvedAction::TypeText { text, .. } = action {
            if !flowproof_trace::secret::has_refs(text)
                && !step_gives(intent, text)
                && !values.contains(text)
            {
                values.push(text.clone());
            }
        }
    }
    values
}

/// The data rule of one authoring request, for the user message.
pub(super) fn data_rule(policy: &DataPolicy) -> String {
    let names = serde_json::to_string(&policy.variables).expect("variable names serialize");
    let supplied = format!(
        "DATA RULE: the person supplied these values for this flow, by name: {names}. When the \
         step needs a value it does not give and one of these fits the field, type that value's \
         reference, written ${{NAME}}, as the `text` of type_text (for example \
         {{\"action\":\"type_text\",\"target\":\"<target>\",\"text\":\"${{FIRST_NAME}}\"}}). \
         flowproof fills it in when it types, so never guess what a supplied value holds, and \
         never reference a name that is not in that list or in the step."
    );
    if policy.invent {
        format!(
            "{supplied} Only for a field no supplied value fits may you invent plausible, valid \
             data."
        )
    } else {
        format!(
            "{supplied} Do NOT invent data: the person has not agreed to it. If the step needs \
             a value it does not give and no supplied value fits, author nothing and reply with \
             exactly {{\"action\":\"data_not_supplied\",\"fields\":[\"<the label of each \
             such field>\"]}}. Choosing an option the step names from a dropdown, and typing \
             text the step itself gives, are not inventing."
        )
    }
}

/// Whether the step's own wording gives `text`: the text appears in it,
/// whatever its case and spacing.
pub(super) fn step_gives(intent: &str, text: &str) -> bool {
    let squash = |value: &str| {
        value
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let text = squash(text);
    text.is_empty() || squash(intent).contains(&text)
}

/// Why typed `text` may not be recorded under `policy`, if it may not: a
/// reference to a value nobody supplied, or a literal the step does not give
/// while the person has not agreed to made-up data. `field` is what the
/// screen calls the field.
pub(super) fn refused_text(
    policy: &DataPolicy,
    intent: &str,
    field: &str,
    text: &str,
) -> Option<GroundingError> {
    // With no policy set, authoring is as it was before there was one.
    if *policy == DataPolicy::default() {
        return None;
    }
    let references = flowproof_trace::secret::ref_names(text);
    if !references.is_empty() {
        let unknown: Vec<&str> = references
            .into_iter()
            .filter(|name| {
                !name.starts_with("captured.")
                    && !policy.variables.iter().any(|known| known == name)
                    && !flowproof_trace::secret::ref_names(intent).contains(name)
            })
            .collect();
        return (!unknown.is_empty()).then(|| {
            GroundingError::Rejected(format!(
                "'{text}' references {}, which is not a supplied value. The supplied values \
                 are {}; reference one of those, or a name the step itself uses",
                unknown.join(", "),
                serde_json::to_string(&policy.variables).expect("variable names serialize")
            ))
        });
    }
    if policy.invent || step_gives(intent, text) {
        return None;
    }
    Some(GroundingError::Invented {
        field: field.to_string(),
    })
}

// These tests live in `tests/unit/author/data_policy.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/author/data_policy.rs"]
mod tests;
