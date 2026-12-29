//! Helpers shared by the unit tests in `tests/unit/author/`: a scripted model,
//! a small scene and a ready-made context. Compiled as the `tests` module of
//! `src/author.rs` (see the `#[path]` there); each file under `author/` has its
//! own tests beside it and reaches these through `crate::author::tests`.

use super::*;

pub(super) struct Scripted {
    pub(super) replies: Vec<String>,
    pub(super) calls: usize,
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

pub(super) const SCENE: &str = r##"[
        {"target":"css:#name","css":"#name","tag":"input","label":"Your name"},
        {"target":"css:#greet","css":"#greet","tag":"button","text":"Greet"}
    ]"##;

pub(super) fn ctx<'a>() -> AuthorContext<'a> {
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

pub(super) fn readings<'a>(before: &'a str, now: &'a str) -> ScreenReadings<'a> {
    ScreenReadings {
        before_previous: before,
        now,
        first_step: false,
    }
}
