//! What an earlier, failed recording left behind about the step it stopped
//! at, handed to the model when that step is worked on again.
//!
//! A recording that stops is run again with `record --resume`. The steps
//! that passed are replayed, but the step it stopped at used to be authored
//! as if nobody had seen it before: the model repeated the attempt that had
//! just failed. [`StepGuidance`] carries what was tried, and what the person
//! recording says about it, into that step's prompts.

use crate::llm::{ImagePart, ModelClient};
use crate::AgentError;

/// The most earlier attempts a prompt lists; the latest ones are kept.
const MAX_EARLIER: usize = 8;

/// What is known about one step from an earlier recording that stopped at it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepGuidance {
    /// The step's wording in the flow file. Guidance applies to a step with
    /// exactly this wording; a flow with the same step twice gets it on both,
    /// which costs a few prompt lines and nothing else.
    pub intent: String,
    /// What was tried at this step and did not work, oldest first.
    pub earlier: Vec<String>,
    /// What the person recording says about the step, in their words.
    pub note: Option<String>,
}

impl StepGuidance {
    /// The text added to the authoring prompts of the step worded `intent`,
    /// or `None` for any other step.
    pub fn for_step(&self, intent: &str) -> Option<String> {
        (self.intent == intent).then(|| self.authoring_block())
    }

    /// The text added to the repair prompt for a failure at `intent`: the
    /// note alone, since repair is given the earlier attempts as its own
    /// list. `None` for any other step, or without a note.
    pub fn for_repair(&self, intent: &str) -> Option<String> {
        if self.intent != intent {
            return None;
        }
        self.note.as_deref().map(note_block)
    }

    fn authoring_block(&self) -> String {
        let mut block = String::new();
        if !self.earlier.is_empty() {
            block.push_str(
                "\n\nAn earlier recording of this flow stopped at this step. What was tried \
                 then and did not work, oldest first:",
            );
            let from = self.earlier.len().saturating_sub(MAX_EARLIER);
            for tried in &self.earlier[from..] {
                block.push_str("\n- ");
                block.push_str(&one_line(tried));
            }
            block.push_str("\nDo not repeat an attempt that is listed here.");
        }
        if let Some(note) = &self.note {
            block.push_str(&note_block(note));
        }
        block
    }
}

/// The person's note, framed as evidence about the app. It never licenses a
/// weaker check: what a step has to do, and what a check has to find, stay
/// what the flow says.
fn note_block(note: &str) -> String {
    format!(
        "\n\nThe person recording this flow watched the earlier attempt and says:\n\"{}\"\n\
         Treat that as information about the application and its screen, to find the right \
         element or the right text. It does not change what this step has to do, and it does \
         not change what a check has to find: never author a weaker check because of it.",
        note.trim()
    )
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A client that adds a step's guidance to every prompt it sends: all the
/// model calls of one step (the first answer, a rejected reply's retry, the
/// rest of a step after the screen changed) go through it, so none of them
/// starts from nothing. Without guidance it passes everything through.
pub struct Guided<'a, C: ModelClient> {
    inner: &'a mut C,
    block: Option<String>,
}

impl<'a, C: ModelClient> Guided<'a, C> {
    pub fn new(inner: &'a mut C, block: Option<String>) -> Self {
        Self { inner, block }
    }

    fn with_block(&self, user: &str) -> String {
        match &self.block {
            Some(block) => format!("{user}{block}"),
            None => user.to_string(),
        }
    }
}

impl<C: ModelClient> ModelClient for Guided<'_, C> {
    fn complete(&mut self, system: &str, user: &str) -> Result<String, AgentError> {
        let user = self.with_block(user);
        self.inner.complete(system, &user)
    }

    fn complete_with_image(
        &mut self,
        system: &str,
        user: &str,
        png: &[u8],
    ) -> Result<String, AgentError> {
        let user = self.with_block(user);
        self.inner.complete_with_image(system, &user, png)
    }

    fn complete_with_images(
        &mut self,
        system: &str,
        user: &str,
        images: &[ImagePart],
    ) -> Result<String, AgentError> {
        let user = self.with_block(user);
        self.inner.complete_with_images(system, &user, images)
    }

    fn identity(&self) -> (String, String) {
        self.inner.identity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keeps the prompts it is sent.
    #[derive(Default)]
    struct Listening {
        users: Vec<String>,
    }

    impl ModelClient for Listening {
        fn complete(&mut self, _system: &str, user: &str) -> Result<String, AgentError> {
            self.users.push(user.to_string());
            Ok("[]".into())
        }
        fn identity(&self) -> (String, String) {
            ("test".into(), "listening".into())
        }
    }

    fn guidance() -> StepGuidance {
        StepGuidance {
            intent: "Verify success message".into(),
            earlier: vec![
                "Looked for the text\n \"Success\". Not on the page.".into(),
                "Waited 120s for it.".into(),
            ],
            note: Some("  It is the green banner at the top.  ".into()),
        }
    }

    #[test]
    fn only_the_step_it_is_about_gets_the_guidance() {
        let g = guidance();
        assert!(g.for_step("Press Submit").is_none());
        assert!(g.for_repair("Press Submit").is_none());
        let block = g
            .for_step("Verify success message")
            .expect("the stuck step");
        assert!(block.contains("- Looked for the text \"Success\". Not on the page."));
        assert!(block.contains("- Waited 120s for it."));
        assert!(block.contains("\"It is the green banner at the top.\""));
        assert!(block.contains("never author a weaker check"));
    }

    #[test]
    fn earlier_attempts_alone_are_guidance_too() {
        let g = StepGuidance {
            note: None,
            ..guidance()
        };
        let block = g
            .for_step("Verify success message")
            .expect("the stuck step");
        assert!(block.contains("did not work"));
        assert!(!block.contains("The person recording"));
        // Repair has its own list of attempts, so without a note it gets nothing.
        assert!(g.for_repair("Verify success message").is_none());
    }

    #[test]
    fn repair_is_given_the_note_without_the_attempts() {
        let block = guidance()
            .for_repair("Verify success message")
            .expect("the stuck step");
        assert!(block.contains("green banner"));
        assert!(!block.contains("Waited 120s"));
    }

    #[test]
    fn a_long_history_keeps_its_latest_attempts() {
        let g = StepGuidance {
            intent: "x".into(),
            earlier: (1..=12).map(|n| format!("attempt {n}")).collect(),
            note: None,
        };
        let block = g.for_step("x").expect("the stuck step");
        assert!(!block.contains("- attempt 4\n"));
        assert!(block.contains("- attempt 5\n"));
        assert!(block.contains("- attempt 12\n"));
    }

    #[test]
    fn a_guided_client_adds_the_block_to_every_prompt() {
        let mut model = Listening::default();
        let mut guided = Guided::new(&mut model, Some("\n\nNOTE".into()));
        guided.complete("s", "first").expect("answers");
        guided
            .complete_with_image("s", "second", &[])
            .expect("answers");
        assert_eq!(guided.identity().1, "listening");
        assert_eq!(model.users, ["first\n\nNOTE", "second\n\nNOTE"]);
    }

    #[test]
    fn a_client_without_guidance_sends_the_prompt_as_it_is() {
        let mut model = Listening::default();
        Guided::new(&mut model, None)
            .complete("s", "plain")
            .expect("answers");
        assert_eq!(model.users, ["plain"]);
    }
}
