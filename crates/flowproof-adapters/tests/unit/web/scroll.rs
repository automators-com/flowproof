//! Unit tests for `src/web/scroll.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

#[test]
fn a_scroll_failure_names_the_edge_it_was_heading_for() {
    assert_eq!(super::edge_word(true), "bottom");
    assert_eq!(super::edge_word(false), "top");
}
