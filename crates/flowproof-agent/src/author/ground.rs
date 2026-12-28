//! Grounding a model reply: every action it names is checked against the scene before the recorder may perform it.

use super::*;

/// What the model must return. `target_css` is accepted as a legacy alias
/// for `target` so replies shaped for the old web-only contract still parse.
#[derive(Debug, Deserialize)]
pub(super) struct AuthoredAction {
    action: String,
    /// Only for `previous_step_incomplete`: the page's own words, quoted back
    /// as the evidence a person needs to judge the report.
    #[serde(default)]
    evidence: Option<String>,
    #[serde(default, alias = "target_css")]
    target: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    expected: Option<String>,
    #[serde(default)]
    contains: Option<bool>,
    #[serde(default)]
    negate: bool,
    #[serde(default)]
    checked: Option<bool>,
    #[serde(default)]
    present: Option<bool>,
    #[serde(default)]
    count: Option<u64>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    capture: Option<String>,
    #[serde(default)]
    step: Option<String>,
    #[serde(default)]
    onto: Option<String>,
    #[serde(default)]
    values: Option<Vec<String>>,
    #[serde(default)]
    x_pct: Option<f64>,
    #[serde(default)]
    y_pct: Option<f64>,
    #[serde(default)]
    to_px: Option<u32>,
    #[serde(default)]
    key: Option<String>,
    /// Only for `data_not_supplied`: the fields the step gives no value for.
    #[serde(default)]
    fields: Option<Vec<String>>,
}

#[derive(Debug)]
pub(super) enum GroundingError {
    Rejected(String),
    /// A sequence rejected at one action, carrying how far it got. A step
    /// meaning a whole form authors a dozen actions, and re-authoring all of
    /// them from scratch is a coin flip the model has to win twice; knowing
    /// the prefix was accepted turns the retry into a correction.
    Sequence {
        reason: String,
        grounded: usize,
        total: usize,
    },
    CaptureAmbiguity(CaptureAmbiguity),
    /// Not a grounding failure at all: the model read the screen and found
    /// the PREVIOUS step's work disputed by the page. Carries the page's own
    /// words, which are the evidence a person needs to judge it.
    PreviousStepIncomplete(String),
    /// The model reported that the step needs data nothing supplies, and the
    /// person has not agreed to made-up data. Not retried: the model has
    /// said what is missing, and only the person can supply it or agree.
    DataNotSupplied(DataNotSupplied),
    /// The model typed a value the step does not give while the person has
    /// not agreed to made-up data. Challenged once, so a model that
    /// overlooked a supplied value can use it.
    Invented {
        field: String,
    },
}

impl From<&str> for GroundingError {
    fn from(value: &str) -> Self {
        Self::Rejected(value.into())
    }
}

impl From<String> for GroundingError {
    fn from(value: String) -> Self {
        Self::Rejected(value)
    }
}

impl std::fmt::Display for GroundingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected(reason) => f.write_str(reason),
            Self::Sequence { reason, .. } => f.write_str(reason),
            Self::CaptureAmbiguity(ambiguity) => f.write_str(&ambiguity.reason()),
            Self::PreviousStepIncomplete(evidence) => write!(
                f,
                "the previous step left a problem behind; the page reports: {evidence}"
            ),
            Self::DataNotSupplied(missing) => f.write_str(&missing.reason()),
            Self::Invented { field } => write!(
                f,
                "the step gives no value for {field}, and the person has not agreed to \
                 made-up data. If a supplied value fits that field, type its reference \
                 (${{NAME}}); otherwise reply with exactly \
                 {{\"action\":\"data_not_supplied\",\"fields\":[\"{field}\"]}} and no \
                 other action"
            ),
        }
    }
}

pub(super) fn validate_rule_action(
    action: &ResolvedAction,
    scene: &str,
    scene_tokens: &[String],
    actionable_tokens: &[String],
    captures: &[String],
) -> Result<(), GroundingError> {
    let grounded: Vec<Target> = scene_tokens
        .iter()
        .filter_map(|token| target_from_scene(scene, token))
        .collect();
    for target in action_targets(action) {
        if *target != Target::Surface && !grounded.contains(target) {
            return Err(GroundingError::Rejected(format!(
                "rule_step target '{target:?}' is not one of the listed scene targets"
            )));
        }
        if !matches!(
            action,
            ResolvedAction::Capture { .. }
                | ResolvedAction::AssertText { .. }
                | ResolvedAction::AssertCaptured { .. }
                | ResolvedAction::AssertCount { .. }
                | ResolvedAction::AssertChecked { .. }
                | ResolvedAction::AssertEnabled { .. }
                | ResolvedAction::AssertAttribute { .. }
                | ResolvedAction::AssertStyle { .. }
                | ResolvedAction::AssertPresence { .. }
        ) && !actionable_tokens
            .iter()
            .any(|token| target_from_scene(scene, token).as_ref() == Some(target))
        {
            return Err(GroundingError::Rejected(format!(
                "rule_step target '{target:?}' is readable but not actionable"
            )));
        }
    }
    match action {
        ResolvedAction::TypeFocused { .. } => Err(GroundingError::Rejected(
            "rule_step cannot use targetless typing; choose a listed field target".into(),
        )),
        ResolvedAction::Drag { .. } => Err(GroundingError::Rejected(
            "rule_step cannot smuggle a drag past the spec's adjacent-assertion check; use the grounded drag action for a human step beginning with 'Drag'".into(),
        )),
        ResolvedAction::Capture { name, .. } if captures.contains(name) => {
            Err(GroundingError::Rejected(format!(
                "capture '{name}' is already in scope; choose a distinct name"
            )))
        }
        ResolvedAction::TypeText { text, .. } if text.contains("${captured.") => {
            Err(GroundingError::Rejected(
                "rule_step cannot type a capture reference; use type_captured".into(),
            ))
        }
        _ => Ok(()),
    }
}

/// The most actions one natural step may author. A step that means a whole
/// form legitimately runs to a couple of dozen; a reply an order of magnitude
/// past that is a model that has started looping, and a bound says so at the
/// point of authoring rather than after the run has clicked sixty times.
pub(crate) const MAX_STEP_ACTIONS: usize = 60;

pub(super) fn parse_and_ground(
    reply: &str,
    targets: &[String],
    scene: &str,
    app: &str,
    intent: &str,
    captures: &[String],
    challenged: &mut std::collections::BTreeSet<(String, String)>,
) -> Result<Vec<ResolvedAction>, GroundingError> {
    // Tolerate models that wrap JSON in a code fence despite instructions.
    let trimmed = reply
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let reply: serde_json::Value = serde_json::from_str(trimmed)
        .map_err(|e| GroundingError::Rejected(format!("reply is not valid JSON: {e}")))?;
    // One step may be one action or a sequence. `{"actions": [...]}` is the
    // shape models reach for unprompted often enough to be worth accepting.
    let authored = match reply {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(mut fields) => match fields.remove("actions") {
            Some(serde_json::Value::Array(items)) => items,
            Some(_) => {
                return Err(GroundingError::Rejected(
                    "'actions' must be an array of action objects".into(),
                ))
            }
            None => vec![serde_json::Value::Object(fields)],
        },
        other => {
            return Err(GroundingError::Rejected(format!(
                "reply must be an action object or an array of them, not {other}"
            )))
        }
    };
    if authored.is_empty() {
        return Err(GroundingError::Rejected(
            "reply authored no action; a step must do something".into(),
        ));
    }
    if authored.len() > MAX_STEP_ACTIONS {
        return Err(GroundingError::Rejected(format!(
            "reply authored {} actions for one step; the bound is {MAX_STEP_ACTIONS}",
            authored.len()
        )));
    }

    let total = authored.len();
    // A capture made partway through the sequence is in scope for the rest of
    // it, exactly as it would be for a later step.
    let mut scope = captures.to_vec();
    let mut resolved = Vec::new();
    for (index, item) in authored.into_iter().enumerate() {
        let mut actions = ground_one(item, targets, scene, app, intent, &scope, challenged)
            .map_err(|error| match error {
                GroundingError::Rejected(reason) if total > 1 => GroundingError::Sequence {
                    reason: format!("action {} of {total} was rejected: {reason}", index + 1),
                    grounded: index,
                    total,
                },
                other => other,
            })?;
        for action in &actions {
            if let ResolvedAction::Capture { name, .. } = action {
                scope.push(name.clone());
            }
        }
        resolved.append(&mut actions);
    }
    Ok(resolved)
}

/// Ground ONE model-authored action object. A deterministic `rule_step` may
/// still expand to more than one action, which is why this returns a vector.
pub(super) fn ground_one(
    item: serde_json::Value,
    targets: &[String],
    scene: &str,
    app: &str,
    intent: &str,
    captures: &[String],
    challenged: &mut std::collections::BTreeSet<(String, String)>,
) -> Result<Vec<ResolvedAction>, GroundingError> {
    let authored: AuthoredAction = serde_json::from_value(item)
        .map_err(|e| GroundingError::Rejected(format!("reply is not a valid action: {e}")))?;

    // Answered BEFORE any target is resolved: this is a report about the
    // previous step, not an action, and it names no element. Resolving a
    // target first would reject it as an empty selector and lose the very
    // evidence it was sent to deliver.
    if authored.action == "data_not_supplied" {
        if data_policy().invent {
            return Err(GroundingError::Rejected(
                "data_not_supplied is not a reply for this recording: invent plausible, valid \
                 data for a field no supplied value fits"
                    .into(),
            ));
        }
        return Err(GroundingError::DataNotSupplied(DataNotSupplied::new(
            authored.fields.unwrap_or_default(),
        )));
    }
    if authored.action == "previous_step_incomplete" {
        return Err(GroundingError::PreviousStepIncomplete(
            authored
                .evidence
                .clone()
                .unwrap_or_else(|| "the page reports an outstanding problem".to_string()),
        ));
    }

    // Same reason as the report above: it names no element, so resolving a
    // target first rejects it as an empty selector and the message about
    // WHICH moment it mistook never reaches the model.
    if authored.action == "step_complete" {
        return Err(GroundingError::Rejected(
            "step_complete is valid only when you are asked to CONTINUE a step that is \
             partway done; a first reply must author the actions the step needs"
                .into(),
        ));
    }

    if authored.action == "capture_ambiguity" {
        if captures.len() < 2 {
            return Err(GroundingError::Rejected(
                "capture_ambiguity needs at least two remembered captures in scope".into(),
            ));
        }
        return Err(GroundingError::CaptureAmbiguity(CaptureAmbiguity::new(
            intent,
            captures.to_vec(),
        )));
    }

    if authored.action == "rule_step" {
        let step = authored
            .step
            .filter(|step| !step.trim().is_empty())
            .ok_or("rule_step needs a non-empty 'step'")?;
        let actions = resolve_step(app, &SpecStep::Plain(step)).map_err(|error| {
            GroundingError::Rejected(format!("rule_step was rejected: {error}"))
        })?;
        if actions.is_empty() {
            return Err(GroundingError::Rejected(
                "rule_step resolved to no actions".into(),
            ));
        }
        let actionable = scene_actionable_targets(scene);
        for action in &actions {
            validate_rule_action(action, scene, targets, &actionable, captures)?;
            if let ResolvedAction::TypeText { text, .. } = action {
                if let Some(refusal) = refused_text(&data_policy(), intent, "a field", text) {
                    return Err(refusal);
                }
            }
        }
        return Ok(actions);
    }

    if authored.action == "press_key" {
        let key = authored
            .key
            .filter(|key| !key.trim().is_empty())
            .ok_or("press_key needs a non-empty 'key'")?;
        // A model writes a chord as one string (`Alt+F4`). Passed through
        // whole, it reached the driver as a single key name nothing maps.
        // Resolve it with the same grammar a `Press Alt+F4` step uses.
        let key = key.trim();
        if let Some((key, modifiers)) = crate::rules::parse_key_chord(key) {
            return Ok(vec![ResolvedAction::PressKey { key, modifiers }]);
        }
        // Models may press a bare character; rule grammar uses Type for that.
        if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() {
            return Ok(vec![ResolvedAction::PressKey {
                key: key.to_ascii_lowercase(),
                modifiers: Vec::new(),
            }]);
        }
        // Not a key the grammar knows: refuse it now, while the model can
        // still correct it, rather than at the driver.
        return Err(GroundingError::Rejected(format!(
            "press_key '{key}' is not a key chord: write modifiers and key as \
             'Ctrl+V' or 'Alt+F4' (modifiers: Ctrl, Alt, Shift, Win)"
        )));
    }

    let token = authored.target.trim();
    let asserting = authored.action == "assert_text";
    // "body" is the legacy web spelling of the whole readable surface.
    let target = if token == "surface" || (asserting && token == "body") {
        if !asserting {
            return Err("'surface' is only a valid target for assert_text".into());
        }
        Target::Surface
    } else if targets.iter().any(|t| t == token) {
        target_from_scene(scene, token).ok_or_else(|| {
            GroundingError::Rejected(format!(
                "listed target '{token}' is not a well-formed token"
            ))
        })?
    } else if targets.iter().any(|t| t == &format!("css:{token}")) {
        // Old-style reply echoing a bare css selector from a legacy scene.
        Target::css(token)
    } else {
        return Err(GroundingError::Rejected(format!(
            "target '{token}' is not one of the listed elements"
        )));
    };
    match authored.action.as_str() {
        "set_checked" => {
            if !scene_token_is_actionable(scene, token) {
                return Err("checkbox target is readable but not actionable".into());
            }
            Ok(vec![ResolvedAction::SetChecked {
                target,
                checked: authored
                    .checked
                    .ok_or("set_checked needs boolean checked")?,
            }])
        }
        "assert_checked" => Ok(vec![ResolvedAction::AssertChecked {
            target,
            checked: authored
                .checked
                .ok_or("assert_checked needs boolean checked")?,
            timeout_ms: crate::rules::timeout_ms_for_intent(intent),
        }]),
        "assert_visible" => Ok(vec![ResolvedAction::AssertPresence {
            target,
            present: authored
                .present
                .ok_or("assert_visible needs boolean present")?,
            timeout_ms: crate::rules::timeout_ms_for_intent(intent),
        }]),
        "assert_count" => {
            let entries: Vec<serde_json::Value> = serde_json::from_str(scene).unwrap_or_default();
            if !entries
                .iter()
                .any(|e| e["target"] == token && e["tag"] == "collection")
            {
                return Err("assert_count requires a listed collection target; do not count an unrelated control as evidence of an empty list".into());
            }
            Ok(vec![ResolvedAction::AssertCount {
                target,
                count: authored.count.ok_or("assert_count needs integer count")?,
                timeout_ms: crate::rules::timeout_ms_for_intent(intent),
            }])
        }
        "click" | "double_click" => {
            if !scene_token_is_actionable(scene, token) {
                return Err("click target is readable but not actionable".into());
            }
            let label = scene_label(scene, token).unwrap_or_default();
            Ok(vec![if authored.action == "double_click" {
                ResolvedAction::DoubleClick {
                    target,
                    label,
                    dialog: None,
                }
            } else {
                ResolvedAction::Press {
                    target,
                    label,
                    dialog: None,
                }
            }])
        }
        "click_at" => {
            if !scene_token_is_actionable(scene, token) {
                return Err("click_at target is readable but not actionable".into());
            }
            let x_pct = authored
                .x_pct
                .filter(|value| value.is_finite() && (0.0..=100.0).contains(value))
                .ok_or("click_at needs 'x_pct' from 0 through 100")?;
            let y_pct = authored
                .y_pct
                .filter(|value| value.is_finite() && (0.0..=100.0).contains(value))
                .ok_or("click_at needs 'y_pct' from 0 through 100")?;
            Ok(vec![ResolvedAction::ClickAt {
                target,
                x_pct,
                y_pct,
            }])
        }
        "drag" => {
            if !scene_token_is_actionable(scene, token) {
                return Err("drag source is readable but not actionable".into());
            }
            let onto_token = authored
                .onto
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .ok_or("drag needs a non-empty 'onto' target")?;
            if !targets.iter().any(|candidate| candidate == onto_token) {
                return Err(GroundingError::Rejected(format!(
                    "drag target '{onto_token}' is not one of the listed elements"
                )));
            }
            if !scene_token_is_actionable(scene, onto_token) {
                return Err("drag destination is readable but not actionable".into());
            }
            let onto = target_from_scene(scene, onto_token).ok_or_else(|| {
                GroundingError::Rejected(format!(
                    "listed drag target '{onto_token}' is not a well-formed token"
                ))
            })?;
            Ok(vec![ResolvedAction::Drag {
                label: scene_label(scene, token).unwrap_or_default(),
                target,
                onto_label: scene_label(scene, onto_token).unwrap_or_default(),
                onto,
            }])
        }
        "type_text" => {
            let text = authored
                .text
                .filter(|t| !t.is_empty())
                .ok_or("type_text needs a non-empty 'text'")?;
            if text.contains("${captured.") {
                return Err(GroundingError::Rejected(
                    "type_text cannot contain a capture reference; use type_captured".into(),
                ));
            }
            if !scene_token_is_actionable(scene, token) {
                return Err("type_text target is readable but not actionable".into());
            }
            // Whose value this is comes before whether the page will take it.
            let field = scene_label(scene, token)
                .filter(|label| !label.trim().is_empty())
                .unwrap_or_else(|| token.to_string());
            if let Some(refusal) = refused_text(&data_policy(), intent, &field, &text) {
                return Err(refusal);
            }
            // The page states what it will take. A value outside that is
            // CHALLENGED once - before a keystroke reaches the browser, and
            // before the recorder spends its one correction on the same
            // problem - and then yielded on.
            //
            // Yielded on because this reading is a prediction, not a verdict.
            // The rule is scraped from copy written for a person: it may
            // describe a length rather than a value, or belong to the field
            // next door, or be advice the form does not enforce. And a step
            // may MEAN to enter something the page refuses, to check what it
            // says. The application's own answer decides all of that, and the
            // recorder already refuses to walk away from a form it rejected.
            // Being wrong here must cost a question, never a recording.
            let pair = (token.to_string(), text.clone());
            if !challenged.contains(&pair) {
                if let Some((min, max)) = scene_rule(scene, token).as_deref().and_then(stated_range)
                {
                    if let Ok(value) = text.trim().parse::<f64>() {
                        if value < min || value > max {
                            challenged.insert(pair);
                            return Err(GroundingError::Rejected(format!(
                                "the page says of {token}: {}. '{text}' is outside that - \
                                 choose a value it will accept, or repeat this one if you \
                                 mean it",
                                scene_rule(scene, token).unwrap_or_default()
                            )));
                        }
                    }
                }
            }
            Ok(vec![ResolvedAction::TypeText { target, text }])
        }
        "capture_text" | "capture_count" => {
            let name = authored
                .name
                .filter(|name| valid_capture_name(name))
                .ok_or("capture_text needs a safe 'name' matching [a-z][a-z0-9_]*")?;
            if captures.contains(&name) {
                return Err(GroundingError::Rejected(format!(
                    "capture '{name}' is already in scope; choose a distinct name"
                )));
            }
            Ok(vec![ResolvedAction::Capture {
                target,
                name,
                count: authored.action == "capture_count",
            }])
        }
        "select_options" => {
            if !scene_token_is_actionable(scene, token) {
                return Err("select_options target is readable but not actionable".into());
            }
            let values = authored.values.filter(|values| {
                !values.is_empty() && values.iter().all(|value| !value.is_empty())
            });
            Ok(vec![ResolvedAction::SelectOptions {
                target,
                values: values.ok_or("select_options needs a non-empty 'values' array")?,
            }])
        }
        "select_option" => {
            if !scene_token_is_actionable(scene, token) {
                return Err("select_option target is readable but not actionable".into());
            }
            let text = authored
                .text
                .filter(|text| !text.is_empty())
                .ok_or("select_option needs a non-empty 'text'")?;
            Ok(vec![ResolvedAction::TypeText { target, text }])
        }
        "scroll" | "scroll_into_view" => {
            let entries: Vec<serde_json::Value> = serde_json::from_str(scene).unwrap_or_default();
            if entries.iter().any(|entry| {
                (entry["target"].as_str() == Some(token)
                    || entry["css"]
                        .as_str()
                        .is_some_and(|css| token == css || token == format!("css:{css}")))
                    && entry["tag"] == "collection"
            }) {
                return Err("cannot scroll a collection; choose an individual cell with scroll_into_view or a scroll container with scroll".into());
            }
            let to = if authored.action == "scroll_into_view" {
                if authored.to_px.is_some() {
                    return Err("scroll_into_view does not accept to_px".into());
                }
                crate::rules::ScrollTo::IntoView
            } else {
                crate::rules::ScrollTo::Offset(
                    authored.to_px.ok_or("scroll needs a 'to_px' offset")?,
                )
            };
            Ok(vec![ResolvedAction::Scroll {
                target: Some(target),
                to,
            }])
        }
        "type_captured" => {
            let name = authored
                .capture
                .filter(|name| valid_capture_name(name))
                .ok_or("type_captured needs a safe 'capture' matching [a-z][a-z0-9_]*")?;
            if !captures.contains(&name) {
                return Err(GroundingError::Rejected(format!(
                    "capture '{name}' is not one of the remembered captures in scope"
                )));
            }
            if !scene_token_is_actionable(scene, token) {
                return Err("type_captured target is readable but not actionable".into());
            }
            if captures.len() > 1 {
                if has_capture_pronoun(intent) {
                    return Err(GroundingError::CaptureAmbiguity(CaptureAmbiguity::new(
                        intent,
                        captures.to_vec(),
                    )));
                }
                let mentioned = mentioned_captures(intent, captures);
                match mentioned.as_slice() {
                    [only] if only == &name => {}
                    [only] => {
                        return Err(GroundingError::Rejected(format!(
                            "the step names capture '{only}', not '{name}'"
                        )))
                    }
                    [] => {
                        return Err(GroundingError::CaptureAmbiguity(CaptureAmbiguity::new(
                            intent,
                            captures.to_vec(),
                        )))
                    }
                    many => {
                        return Err(GroundingError::CaptureAmbiguity(CaptureAmbiguity::new(
                            intent,
                            many.to_vec(),
                        )))
                    }
                }
            }
            Ok(vec![ResolvedAction::TypeText {
                target,
                text: format!("${{captured.{name}}}"),
            }])
        }
        "assert_text" => {
            let expected = authored
                .expected
                .filter(|t| !t.is_empty())
                .ok_or("assert_text needs a non-empty 'expected'")?;
            let matcher = if authored.negate {
                crate::rules::TextMatch::NotContains
            } else if authored.contains.unwrap_or(true) {
                crate::rules::TextMatch::Contains
            } else {
                crate::rules::TextMatch::Equals
            };
            Ok(vec![ResolvedAction::AssertText {
                target,
                expected,
                matcher,
                timeout_ms: crate::rules::timeout_ms_for_intent(intent),
            }])
        }
        other => Err(GroundingError::Rejected(format!(
            "unknown action '{other}'"
        ))),
    }
}

// These tests live in `tests/unit/author/ground.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/author/ground.rs"]
mod tests;
