//! Unit tests for `src/vision/app_driver.rs`. Compiled as that file's `scroll_search_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;
use crate::vision::fake::FakeScreen;

/// OCR that reads the page index a frame was painted with.
struct PagedOcr(Vec<Vec<OcrLine>>);

impl OcrEngine for PagedOcr {
    fn recognize(&mut self, frame: &RgbaImage) -> Result<Vec<OcrLine>, DriverError> {
        Ok(self.0[frame.get_pixel(0, 0)[0] as usize].clone())
    }
}

fn page_driver(pages: Vec<Vec<OcrLine>>, start: usize) -> VisionAppDriver<FakeScreen, PagedOcr> {
    let frames = (0..pages.len())
        .map(|i| RgbaImage::from_pixel(400, 200, image::Rgba([i as u8, 255, 255, 255])))
        .collect();
    let mut screen = FakeScreen::with_frames(frames);
    screen.current = start;
    VisionAppDriver::with_parts(screen, PagedOcr(pages))
}

fn form() -> Vec<Vec<OcrLine>> {
    vec![
        vec![OcrLine::new("Actions", (20, 20, 80, 20))],
        vec![
            OcrLine::new("Email address", (20, 20, 120, 16)),
            OcrLine::new("Password", (20, 60, 80, 16)),
        ],
        vec![
            OcrLine::new("Coupon Code", (20, 40, 100, 16)),
            OcrLine::new("Submit", (20, 90, 60, 20)),
        ],
    ]
}

fn anchor(text: &str) -> UiaSelector {
    UiaSelector {
        name: Some(text.into()),
        ..UiaSelector::default()
    }
}

#[test]
fn a_field_below_the_fold_is_found_by_scrolling_down() {
    let mut d = page_driver(form(), 0);
    d.type_text(&anchor("Coupon Code"), "HALFOFF")
        .expect("found two screens down");
    assert_eq!(d.screen.scrolls, vec![-5, -5], "down a page at a time");
    // The click is in the frame the target was FOUND in: right of the
    // label as it sits on that screen.
    assert_eq!(d.screen.clicks, vec![(136, 48)]);
    assert_eq!(d.screen.typed, vec!["HALFOFF".to_string()]);
}

#[test]
fn a_target_above_is_found_on_the_way_back_up() {
    let mut d = page_driver(form(), 2);
    d.invoke(&anchor("Actions")).expect("found above");
    // Already at the bottom: one scroll down proves the edge, then up.
    assert_eq!(d.screen.scrolls, vec![-5, 5, 5]);
    assert_eq!(d.screen.current, 0);
}

#[test]
fn a_missing_target_searches_both_ways_then_fails_cleanly() {
    let mut d = page_driver(form(), 0);
    let err = d.invoke(&anchor("Logout")).expect_err("not on any screen");
    assert!(err.to_string().contains("after scrolling"), "{err}");
    // Down: 0→1, 1→2, then 2→2 reads the same, which is the edge. Up
    // the same way. Bounded by the page, not by MAX_SCROLL_PAGES.
    assert_eq!(d.screen.scrolls, vec![-5, -5, -5, 5, 5, 5]);
    assert!(d.screen.clicks.is_empty());
}

/// Plan 15, finding 21. Frame 1 is the screen after the click, frame 2
/// after typing: `arrives` decides whether the value shows up there.
fn email_form(arrives: bool) -> VisionAppDriver<FakeScreen, PagedOcr> {
    let sample = OcrLine::new("cy.type('fake@email.com')", (20, 200, 220, 16));
    let label = OcrLine::new("Email address", (20, 20, 120, 16));
    let mut after = vec![sample.clone(), label.clone()];
    if arrives {
        after.push(OcrLine::new("fake@email.com", (160, 20, 110, 16)));
    }
    let before = vec![sample, label];
    let mut d = page_driver(vec![before.clone(), before, after], 0);
    d.screen.advance_on_click = Some((0, 0, 400, 200));
    d.screen.advance_on_type = true;
    d
}

#[test]
fn a_typed_value_that_reached_the_field_reads_back() {
    let mut d = email_form(true);
    d.type_text(&anchor("Email address"), "fake@email.com")
        .expect("types");
    assert_eq!(
        d.typed_value_arrived("fake@email.com").expect("reads"),
        Some(true)
    );
}

/// The code sample prints the same value, so "is it on screen" would
/// say yes; only "is it on screen MORE than before" tells the truth.
#[test]
fn a_value_typed_into_nothing_does_not_read_back_off_a_code_sample() {
    let mut d = email_form(false);
    d.type_text(&anchor("Email address"), "fake@email.com")
        .expect("types");
    assert_eq!(
        d.typed_value_arrived("fake@email.com").expect("reads"),
        Some(false)
    );
}

/// Live: `Quokka77` in the field read back as `Quokka/Right...` - the
/// value's head still counts.
#[test]
fn a_value_whose_last_characters_ocr_garbles_still_reads_back() {
    let label = OcrLine::new("Name", (20, 20, 40, 16));
    let before = vec![label.clone()];
    let after = vec![label, OcrLine::new("Quokka/Right click", (80, 20, 160, 16))];
    let mut d = page_driver(vec![before.clone(), before, after], 0);
    d.screen.advance_on_click = Some((0, 0, 400, 200));
    d.screen.advance_on_type = true;
    d.type_text(&anchor("Name"), "Quokka77").expect("types");
    assert_eq!(
        d.typed_value_arrived("Quokka77").expect("reads"),
        Some(true)
    );
}

/// A bare `Type X` goes wherever focus is. Frame 1 is after typing.
#[test]
fn a_value_typed_into_focus_reads_back_only_if_it_appeared() {
    let label = OcrLine::new("Double click to edit", (20, 20, 160, 16));
    for (arrives, expected) in [(true, Some(true)), (false, Some(false))] {
        let mut after = vec![label.clone()];
        if arrives {
            after.push(OcrLine::new(
                "Zebra42Double click to edit",
                (20, 60, 200, 16),
            ));
        }
        let mut d = page_driver(vec![vec![label.clone()], after], 0);
        d.screen.advance_on_type = true;
        d.type_focused("Zebra42").expect("types");
        assert_eq!(d.typed_value_arrived("Zebra42").expect("reads"), expected);
    }
}

#[test]
fn a_value_too_short_or_untyped_cannot_be_judged() {
    let mut d = email_form(false);
    d.type_text(&anchor("Email address"), "ab").expect("types");
    assert_eq!(d.typed_value_arrived("ab").expect("reads"), None);
    assert_eq!(
        d.typed_value_arrived("something else").expect("reads"),
        None,
        "only the value last typed"
    );
}

/// A box left of its label: frame "U" draws it empty, "C" with a dark
/// tick. The page index rides in pixel (0,0) for `PagedOcr`.
fn checkbox_frames(states: &[bool]) -> VisionAppDriver<FakeScreen, PagedOcr> {
    let label = vec![OcrLine::new("Checkbox one", (60, 20, 100, 16))];
    let mut d = page_driver(vec![label.clone(); states.len()], 0);
    for (i, (frame, checked)) in d.screen.frames.iter_mut().zip(states).enumerate() {
        // A white page, as a real one is: `page_driver` tints the whole
        // frame with its index, and that tint reads as ink. Only pixel
        // (0,0) needs to carry the index.
        *frame = RgbaImage::from_pixel(400, 200, image::Rgba([255, 255, 255, 255]));
        frame.put_pixel(0, 0, image::Rgba([i as u8, 255, 255, 255]));
        if *checked {
            for py in 22..34 {
                for px in 40..52 {
                    frame.put_pixel(px, py, image::Rgba([0, 0, 0, 255]));
                }
            }
        }
    }
    d.screen.advance_on_click = Some((0, 0, 400, 200));
    d
}

#[test]
fn checking_an_unchecked_box_clicks_once_and_sees_the_tick() {
    let mut d = checkbox_frames(&[false, true]);
    d.set_checked(&anchor("Checkbox one"), true)
        .expect("checks");
    assert_eq!(d.screen.clicks.len(), 1);
}

/// SET, not toggle: a box already checked is flipped away by the click,
/// seen to go the wrong way, and clicked back.
#[test]
fn checking_a_box_already_checked_leaves_it_checked() {
    let mut d = checkbox_frames(&[true, false, true]);
    d.set_checked(&anchor("Checkbox one"), true)
        .expect("stays checked");
    assert_eq!(d.screen.clicks.len(), 2);
    assert_eq!(d.screen.current, 2);
}

#[test]
fn unchecking_a_checked_box_clicks_once() {
    let mut d = checkbox_frames(&[true, false]);
    d.set_checked(&anchor("Checkbox one"), false)
        .expect("unchecks");
    assert_eq!(d.screen.clicks.len(), 1);
}

#[test]
fn a_click_that_changes_nothing_is_refused_not_assumed() {
    let mut d = checkbox_frames(&[false]);
    let err = d
        .set_checked(&anchor("Checkbox one"), true)
        .expect_err("disabled, or missed");
    assert!(err.to_string().contains("changed nothing visible"), "{err}");
}

/// Plan 15: the caret beside freshly typed `Quokka77` made OCR read
/// `Quokka/`. The garbled reading is one frame; the caret-off frame,
/// half a blink later, reads true - and both reach the check.
#[test]
fn a_blinking_caret_does_not_hide_freshly_typed_text() {
    let mut d = page_driver(
        vec![
            vec![OcrLine::new(
                "Quokka/Right click to edit",
                (20, 20, 200, 16),
            )],
            vec![OcrLine::new(
                "Quokka77Right click to edit",
                (20, 20, 200, 16),
            )],
        ],
        0,
    );
    let caret_off = d.screen.frames[1].clone();
    d.screen.frames.truncate(1);
    d.screen.blink_frame = Some(caret_off);
    let surface = d.surface_text().expect("reads");
    assert!(surface.contains("Quokka77"), "{surface}");
}

/// Plan 15: the search stopped with kitchensink's Coupon Code label on
/// the last line and its box below the window. The point below the
/// label is off the frame, so the driver nudges and looks again.
#[test]
fn an_action_point_past_the_window_edge_scrolls_back_into_view() {
    let mut d = page_driver(
        vec![
            vec![OcrLine::new("Coupon Code", (20, 190, 100, 16))],
            vec![OcrLine::new("Coupon Code", (20, 100, 100, 16))],
        ],
        0,
    );
    let below = anchor("Coupon Code").with_relation(Some("below".into()));
    d.type_text(&below, "HALFOFF").expect("types");
    assert_eq!(d.screen.scrolls, vec![-EDGE_NUDGE_NOTCHES]);
    assert_eq!(d.screen.clicks, vec![(70, 140)], "inside the frame");
}

/// Live: the box below Coupon Code sat just INSIDE the bottom edge,
/// took its value, and showed it half cut off. Within two lines of the
/// edge is too close.
#[test]
fn an_action_point_just_inside_the_edge_still_scrolls_clear_of_it() {
    let mut d = page_driver(
        vec![
            vec![OcrLine::new("Coupon Code", (20, 150, 100, 16))],
            vec![OcrLine::new("Coupon Code", (20, 60, 100, 16))],
        ],
        0,
    );
    let below = anchor("Coupon Code").with_relation(Some("below".into()));
    d.type_text(&below, "HALFOFF").expect("types");
    assert_eq!(d.screen.scrolls, vec![-EDGE_NUDGE_NOTCHES]);
    assert_eq!(d.screen.clicks, vec![(70, 100)]);
}

/// Live: OCR measured `Describe:` 10px tall, and the point one height
/// below landed between the label and its box. The height is floored.
#[test]
fn below_a_label_ocr_measured_short_still_lands_in_the_box() {
    let mut d = page_driver(vec![vec![OcrLine::new("Describe:", (20, 20, 60, 10))]], 0);
    let below = anchor("Describe:").with_relation(Some("below".into()));
    d.type_text(&below, "Narwhal31").expect("types");
    // bottom edge 30, plus 1.5 x 14.
    assert_eq!(d.screen.clicks, vec![(50, 51)]);
}

/// Replay reveals once, then polls existence: the reveal is what finds
/// an off-screen target, and leaves it on screen for the poll.
#[test]
fn reveal_brings_an_off_screen_target_into_the_frame() {
    let mut d = page_driver(form(), 0);
    d.reveal(&anchor("Submit")).expect("reveals");
    assert!(d.element_exists(&anchor("Submit")).expect("reads"));
    assert_eq!(d.screen.scrolls, vec![-5, -5]);
    // Not found anywhere is not an error here - the wait reports it.
    d.reveal(&anchor("Logout")).expect("quietly absent");
}

/// Live: OCR read the label `Describe:` without its colon, and the
/// clear flow could not find its field anywhere on the page.
#[test]
fn a_label_whose_trailing_colon_ocr_dropped_still_matches() {
    let mut d = page_driver(
        vec![vec![
            OcrLine::new("Describe", (20, 20, 70, 16)),
            OcrLine::new("Coupon Code;", (20, 60, 100, 16)),
        ]],
        0,
    );
    let rect = d.element_rect(&anchor("Describe:")).expect("reads");
    assert_eq!(rect, Some((20, 20, 70, 16)));
    let rect = d.element_rect(&anchor("Coupon Code:")).expect("reads");
    assert_eq!(rect, Some((20, 60, 100, 16)), "a misread colon too");
    // Exact still wins, and nothing matches what is not there.
    assert!(d
        .element_rect(&anchor("Describe it"))
        .expect("reads")
        .is_none());
}

#[test]
fn ocr_case_wobble_falls_back_to_a_case_insensitive_match() {
    let mut d = page_driver(
        vec![vec![
            OcrLine::new("Fake@email.com", (20, 20, 110, 16)),
            OcrLine::new("SAVE", (20, 60, 40, 16)),
            OcrLine::new("Save", (20, 100, 40, 16)),
        ]],
        0,
    );
    // Recorded as `Fake@...`, read back as `fake@...` (or vice versa).
    let rect = d
        .element_rect(&anchor("fake@email.com"))
        .expect("reads")
        .expect("folded match");
    assert_eq!(rect, (20, 20, 110, 16));
    assert_eq!(
        d.read_text(&anchor("fake@email.com")).expect("reads"),
        "Fake@email.com",
        "the screen's own spelling, not the folded one"
    );
    // Exact case still wins over an earlier line that only folds equal.
    let save = d.element_rect(&anchor("Save")).expect("reads");
    assert_eq!(save, Some((20, 100, 40, 16)));
}

/// Auto-wait polls `element_exists`; a poll that scrolled would move
/// the page on every tick.
#[test]
fn existence_checks_never_scroll() {
    let mut d = page_driver(form(), 0);
    assert!(!d.element_exists(&anchor("Submit")).expect("reads"));
    assert!(d.screen.scrolls.is_empty());
}

#[test]
fn scroll_steps_reach_the_edges_and_into_view() {
    let mut d = page_driver(form(), 1);
    d.scroll(None, ScrollTo::Bottom).expect("to bottom");
    assert_eq!(d.screen.current, 2);
    d.scroll(None, ScrollTo::Top).expect("to top");
    assert_eq!(d.screen.current, 0);
    d.scroll(Some(&anchor("Password")), ScrollTo::IntoView)
        .expect("into view");
    assert_eq!(d.screen.current, 1);
    let err = d
        .scroll(None, ScrollTo::Offset(300))
        .expect_err("pixels have no offset to scroll to");
    assert!(err.to_string().contains("cannot scroll"), "{err}");
}

/// A box that was checked, is flipped away by the click, and does not come
/// back on the second: the step fails and does not claim a state it never
/// saw.
#[test]
fn a_box_that_does_not_come_back_on_the_second_click_is_an_error() {
    let mut d = checkbox_frames(&[true, false, false]);
    let err = d
        .set_checked(&anchor("Checkbox one"), true)
        .expect_err("still unchecked");
    assert!(
        err.to_string().contains("did not return to checked"),
        "{err}"
    );
    assert_eq!(d.screen.clicks.len(), 2);
}
