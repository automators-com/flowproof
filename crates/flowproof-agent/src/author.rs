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

#[cfg(test)]
mod tests {
    #[test]
    fn model_key_chords_are_split_before_they_reach_native_input() {
        use flowproof_trace::format::KeyModifier;
        for (chord, key, modifiers) in [
            ("Control+l", "l", vec![KeyModifier::Ctrl]),
            (
                "Ctrl+Shift+L",
                "l",
                vec![KeyModifier::Ctrl, KeyModifier::Shift],
            ),
            ("Alt+F4", "F4", vec![KeyModifier::Alt]),
            ("Meta", "Meta", vec![]),
            ("Win", "Meta", vec![]),
            ("Windows", "Meta", vec![]),
            ("L", "l", vec![]),
        ] {
            let actions = ground_one(
                serde_json::json!({"action":"press_key", "key":chord}),
                &[],
                "[]",
                "vision",
                "Focus the address bar",
                &[],
                &mut std::collections::BTreeSet::new(),
            )
            .expect("valid key chord");
            assert_eq!(
                actions,
                vec![ResolvedAction::PressKey {
                    key: key.into(),
                    modifiers
                }]
            );
        }
        for invalid in ["Hyper+l", "Control+", "the \"Delete\" button"] {
            assert!(ground_one(
                serde_json::json!({"action":"press_key", "key":invalid}),
                &[],
                "[]",
                "vision",
                "Focus the address bar",
                &[],
                &mut std::collections::BTreeSet::new()
            )
            .is_err());
        }
    }

    #[test]
    fn the_blank_start_page_is_named_as_intentional() {
        let ctx = |url| AuthorContext {
            flow_name: "x",
            app: "web",
            url,
            prior_steps: &[],
            intent: "open https://a.example.test and sign in",
            scene: "[]",
            captures: &[],
            today: None,
            page_text: None,
            readings: None,
        };
        assert!(
            user_prompt(&ctx(Some(crate::recorder::BLANK_START))).contains("blank page on purpose")
        );
        assert!(
            !user_prompt(&ctx(Some("https://a.example.test/"))).contains("blank page on purpose")
        );
    }

    use super::*;

    struct Scripted {
        replies: Vec<String>,
        calls: usize,
    }

    impl ModelClient for Scripted {
        fn complete(&mut self, _system: &str, _user: &str) -> Result<String, AgentError> {
            let reply = self.replies.get(self.calls).cloned().unwrap_or_default();
            self.calls += 1;
            Ok(reply)
        }

        fn identity(&self) -> (String, String) {
            ("scripted".into(), "test".into())
        }
    }

    #[test]
    fn empty_list_check_cannot_count_an_unrelated_input() {
        let reply = r##"{"action":"assert_count","target":"css:#name","count":1}"##;
        let mut client = Scripted {
            replies: vec![reply.into(), reply.into()],
            calls: 0,
        };
        let error =
            author_checks(&mut client, &ctx()).expect_err("input count is not a list check");
        assert!(error.to_string().contains("collection target"));
    }

    #[test]
    fn natural_check_rejects_mutation_and_retries_as_assertion() {
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"click","target":"css:#greet"}"##.into(),
                r##"{"action":"assert_visible","target":"css:#greet","present":true}"##.into(),
            ],
            calls: 0,
        };
        let (actions, continues) = author_checks(&mut client, &ctx()).expect("check authored");
        assert_eq!(client.calls, 2);
        assert!(!continues);
        assert!(matches!(
            actions[0],
            ResolvedAction::AssertPresence { present: true, .. }
        ));
    }

    #[test]
    fn natural_check_never_accepts_actions_or_continuations() {
        for reply in [
            r##"{"action":"set_checked","target":"css:#greet","checked":true}"##,
            r##"[{"action":"assert_text","target":"surface","expected":"Done"},{"action":"step_continues"}]"##,
            r##"{"action":"rule_step","step":"Click \"css:#greet\""}"##,
        ] {
            let mut client = Scripted {
                replies: vec![reply.into(), reply.into()],
                calls: 0,
            };
            assert!(
                author_checks(&mut client, &ctx()).is_err(),
                "must refuse {reply}"
            );
        }
    }

    #[test]
    fn natural_checkbox_and_negative_check_use_structured_actions() {
        let mut client = Scripted { replies: vec![
            r##"{"action":"set_checked","target":"css:#greet","checked":true}"##.into(),
            r##"{"action":"assert_text","target":"surface","expected":"Prepare customer demo","negate":true}"##.into(),
        ], calls: 0 };
        let actions = author_steps(&mut client, &ctx()).expect("checkbox authored");
        assert!(matches!(
            actions[0],
            ResolvedAction::SetChecked { checked: true, .. }
        ));
        let (actions, _) = author_checks(&mut client, &ctx()).expect("absence check authored");
        assert!(matches!(
            actions[0],
            ResolvedAction::AssertText {
                matcher: crate::rules::TextMatch::NotContains,
                ..
            }
        ));
    }

    const SCENE: &str = r##"[
        {"target":"css:#name","css":"#name","tag":"input","label":"Your name"},
        {"target":"css:#greet","css":"#greet","tag":"button","text":"Greet"}
    ]"##;

    /// A desktop (UIA) scene: native ids and text anchors, no css anywhere.
    const UIA_SCENE: &str = r##"[
        {"target":"id:15","control_type":"Edit","text":"Text editor"},
        {"target":"text:Close","control_type":"Button","text":"Close"}
    ]"##;

    const SCOPED_SCENE: &str = r##"[
        {
          "target":"scoped:css:div.row.propertyGrid containing \"order id\" > css:div.col-md-4.border:not(.bg-info)",
          "css":"body > div:nth-of-type(3) > div:nth-of-type(2)",
          "tag":"div",
          "actionable":false,
          "text":"1092875",
          "scope":{
            "container":"css:div.row.propertyGrid",
            "anchor":"order id",
            "inner":"css:div.col-md-4.border:not(.bg-info)"
          }
        }
    ]"##;

    const HUMAN_PRIMITIVE_SCENE: &str = r##"[
        {"target":"css:#task-1","tag":"tr","actionable":true,"text":"task 1"},
        {"target":"css:#todo","tag":"tbody","actionable":true,"label":"todo drop area"},
        {"target":"css:#half","tag":"button","actionable":true,"text":"Click into my right half"},
        {"target":"css:#rows tr","tag":"collection","actionable":false,"count":7,"label":"displayed table rows"},
        {"target":"css:#methods","tag":"select","actionable":true,"label":"testing methods"},
        {
          "target":"framed:\"container\" > css:body",
          "tag":"body",
          "actionable":false,
          "label":"scroll surface",
          "scope":{"frame":"container","inner":"css:body"}
        },
        {
          "target":"framed:\"container\" > css:#textfield",
          "tag":"input",
          "actionable":true,
          "label":"text field",
          "scope":{"frame":"container","inner":"css:#textfield"}
        }
    ]"##;

    fn ctx<'a>() -> AuthorContext<'a> {
        AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            flow_name: "Greet",
            app: "web",
            url: Some("file:///greeter.html"),
            prior_steps: &[],
            intent: "Put Ada into the box labelled name",
            scene: SCENE,
            captures: &[],
        }
    }

    fn asks_first(variables: &[&str]) -> DataPolicy {
        DataPolicy {
            variables: variables.iter().map(|name| name.to_string()).collect(),
            invent: false,
        }
    }

    /// The model hears which values were supplied, by name, and how to type
    /// one; whether it may make up the rest is the person's call (#943).
    #[test]
    fn the_data_rule_names_supplied_values_and_says_whether_to_invent() {
        let asking = data_rule(&asks_first(&["FIRST_NAME", "LAST_NAME"]));
        assert!(
            asking.contains(r#"by name: ["FIRST_NAME","LAST_NAME"]"#),
            "{asking}"
        );
        assert!(asking.contains("written ${NAME}"), "{asking}");
        assert!(asking.contains("Do NOT invent data"), "{asking}");
        assert!(
            asking.contains(r#"{"action":"data_not_supplied","fields":["#),
            "{asking}"
        );

        let allowed = data_rule(&DataPolicy {
            variables: vec!["FIRST_NAME".into()],
            invent: true,
        });
        assert!(allowed.contains(r#"by name: ["FIRST_NAME"]"#), "{allowed}");
        assert!(
            allowed.contains("may you invent plausible, valid data"),
            "{allowed}"
        );
        assert!(!allowed.contains("data_not_supplied"), "{allowed}");
        // The system prompt no longer tells the model to invent on its own.
        assert!(!SYSTEM_PROMPT.contains("Invent plausible"));
        assert!(SYSTEM_PROMPT.contains("follow the DATA RULE in the user message"));
    }

    #[test]
    fn a_step_gives_a_value_it_words_whatever_the_case_and_spacing() {
        assert!(step_gives(
            "Type Ada  Lovelace into the name field",
            "ada lovelace"
        ));
        assert!(step_gives("Search for W-12345", "W-12345"));
        assert!(!step_gives("Fill in the registration form", "Amara"));
    }

    /// A value the step does not give is refused unless the person agreed
    /// to made-up data; a supplied value's reference is always fine, and a
    /// reference to a name nobody supplied is not.
    #[test]
    fn typed_text_is_refused_when_it_is_neither_given_nor_supplied() {
        let policy = asks_first(&["FIRST_NAME"]);
        let step = "Fill in the registration form";
        assert!(matches!(
            refused_text(&policy, step, "First name", "Amara"),
            Some(GroundingError::Invented { field }) if field == "First name"
        ));
        assert!(refused_text(&policy, step, "First name", "${FIRST_NAME}").is_none());
        assert!(
            refused_text(&policy, "Type Ada into the first name", "First name", "Ada").is_none()
        );
        let unknown = refused_text(&policy, step, "Last name", "${LAST_NAME}");
        assert!(
            matches!(&unknown, Some(GroundingError::Rejected(reason))
                if reason.contains("LAST_NAME") && reason.contains(r#"["FIRST_NAME"]"#)),
            "{unknown:?}"
        );
        // A name the step itself uses needs no supplying here.
        assert!(refused_text(
            &policy,
            "Type ${USER} into the user field",
            "User",
            "${USER}"
        )
        .is_none());
        // The person agreed: the model may fill in what nothing supplies.
        let agreed = DataPolicy {
            variables: vec!["FIRST_NAME".into()],
            invent: true,
        };
        assert!(refused_text(&agreed, step, "First name", "Amara").is_none());
        // No policy set: authoring is as it was.
        assert!(refused_text(&DataPolicy::default(), step, "First name", "Amara").is_none());
        assert!(refused_text(&DataPolicy::default(), step, "First name", "${ANY}").is_none());
    }

    /// The refusal a person reads names the fields, says nothing was made
    /// up, and carries the words the MCP server looks for.
    #[test]
    fn missing_data_reads_as_a_question_for_the_person() {
        let missing = DataNotSupplied::new(vec![
            "First name".into(),
            " Last name ".into(),
            "First name".into(),
            String::new(),
        ]);
        assert_eq!(missing.fields, ["First name", "Last name"]);
        let message = readable_reason(&missing.reason());
        assert!(
            message.contains("needs data that nothing supplies: First name, Last name"),
            "{message}"
        );
        assert!(message.contains(INVENT_CONSENT_MARKER), "{message}");
        assert!(message.contains("--invent-data"), "{message}");
        assert!(message.contains("${NAME}"), "{message}");
        // Any other reason is left as it is.
        assert_eq!(readable_reason("no element matches"), "no element matches");
        // The correction the model is sent names the reply that ends the step.
        let correction = GroundingError::Invented {
            field: "First name".into(),
        }
        .to_string();
        assert!(
            correction.contains(r#"{"action":"data_not_supplied","fields":["First name"]}"#),
            "{correction}"
        );
    }

    #[test]
    fn prompt_contract_is_semantic_and_framework_grounded() {
        assert!(SYSTEM_PROMPT.contains("Interpret the user's meaning"));
        assert!(SYSTEM_PROMPT.contains("terse, conversational, indirect, or use synonyms"));
        assert!(SYSTEM_PROMPT.contains("user never needs to provide selectors"));
        assert!(SYSTEM_PROMPT.contains("Never invent a selector"));

        for instruction in [
            "Put Ada in the name field",
            "The person's name should be Ada",
            "Could you fill in Ada where this page asks who I am?",
            "name = Ada please",
        ] {
            let prompt = user_prompt(&AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: instruction,
                ..ctx()
            });
            assert!(
                prompt.contains(&format!("Current step to perform: {instruction}")),
                "the raw wording must reach the semantic model unchanged"
            );
            assert!(
                prompt.contains("css:#name"),
                "the live deterministic target inventory must accompany the intent"
            );
        }
    }

    /// The scene of a small form, shaped like the live web scene: what each
    /// field holds, what the page demands, and a dropdown's exact options.
    const FORM_SCENE: &str = r##"[
        {"target":"css:#make","tag":"select","actionable":true,"label":"Make","required":true,
         "options":["Audi","BMW","Tesla"]},
        {"target":"css:#seats","tag":"select","actionable":true,"label":"Seats","required":true,
         "options":["1","2","3"]},
        {"target":"css:#plate","tag":"input","actionable":true,"label":"Licence plate","value":""},
        {"target":"css:#next","tag":"button","actionable":true,"text":"Next »"}
    ]"##;

    #[test]
    fn one_step_may_author_the_whole_form_it_names() {
        // The step is one INTENT over several fields. Before this, a reply
        // could only be one action, so nine of ten fields stayed empty and
        // the form's own validation failed the run.
        let mut client = Scripted {
            replies: vec![r##"[
                {"action":"select_option","target":"css:#make","text":"BMW"},
                {"action":"select_option","target":"css:#seats","text":"2"},
                {"action":"type_text","target":"css:#plate","text":"W-12345"},
                {"action":"click","target":"css:#next"}
            ]"##
            .into()],
            calls: 0,
        };
        let actions = author_steps(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Fill out all the vehicle data and click next",
                scene: FORM_SCENE,
                ..ctx()
            },
        )
        .expect("a whole-form step authors a whole form");
        assert_eq!(
            actions,
            vec![
                ResolvedAction::TypeText {
                    target: Target::css("#make"),
                    text: "BMW".into()
                },
                ResolvedAction::TypeText {
                    target: Target::css("#seats"),
                    text: "2".into()
                },
                ResolvedAction::TypeText {
                    target: Target::css("#plate"),
                    text: "W-12345".into()
                },
                ResolvedAction::Press {
                    target: Target::css("#next"),
                    label: "Next »".into(),
                    dialog: None
                },
            ]
        );
        assert_eq!(client.calls, 1, "one step is still one model call");
    }

    #[test]
    fn a_sequence_grounds_every_action_and_names_the_one_it_rejects() {
        // Partial grounding would be the worst outcome: half a form filled
        // and a trace that looks authored. The step fails, saying which
        // action failed and where in the sequence it was.
        let reply = r##"[
            {"action":"select_option","target":"css:#make","text":"BMW"},
            {"action":"type_text","target":"css:#invented","text":"W-12345"}
        ]"##;
        let mut client = Scripted {
            replies: vec![reply.into(), reply.into()],
            calls: 0,
        };
        let error = author_steps(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Fill out all the vehicle data",
                scene: FORM_SCENE,
                ..ctx()
            },
        )
        .expect_err("one ungrounded action rejects the sequence");
        let reason = error.to_string();
        assert!(reason.contains("action 2 of 2"), "{reason}");
        assert!(
            reason.contains("not one of the listed elements"),
            "{reason}"
        );
    }

    /// A client that keeps what it was asked, so a test can assert on the
    /// correction rather than only on the outcome.
    struct Recording {
        replies: Vec<String>,
        prompts: Vec<String>,
    }

    impl ModelClient for Recording {
        fn complete(&mut self, _system: &str, user: &str) -> Result<String, AgentError> {
            let reply = self
                .replies
                .get(self.prompts.len())
                .cloned()
                .unwrap_or_default();
            self.prompts.push(user.to_string());
            Ok(reply)
        }

        fn identity(&self) -> (String, String) {
            ("recording".into(), "test".into())
        }
    }

    #[test]
    fn a_rejected_sequence_is_corrected_rather_than_re_authored_from_scratch() {
        // The regression this guards. A step naming a whole form authors a
        // long sequence, and one ungrounded action refuses all of it — so the
        // retry has to re-author every action correctly to land anything at
        // all. On a real form that is a coin flip the model must win twice,
        // and losing it fills FEWER fields than the one-action-per-step
        // behaviour this replaced: not some of the form, none of it.
        //
        // The all-or-nothing accept stands — half a form and a trace that
        // looks authored is still the worst outcome. What changes is that the
        // correction stands on the prefix that already grounded.
        let bad = r##"[
            {"action":"select_option","target":"css:#make","text":"BMW"},
            {"action":"select_option","target":"css:#seats","text":"2"},
            {"action":"type_text","target":"css:#invented","text":"W-12345"}
        ]"##;
        let good = r##"[
            {"action":"select_option","target":"css:#make","text":"BMW"},
            {"action":"select_option","target":"css:#seats","text":"2"},
            {"action":"type_text","target":"css:#plate","text":"W-12345"},
            {"action":"click","target":"css:#next"}
        ]"##;
        let mut client = Recording {
            replies: vec![bad.into(), good.into()],
            prompts: Vec::new(),
        };
        let actions = author_steps(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Fill out all the vehicle data and click next",
                scene: FORM_SCENE,
                ..ctx()
            },
        )
        .expect("the corrected sequence grounds");
        assert_eq!(actions.len(), 4, "the whole form lands, not a prefix of it");

        let retry = &client.prompts[1];
        assert!(retry.contains("action 3 of 3"), "{retry}");
        assert!(
            retry.contains("The first 2 of those 3 actions were correct"),
            "the correction has to name the prefix it can stand on: {retry}"
        );
        assert!(
            retry.contains("do not drop the remaining ones"),
            "a shorter reply is the failure mode being guarded: {retry}"
        );
        // The sharpest edge of the regression: a sequence was refused and the
        // correction then asked for ONE JSON *object*. A model that complies
        // authors a single action, so a step meaning a whole form came back
        // filling one field — or none.
        assert!(
            !retry.contains("JSON object"),
            "a rejected sequence must not be asked to come back as one action: {retry}"
        );
    }

    #[test]
    fn a_sequence_wrong_from_its_first_action_claims_no_correct_prefix() {
        // Nothing grounded, so there is no prefix to repeat. Telling the model
        // "the first 0 actions were correct" would be noise at best.
        let bad = r##"[
            {"action":"type_text","target":"css:#invented","text":"W-12345"},
            {"action":"click","target":"css:#next"}
        ]"##;
        let mut client = Recording {
            replies: vec![bad.into(), bad.into()],
            prompts: Vec::new(),
        };
        author_steps(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Fill out all the vehicle data",
                scene: FORM_SCENE,
                ..ctx()
            },
        )
        .expect_err("nothing grounds");
        let retry = &client.prompts[1];
        assert!(!retry.contains("were correct"), "{retry}");
    }

    /// The Fiori launchpad as #913 met it: the shell title button and the
    /// tile the step names, both on the screen.
    const LAUNCHPAD: &str = r##"[
        {"target":"css:#shellAppTitle-button","tag":"div","actionable":true,
         "label":"Home - Show All My Apps"},
        {"target":"css:#__tile5","tag":"a","actionable":true,"label":"Procurement Overview Tile"}
    ]"##;
    const CLICK_SHELL: &str = r##"{"action":"click","target":"css:#shellAppTitle-button"}"##;
    const CLICK_TILE: &str = r##"{"action":"click","target":"css:#__tile5"}"##;

    fn launchpad<'a>(intent: &'a str, scene: &'a str) -> AuthorContext<'a> {
        AuthorContext {
            app: "web",
            intent,
            scene,
            ..ctx()
        }
    }

    fn pressed(actions: &[ResolvedAction]) -> Vec<String> {
        actions
            .iter()
            .map(|action| match action {
                ResolvedAction::Press { label, .. } => label.clone(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_first_click_past_the_named_target_is_challenged_once() {
        let mut client = Recording {
            replies: vec![CLICK_SHELL.into(), CLICK_TILE.into()],
            prompts: Vec::new(),
        };
        let actions = author_steps(
            &mut client,
            &launchpad("Click \"Procurement Overview\"", LAUNCHPAD),
        )
        .expect("the corrected reply grounds");
        assert_eq!(pressed(&actions), ["Procurement Overview Tile"]);
        let retry = &client.prompts[1];
        assert!(retry.contains("already shows it (css:#__tile5)"), "{retry}");
        assert!(retry.contains("home - show all my apps"), "{retry}");
    }

    #[test]
    fn a_model_that_stands_by_its_first_click_is_believed() {
        let mut client = Recording {
            replies: vec![CLICK_SHELL.into(), CLICK_SHELL.into()],
            prompts: Vec::new(),
        };
        let actions = author_steps(
            &mut client,
            &launchpad("Click \"Procurement Overview\"", LAUNCHPAD),
        )
        .expect("asked once, then taken at its word");
        assert_eq!(pressed(&actions), ["Home - Show All My Apps"]);
        assert_eq!(client.prompts.len(), 2);
    }

    #[test]
    fn a_click_that_opens_the_way_to_an_unseen_target_is_not_challenged() {
        // The tile is not on the screen yet: opening the menu first is the
        // way to it, not a detour.
        let shell_only = r##"[{"target":"css:#shellAppTitle-button","tag":"div",
            "actionable":true,"label":"Home - Show All My Apps"}]"##;
        let mut client = Recording {
            replies: vec![CLICK_SHELL.into()],
            prompts: Vec::new(),
        };
        author_steps(
            &mut client,
            &launchpad("Click \"Procurement Overview\"", shell_only),
        )
        .expect("grounds first time");
        assert_eq!(client.prompts.len(), 1);
    }

    #[test]
    fn only_a_one_label_click_step_is_held_to_its_label() {
        let shell = || {
            vec![ResolvedAction::Press {
                target: Target::Css("#shellAppTitle-button".into()),
                label: "Home - Show All My Apps".into(),
                dialog: None,
            }]
        };
        let detour = |intent: &str| detour_past_named_target(intent, LAUNCHPAD, &shell());
        assert!(detour("Click \"Procurement Overview\"").is_some());
        assert!(
            detour("press  \"procurement   overview\"").is_some(),
            "case and spaces"
        );
        assert!(detour("Tap on the \"Procurement Overview\" tile").is_some());
        for intent in [
            "Open the app list, then \"Procurement Overview\"",
            "Click \"Procurement Overview\" in the \"Home\" menu",
            "Click \"Procurement",
            "Click the Procurement Overview tile",
            "Click \"Home\"",
        ] {
            assert!(detour(intent).is_none(), "{intent}");
        }
    }

    #[test]
    fn the_actions_wrapper_shape_is_accepted() {
        let mut client = Scripted {
            replies: vec![r##"{"actions":[{"action":"click","target":"css:#next"}]}"##.into()],
            calls: 0,
        };
        let actions = author_steps(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Continue",
                scene: FORM_SCENE,
                ..ctx()
            },
        )
        .expect("the wrapper object models reach for is accepted");
        assert!(matches!(actions[..], [ResolvedAction::Press { .. }]));
    }

    #[test]
    fn a_sequence_that_authors_nothing_or_runs_away_is_refused() {
        for (reply, expected) in [
            ("[]", "a step must do something"),
            (
                &format!(
                    "[{}]",
                    vec![r##"{"action":"click","target":"css:#next"}"##; MAX_STEP_ACTIONS + 1]
                        .join(",")
                ),
                "the bound is 60",
            ),
        ] {
            let mut client = Scripted {
                replies: vec![reply.to_string(), reply.to_string()],
                calls: 0,
            };
            let error = author_steps(
                &mut client,
                &AuthorContext {
                    today: None,
                    page_text: None,
                    readings: None,
                    intent: "Fill out all the vehicle data",
                    scene: FORM_SCENE,
                    ..ctx()
                },
            )
            .expect_err("a degenerate sequence is not a step");
            assert!(error.to_string().contains(expected), "{error}");
        }
    }

    #[test]
    fn a_capture_made_mid_sequence_is_in_scope_for_the_rest_of_it() {
        let mut client = Scripted {
            replies: vec![r##"[
                {"action":"capture_text","target":"css:#greet","name":"greeting"},
                {"action":"type_captured","target":"css:#name","capture":"greeting"}
            ]"##
            .into()],
            calls: 0,
        };
        let actions = author_steps(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Remember the greeting as the greeting, then put it in the name box",
                ..ctx()
            },
        )
        .expect("the capture is in scope for the action after it");
        assert!(matches!(
            actions[1],
            ResolvedAction::TypeText { ref text, .. } if text == "${captured.greeting}"
        ));
    }

    /// The sentinel is not an action, so it never grounds — it is the model
    /// saying "this screen had no more of the step on it". Legal only as the
    /// LAST element, so it cannot be used to skip work in the middle.
    #[test]
    fn a_trailing_continuation_sentinel_is_split_off_not_grounded() {
        let (body, continues) = split_continuation(
            r#"[{"action":"click","target":"css:#next"},{"action":"step_continues"}]"#,
        );
        assert!(continues, "the model asked to be shown the next screen");
        assert!(
            !body.contains("step_continues"),
            "the sentinel never reaches grounding"
        );
        assert!(
            body.contains("css:#next"),
            "the real action survives: {body}"
        );

        let (plain, none) = split_continuation(r#"[{"action":"click","target":"css:#next"}]"#);
        assert!(!none, "a reply that did not ask for more does not get more");
        assert!(plain.contains("css:#next"));

        // Mid-array it is not a continuation at all, and stays where it is to
        // be refused by grounding as the unknown action it is in that place.
        let (mid, still_none) = split_continuation(
            r#"[{"action":"step_continues"},{"action":"click","target":"css:#next"}]"#,
        );
        assert!(!still_none);
        assert!(mid.contains("step_continues"));
    }

    /// A code fence is stripped before the sentinel is looked for, so a model
    /// that wraps its JSON despite instructions is still understood.
    #[test]
    fn a_fenced_reply_still_reports_its_continuation() {
        let (body, continues) = split_continuation(
            "```json\n[{\"action\":\"click\",\"target\":\"css:#next\"},{\"action\":\"step_continues\"}]\n```",
        );
        assert!(continues);
        assert!(body.contains("css:#next") && !body.contains("step_continues"));
    }

    /// `step_complete` answers a CONTINUATION. In a first reply it is the
    /// model declining to start, and the refusal says which moment it
    /// mistook rather than calling it a typo.
    #[test]
    fn step_complete_is_refused_in_a_first_reply_by_name() {
        let mut client = Scripted {
            replies: vec![r#"[{"action":"step_complete"}]"#.into(); 2],
            calls: 0,
        };
        let err = author_steps(&mut client, &ctx()).expect_err("a first reply must author");
        let message = err.to_string();
        assert!(
            message.contains("only when you are asked to CONTINUE"),
            "the refusal names the moment, not the vocabulary: {message}"
        );
    }

    /// The report about the previous step carries the page's own words out
    /// intact. It names no target by design, so answering it before any
    /// target is resolved is what keeps it from being rejected as an empty
    /// selector — losing the evidence it was sent to deliver.
    #[test]
    fn a_previous_step_report_survives_with_its_evidence() {
        let mut client = Scripted {
            replies: vec![
                r#"{"action":"previous_step_incomplete","evidence":"Enter Vehicle Data1"}"#.into(),
            ],
            calls: 0,
        };
        let err = author_steps(&mut client, &ctx()).expect_err("the report ends the recording");
        assert!(
            matches!(&err, AgentError::PreviousStepIncomplete { evidence, .. }
                if evidence == "Enter Vehicle Data1"),
            "the page's words reach the caller: {err}"
        );
        assert_eq!(
            client.calls, 1,
            "a report is not a grounding failure, so it does not burn the retry"
        );
    }

    /// #846: a host terminal's status line read `1/01 :Eingabe
    /// unvollständig` before the flow's first step and after it, and the model
    /// reported it as that step's failure. What was on the screen before the
    /// previous step ran cannot be that step's doing: the report is refused
    /// and the step authored on the retry.
    #[test]
    fn a_report_quoting_text_shown_before_the_previous_step_is_refused() {
        let mut client = Recording {
            replies: vec![
                r#"{"action":"previous_step_incomplete","evidence":"1/01 :Eingabe unvollständig"}"#
                    .into(),
                r##"{"action":"type_text","target":"css:#name","text":"Ada"}"##.into(),
            ],
            prompts: Vec::new(),
        };
        let actions = author_steps(
            &mut client,
            &AuthorContext {
                readings: Some(ScreenReadings {
                    before_previous: "Erfassung BelDat 1/01: Eingabe unvollständig",
                    now: "Erfassung BelDat 1/01: Eingabe unvollständig",
                    first_step: false,
                }),
                ..ctx()
            },
        )
        .expect("the standing message does not end the recording");
        assert_eq!(actions.len(), 1);
        assert_eq!(client.prompts.len(), 2);
        assert!(
            client.prompts[1].contains("already on the screen before the previous step ran"),
            "the retry says why the report was refused: {}",
            client.prompts[1]
        );
    }

    /// The other side of #846: text the screen did NOT show before the
    /// previous step is still reported intact, on the first reply.
    #[test]
    fn a_report_quoting_text_the_previous_step_brought_still_stands() {
        let mut client = Scripted {
            replies: vec![
                r#"{"action":"previous_step_incomplete","evidence":"Enter Vehicle Data1"}"#.into(),
            ],
            calls: 0,
        };
        let err = author_steps(
            &mut client,
            &AuthorContext {
                readings: Some(ScreenReadings {
                    before_previous: "Enter Vehicle Data7",
                    now: "Enter Vehicle Data1",
                    first_step: false,
                }),
                ..ctx()
            },
        )
        .expect_err("a new complaint ends the recording");
        assert!(
            matches!(err, AgentError::PreviousStepIncomplete { .. }),
            "{err}"
        );
        assert_eq!(client.calls, 1);
    }

    fn readings<'a>(before: &'a str, now: &'a str) -> ScreenReadings<'a> {
        ScreenReadings {
            before_previous: before,
            now,
            first_step: false,
        }
    }

    /// The same status line, read by OCR at two moments and quoted by the
    /// model from the screenshot, differs in exactly the ways a thin terminal
    /// font is misread (#846): a dropped
    /// umlaut, `0` read as `O`, spacing around the colon. It is still the same
    /// standing line.
    #[test]
    fn standing_text_survives_how_ocr_misreads_a_terminal() {
        let line = "1/01 :Eingabe unvollständig";
        for before in [
            "Erfassung BelDat 1/01 :Eingabe unvollständig",
            "Erfassung BelDat 1/O1: Eingabe unvollstandig",
            "Erfassung BelDat 1 / 01 : Eingabe unvoIlständig",
        ] {
            assert!(
                refused_report(&readings(before, before), line).is_some(),
                "{before}"
            );
        }
        assert!(
            refused_report(
                &readings("Enter Vehicle Data7", "Enter Vehicle Data1"),
                "Enter Vehicle Data1"
            )
            .is_none(),
            "new text the previous step brought is believed"
        );
        assert!(
            refused_report(&readings("Datum 12", "Datum 1 Fehler"), "Datum 1 Fehler").is_none(),
            "a longer reading before is not the same words"
        );
    }

    /// Nothing can be left behind before the first step, and a report must
    /// quote what the screen shows: a paraphrase or a guess is refused.
    #[test]
    fn a_report_on_the_first_step_or_not_on_the_screen_is_refused() {
        let first = ScreenReadings {
            first_step: true,
            ..readings("Feld ungültig", "Feld ungültig")
        };
        assert!(refused_report(&first, "Feld ungültig")
            .expect("refused")
            .contains("no step has run before this one"));
        assert!(
            refused_report(&readings("Erfassung", "Erfassung"), "document incomplete")
                .expect("refused")
                .contains("does not show")
        );
    }

    /// A model that insists is refused again, and the refusals do not use up
    /// the attempt a normal grounding correction needs (#846).
    #[test]
    fn refusals_do_not_use_up_the_retry() {
        let insist =
            r#"{"action":"previous_step_incomplete","evidence":"1/01 :Eingabe unvollständig"}"#;
        let mut client = Recording {
            replies: vec![
                insist.into(),
                insist.into(),
                r##"{"action":"type_text","target":"css:#nowhere","text":"Ada"}"##.into(),
                r##"{"action":"type_text","target":"css:#name","text":"Ada"}"##.into(),
            ],
            prompts: Vec::new(),
        };
        let line = "Erfassung 1/01 :Eingabe unvollständig";
        let actions = author_steps(
            &mut client,
            &AuthorContext {
                readings: Some(readings(line, line)),
                ..ctx()
            },
        )
        .expect("two refusals and one grounding correction, then the step");
        assert_eq!(actions.len(), 1);
        assert_eq!(client.prompts.len(), 4);
    }

    /// On a pixels-only screen the model is told up front that a standing
    /// message is not the previous step's failure; elsewhere it is not.
    #[test]
    fn the_prompt_explains_standing_messages_on_vision_only() {
        let line = "1/01 :Eingabe unvollständig";
        assert!(user_prompt(&AuthorContext {
            readings: Some(readings(line, line)),
            ..ctx()
        })
        .contains("standing messages"));
        assert!(!user_prompt(&ctx()).contains("standing messages"));
    }

    /// The narrowest reading that is still useful. Everything else is
    /// someone's prose, and guessing at it is how a tool starts inventing
    /// refusals the application never made.
    #[test]
    fn only_a_plainly_stated_range_is_read() {
        assert_eq!(
            stated_range("Must be a number between 1 and 1000"),
            Some((1.0, 1000.0))
        );
        assert_eq!(stated_range("Must be a valid date"), None);
        assert_eq!(stated_range("Required"), None);
        assert_eq!(stated_range("between one and ten"), None);
        assert_eq!(stated_range("between 90 and 10"), None, "backwards bounds");
    }

    /// A value the page says it will not take is questioned BEFORE a
    /// keystroke reaches the browser - cheaper than a rejected form, and it
    /// leaves the recorder's one correction for a problem it has not already
    /// been warned about.
    #[test]
    fn a_value_outside_the_stated_range_is_challenged() {
        let scene = r##"[{"target":"css:#payload","tag":"input","label":"Payload",
             "actionable":true,"rule":"Must be a number between 1 and 1000"}]"##;
        let mut client = Scripted {
            replies: vec![
                r##"[{"action":"type_text","target":"css:#payload","text":"5000"}]"##.into(),
                r##"[{"action":"type_text","target":"css:#payload","text":"800"}]"##.into(),
            ],
            calls: 0,
        };
        let actions = author_steps(
            &mut client,
            &AuthorContext {
                scene,
                intent: "Fill out all the vehicle data",
                ..ctx()
            },
        )
        .expect("the corrected value grounds");
        assert!(
            matches!(&actions[0], ResolvedAction::TypeText { text, .. } if text == "800"),
            "the value the page will accept is the one recorded: {actions:?}"
        );
        assert_eq!(client.calls, 2, "one challenge, then the correction");
    }

    /// And it YIELDS. The rule is scraped from copy written for a person: it
    /// may describe a length rather than a value, or belong to the field next
    /// door, or be advice the form does not enforce - and a step may mean to
    /// enter something the page refuses, to see what it says. A model that
    /// repeats its value after being asked is taken at its word, and the
    /// page decides. Being wrong here costs a question, never a recording.
    #[test]
    fn a_value_repeated_after_the_challenge_is_grounded() {
        let scene = r##"[{"target":"css:#payload","tag":"input","label":"Payload",
             "actionable":true,"rule":"Must be a number between 1 and 1000"}]"##;
        let mut client = Scripted {
            replies: vec![
                r##"[{"action":"type_text","target":"css:#payload","text":"5000"}]"##.into(),
                r##"[{"action":"type_text","target":"css:#payload","text":"5000"}]"##.into(),
            ],
            calls: 0,
        };
        let actions = author_steps(
            &mut client,
            &AuthorContext {
                scene,
                intent: "Enter a payload the form will refuse",
                ..ctx()
            },
        )
        .expect("a value the model stands by is grounded");
        assert!(
            matches!(&actions[0], ResolvedAction::TypeText { text, .. } if text == "5000"),
            "the page, not this reading, is the authority: {actions:?}"
        );
    }

    /// A value that is not a number is left entirely to the page - which is
    /// what keeps thousands separators, units in the field, and decimal
    /// commas from ever being questioned.
    #[test]
    fn a_value_that_is_not_a_number_challenges_nothing() {
        let scene = r##"[{"target":"css:#price","tag":"input","label":"Price",
             "actionable":true,"rule":"Must be a number between 1 and 1000"}]"##;
        let mut client = Scripted {
            replies: vec![
                r##"[{"action":"type_text","target":"css:#price","text":"1.500,00"}]"##.into(),
            ],
            calls: 0,
        };
        let actions = author_steps(
            &mut client,
            &AuthorContext {
                scene,
                intent: "Type the price",
                ..ctx()
            },
        )
        .expect("a value this reading cannot judge is not judged");
        assert!(matches!(&actions[0], ResolvedAction::TypeText { text, .. } if text == "1.500,00"));
        assert_eq!(client.calls, 1, "no challenge was spent");
    }

    /// A LENGTH rule reads as a value rule - "between 3 and 20 characters"
    /// is the same six words - and this is the cost of that: one question.
    /// Blocklisting the nouns would mean modelling someone else's copy, and
    /// the yield is what makes being wrong affordable. Pinned so the price
    /// stays visible: a challenge, never a refusal.
    #[test]
    fn a_length_rule_misread_as_a_value_rule_costs_one_question() {
        let scene = r##"[{"target":"css:#plate","tag":"input","label":"Plate",
             "actionable":true,"rule":"Must be between 3 and 20 characters"}]"##;
        let mut client = Scripted {
            replies: vec![
                r##"[{"action":"type_text","target":"css:#plate","text":"25"}]"##.into(),
                r##"[{"action":"type_text","target":"css:#plate","text":"25"}]"##.into(),
            ],
            calls: 0,
        };
        let actions = author_steps(
            &mut client,
            &AuthorContext {
                scene,
                intent: "Type the plate",
                ..ctx()
            },
        )
        .expect("the value still records");
        assert!(matches!(&actions[0], ResolvedAction::TypeText { text, .. } if text == "25"));
        assert_eq!(client.calls, 2, "one question, then it yields");
    }

    #[test]
    fn prompt_contract_asks_for_the_whole_step() {
        assert!(SYSTEM_PROMPT.contains("a unit of INTENT, not a single click"));
        assert!(SYSTEM_PROMPT.contains("CARRY OUT THE WHOLE STEP"));
        assert!(SYSTEM_PROMPT.contains("cover EVERY field it names"));
        assert!(
            SYSTEM_PROMPT.contains("`options`"),
            "the model is told a dropdown's options are authoritative"
        );
        assert!(
            SYSTEM_PROMPT.contains("`rule`") && SYSTEM_PROMPT.contains("`invalid`"),
            "the model is told what the page states and what it has already refused"
        );
    }

    /// A flow may pin the browser clock, so the model's own sense of now is
    /// not the application's. Without the date in front of it, an invented
    /// start date lands in the app's past, the form refuses it, and the
    /// wizard stops moving for a reason no element carries a mark for.
    #[test]
    fn the_prompt_carries_the_date_the_application_believes_it_is() {
        let dated = user_prompt(&AuthorContext {
            today: Some("2026-08-04"),
            ..ctx()
        });
        assert!(
            dated.contains("2026-08-04") && dated.contains("not to your own sense of now"),
            "the authoring prompt states the application's own date: {dated}"
        );
        assert!(
            !user_prompt(&ctx()).contains("Today, as the application sees it"),
            "a driver that cannot tell contributes nothing rather than guessing"
        );
    }

    /// The elements say what exists; only the words say why the page refused.
    #[test]
    fn the_prompt_carries_what_the_screen_reads() {
        let spoken = user_prompt(&AuthorContext {
            page_text: Some("Please, select a price option to send the quote."),
            readings: None,
            ..ctx()
        });
        assert!(
            spoken.contains("Please, select a price option"),
            "the page's own words reach the model: {spoken}"
        );
        assert!(
            !user_prompt(&ctx()).contains("What the screen reads right now"),
            "a page that said nothing adds nothing"
        );
    }

    #[test]
    fn happy_path_grounds_to_listed_element() {
        let mut client = Scripted {
            replies: vec![r##"{"action":"type_text","target":"css:#name","text":"Ada"}"##.into()],
            calls: 0,
        };
        let action = author_step(&mut client, &ctx()).expect("authored");
        assert_eq!(
            action,
            ResolvedAction::TypeText {
                target: Target::css("#name"),
                text: "Ada".into()
            }
        );
        assert_eq!(client.calls, 1);
    }

    #[test]
    fn uia_scene_grounds_native_id_and_text_tokens() {
        let mut client = Scripted {
            replies: vec![r##"{"action":"type_text","target":"id:15","text":"hello"}"##.into()],
            calls: 0,
        };
        let action = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                app: "notepad",
                url: None,
                scene: UIA_SCENE,
                ..ctx()
            },
        )
        .expect("authored");
        assert_eq!(
            action,
            ResolvedAction::TypeText {
                target: Target::id("15"),
                text: "hello".into()
            }
        );

        let mut client = Scripted {
            replies: vec![r##"{"action":"click","target":"text:Close"}"##.into()],
            calls: 0,
        };
        let action = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                app: "notepad",
                url: None,
                scene: UIA_SCENE,
                ..ctx()
            },
        )
        .expect("authored");
        assert!(matches!(
            action,
            ResolvedAction::Press {
                ref target,
                ref label,
                ..
            } if *target == Target::text("Close") && label == "Close"
        ));
    }

    #[test]
    fn legacy_reply_and_scene_shapes_still_ground() {
        // Old-style scene (css key only) + old-style reply (target_css field,
        // bare selector): both sides of the legacy contract keep working.
        let mut client = Scripted {
            replies: vec![r##"{"action":"type_text","target_css":"#name","text":"Ada"}"##.into()],
            calls: 0,
        };
        let legacy_scene = r##"[{"css":"#name","tag":"input"}]"##;
        let action = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                scene: legacy_scene,
                ..ctx()
            },
        )
        .expect("authored");
        assert_eq!(
            action,
            ResolvedAction::TypeText {
                target: Target::css("#name"),
                text: "Ada".into()
            }
        );
    }

    #[test]
    fn invalid_json_gets_one_retry() {
        let mut client = Scripted {
            replies: vec![
                "sure! here's the JSON you asked for".into(),
                r##"```json
{"action":"click","target":"css:#greet"}
```"##
                    .into(),
            ],
            calls: 0,
        };
        let action = author_step(&mut client, &ctx()).expect("authored on retry");
        assert!(matches!(action, ResolvedAction::Press { .. }));
        assert_eq!(client.calls, 2);
    }

    #[test]
    fn invented_selectors_are_rejected() {
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"click","target":"css:#made-up"}"##.into(),
                r##"{"action":"click","target":"id:not-listed"}"##.into(),
            ],
            calls: 0,
        };
        let err = author_step(&mut client, &ctx()).expect_err("ungrounded must fail");
        assert!(err.to_string().contains("not one of the listed elements"));
        assert_eq!(client.calls, 2, "exactly one retry");
    }

    #[test]
    fn assert_on_surface_is_allowed() {
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"assert_text","target":"surface","expected":"Hello, Ada","contains":true}"##
                    .into(),
            ],
            calls: 0,
        };
        let action = author_step(&mut client, &ctx()).expect("authored");
        assert_eq!(
            action,
            ResolvedAction::AssertText {
                target: Target::Surface,
                expected: "Hello, Ada".into(),
                matcher: crate::rules::TextMatch::Contains,
                timeout_ms: crate::rules::ASSERT_TIMEOUT_MS,
            }
        );
    }

    #[test]
    fn model_authored_wait_honors_an_explicit_within_clause() {
        // Regression: the model never supplies its own timeout (see
        // `AuthoredAction` - there is no such field), so this used to always
        // ground to the short assert default regardless of what the step
        // itself asked for - silently discarding an explicit `within 60s`
        // and replacing it with 10s.
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"assert_text","target":"surface","expected":"Home","contains":true}"##
                    .into(),
            ],
            calls: 0,
        };
        let intent_ctx = AuthorContext {
            intent: "Wait until page shows Home within 60s",
            ..ctx()
        };
        let action = author_step(&mut client, &intent_ctx).expect("authored");
        assert_eq!(
            action,
            ResolvedAction::AssertText {
                target: Target::Surface,
                expected: "Home".into(),
                matcher: crate::rules::TextMatch::Contains,
                timeout_ms: 60_000,
            }
        );
    }

    #[test]
    fn model_authored_wait_until_defaults_to_the_long_timeout() {
        // No explicit `within Ns` on a `wait until` step: the model path
        // must default the same way the deterministic grammar does for the
        // identical phrasing (rules.rs's own `wait until page shows`
        // arm), not to the short plain-assert default.
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"assert_text","target":"surface","expected":"Home","contains":true}"##
                    .into(),
            ],
            calls: 0,
        };
        let intent_ctx = AuthorContext {
            intent: "Wait until page shows Home",
            ..ctx()
        };
        let action = author_step(&mut client, &intent_ctx).expect("authored");
        assert_eq!(
            action,
            ResolvedAction::AssertText {
                target: Target::Surface,
                expected: "Home".into(),
                matcher: crate::rules::TextMatch::Contains,
                timeout_ms: crate::rules::WAIT_STEP_TIMEOUT_MS,
            }
        );
    }

    #[test]
    fn legacy_body_alias_maps_to_surface() {
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"assert_text","target_css":"body","expected":"Hello, Ada"}"##.into(),
            ],
            calls: 0,
        };
        let action = author_step(&mut client, &ctx()).expect("authored");
        assert!(
            matches!(action, ResolvedAction::AssertText { ref target, .. } if *target == Target::Surface)
        );
    }

    #[test]
    fn surface_is_assert_only() {
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"click","target":"surface"}"##.into(),
                r##"{"action":"click","target":"surface"}"##.into(),
            ],
            calls: 0,
        };
        let err = author_step(&mut client, &ctx()).expect_err("surface click must fail");
        assert!(err
            .to_string()
            .contains("only a valid target for assert_text"));
    }

    #[test]
    fn prompt_lists_capture_names_without_values() {
        let captures = vec!["order_number".into(), "customer_id".into()];
        let prompt = user_prompt(&AuthorContext {
            today: None,
            page_text: None,
            readings: None,
            captures: &captures,
            ..ctx()
        });
        assert!(prompt.contains(r#"Remembered captures in scope: ["order_number","customer_id"]"#));
    }

    #[test]
    fn capture_text_grounds_to_a_listed_target() {
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"capture_text","target":"css:#greet","name":"greeting"}"##.into(),
            ],
            calls: 0,
        };
        let action = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Remember the greeting as greeting",
                ..ctx()
            },
        )
        .expect("capture authored");
        assert_eq!(
            action,
            ResolvedAction::Capture {
                target: Target::css("#greet"),
                name: "greeting".into(),
                count: false,
            }
        );
    }

    #[test]
    fn capture_text_grounds_a_scoped_scene_token_without_persisting_it() {
        let token = r#"scoped:css:div.row.propertyGrid containing "order id" > css:div.col-md-4.border:not(.bg-info)"#;
        let mut client = Scripted {
            replies: vec![format!(
                r##"{{"action":"capture_text","target":{},"name":"order_id"}}"##,
                serde_json::to_string(token).expect("token serializes")
            )],
            calls: 0,
        };
        let action = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Remember the value beside \"order id\" as the order ID",
                scene: SCOPED_SCENE,
                ..ctx()
            },
        )
        .expect("scoped capture authored");
        assert_eq!(
            action,
            ResolvedAction::Capture {
                target: Target::Scoped {
                    container: "css:div.row.propertyGrid".into(),
                    anchor: "order id".into(),
                    also: Vec::new(),
                    inner: Box::new(Target::css("div.col-md-4.border:not(.bg-info)")),
                },
                name: "order_id".into(),
                count: false,
            }
        );
    }

    #[test]
    fn human_language_primitives_ground_without_rules_in_the_input() {
        let cases = [
            (
                "Double-click task 1 to activate its editor",
                r#"{"action":"double_click","target":"css:#task-1"}"#,
                ResolvedAction::DoubleClick {
                    target: Target::css("#task-1"),
                    label: "task 1".into(),
                    dialog: None,
                },
            ),
            (
                "Drag task 1 into the todo drop area",
                r#"{"action":"drag","target":"css:#task-1","onto":"css:#todo"}"#,
                ResolvedAction::Drag {
                    target: Target::css("#task-1"),
                    label: "task 1".into(),
                    onto: Target::css("#todo"),
                    onto_label: "todo drop area".into(),
                },
            ),
            (
                "Click the right half of \"Click into my right half\"",
                r#"{"action":"click_at","target":"css:#half","x_pct":75,"y_pct":50}"#,
                ResolvedAction::ClickAt {
                    target: Target::css("#half"),
                    x_pct: 75.0,
                    y_pct: 50.0,
                },
            ),
            (
                "Remember the number of displayed table rows as the row count",
                r#"{"action":"capture_count","target":"css:#rows tr","name":"row_count"}"#,
                ResolvedAction::Capture {
                    target: Target::css("#rows tr"),
                    name: "row_count".into(),
                    count: true,
                },
            ),
            (
                "Choose WebDriver in the second dropdown",
                r#"{"action":"select_option","target":"css:#methods","text":"WebDriver"}"#,
                ResolvedAction::TypeText {
                    target: Target::css("#methods"),
                    text: "WebDriver".into(),
                },
            ),
            (
                "Select Functional, End2End, GUI, and Exploratory testing together",
                r#"{"action":"select_options","target":"css:#methods","values":["Functional testing","End2End testing","GUI testing","Exploratory testing"]}"#,
                ResolvedAction::SelectOptions {
                    target: Target::css("#methods"),
                    values: vec![
                        "Functional testing".into(),
                        "End2End testing".into(),
                        "GUI testing".into(),
                        "Exploratory testing".into(),
                    ],
                },
            ),
            (
                "Scroll the embedded challenge to 147 pixels",
                r#"{"action":"scroll","target":"framed:\"container\" > css:body","to_px":147}"#,
                ResolvedAction::Scroll {
                    target: Some(Target::Framed {
                        frame: "container".into(),
                        inner: Box::new(Target::css("body")),
                    }),
                    to: crate::rules::ScrollTo::Offset(147),
                },
            ),
            (
                "Enter Tosca in the text field inside the embedded challenge",
                r#"{"action":"type_text","target":"framed:\"container\" > css:#textfield","text":"Tosca"}"#,
                ResolvedAction::TypeText {
                    target: Target::Framed {
                        frame: "container".into(),
                        inner: Box::new(Target::css("#textfield")),
                    },
                    text: "Tosca".into(),
                },
            ),
            (
                "Move focus to the next field",
                r#"{"action":"press_key","key":"Tab"}"#,
                ResolvedAction::PressKey {
                    key: "Tab".into(),
                    modifiers: Vec::new(),
                },
            ),
        ];

        for (intent, reply, expected) in cases {
            assert!(
                !intent.contains("rules:") && !intent.contains("css:") && !intent.contains("id:"),
                "the human input must stay free of authoring syntax"
            );
            let mut client = Scripted {
                replies: vec![reply.into()],
                calls: 0,
            };
            let action = author_step(
                &mut client,
                &AuthorContext {
                    today: None,
                    page_text: None,
                    readings: None,
                    intent,
                    scene: HUMAN_PRIMITIVE_SCENE,
                    ..ctx()
                },
            )
            .unwrap_or_else(|error| panic!("{intent}: {error}"));
            assert_eq!(action, expected, "{intent}");
        }
    }

    /// A model writes a chord the way a person says it — `Alt+F4` — and the
    /// whole string used to go to the driver as one key name, so SAP refused
    /// "no virtual key for 'Alt+F4'" and the UIA driver had no code for it.
    /// A `Press Alt+F4` spec step split it correctly; the model's own
    /// `press_key` now goes through the same chord grammar.
    #[test]
    fn a_model_authored_key_chord_is_split_into_key_and_modifiers() {
        use flowproof_trace::format::KeyModifier;

        let cases = [
            (
                r#"{"action":"press_key","key":"Alt+F4"}"#,
                ResolvedAction::PressKey {
                    key: "F4".into(),
                    modifiers: vec![KeyModifier::Alt],
                },
            ),
            (
                r#"{"action":"press_key","key":"ctrl+shift+f2"}"#,
                ResolvedAction::PressKey {
                    key: "F2".into(),
                    modifiers: vec![KeyModifier::Ctrl, KeyModifier::Shift],
                },
            ),
            // A bare key is canonicalised and keeps no modifiers.
            (
                r#"{"action":"press_key","key":"tab"}"#,
                ResolvedAction::PressKey {
                    key: "Tab".into(),
                    modifiers: Vec::new(),
                },
            ),
        ];
        for (reply, expected) in cases {
            let mut client = Scripted {
                replies: vec![reply.into()],
                calls: 0,
            };
            let action = author_step(
                &mut client,
                &AuthorContext {
                    today: None,
                    page_text: None,
                    readings: None,
                    intent: "Close the window",
                    scene: HUMAN_PRIMITIVE_SCENE,
                    ..ctx()
                },
            )
            .unwrap_or_else(|error| panic!("{reply}: {error}"));
            assert_eq!(action, expected, "{reply}");
        }
    }

    #[test]
    fn collection_scroll_is_rejected_and_reauthored_as_reveal_cell() {
        let mut client = Scripted {
            replies: vec![
                r#"{"action":"scroll","target":"css:#rows tr","to_px":0}"#.into(),
                r#"{"action":"scroll_into_view","target":"css:#task-1"}"#.into(),
            ],
            calls: 0,
        };
        let result = author_step(
            &mut client,
            &AuthorContext {
                intent: "Bring the first task into view",
                scene: HUMAN_PRIMITIVE_SCENE,
                ..ctx()
            },
        )
        .expect("collection rejection should reauthor an individual target");
        assert_eq!(client.calls, 2);
        assert_eq!(
            result,
            ResolvedAction::Scroll {
                target: Some(Target::css("#task-1")),
                to: crate::rules::ScrollTo::IntoView,
            }
        );
    }

    #[test]
    fn rule_step_covers_grounded_actions_outside_the_small_json_vocabulary() {
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"rule_step","step":"Clear the \"css:#name\" field"}"##.into(),
            ],
            calls: 0,
        };
        let action = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Empty the name field",
                ..ctx()
            },
        )
        .expect("grounded deterministic action authored");
        assert_eq!(
            action,
            ResolvedAction::Clear {
                target: Target::css("#name")
            }
        );
    }

    /// A pixels-only scene lists nothing but `text:` tokens, so a rule_step
    /// copying one into quotes is the ONLY way a vision clear/check/select
    /// is ever authored. Found running Cypress's kitchensink under
    /// `app: vision`: `Clear the "text:fake@email.com" field` was rejected
    /// although that exact token was listed, because the quoted label kept
    /// its `text:` prefix and resolved to `Text("text:fake@email.com")`.
    #[test]
    fn rule_step_grounds_a_quoted_text_token_from_a_vision_scene() {
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"rule_step","step":"Clear the \"text:fake@email.com\" field"}"##
                    .into(),
            ],
            calls: 0,
        };
        let action = author_step(
            &mut client,
            &AuthorContext {
                app: "vision",
                url: None,
                intent: "Clear the email field",
                scene: r#"[{"target":"text:Email address","text":"Email address","rect":[1086,426,90,18]},{"target":"text:fake@email.com","text":"fake@email.com","rect":[1098,459,110,18]}]"#,
                ..ctx()
            },
        )
        .expect("a listed text token grounds");
        assert_eq!(
            action,
            ResolvedAction::Clear {
                target: Target::text("fake@email.com")
            }
        );
    }

    #[test]
    fn rule_step_rejects_an_invented_selector() {
        let reply = r##"{"action":"rule_step","step":"Clear the \"css:#invented\" field"}"##;
        let mut client = Scripted {
            replies: vec![reply.into(), reply.into()],
            calls: 0,
        };
        let err = author_step(&mut client, &ctx()).expect_err("invented target must fail");
        assert!(err
            .to_string()
            .contains("not one of the listed scene targets"));
    }

    /// The `evals/fiori/dev/medium-05-search-retry-after-no-match.flow.yaml`
    /// finding: a rule_step naming an iframe-scoped element failed because
    /// the model's authored step lost the frame scope, resolving to a bare
    /// `Text("Material")` that the flat top-level scene never lists. The
    /// system prompt's own generic advice ("copy listed target tokens into
    /// quoted targets") cannot be followed correctly for a compound
    /// `framed:"<frame>" > <inner>` token either - its embedded quote marks
    /// cannot be nested inside rule_step's own `"..."` quoting
    /// (`quoted_label` finds the FIRST `"`, not a balanced one), so pasting
    /// it verbatim silently mis-parses instead of failing loudly. This
    /// proves the correct, already-working escape hatch end to end:
    /// `scope.inner` in quotes plus an explicit `in the iframe "<frame>"`
    /// clause resolves to the properly framed target the scene actually
    /// offers, using the exact iframe-scoped fixture already in
    /// HUMAN_PRIMITIVE_SCENE.
    #[test]
    fn rule_step_grounds_a_framed_target_via_the_scope_clause_not_the_raw_token() {
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"rule_step","step":"Clear the \"css:#textfield\" field in the iframe \"container\""}"##
                    .into(),
            ],
            calls: 0,
        };
        let action = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Empty the text field inside the frame",
                scene: HUMAN_PRIMITIVE_SCENE,
                ..ctx()
            },
        )
        .expect("the scope clause resolves to a listed, correctly framed target");
        assert_eq!(
            action,
            ResolvedAction::Clear {
                target: Target::Framed {
                    frame: "container".into(),
                    inner: Box::new(Target::css("#textfield")),
                }
            }
        );
    }

    /// The failure mode this whole finding is about: pasting the scene's own
    /// compound `framed:"..."` token verbatim into rule_step's quotes, per a
    /// literal (but, for this one token shape, unfollowable) reading of the
    /// generic "copy listed target tokens" advice. `quoted_label` finds the
    /// FIRST `"` - inside `framed:`'s own embedded quote, not a balanced
    /// one - so the label comes out as just `framed:` and everything after
    /// is leftover garbage that cannot match any known step shape. This must
    /// fail loudly and cleanly (a grammar parse error), not silently
    /// misresolve to whatever `framed:` alone would mean.
    #[test]
    fn rule_step_rejects_a_raw_framed_token_pasted_into_quotes() {
        let reply = r##"{"action":"rule_step","step":"Clear the \"framed:\\\"container\\\" > css:#textfield\" field"}"##;
        let mut client = Scripted {
            replies: vec![reply.into(), reply.into()],
            calls: 0,
        };
        let err = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Empty the text field inside the frame",
                scene: HUMAN_PRIMITIVE_SCENE,
                ..ctx()
            },
        )
        .expect_err("a raw compound token pasted into quotes must not silently resolve");
        assert!(
            err.to_string()
                .contains("expected 'Clear the [2nd ]\"<label>\" field' or 'Clear the <id> field'"),
            "{err}"
        );
    }

    #[test]
    fn rule_step_allows_a_valid_targetless_action_on_an_empty_scene() {
        let mut client = Scripted {
            replies: vec![r##"{"action":"rule_step","step":"Go to /settings"}"##.into()],
            calls: 0,
        };
        let action = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Open settings",
                scene: "[]",
                ..ctx()
            },
        )
        .expect("navigation needs no element target");
        assert_eq!(
            action,
            ResolvedAction::Navigate {
                path: "/settings".into()
            }
        );
    }

    #[test]
    fn sap_transaction_intent_can_ground_to_deterministic_navigation() {
        let mut client = Scripted {
            replies: vec![r##"{"action":"rule_step","step":"Go to /nVA01"}"##.into()],
            calls: 0,
        };
        let action = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                flow_name: "Create an order",
                app: "sap",
                url: None,
                prior_steps: &[],
                intent: "Open transaction VA01 to create a sales order",
                scene: "[]",
                captures: &[],
            },
        )
        .expect("SAP transaction intent needs no element selector");
        assert_eq!(
            action,
            ResolvedAction::Navigate {
                path: "/nVA01".into()
            }
        );
    }

    #[test]
    fn capture_text_rejects_unsafe_names() {
        let reply = r##"{"action":"capture_text","target":"css:#greet","name":"Order Number"}"##;
        let mut client = Scripted {
            replies: vec![reply.into(), reply.into()],
            calls: 0,
        };
        let err = author_step(&mut client, &ctx()).expect_err("unsafe name must fail");
        assert!(err.to_string().contains("[a-z][a-z0-9_]*"));
        assert_eq!(client.calls, 2, "ordinary schema rejection gets one retry");
    }

    #[test]
    fn type_captured_emits_the_existing_reference() {
        let captures = vec!["order_number".into()];
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"type_captured","target":"css:#name","capture":"order_number"}"##
                    .into(),
            ],
            calls: 0,
        };
        let action = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Enter it in the name field",
                captures: &captures,
                ..ctx()
            },
        )
        .expect("single capture makes the pronoun unambiguous");
        assert_eq!(
            action,
            ResolvedAction::TypeText {
                target: Target::css("#name"),
                text: "${captured.order_number}".into(),
            }
        );
    }

    #[test]
    fn ordinary_type_text_remains_literal_when_captures_exist() {
        let captures = vec!["order_number".into()];
        let mut client = Scripted {
            replies: vec![r##"{"action":"type_text","target":"css:#name","text":"it"}"##.into()],
            calls: 0,
        };
        let action = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Type the literal word it in the name field",
                captures: &captures,
                ..ctx()
            },
        )
        .expect("literal authored");
        assert!(matches!(
            action,
            ResolvedAction::TypeText { ref text, .. } if text == "it"
        ));
    }

    #[test]
    fn type_text_cannot_smuggle_a_capture_reference_past_ambiguity_checks() {
        let captures = vec!["customer_id".into(), "order_number".into()];
        let reply =
            r##"{"action":"type_text","target":"css:#name","text":"${captured.order_number}"}"##;
        let mut client = Scripted {
            replies: vec![reply.into(), reply.into()],
            calls: 0,
        };
        let err = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Enter it in the name field",
                captures: &captures,
                ..ctx()
            },
        )
        .expect_err("capture references must use the guarded action");
        assert!(err.to_string().contains("use type_captured"));
    }

    #[test]
    fn an_existing_capture_name_cannot_be_silently_overwritten() {
        let captures = vec!["order_number".into()];
        let reply = r##"{"action":"capture_text","target":"css:#greet","name":"order_number"}"##;
        let mut client = Scripted {
            replies: vec![reply.into(), reply.into()],
            calls: 0,
        };
        let err = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Remember the customer number",
                captures: &captures,
                ..ctx()
            },
        )
        .expect_err("model-authored captures need distinct names");
        assert!(err.to_string().contains("already in scope"));
    }

    #[test]
    fn an_unnamed_reference_with_multiple_captures_is_structured_ambiguity() {
        let captures = vec!["customer_id".into(), "order_number".into()];
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"type_captured","target":"css:#name","capture":"order_number"}"##
                    .into(),
            ],
            calls: 0,
        };
        let err = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Enter it in the name field",
                captures: &captures,
                ..ctx()
            },
        )
        .expect_err("the model may not guess which capture 'it' means");
        let reason = match err {
            AgentError::Authoring { reason, .. } => reason,
            other => panic!("unexpected error: {other}"),
        };
        let ambiguity: CaptureAmbiguity =
            serde_json::from_str(&reason).expect("machine-readable ambiguity");
        assert_eq!(ambiguity.kind, CAPTURE_AMBIGUITY_KIND);
        assert_eq!(ambiguity.reference, "Enter it in the name field");
        assert_eq!(ambiguity.candidates, vec!["customer_id", "order_number"]);
        assert_eq!(
            client.calls, 1,
            "ambiguity stops instead of retrying into a guess"
        );
    }

    #[test]
    fn destination_words_do_not_disambiguate_a_pronoun() {
        let captures = vec!["name".into(), "order_number".into()];
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"type_captured","target":"css:#name","capture":"name"}"##.into(),
            ],
            calls: 0,
        };
        let err = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Enter it in the name field",
                captures: &captures,
                ..ctx()
            },
        )
        .expect_err("the destination name must not choose the capture");
        let AgentError::Authoring { reason, .. } = err else {
            panic!("expected authoring ambiguity")
        };
        let ambiguity: CaptureAmbiguity = serde_json::from_str(&reason).expect("structured");
        assert_eq!(ambiguity.candidates, vec!["name", "order_number"]);
    }

    #[test]
    fn bare_pronouns_do_not_disambiguate_from_destination_words() {
        for pronoun in ["that", "this", "them"] {
            let mut client = Scripted {
                replies: vec![
                    r##"{"action":"type_captured","target":"css:#name","capture":"name"}"##
                        .to_string(),
                ],
                calls: 0,
            };
            let captures = vec!["name".into(), "order_number".into()];
            let error = author_step(
                &mut client,
                &AuthorContext {
                    today: None,
                    page_text: None,
                    readings: None,
                    flow_name: "f",
                    app: "web",
                    url: None,
                    prior_steps: &[],
                    intent: &format!("Enter {pronoun} in the name field"),
                    scene: r##"[{"target":"css:#name"}]"##,
                    captures: &captures,
                },
            )
            .expect_err("a bare pronoun with multiple captures must be ambiguous");
            assert!(error.to_string().contains(CAPTURE_AMBIGUITY_KIND));
        }
    }

    #[test]
    fn rule_step_rejects_targetless_typing() {
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"rule_step","step":"Type Alice"}"##.into(),
                r##"{"action":"rule_step","step":"Type Alice"}"##.into(),
            ],
            calls: 0,
        };
        let error = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                flow_name: "f",
                app: "web",
                url: None,
                prior_steps: &[],
                intent: "Enter Alice in the email field",
                scene: r##"[{"target":"css:#email"}]"##,
                captures: &[],
            },
        )
        .expect_err("model-authored typing must name a grounded target");
        assert!(error.to_string().contains("targetless typing"));
    }

    #[test]
    fn rule_step_can_expand_one_intent_into_multiple_grounded_actions() {
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"rule_step","step":"Replace the \"css:#name\" field with Ada"}"##
                    .into(),
            ],
            calls: 0,
        };
        let actions = author_steps(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                flow_name: "f",
                app: "web",
                url: None,
                prior_steps: &[],
                intent: "Put Ada in the name field, replacing what is there",
                scene: r##"[{"target":"css:#name","actionable":true}]"##,
                captures: &[],
            },
        )
        .expect("the deterministic expansion remains grounded");
        assert_eq!(actions.len(), 2);
        assert!(matches!(actions[0], ResolvedAction::Clear { .. }));
        assert!(matches!(actions[1], ResolvedAction::TypeText { .. }));
    }

    #[test]
    fn model_controlled_ambiguity_text_is_ignored() {
        let captures = vec!["customer_id".into(), "order_number".into()];
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"capture_ambiguity","reference":"SECRET-ON-SCREEN","candidates":["customer_id","order_number"]}"##.into(),
            ],
            calls: 0,
        };
        let err = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Enter it in the confirmation field",
                captures: &captures,
                ..ctx()
            },
        )
        .expect_err("model-declared ambiguity stops");
        let AgentError::Authoring { reason, .. } = err else {
            panic!("expected authoring ambiguity")
        };
        let ambiguity: CaptureAmbiguity = serde_json::from_str(&reason).expect("structured");
        assert_eq!(ambiguity.reference, "Enter it in the confirmation field");
        assert!(!reason.contains("SECRET-ON-SCREEN"));
    }

    #[test]
    fn an_explicit_capture_name_disambiguates_multiple_captures() {
        let captures = vec!["customer_id".into(), "order_number".into()];
        let mut client = Scripted {
            replies: vec![
                r##"{"action":"type_captured","target":"css:#name","capture":"order_number"}"##
                    .into(),
            ],
            calls: 0,
        };
        let action = author_step(
            &mut client,
            &AuthorContext {
                today: None,
                page_text: None,
                readings: None,
                intent: "Enter the order number in the name field",
                captures: &captures,
                ..ctx()
            },
        )
        .expect("the named capture is unambiguous");
        assert!(matches!(
            action,
            ResolvedAction::TypeText { ref text, .. } if text == "${captured.order_number}"
        ));
    }
}
