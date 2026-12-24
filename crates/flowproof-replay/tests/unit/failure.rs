//! Unit tests for `src/failure.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn edit_distance_is_levenshtein() {
    assert_eq!(edit_distance("save", "save"), 0);
    assert_eq!(edit_distance("save", "sale"), 1);
    assert_eq!(edit_distance("save", "safes"), 2);
    assert_eq!(edit_distance("", "abc"), 3);
    assert_eq!(edit_distance("kitten", "sitting"), 3);
}

#[test]
fn hints_rank_close_labels_and_skip_exact_and_far() {
    let scene = r#"[
            {"label": "Save changes", "tag": "button"},
            {"text": "Sace change", "tag": "button"},
            {"label": "Delete everything"},
            {"label": "Save change"}
        ]"#;
    // Exact-equal candidates are excluded; far ones filtered; rest
    // best-first.
    let hints = nearest_anchor_hints("Save change", scene);
    assert_eq!(hints, vec!["Sace change", "Save changes"]);
    assert!(nearest_anchor_hints("Save change", "not json").is_empty());
}

#[test]
fn hints_are_case_insensitive_and_capped_at_three() {
    let scene = r#"[
            {"label": "LOGIN"}, {"label": "Logins"}, {"label": "Log in"},
            {"label": "Loginn"}, {"label": "Logging"}
        ]"#;
    let hints = nearest_anchor_hints("login", scene);
    assert_eq!(hints.len(), 3, "top three only: {hints:?}");
    // "LOGIN" differs only by case = exact match, excluded.
    assert!(!hints.iter().any(|h| h == "LOGIN"), "{hints:?}");
}
