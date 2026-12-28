//! Unit tests for `src/author/remainder.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test.

use super::*;
use crate::author::tests::*;

#[test]
fn only_a_lone_step_complete_action_means_the_step_is_done() {
    assert!(is_step_complete(r##"{"action":"step_complete"}"##));
    assert!(is_step_complete(r##"[{"action":"step_complete"}]"##));
    assert!(!is_step_complete("not json"));
    assert!(!is_step_complete("7"));
}

/// The error `author_remainder` gives for `replies` with `captures` in scope.
fn remainder_error(replies: &[&str], captures: &[String]) -> (String, usize) {
    let mut client = Scripted {
        replies: replies.iter().map(|reply| reply.to_string()).collect(),
        calls: 0,
    };
    let progress = StepProgress {
        executed: &[],
        refusal: "",
        page_text: "",
    };
    let result = author_remainder(&mut client, &AuthorContext { captures, ..ctx() }, &progress);
    match result {
        Ok(_) => panic!("the remainder must be refused"),
        Err(err) => (err.to_string(), client.calls),
    }
}

/// Continuing a step gets one correction, like starting one: the second
/// refusal is the error.
#[test]
fn continuing_a_step_gives_up_after_one_correction() {
    let teleport = r##"{"action":"teleport","target":"css:#greet"}"##;
    let (message, calls) = remainder_error(&[teleport, teleport], &[]);
    assert!(message.contains("unknown action 'teleport'"), "{message}");
    assert_eq!(calls, 2);
}

/// An ambiguity only the person can settle is not retried.
#[test]
fn continuing_a_step_stops_at_an_ambiguous_capture() {
    let captures = vec!["customer_id".to_string(), "order_number".to_string()];
    let (message, calls) = remainder_error(&[r##"{"action":"capture_ambiguity"}"##], &captures);
    assert!(message.contains("customer_id"), "{message}");
    assert!(message.contains("order_number"), "{message}");
    assert_eq!(calls, 1);
}
