//! Unit tests for `src/web/scene.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use std::cell::RefCell;

fn sample(ready: bool, targets: &[&str]) -> super::SceneSample {
    super::SceneSample {
        ready,
        entries: targets
            .iter()
            .map(|target| serde_json::json!({ "target": target, "actionable": true }))
            .collect(),
    }
}

fn targets_of(entries: &[serde_json::Value]) -> Vec<String> {
    super::scene_shape(entries)
        .into_iter()
        .map(str::to_string)
        .collect()
}

/// The Tricentis failure this exists to prevent. `#get_truck` navigates to
/// a page that renders every vehicle form and hides the irrelevant ones in
/// script. Read too early, the inventory is the union — a motorcycle
/// `#model` beside the truck's `#payload` — and a model that grounds on
/// `#model` is then blamed for choosing a control that was genuinely
/// listed. The scene must be the settled form, not the union.
#[test]
fn union_of_forms_mid_transition_is_never_returned() {
    let readings = RefCell::new(vec![
        sample(false, &["css:#make", "css:#model", "css:#payload"]),
        sample(true, &["css:#make", "css:#model", "css:#payload"]),
        sample(true, &["css:#make", "css:#payload"]),
        sample(true, &["css:#make", "css:#payload"]),
    ]);
    let mut pauses = 0;
    let entries = super::settled_scene(
        || Ok(readings.borrow_mut().remove(0)),
        || pauses += 1,
        || true,
        20,
        20,
    )
    .expect("settles");
    assert_eq!(targets_of(&entries), vec!["css:#make", "css:#payload"]);
}

/// Two readings that agree while the document is still loading prove
/// nothing — that is exactly the window in which the pre-script union
/// looks stable.
#[test]
fn agreement_before_load_completes_does_not_count_as_settled() {
    let readings = RefCell::new(vec![
        sample(false, &["css:#model"]),
        sample(false, &["css:#model"]),
        sample(true, &["css:#payload"]),
        sample(true, &["css:#payload"]),
    ]);
    let entries = super::settled_scene(
        || Ok(readings.borrow_mut().remove(0)),
        || {},
        || true,
        20,
        20,
    )
    .expect("settles");
    assert_eq!(targets_of(&entries), vec!["css:#payload"]);
}

/// H2's actual fix: a page whose SHAPE already agrees (a static tile
/// grid, say) must NOT be treated as settled while a request is still in
/// flight - the request is what a growing table's rows, or a launchpad's
/// tiles, are waiting on. Before `network_idle` existed, this returned
/// after the first two readings (identical shape, both `ready`); now it
/// must keep polling through every busy round and only return once
/// `network_idle` reports true.
#[test]
fn a_pending_request_is_not_settled_even_when_the_shape_already_agrees() {
    let round = std::cell::Cell::new(0usize);
    let mut pauses = 0;
    // Busy for the first 4 readings (rounds 0-3 inclusive of the initial
    // sample), idle from the 5th on - same shape throughout, so shape
    // agreement was never the obstacle.
    let entries = super::settled_scene(
        || {
            let n = round.get();
            round.set(n + 1);
            Ok(super::SceneSample {
                ready: true,
                entries: vec![serde_json::json!({"target": "css:#row"})],
            })
        },
        || pauses += 1,
        || round.get() > 4,
        2,
        20,
    )
    .expect("settles once idle");
    assert_eq!(targets_of(&entries), vec!["css:#row"]);
    assert!(
        pauses > 2,
        "must keep polling past the quiet-page bound while a request is in flight, \
             got only {pauses} pauses"
    );
}

/// The other half of the same fix: busy forever still gives up, bounded
/// by `busy_rounds` rather than hanging indefinitely on a page whose
/// network truly never quiets (a live websocket, a polling widget).
#[test]
fn a_request_that_never_finishes_is_still_bounded() {
    let mut pauses = 0;
    let entries = super::settled_scene(
        || {
            Ok(super::SceneSample {
                ready: true,
                entries: vec![serde_json::json!({"target": "css:#row"})],
            })
        },
        || pauses += 1,
        || false,
        2,
        5,
    )
    .expect("gives up cleanly");
    assert_eq!(
        pauses, 5,
        "bounded by busy_rounds, not left to hang forever"
    );
    assert_eq!(targets_of(&entries), vec!["css:#row"]);
}

/// A page that never goes quiet must still yield a scene. Recording it is
/// better than hanging on a carousel that will rotate forever.
#[test]
fn a_page_that_never_settles_returns_its_newest_reading_within_the_bound() {
    let round = std::cell::Cell::new(0usize);
    let mut pauses = 0;
    let entries = super::settled_scene(
        || {
            let n = round.get();
            round.set(n + 1);
            // A carousel: one slide's target replaced on every reading, so
            // no two consecutive shapes ever agree.
            Ok(super::SceneSample {
                ready: true,
                entries: vec![
                    serde_json::json!({"target": "css:#make"}),
                    serde_json::json!({"target": format!("css:#slide{n}")}),
                ],
            })
        },
        || pauses += 1,
        || true,
        3,
        3,
    )
    .expect("gives up cleanly");
    assert_eq!(pauses, 3, "bounded by the round count, not by the page");
    assert_eq!(targets_of(&entries), vec!["css:#make", "css:#slide3"]);
}

/// Text and values churn on a live page without changing which elements
/// exist. Waiting for those to hold still would wait forever, so the
/// shape deliberately ignores them.
#[test]
fn churning_text_does_not_prevent_settling() {
    let readings = RefCell::new(vec![
        super::SceneSample {
            ready: true,
            entries: vec![serde_json::json!({"target": "css:#clock", "text": "12:00:01"})],
        },
        super::SceneSample {
            ready: true,
            entries: vec![serde_json::json!({"target": "css:#clock", "text": "12:00:02"})],
        },
    ]);
    let mut pauses = 0;
    let entries = super::settled_scene(
        || Ok(readings.borrow_mut().remove(0)),
        || pauses += 1,
        || true,
        20,
        20,
    )
    .expect("settles");
    assert_eq!(pauses, 1, "settles on the first comparison");
    assert_eq!(entries[0]["text"], "12:00:02");
}
