//! Unit tests for `src/rules/web.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn the_command_key_has_four_spellings() {
    for chord in ["meta+v", "win+v", "cmd+v", "Command+V"] {
        assert_eq!(
            parse_key_chord(chord),
            Some(("v".to_string(), vec![KeyModifier::Win])),
            "{chord}"
        );
    }
}
