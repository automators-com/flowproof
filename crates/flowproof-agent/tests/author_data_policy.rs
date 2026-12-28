//! What authoring does when the person has not agreed to made-up data.
//!
//! The data policy is one setting for the whole process, so these tests are
//! their own test target: switching it here cannot change what the unit
//! tests in `tests/unit/author.rs` see. Within this file the tests take
//! turns, each restoring the policy it found.

use flowproof_agent::author::{
    author_remainder, author_steps, readable_reason, set_data_policy, AuthorContext, DataPolicy,
    StepProgress,
};
use flowproof_agent::{AgentError, ModelClient};

static POLICY_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Holds the policy to "ask first" until dropped, then puts back what was
/// there before.
struct AskFirst {
    previous: Option<DataPolicy>,
    _turn: std::sync::MutexGuard<'static, ()>,
}

impl AskFirst {
    fn new() -> Self {
        let turn = POLICY_TURN.lock().unwrap_or_else(|p| p.into_inner());
        let previous = set_data_policy(DataPolicy {
            variables: Vec::new(),
            invent: false,
        });
        Self {
            previous: Some(previous),
            _turn: turn,
        }
    }
}

impl Drop for AskFirst {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            set_data_policy(previous);
        }
    }
}

struct Scripted {
    replies: Vec<String>,
    calls: usize,
}

impl Scripted {
    fn new(replies: &[&str]) -> Self {
        Self {
            replies: replies.iter().map(|reply| reply.to_string()).collect(),
            calls: 0,
        }
    }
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

const SCENE: &str = r##"[
        {"target":"css:#name","css":"#name","tag":"input","label":"Your name"},
        {"target":"css:#greet","css":"#greet","tag":"button","text":"Greet"}
    ]"##;

/// A step that names a field but gives no value for it.
fn ctx<'a>() -> AuthorContext<'a> {
    AuthorContext {
        today: None,
        page_text: None,
        readings: None,
        flow_name: "Greet",
        app: "web",
        url: Some("file:///greeter.html"),
        prior_steps: &[],
        intent: "Fill in the name field",
        scene: SCENE,
        captures: &[],
    }
}

const MISSING: &str = r##"{"action":"data_not_supplied","fields":["Your name"]}"##;
const MADE_UP: &str = r##"{"action":"type_text","target":"css:#name","text":"Grace"}"##;
const MADE_UP_BY_RULE: &str =
    r##"{"action":"rule_step","step":"Replace the \"css:#name\" field with Grace"}"##;

/// The reason authoring stopped, in the words a person reads.
fn stopped(result: Result<impl Sized, AgentError>) -> String {
    match result {
        Ok(_) => panic!("authoring must stop for the missing data"),
        Err(AgentError::Authoring { reason, .. }) => readable_reason(&reason),
        Err(other) => panic!("expected an authoring error, got {other}"),
    }
}

fn progress<'a>() -> StepProgress<'a> {
    StepProgress {
        executed: &[],
        refusal: "",
        page_text: "",
    }
}

/// The model says what is missing: the step stops there with the question
/// for the person, and the model is not asked again.
#[test]
fn a_model_that_reports_missing_data_stops_the_step() {
    let _policy = AskFirst::new();
    let mut client = Scripted::new(&[MISSING]);
    let message = stopped(author_steps(&mut client, &ctx()));
    assert!(
        message.contains("this step needs data that nothing supplies: Your name"),
        "{message}"
    );
    assert_eq!(client.calls, 1);
}

/// The model types a value the step does not give: it is challenged once,
/// and a second made-up value stops the step naming the field.
#[test]
fn a_made_up_value_is_challenged_once_and_then_stops_the_step() {
    let _policy = AskFirst::new();
    let mut client = Scripted::new(&[MADE_UP, MADE_UP]);
    let message = stopped(author_steps(&mut client, &ctx()));
    assert!(
        message.contains("this step needs data that nothing supplies: Your name"),
        "{message}"
    );
    assert_eq!(client.calls, 2);
}

/// A rule step is held to the same rule as a typed action.
#[test]
fn a_value_made_up_through_a_rule_step_is_refused_too() {
    let _policy = AskFirst::new();
    let mut client = Scripted::new(&[MADE_UP_BY_RULE, MADE_UP_BY_RULE]);
    let message = stopped(author_steps(&mut client, &ctx()));
    assert!(
        message.contains("this step needs data that nothing supplies"),
        "{message}"
    );
    assert_eq!(client.calls, 2);
}

/// Continuing a step that is partway done follows the same two rules.
#[test]
fn continuing_a_step_stops_for_missing_or_made_up_data() {
    let _policy = AskFirst::new();

    let mut client = Scripted::new(&[MISSING]);
    let message = stopped(author_remainder(&mut client, &ctx(), &progress()));
    assert!(
        message.contains("this step needs data that nothing supplies: Your name"),
        "{message}"
    );
    assert_eq!(client.calls, 1);

    let mut client = Scripted::new(&[MADE_UP, MADE_UP]);
    let message = stopped(author_remainder(&mut client, &ctx(), &progress()));
    assert!(
        message.contains("this step needs data that nothing supplies: Your name"),
        "{message}"
    );
    assert_eq!(client.calls, 2);
}
