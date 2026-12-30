//! Unit tests for `src/vision/read.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;
use crate::vision::fake::{FakeOcr, FakeScreen};

#[test]
fn keystrokes_for_a_calculation_are_keyed_by_their_operands() {
    type D = VisionAppDriver<FakeScreen, FakeOcr>;
    // Calculator shows `42` for `12+30=`, never `1230`: no key, no
    // false "never appeared".
    assert!(D::readback_keys("12+30=").is_empty());
    assert_eq!(D::readback_keys("1234*5678="), vec!["1234", "5678"]);
    // Text keeps its keys across the punctuation it carries.
    assert_eq!(
        D::readback_keys("slow.typing@email.com"),
        vec!["slowty", "emailc"]
    );
    assert_eq!(D::readback_keys("ORD-1234"), vec!["ord1234"]);
}

/// Typed `5,00` on a terminal screen read back as `5, oo`: the value
/// arrived, and is counted as on screen.
#[test]
fn a_typed_value_read_with_look_alike_glyphs_is_counted() {
    type D = VisionAppDriver<FakeScreen, FakeOcr>;
    let lines = vec![OcrLine::new("Betrag 5, oo", (20, 20, 140, 16))];
    let keys = D::readback_keys("5,00");
    assert_eq!(D::key_count(&lines, &keys[0]), 1);
}
