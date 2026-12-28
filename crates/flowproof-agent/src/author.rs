//! The LLM authoring loop: given a natural-language step and the live app's
//! scene graph, ask a model for the actions that carry that step out against
//! elements it can see. A step is a unit of INTENT, not a unit of work — "fill
//! in the vehicle data and continue" is one step and a dozen actions — so the
//! reply may be a sequence. The model must pick every target from the offered
//! scene — it cannot invent selectors — and each chosen action is then
//! performed and verified by the recorder exactly like a rules-authored one.

use serde::{Deserialize, Serialize};

use crate::rules::{resolve_step, ResolvedAction, Target};
use crate::spec::SpecStep;
use crate::{AgentError, ModelClient};

const SYSTEM_PROMPT: &str = "\
You are the authoring agent of flowproof, an end-to-end UI testing tool. \
You translate ONE natural-language test step into concrete UI actions \
against the app under test (a web page, a desktop window, ...). You are \
given the actionable or readable elements of the current screen as JSON; each \
carries a `target` token. Rules:
- Interpret the user's meaning, not a fixed phrase, keyword list, or deterministic \
grammar. Instructions may be terse, conversational, indirect, or use synonyms. \
Use the current screen, prior steps, and remembered captures to infer the intent.
- The user never needs to provide selectors, target tokens, or rule syntax. Choose \
the matching target from the live-screen inventory and let flowproof validate and \
persist its deterministic target. Never invent a selector from the user's wording.
- A step is a unit of INTENT, not a single click. One step may need many actions - \
\"fill in the vehicle data and continue\" is one step covering every field on that \
form plus the button. CARRY OUT THE WHOLE STEP: reply with a JSON ARRAY of action \
objects, in the order they must happen. Reply with a bare object only when the step \
really is one action. Author the whole step in one reply: plan it as a whole, in \
order, rather than leaving the rest for later. If the step plainly needs elements \
that are NOT on this screen yet - a later wizard page, a section one of your own \
actions will reveal - author every action you can ground here, then end the array \
with {\"action\":\"step_continues\"}. flowproof will perform them, read the screen \
again and ask you for the rest. Never guess a target for something you cannot see.
- Before authoring, read what the screen says. A wizard will happily move on from a \
section it is still flagging - a heading carrying a count of outstanding problems, a \
message naming a field it would not accept - and that is the PREVIOUS step failing, \
not this one. When you see it, author nothing: reply with exactly \
{\"action\":\"previous_step_incomplete\",\"evidence\":\"<the page's own words>\"}. \
A page that moved on is not proof that it accepted anything. Only a message the \
previous step brought about counts: a status or message line the screen shows \
throughout - before the flow's first step too - is not that step failing, and there \
is no previous step to blame on the first step.
- You may be asked to CONTINUE a step that is partway done, because the page changed \
under the plan - a control vanished, or something covered it. That message lists the \
actions already performed, which you must NEVER repeat, and says why the next one was \
refused. The elements it lists are the screen as it is NOW, read again after those \
actions ran. Reply with only the actions still needed. If the step's intent is already \
satisfied, reply with exactly [{\"action\":\"step_complete\"}] - a reply valid ONLY \
when you were asked to continue, never in a first reply.
- When an action was refused because another element would receive the click, do what \
a person would: if something is covering the control, dismiss it (its close control, \
or press_key Escape) and continue. If the control simply cannot be reached, choose a \
DIFFERENT listed target that serves the same intent - a navigation link rather than a \
banner button, say - rather than retrying the one that was refused.
- When a step asks for a whole form, group or screen, cover EVERY field it names, \
including ones the user did not enumerate. Each scene entry tells you what a field \
holds now (`value`, `checked`), whether the page demands it (`required`), the \
constraint the page states in its own words (`rule` - obey it, it is what the \
application will enforce), whether the page has already REJECTED what it holds \
(`invalid` - correct every one of those), and, for a dropdown, its exact `options` - \
choose an option verbatim from that list. For a field \
the step gives no value for, follow the DATA RULE in the user message, and leave a field \
alone when it already holds a value the step does not contradict.
- If the step's goal cannot be reached without data the screen requires first - a \
submit button behind mandatory fields - include the actions that supply it, then the \
action that reaches the goal.
- Use set_checked with a listed checkbox target and boolean checked to mark a task done or undone; do not generate rule grammar for checkbox actions.
- For checks use assert_visible (boolean present), assert_checked (boolean checked), assert_count (integer count, including zero for an empty collection), or assert_text. assert_text with negate:true checks text is absent and may target surface. Every other assertion target must come from the inventory. Preserve the expected outcome, even when the current page contradicts it. Never invent a missing element selector.
- Examples (replace targets with listed tokens): {\"action\":\"set_checked\",\"target\":\"css:#task\",\"checked\":true}; {\"action\":\"assert_visible\",\"target\":\"css:#task\",\"present\":true}; {\"action\":\"assert_checked\",\"target\":\"css:#task\",\"checked\":true}; {\"action\":\"assert_count\",\"target\":\"css:ul.tasks > li\",\"count\":0}; {\"action\":\"assert_text\",\"target\":\"surface\",\"expected\":\"Prepare customer demo\",\"negate\":true}.
- Respond with ONLY JSON, no prose, no code fences.
- The JSON action is one of: \"click\", \"double_click\", \"click_at\", \"drag\", \"type_text\", \
\"assert_text\", \"capture_text\", \"capture_count\", \"type_captured\", \
\"select_option\", \"select_options\", \"scroll\", \"scroll_into_view\", \"press_key\", \"rule_step\", or \
\"capture_ambiguity\", \"set_checked\", \"assert_visible\", \"assert_checked\", or \"assert_count\".
- UI actions MUST include \"target\": \"<target token of a listed element>\". \
Clicking and typing require an entry whose \"actionable\" field is true. \
Readable-only entries may be captured or asserted, never acted on. \
type_text also needs \"text\"; assert_text needs \"expected\" and optional \
\"contains\"; capture_text needs a safe \"name\"; type_captured needs \"capture\". \
drag needs \"onto\" with a second listed actionable target. click_at needs \
\"x_pct\" and \"y_pct\" from 0 through 100. capture_count needs a safe \"name\". \
select_option needs one \"text\" value; select_options is only for a multi-select \
and needs a non-empty \"values\" array. scroll needs \"to_px\" and means an exact \
vertical offset inside a scroll container. To reveal a field or cell, use \
scroll_into_view with that individual target instead; it needs no offset. \
Never scroll a collection (tag=collection): it represents multiple rows for counting, \
not a scroll container. For horizontal grids, reveal the desired cell, not a row collection. \
press_key needs \"key\" and has no target. \
For another action, use rule_step with \"step\" containing exact \
deterministic grammar and copy listed target tokens into quoted targets, for \
example `Clear the \"css:#name\" field`, `Check the \"css:#terms\" checkbox`, \
`Select Canada from the \"css:#country\" field`, `Press Enter`, \
`Hover over \"css:#menu\"`, or `Go to /settings`. \
EXCEPTION: for an element whose listed entry carries a \"scope\" (a \
`framed:\"<frame>\" > <inner>` or `scoped:...` token), do NOT paste that \
compound token into quotes - its own embedded quote marks cannot be \
nested inside rule_step's quoting and will not parse. Instead write the \
scope.inner token (or the element's plain label) in quotes and add the \
matching clause: ` in the iframe \"<frame>\"` for a `scope.frame`, or \
` in the item containing \"<anchor>\"` for a `scope.container`. For \
example, an entry `{\"target\":\"framed:\\\"checkout\\\" > css:#coupon\", \
\"scope\":{\"frame\":\"checkout\",\"inner\":\"css:#coupon\"}}` is \
`Clear the \"css:#coupon\" field in the iframe \"checkout\"`, never \
`Clear the \"framed:\\\"checkout\\\" > css:#coupon\" field`.
- capture_text reads the listed target's visible text into its name. A safe \
name starts with a lowercase letter and then contains only lowercase letters, \
digits, or underscores.
- type_captured may name ONLY one of the remembered captures listed in the \
user message. Do not put a remembered value or a capture reference in \"text\"; \
use type_captured so flowproof can preserve the reference.
- A pronoun such as \"it\" or \"that value\" may select a capture only when exactly \
one remembered capture can fit. If more than one could fit, respond with \
{\"action\":\"capture_ambiguity\"}. Never guess; flowproof supplies the safe \
intent-derived reference and candidates.
- `target` MUST be copied verbatim from one of the listed elements. \
A token beginning `nth:<n>:` is the nth of several elements showing the same \
text, top to bottom: pick the one at the place the step means (see its rect), \
and copy it whole, in quotes too. \
Scoped targets beginning with `scoped:` already encode a stable container, \
anchor and inner element; copy the whole token exactly like any other target. \
For assert_text you may also use \"surface\" to check everything readable \
on the current screen.
- Type exactly the text the step asks for; do not add anything.";

/// Machine-readable reason emitted when a remembered-value reference is
/// ambiguous. `author_step` serializes this as the `AgentError::Authoring`
/// reason so the recorder can lift it into its structured clarification.
pub const CAPTURE_AMBIGUITY_KIND: &str = "capture_reference_ambiguity";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureAmbiguity {
    pub kind: String,
    pub reference: String,
    pub candidates: Vec<String>,
}

impl CaptureAmbiguity {
    fn new(reference: impl Into<String>, mut candidates: Vec<String>) -> Self {
        candidates.sort();
        candidates.dedup();
        Self {
            kind: CAPTURE_AMBIGUITY_KIND.into(),
            reference: reference.into(),
            candidates,
        }
    }

    fn reason(&self) -> String {
        serde_json::to_string(self).expect("capture ambiguity always serializes")
    }
}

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

static DATA_POLICY: std::sync::RwLock<Option<DataPolicy>> = std::sync::RwLock::new(None);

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
    fn new(fields: Vec<String>) -> Self {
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

    fn reason(&self) -> String {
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
fn data_rule(policy: &DataPolicy) -> String {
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
fn step_gives(intent: &str, text: &str) -> bool {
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
fn refused_text(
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

/// What the model must return. `target_css` is accepted as a legacy alias
/// for `target` so replies shaped for the old web-only contract still parse.
#[derive(Debug, Deserialize)]
struct AuthoredAction {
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

/// Context for authoring one step.
pub struct AuthorContext<'a> {
    pub flow_name: &'a str,
    pub app: &'a str,
    pub url: Option<&'a str>,
    /// Intents of the steps already authored, in order.
    pub prior_steps: &'a [String],
    pub intent: &'a str,
    /// Scene JSON from the driver.
    pub scene: &'a str,
    /// Safe names of flow-scoped captures already available to this step.
    pub captures: &'a [String],
    /// The date the application believes it is, `YYYY-MM-DD`, when the driver
    /// can tell. A flow may pin the browser clock, so a date the model
    /// invents from its own sense of now can be rejected as past — and the
    /// page then refuses to move on for a reason nothing else can see.
    pub today: Option<&'a str>,
    /// What the screen currently reads, whitespace-collapsed and bounded. A
    /// form can accept every keystroke and still be flagging the section it
    /// left behind, with no mark on any element to find; it usually says so
    /// in words.
    pub page_text: Option<&'a str>,
    /// On a pixels-only surface, what the screen read around this step - the
    /// evidence a `previous_step_incomplete` report is weighed against
    /// (see [`ScreenReadings`]). `None` elsewhere: a web wizard can show the
    /// same unfinished-section counter before and after a step that genuinely
    /// did not finish.
    pub readings: Option<ScreenReadings<'a>>,
}

/// What a pixels-only screen read around the step being authored, whole
/// (unlike the bounded `page_text`: a terminal's status line is its LAST
/// line). A host terminal shows standing messages - "1/01 :Eingabe
/// unvollständig" for as long as the input is incomplete - and the model
/// reported one as the previous step's failure, which ended a recording at
/// its second step (#846). A report is only believed when the screen bears
/// it out: see [`refused_report`].
#[derive(Debug, Clone, Copy)]
pub struct ScreenReadings<'a> {
    /// The screen when the PREVIOUS step on this surface began.
    pub before_previous: &'a str,
    /// The screen now, as this step begins.
    pub now: &'a str,
    /// No step has run on this surface before this one.
    pub first_step: bool,
}

fn user_prompt(ctx: &AuthorContext<'_>) -> String {
    let prior = if ctx.prior_steps.is_empty() {
        "(none)".to_string()
    } else {
        ctx.prior_steps.join("; ")
    };
    let captures = serde_json::to_string(ctx.captures).expect("capture names serialize");
    format!(
        "Flow: {name}\nApp: {app}{url}{today}\nSteps already performed: {prior}\n\
         Remembered captures in scope: {captures}\n\
         {data}\n\
         Current step to perform: {intent}{page}{standing}{blank}\n\nInteractable elements:\n{scene}",
        data = data_rule(&data_policy()),
        name = ctx.flow_name,
        app = ctx.app,
        url = ctx.url.map(|u| format!(" ({u})")).unwrap_or_default(),
        blank = if ctx.url == Some(crate::recorder::BLANK_START) {
            "\n\nThe browser is on a blank page on purpose: this flow has no start address, \
             so its steps open pages themselves. Nothing here is a problem left by an earlier \
             step. If the current step names an address, open it first with a rule_step \
             `Go to <full address>`."
        } else {
            ""
        },
        today = ctx
            .today
            .map(|d| format!(
                "\nToday, as the application sees it, is {d}. Any date you invent must make \
                 sense relative to THAT date, not to your own sense of now - a start date in \
                 its past is rejected and the page will refuse to move on."
            ))
            .unwrap_or_default(),
        page = ctx
            .page_text
            .map(|t| format!("\n\nWhat the screen reads right now:\n\"{t}\""))
            .unwrap_or_default(),
        standing = if ctx.readings.is_some() {
            "\n\nThis screen shows standing messages: a status or message line that reads \
             the same before and after a step (a host terminal's \"Eingabe unvollständig\" \
             says the input is not complete yet - which is what the steps are for). A \
             message that was already showing before the previous step ran is never that \
             step's failure: never report previous_step_incomplete for it, and never on the \
             flow's first step."
        } else {
            ""
        },
        prior = prior,
        captures = captures,
        intent = ctx.intent,
        scene = ctx.scene,
    )
}

/// Capture names use the same deliberately narrow grammar as rules-authored
/// captures: `[a-z][a-z0-9_]*`.
fn valid_capture_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn normalized_words(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Why a `previous_step_incomplete` report on a pixels-only screen is NOT
/// believed, or `None` when the screen bears it out. A report has to quote
/// something the previous step left behind, so it is refused when:
///
/// - no step has run on this screen yet - nothing can have been left;
/// - the screen does not show the quoted words at all - a report quotes the
///   page's own words, and a paraphrase or a guess cannot be checked;
/// - the quoted words were already showing before the previous step began -
///   a standing message, not that step's doing (#846).
///
/// Compared as OCR text is everywhere else ([`flowproof_driver::ocr_text_contains`]):
/// the model quotes the screenshot, OCR reads the screen, and on a thin
/// terminal font the two disagree on umlauts, `0`/`O`, `1`/`l` and spacing. Matching
/// them exactly let the same status line through as new text.
fn refused_report(readings: &ScreenReadings<'_>, evidence: &str) -> Option<String> {
    if readings.first_step {
        return Some(format!(
            "no step has run before this one, so none can have left \"{evidence}\" behind: it \
             is how the screen starts. Author the current step"
        ));
    }
    if !flowproof_driver::ocr_text_contains(readings.now, evidence) {
        return Some(format!(
            "the screen does not show \"{evidence}\": a previous_step_incomplete report must \
             quote the screen's own words, exactly as it shows them. Author the current step"
        ));
    }
    flowproof_driver::ocr_text_contains(readings.before_previous, evidence).then(|| {
        format!(
            "\"{evidence}\" was already on the screen before the previous step ran, so that step \
             did not leave it behind: it is a message this screen shows all along, not a \
             rejection. Author the current step"
        )
    })
}

/// Refused reports the model gets to answer for, on top of the normal retry:
/// a refusal must not use up the attempt a grounding correction needs.
const REPORT_REFUSALS: usize = 2;

fn mentioned_captures(intent: &str, captures: &[String]) -> Vec<String> {
    let intent = format!(" {} ", normalized_words(intent));
    captures
        .iter()
        .filter(|name| {
            let name = normalized_words(name);
            intent.contains(&format!(" {name} "))
        })
        .cloned()
        .collect()
}

fn has_capture_pronoun(intent: &str) -> bool {
    let words = format!(" {} ", normalized_words(intent));
    [
        " it ",
        " that ",
        " this ",
        " them ",
        " that value ",
        " this value ",
        " the value ",
        " remembered value ",
        " same value ",
    ]
    .iter()
    .any(|phrase| words.contains(phrase))
}

#[derive(Debug)]
enum GroundingError {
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

/// The grounding set: one TARGET TOKEN per scene element. Modern drivers
/// emit a `target` token directly (`css:…`, `id:…`, `text:…`); a legacy
/// web scene that only carries a `css` key is lifted into `css:<sel>`.
/// The range a page states in its own words, when it states one plainly.
///
/// Deliberately the narrowest reading that is still useful: an anchored
/// "between X and Y", both bounds whole numbers, inclusive. Everything else
/// is someone's copy, and guessing at it is how a tool starts manufacturing
/// refusals the application never made.
///
/// "Must be between 3 and 20 characters" parses here too, and would be a
/// length rule read as a value rule - which is exactly why the caller
/// CHALLENGES rather than refuses. Being wrong costs a question, not a
/// recording.
fn stated_range(rule: &str) -> Option<(f64, f64)> {
    let lower = rule.to_ascii_lowercase();
    let rest = lower.split_once("between ")?.1;
    let (low, rest) = rest.split_once(" and ")?;
    let min: f64 = low.trim().parse().ok()?;
    let high = rest.split_whitespace().next()?;
    let max: f64 = high.trim_end_matches(['.', ',', ';']).parse().ok()?;
    (min <= max).then_some((min, max))
}

/// The constraint the page states for a listed target, if it states one.
fn scene_rule(scene: &str, token: &str) -> Option<String> {
    serde_json::from_str::<Vec<serde_json::Value>>(scene)
        .ok()?
        .iter()
        .find(|element| {
            element["target"].as_str() == Some(token)
                || element["css"]
                    .as_str()
                    .is_some_and(|css| format!("css:{css}") == token)
        })
        .and_then(|element| element["rule"].as_str().map(str::to_string))
}

fn scene_targets(scene: &str) -> Vec<String> {
    serde_json::from_str::<Vec<serde_json::Value>>(scene)
        .unwrap_or_default()
        .iter()
        .filter_map(|e| {
            e["target"]
                .as_str()
                .map(str::to_string)
                .or_else(|| e["css"].as_str().map(|css| format!("css:{css}")))
        })
        .collect()
}

fn scene_label(scene: &str, token: &str) -> Option<String> {
    serde_json::from_str::<Vec<serde_json::Value>>(scene)
        .ok()?
        .into_iter()
        .find(|element| {
            element["target"].as_str() == Some(token)
                || element["css"]
                    .as_str()
                    .is_some_and(|css| format!("css:{css}") == token)
        })
        .and_then(|element| {
            element["label"]
                .as_str()
                .or_else(|| element["text"].as_str())
                .filter(|label| !label.is_empty())
                .map(str::to_string)
        })
}

/// Resolve one model-visible scene token into the deterministic target that
/// will be persisted in the trace. Most tokens are ordinary `css:`, `id:` or
/// `text:` values. A web scene may additionally expose a synthetic `scoped:`
/// token for a readable value that is only stable relative to a labelled
/// row/card; its structured metadata becomes the existing `Target::Scoped`
/// representation and the synthetic token itself never enters the trace.
fn target_from_scene(scene: &str, token: &str) -> Option<Target> {
    let elements = serde_json::from_str::<Vec<serde_json::Value>>(scene).ok()?;
    let entry = elements.iter().find(|element| {
        element["target"].as_str() == Some(token)
            || element["css"]
                .as_str()
                .is_some_and(|css| format!("css:{css}") == token)
    })?;
    if let Some(scope) = entry.get("scope") {
        if let Some(frame) = scope.get("frame").and_then(|value| value.as_str()) {
            let inner = crate::rules::target_from_token(scope["inner"].as_str()?)?;
            return Some(Target::Framed {
                frame: frame.to_string(),
                inner: Box::new(inner),
            });
        }
        let container = scope["container"].as_str()?.to_string();
        let anchor = scope["anchor"].as_str()?.to_string();
        let inner = crate::rules::target_from_token(scope["inner"].as_str()?)?;
        return Some(Target::Scoped {
            container,
            anchor,
            also: Vec::new(),
            inner: Box::new(inner),
        });
    }
    crate::rules::target_from_token(token).or_else(|| {
        entry["css"]
            .as_str()
            .and_then(|css| crate::rules::target_from_token(&format!("css:{css}")))
    })
}

fn scene_actionable_targets(scene: &str) -> Vec<String> {
    serde_json::from_str::<Vec<serde_json::Value>>(scene)
        .unwrap_or_default()
        .iter()
        .filter(|element| element["actionable"].as_bool().unwrap_or(true))
        .filter_map(|element| {
            element["target"]
                .as_str()
                .map(str::to_string)
                .or_else(|| element["css"].as_str().map(|css| format!("css:{css}")))
        })
        .collect()
}

fn scene_token_is_actionable(scene: &str, token: &str) -> bool {
    scene_actionable_targets(scene)
        .iter()
        .any(|item| item == token || item == &format!("css:{token}"))
}

pub(crate) fn action_targets(action: &ResolvedAction) -> Vec<&Target> {
    match action {
        ResolvedAction::Press { target, .. }
        | ResolvedAction::TypeText { target, .. }
        | ResolvedAction::Upload { target, .. }
        | ResolvedAction::ContextClick { target, .. }
        | ResolvedAction::DoubleClick { target, .. }
        | ResolvedAction::Hover { target, .. }
        | ResolvedAction::Clear { target }
        | ResolvedAction::ClickAt { target, .. }
        | ResolvedAction::SelectOptions { target, .. }
        | ResolvedAction::Capture { target, .. }
        | ResolvedAction::SetChecked { target, .. }
        | ResolvedAction::AssertText { target, .. }
        | ResolvedAction::AssertCaptured { target, .. }
        | ResolvedAction::AssertCount { target, .. }
        | ResolvedAction::AssertChecked { target, .. }
        | ResolvedAction::AssertEnabled { target, .. }
        | ResolvedAction::AssertAttribute { target, .. }
        | ResolvedAction::AssertStyle { target, .. }
        | ResolvedAction::AssertPresence { target, .. } => vec![target],
        ResolvedAction::Drag { target, onto, .. } => vec![target, onto],
        ResolvedAction::Scroll {
            target: Some(target),
            ..
        } => vec![target],
        ResolvedAction::AssertScreenshot { .. }
        | ResolvedAction::TypeFocused { .. }
        | ResolvedAction::PressKey { .. }
        | ResolvedAction::Navigate { .. }
        | ResolvedAction::Reload
        | ResolvedAction::Scroll { target: None, .. }
        | ResolvedAction::AssertSql { .. }
        | ResolvedAction::AssertApi { .. }
        | ResolvedAction::AssertSpreadsheet { .. }
        | ResolvedAction::CaptureDownload { .. } => vec![],
    }
}

fn validate_rule_action(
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

fn parse_and_ground(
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
fn ground_one(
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

/// What the recorder has already done for a step, and why it stopped.
pub struct StepProgress<'a> {
    /// One line per action already performed, in order.
    pub executed: &'a [String],
    /// Why the next planned action was refused.
    pub refusal: &'a str,
    /// What the page currently reads, whitespace-collapsed. A form that
    /// refuses to move on says why, and a verifier that cannot read that
    /// has nothing to weigh.
    pub page_text: &'a str,
}

/// The answer to "what is left of this step?".
pub enum Remainder {
    /// The step's intent is already satisfied; author nothing more.
    Complete,
    /// The actions still needed, grounded against the fresh scene, and
    /// whether the model says a further screen still holds part of the step.
    Actions(Vec<ResolvedAction>, bool),
}

/// Tolerate models that wrap JSON in a code fence despite instructions.
fn strip_code_fence(reply: &str) -> &str {
    reply
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim()
}

/// `[{"action":"step_complete"}]` — the one reply that means "nothing left".
/// Recognised before grounding, because `step_complete` names no target and
/// would otherwise be refused as an unknown action.
fn is_step_complete(reply: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(strip_code_fence(reply)) else {
        return false;
    };
    let items = match value {
        serde_json::Value::Array(items) => items,
        object @ serde_json::Value::Object(_) => vec![object],
        _ => return false,
    };
    items.len() == 1 && items[0]["action"].as_str() == Some("step_complete")
}

fn remainder_prompt(ctx: &AuthorContext<'_>, progress: &StepProgress<'_>) -> String {
    let done = if progress.executed.is_empty() {
        "  (nothing yet)".to_string()
    } else {
        progress
            .executed
            .iter()
            .enumerate()
            .map(|(i, line)| format!("  {}. {line}", i + 1))
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "{}\n\nThis step is PARTWAY DONE. Already performed - never repeat these:\n{done}\n\
         The next planned action was refused: {}\n\
         The elements listed above are the screen as it is NOW, read again after those \
         actions ran.\nWhat the page currently reads:\n\"{}\"\n\
         Weigh that text before answering. The step is NOT satisfied - and you must \
         author the actions that fix it - if the text names a missing choice, an \
         invalid value or a field still wanted, or if a section heading carries a \
         count of outstanding problems. A page that \
         moved on is not proof: a wizard can advance and still mark the section it \
         left behind. Otherwise author only the actions still needed, or \
         reply with exactly [{{\"action\":\"step_complete\"}}].",
        user_prompt(ctx),
        progress.refusal,
        progress.page_text
    )
}

/// Author what is left of a step after the page changed under its plan.
///
/// The recorder calls this with a FRESH scene, so the model chooses from the
/// screen as it is now rather than the one its plan was built against. This
/// is the whole difference between a planner that must be right first time
/// and one that can look again — the trace it produces is identical either
/// way, because the trace records executed actions, not the deliberation.
pub fn author_remainder<C: ModelClient>(
    client: &mut C,
    ctx: &AuthorContext<'_>,
    progress: &StepProgress<'_>,
) -> Result<Remainder, AgentError> {
    let targets = scene_targets(ctx.scene);
    let prompt = remainder_prompt(ctx, progress);
    // Survives the retry: a value the model stands by after being
    // challenged is grounded, not challenged again.
    let mut challenged: std::collections::BTreeSet<(String, String)> =
        std::collections::BTreeSet::new();
    let mut last_error = String::new();
    // Set when the attempt just made was refused as made-up data, so a
    // model that insists ends the step with that reason, in the person's
    // words, rather than with the correction it was sent.
    let mut made_up: Option<DataNotSupplied>;
    for attempt in 0..2 {
        let user = if attempt == 0 {
            prompt.clone()
        } else {
            format!(
                "{prompt}\n\nYour previous reply was rejected: {last_error}. \
                 Reply again with ONLY the corrected JSON array."
            )
        };
        made_up = None;
        let reply = client.complete(SYSTEM_PROMPT, &user)?;
        if is_step_complete(&reply) {
            return Ok(Remainder::Complete);
        }
        // A continuation may itself run out of screen. The same sentence the
        // system prompt teaches for a first reply has to mean the same thing
        // here, or a step spanning three screens fails on its second - after
        // the model followed the instruction it was given.
        //
        // What does NOT carry over is the floor. `parse_and_ground` still
        // refuses a reply that authored nothing, so a lone sentinel is
        // rejected in both positions. Lifting that for the sentinel's sake is
        // how a step comes to record zero actions and report success.
        let (reply, continues) = split_continuation(&reply);
        match parse_and_ground(
            &reply,
            &targets,
            ctx.scene,
            ctx.app,
            ctx.intent,
            ctx.captures,
            &mut challenged,
        ) {
            Ok(actions) => return Ok(Remainder::Actions(actions, continues)),
            Err(GroundingError::CaptureAmbiguity(ambiguity)) => {
                return Err(AgentError::Authoring {
                    step: ctx.intent.to_string(),
                    reason: ambiguity.reason(),
                })
            }
            Err(GroundingError::DataNotSupplied(missing)) => {
                return Err(AgentError::Authoring {
                    step: ctx.intent.to_string(),
                    reason: missing.reason(),
                })
            }
            Err(GroundingError::Invented { field }) => {
                last_error = GroundingError::Invented {
                    field: field.clone(),
                }
                .to_string();
                made_up = Some(DataNotSupplied::new(vec![field]));
            }
            Err(reason) => last_error = reason.to_string(),
        }
        if attempt == 1 {
            if let Some(missing) = made_up {
                return Err(AgentError::Authoring {
                    step: ctx.intent.to_string(),
                    reason: missing.reason(),
                });
            }
        }
    }
    Err(AgentError::Authoring {
        step: ctx.intent.to_string(),
        reason: last_error,
    })
}

/// Split a trailing `step_continues` off a reply, if present.
///
/// The sentinel is not an action and never grounds; it is the model saying
/// "this screen had no more of the step on it". Legal only as the LAST
/// element, so it cannot be used to skip work in the middle of a sequence.
fn split_continuation(reply: &str) -> (String, bool) {
    let trimmed = strip_code_fence(reply);
    let Ok(serde_json::Value::Array(mut items)) = serde_json::from_str(trimmed) else {
        return (reply.to_string(), false);
    };
    let continues = items
        .last()
        .and_then(|item| item["action"].as_str())
        .is_some_and(|action| action == "step_continues");
    if !continues {
        return (reply.to_string(), false);
    }
    items.pop();
    (
        serde_json::to_string(&items).unwrap_or_else(|_| reply.to_string()),
        true,
    )
}

/// Author one step. One retry with the failure appended, then a clear error.
pub fn author_steps<C: ModelClient>(
    client: &mut C,
    ctx: &AuthorContext<'_>,
) -> Result<Vec<ResolvedAction>, AgentError> {
    author_steps_inner(client, ctx, false).map(|(actions, _)| actions)
}

/// Author one step, reporting whether the model says it has more to do once
/// the screen changes. [`author_steps`] is the same thing without the flag.
pub fn author_steps_continuable<C: ModelClient>(
    client: &mut C,
    ctx: &AuthorContext<'_>,
) -> Result<(Vec<ResolvedAction>, bool), AgentError> {
    author_steps_inner(client, ctx, false)
}

/// Translate a natural-language check without permitting side effects.
pub fn author_checks<C: ModelClient>(
    client: &mut C,
    ctx: &AuthorContext<'_>,
) -> Result<(Vec<ResolvedAction>, bool), AgentError> {
    author_steps_inner(client, ctx, true)
}

fn is_read_only_check(action: &ResolvedAction) -> bool {
    matches!(
        action,
        ResolvedAction::AssertText { .. }
            | ResolvedAction::AssertPresence { .. }
            | ResolvedAction::AssertChecked { .. }
            | ResolvedAction::AssertCount { .. }
            | ResolvedAction::AssertEnabled { .. }
            | ResolvedAction::AssertAttribute { .. }
            | ResolvedAction::AssertStyle { .. }
            | ResolvedAction::AssertCaptured { .. }
    )
}

/// `Click "X"` whose first click is on something else while X is on the
/// screen (#913). Recording the Fiori launchpad's `Click "Procurement
/// Overview"`, the model's first pick was the shell title button ("Home -
/// Show All My Apps"), which opened a menu; the continuation pressed Escape
/// and only then clicked the tile. All three actions were kept, so replay
/// opened and closed a menu before every real click, and exporters could not
/// carry the step. Asked once, before anything runs, the model either clicks
/// the named element or stands by its pick - a menu that must be opened
/// first is fine, because then X is not on the screen yet.
///
/// Only a step that is one click on one quoted label (`Click`, `Press`,
/// `Tap` or `Open`, then a single `"…"`), only its first action, and only
/// when the chosen element is labelled at all: an unlabelled icon may well
/// be X.
fn detour_past_named_target(
    intent: &str,
    scene: &str,
    actions: &[ResolvedAction],
) -> Option<String> {
    let norm = |s: &str| {
        s.replace('\u{ad}', "")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    // The quote follows the verb directly (`Click "X"`, `Press the "X"
    // button`, `Tap on "X"`): a step that describes a way there (`Open the
    // app list, then "X"`) asks for the detour itself.
    let lead = intent.split('"').next().unwrap_or_default();
    let lead = lead
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let verb_only = ["click", "press", "tap", "open"].iter().any(|verb| {
        ["", " on", " the", " on the"]
            .iter()
            .any(|rest| lead == format!("{verb}{rest}"))
    });
    if !verb_only {
        return None;
    }
    let mut quoted = intent.split('"').skip(1).step_by(2);
    let (Some(named), None) = (quoted.next(), quoted.next()) else {
        return None;
    };
    let named = norm(named);
    if named.is_empty() || intent.matches('"').count() != 2 {
        return None;
    }
    let Some(ResolvedAction::Press { label, .. }) = actions.first() else {
        return None;
    };
    let chosen = norm(label);
    if chosen.is_empty() || chosen.contains(&named) {
        return None;
    }
    let matching: Vec<String> = serde_json::from_str::<Vec<serde_json::Value>>(scene)
        .unwrap_or_default()
        .iter()
        .filter(|element| element["actionable"].as_bool().unwrap_or(true))
        .filter(|element| {
            ["label", "text"].iter().any(|key| {
                element[*key]
                    .as_str()
                    .is_some_and(|text| norm(text).contains(&named))
            })
        })
        .filter_map(|element| {
            element["target"]
                .as_str()
                .map(str::to_string)
                .or_else(|| element["css"].as_str().map(|css| format!("css:{css}")))
        })
        .collect();
    if matching.is_empty() {
        return None;
    }
    Some(format!(
        "the step names \"{named}\" and the screen already shows it ({}), but the first \
         click was on \"{chosen}\". Click the element the step names directly; open \
         something else first only when the named element is not on the screen",
        matching.join(", ")
    ))
}

fn author_steps_inner<C: ModelClient>(
    client: &mut C,
    ctx: &AuthorContext<'_>,
    checks_only: bool,
) -> Result<(Vec<ResolvedAction>, bool), AgentError> {
    let targets = scene_targets(ctx.scene);
    if let Some(name) = ctx.captures.iter().find(|name| !valid_capture_name(name)) {
        return Err(AgentError::Authoring {
            step: ctx.intent.to_string(),
            reason: format!(
                "capture '{name}' in the authoring context is not a safe name matching [a-z][a-z0-9_]*"
            ),
        });
    }
    let mut prompt = user_prompt(ctx);
    if checks_only {
        prompt.push_str("\nThis is a CHECK, not an action. Translate the user's expected outcome into read-only assertions. Never change the page to make it pass. Never replace the user's expected value with the current value. Return only assert_text, assert_visible, assert_checked, or assert_count. No step_continues.");
    }
    // Survives the retry: a value the model stands by after being
    // challenged is grounded, not challenged again.
    let mut challenged: std::collections::BTreeSet<(String, String)> =
        std::collections::BTreeSet::new();
    let mut last_error = String::new();
    // How much of the last rejected sequence had already grounded. `None` for
    // a single action, or for a sequence whose very first action was wrong:
    // in neither case is there a correct prefix to stand on.
    let mut kept: Option<(usize, usize)> = None;
    let mut attempts = 2;
    let mut refused = 0;
    let mut attempt = 0;
    // A first click past the step's named target is challenged once; the
    // reply after that is taken as the model's considered answer.
    let mut detour_challenged = false;
    // Set when the attempt just made was refused as made-up data, so a
    // model that insists ends the step with that reason, in the person's
    // words, rather than with the correction it was sent.
    let mut made_up: Option<DataNotSupplied> = None;
    while attempt < attempts {
        let first = attempt == 0;
        attempt += 1;
        made_up = None;
        let user = if first {
            prompt.clone()
        } else if let Some((grounded, total)) = kept {
            format!(
                "{prompt}\n\nYour previous reply was rejected: {last_error}. \
                 The first {grounded} of those {total} actions were correct — repeat them \
                 unchanged, then correct the rest. Every action in the sequence has to ground \
                 or the whole step is refused, so do not drop the remaining ones. \
                 Reply again with ONLY the corrected JSON array."
            )
        } else {
            format!("{prompt}\n\nYour previous reply was rejected: {last_error}. Reply again with ONLY the corrected JSON object.")
        };
        let reply = client.complete(SYSTEM_PROMPT, &user)?;
        let (reply, continues) = split_continuation(&reply);
        match parse_and_ground(
            &reply,
            &targets,
            ctx.scene,
            ctx.app,
            ctx.intent,
            ctx.captures,
            &mut challenged,
        ) {
            Ok(actions)
                if checks_only
                    && (continues
                        || actions.is_empty()
                        || !actions.iter().all(is_read_only_check)) =>
            {
                last_error = "a check must contain only read-only assertions, without actions or continuation".into();
                kept = None;
            }
            Ok(actions) => {
                if !checks_only && !detour_challenged {
                    if let Some(reason) = detour_past_named_target(ctx.intent, ctx.scene, &actions)
                    {
                        detour_challenged = true;
                        last_error = reason;
                        kept = None;
                        continue;
                    }
                }
                return Ok((actions, continues));
            }
            Err(GroundingError::CaptureAmbiguity(ambiguity)) => {
                return Err(AgentError::Authoring {
                    step: ctx.intent.to_string(),
                    reason: ambiguity.reason(),
                })
            }
            // The model has said what is missing; only the person can supply
            // it or agree to made-up data.
            Err(GroundingError::DataNotSupplied(missing)) => {
                return Err(AgentError::Authoring {
                    step: ctx.intent.to_string(),
                    reason: missing.reason(),
                })
            }
            Err(GroundingError::Invented { field }) => {
                last_error = GroundingError::Invented {
                    field: field.clone(),
                }
                .to_string();
                kept = None;
                made_up = Some(DataNotSupplied::new(vec![field]));
            }
            // Retrying would only ask the same question of the same screen.
            // This is a report about the step BEFORE this one, and the
            // recorder has to hear it intact.
            // The previous step cannot have left behind what was on the
            // screen before it began. Ask again rather than end the recording
            // on a message the screen shows all along.
            Err(GroundingError::PreviousStepIncomplete(evidence))
                if ctx
                    .readings
                    .as_ref()
                    .and_then(|readings| refused_report(readings, &evidence))
                    .is_some() =>
            {
                last_error = ctx
                    .readings
                    .as_ref()
                    .and_then(|readings| refused_report(readings, &evidence))
                    .unwrap_or_default();
                kept = None;
                if refused < REPORT_REFUSALS {
                    refused += 1;
                    attempts += 1;
                }
            }
            Err(GroundingError::PreviousStepIncomplete(evidence)) => {
                return Err(AgentError::PreviousStepIncomplete {
                    step: ctx.intent.to_string(),
                    evidence,
                })
            }
            Err(GroundingError::Sequence {
                reason,
                grounded,
                total,
            }) => {
                last_error = reason;
                kept = (grounded > 0).then_some((grounded, total));
            }
            Err(reason) => {
                last_error = reason.to_string();
                kept = None;
            }
        }
    }
    Err(AgentError::Authoring {
        step: ctx.intent.to_string(),
        reason: made_up.map_or(last_error, |missing| missing.reason()),
    })
}

/// Backward-compatible single-action authoring API. Recording uses
/// [`author_steps`] so deterministic grammar expansions can persist as a
/// sequence, while callers of this older surface still get one action.
pub fn author_step<C: ModelClient>(
    client: &mut C,
    ctx: &AuthorContext<'_>,
) -> Result<ResolvedAction, AgentError> {
    let mut actions = author_steps(client, ctx)?;
    if actions.len() != 1 {
        return Err(AgentError::Authoring {
            step: ctx.intent.to_string(),
            reason: format!(
                "authored step expanded to {} actions; use author_steps",
                actions.len()
            ),
        });
    }
    Ok(actions.remove(0))
}

// These tests live in `tests/unit/author.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/author.rs"]
mod tests;
