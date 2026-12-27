//! Unit tests for `src/spec/foreach.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn text_that_is_not_yaml_does_not_use_foreach() {
    assert!(!uses_foreach("steps: [foreach"));
}
