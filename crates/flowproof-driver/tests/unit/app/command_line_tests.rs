//! Unit tests for `src/app.rs`. Compiled as that file's `command_line_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::split_command_line;

#[test]
fn a_bare_program_has_no_arguments() {
    assert_eq!(
        split_command_line("notepad.exe"),
        Some(("notepad.exe".into(), String::new()))
    );
}

#[test]
fn arguments_are_kept_verbatim() {
    assert_eq!(
        split_command_line("app.exe --flag --name=value"),
        Some(("app.exe".into(), "--flag --name=value".into()))
    );
}

/// The case that makes a naive split wrong: Windows paths have spaces,
/// so the program itself is quoted.
#[test]
fn a_quoted_program_path_survives_its_spaces() {
    assert_eq!(
        split_command_line("\"C:\\Program Files\\My App\\app.exe\" --flag"),
        Some(("C:\\Program Files\\My App\\app.exe".into(), "--flag".into()))
    );
    assert_eq!(
        split_command_line("\"C:\\Program Files\\app.exe\""),
        Some(("C:\\Program Files\\app.exe".into(), String::new()))
    );
}

#[test]
fn empty_and_malformed_are_rejected_not_guessed() {
    assert_eq!(split_command_line(""), None);
    assert_eq!(split_command_line("   "), None);
    // An unterminated quote is a typo, not a program name.
    assert_eq!(split_command_line("\"C:\\app.exe --flag"), None);
    assert_eq!(split_command_line("\"\" --flag"), None);
}

#[test]
fn non_ascii_paths_are_handled() {
    assert_eq!(
        split_command_line("\"C:\\Programme\\Büro\\app.exe\" --öffnen"),
        Some(("C:\\Programme\\Büro\\app.exe".into(), "--öffnen".into()))
    );
}
