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

mod prompt;
use prompt::*;
mod data_policy;
pub use data_policy::*;
mod captures;
pub use captures::*;
mod scene;
pub(crate) use scene::*;
mod ground;
pub(crate) use ground::*;
mod remainder;
pub use remainder::*;
mod steps;
pub use steps::*;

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

// These tests live in `tests/unit/author.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/author.rs"]
mod tests;
