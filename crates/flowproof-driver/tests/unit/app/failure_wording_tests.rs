//! Unit tests for `src/app.rs`. Compiled as that file's `failure_wording_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.
//!
//! The sentence a failed step shows, for the cases where the reason is
//! worked out in this file.

use std::time::Duration;

use super::{
    composed_actionability_gate, cookie_verdict, frame_miss, verify_dialog, AppDriver, CookieFacts,
    CookieProbe, DialogArm, DialogDisposition, FiredDialog, FrameProbe, PixelRect, UiaSelector,
};
use crate::DriverError;

fn arm(disposition: DialogDisposition, message: Option<&str>) -> DialogArm {
    DialogArm {
        disposition,
        message: message.map(str::to_string),
        reply: None,
    }
}

fn fired(message: &str, accepted: bool) -> FiredDialog {
    FiredDialog {
        dialog_type: "confirm".into(),
        message: message.into(),
        accepted,
        reply: None,
    }
}

#[test]
fn a_dialog_with_the_wrong_message_quotes_both_messages() {
    let reason = verify_dialog(
        &arm(DialogDisposition::Accept, Some("Delete the order?")),
        Some(&fired("Leave this page?", true)),
    )
    .expect_err("the message differs");
    assert_eq!(
        reason,
        "the dialog said 'Leave this page?', which does not contain the declared \
         'Delete the order?'"
    );
}

#[test]
fn a_dialog_answered_the_other_way_says_which_way() {
    let dismissed = verify_dialog(
        &arm(DialogDisposition::Accept, None),
        Some(&fired("Delete?", false)),
    )
    .expect_err("it was dismissed");
    assert_eq!(
        dismissed,
        "the dialog was dismissed but the step declared accept"
    );
    let accepted = verify_dialog(
        &arm(DialogDisposition::Dismiss, None),
        Some(&fired("Delete?", true)),
    )
    .expect_err("it was accepted");
    assert_eq!(
        accepted,
        "the dialog was accepted but the step declared dismiss"
    );
}

#[test]
fn a_dialog_that_fired_as_declared_passes() {
    assert_eq!(
        verify_dialog(
            &arm(DialogDisposition::Dismiss, Some("Delete")),
            Some(&fired("Delete the order?", false)),
        ),
        Ok(())
    );
    assert_eq!(
        verify_dialog(&arm(DialogDisposition::Accept, None), None),
        Err("the declared dialog did not open".to_string())
    );
}

#[test]
fn a_missing_cookie_on_a_page_with_none_says_so() {
    let reason = cookie_verdict("sid", "exists", &CookieProbe::Absent { present: vec![] })
        .expect_err("no cookie");
    assert_eq!(
        reason,
        "cookie 'sid' was never set (no cookies are set on this page)"
    );
}

#[test]
fn an_unknown_cookie_fact_is_named() {
    let found = CookieProbe::Found(CookieFacts {
        http_only: true,
        secure: true,
        persistent: true,
    });
    assert_eq!(
        cookie_verdict("sid", "same_site", &found),
        Err("unknown cookie fact 'same_site'".to_string())
    );
}

#[test]
fn a_missing_frame_on_a_page_with_none_says_so() {
    assert_eq!(
        frame_miss("pay", &FrameProbe::NoFrame { available: vec![] }),
        "iframe 'pay' was never found (no iframes are on the page)"
    );
}

#[test]
fn a_target_missing_inside_a_frame_names_the_frame() {
    let probe = FrameProbe::Ready {
        present: false,
        text: String::new(),
    };
    assert_eq!(
        frame_miss("pay", &probe),
        "the target was not found inside iframe 'pay'"
    );
}

/// An element whose box is somewhere else on every reading.
struct Moving(i32);

impl AppDriver for Moving {
    fn launch(&mut self, _c: &str, _w: &str, _t: Duration) -> Result<(), DriverError> {
        Ok(())
    }
    fn element_exists(&mut self, _selector: &UiaSelector) -> Result<bool, DriverError> {
        Ok(true)
    }
    fn invoke(&mut self, _selector: &UiaSelector) -> Result<(), DriverError> {
        Ok(())
    }
    fn read_text(&mut self, _selector: &UiaSelector) -> Result<String, DriverError> {
        Ok(String::new())
    }
    fn type_text(&mut self, _s: &UiaSelector, _t: &str) -> Result<(), DriverError> {
        Ok(())
    }
    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        Ok((1, 1))
    }
    fn element_rect(&mut self, _selector: &UiaSelector) -> Result<Option<PixelRect>, DriverError> {
        self.0 += 10;
        Ok(Some((self.0, 0, 40, 20)))
    }
}

#[test]
fn an_element_still_moving_is_not_ready_to_be_clicked() {
    let verdict = composed_actionability_gate(&mut Moving(0), &UiaSelector::automation_id("save"))
        .expect("the gate reads the element");
    assert_eq!(
        verdict.as_deref(),
        Some("unstable (still moving/animating)")
    );
}
