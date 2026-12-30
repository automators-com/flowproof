//! Where an action lands and whether the screen answered: the action point, the field drawn by a label, and the click that is checked.

use super::*;

impl<S: VisionScreen, E: OcrEngine> VisionAppDriver<S, E> {
    /// [`Self::require`] plus the action point, kept inside the frame. A
    /// search stops as soon as the TEXT is on screen, and a field below its
    /// label can then sit past the bottom edge: kitchensink's Coupon Code
    /// label came to rest on the last line, its box out of view, and the
    /// click went nowhere (plan 15). An off-frame point scrolls a little
    /// and looks again.
    pub(super) fn locate(
        &mut self,
        selector: &UiaSelector,
        default_relation: &str,
    ) -> Result<(OcrHit, (i32, i32)), DriverError> {
        self.screen.settle()?;
        let mut hit = self.require(selector)?;
        let mut point = Self::action_point(&hit, selector, default_relation);
        // A cell is acted on at its first character: a terminal puts the
        // cursor where the click lands, and typing starts there.
        if let (Some(_), Some(cell)) = (&selector.cell, &self.last_cell) {
            point = cell.start;
        }
        for _ in 0..2 {
            // A control's box is the tree's, already inside the window.
            if hit.control {
                break;
            }
            let line = hit.rect.3 as i32;
            // Two lines clear of the bottom edge, not one: live, a Coupon Code
            // box just inside the edge took its value but showed it half cut
            // off, so OCR could not read it back.
            let notches = if point.1 > self.frame_height as i32 - 2 * line {
                -EDGE_NUDGE_NOTCHES
            } else if point.1 < line / 2 {
                EDGE_NUDGE_NOTCHES
            } else {
                break;
            };
            vision_log(|| {
                format!(
                    "nudge {notches} notches: point {point:?} is near the edge of a {}px frame",
                    self.frame_height
                )
            });
            self.screen.scroll(notches)?;
            hit = self.require(selector)?;
            point = Self::action_point(&hit, selector, default_relation);
        }
        let mut field = self.drawn_field_at(&hit, selector, default_relation)?;
        // A field addressed by its label, with no relation recorded, and none
        // drawn beside the label: when one is drawn under it, that is the
        // field. On a host terminal the field sits on the next line, and
        // typing beside the label first put the keystrokes on protected text -
        // which a real terminal answers by locking the keyboard, so the
        // retry below it would type into a locked screen (#846).
        if field.is_none() && selector.relation.is_none() && default_relation == "right_of" {
            let below = selector.clone().with_relation(Some("below".into()));
            field = self.drawn_field_at(&hit, &below, "below")?;
        }
        if let Some((rect, at)) = field {
            vision_log(|| format!("[{selector}] field drawn at {rect:?} - acting at {at:?}"));
            point = at;
        }
        vision_log(|| {
            format!(
                "[{selector}] matched '{}' at {:?}; acting {} at {point:?}",
                hit.text,
                hit.rect,
                selector.relation.as_deref().unwrap_or(default_relation)
            )
        });
        Ok((hit, point))
    }

    /// The input box a label's field is drawn in, when the action lands
    /// beside or below a label: the offset from the label is a guess about
    /// the layout, and a box drawn there is not. A form with a wide gap
    /// between label and field, or a tall multi-line field, put the guessed
    /// point in the gap. `None` - and the guess stands - when the hit is a
    /// control already, the relation is `inside`, or nothing is drawn there.
    ///
    /// With the box comes where an action enters it: the middle of a
    /// bordered box, but the FIRST character of a field drawn as a fill - a
    /// host terminal's - because a click there puts the cursor on the
    /// character it lands on. Live, a click in the middle of a nine-character
    /// field put the cursor on its fifth: five digits fitted, and auto-skip
    /// carried the rest into the next field (#846).
    pub(super) fn drawn_field_at(
        &mut self,
        hit: &OcrHit,
        selector: &UiaSelector,
        default_relation: &str,
    ) -> Result<Option<FieldAt>, DriverError> {
        let relation = selector.relation.as_deref().unwrap_or(default_relation);
        if hit.control || !matches!(relation, "right_of" | "below") {
            return Ok(None);
        }
        let frame = self.screen.frame()?;
        let text: Vec<PixelRect> = self.read(&frame, 1)?.iter().map(|l| l.rect).collect();
        let elements = crate::vision_elements::detect(&frame, &text);
        let middle = |(x, y, w, h): PixelRect| (x + w as i32 / 2, y + h as i32 / 2);
        // A bordered box first; failing that, a field drawn as a fill with no
        // border - a host terminal's - which the edge map cannot see (#846).
        if let Some(rect) = crate::vision_elements::field_box(&elements, hit.rect, relation) {
            return Ok(Some((rect, middle(rect))));
        }
        Ok(
            crate::vision_elements::filled_field(&frame, hit.rect, relation).map(|rect| {
                let (x, y, w, h) = rect;
                // Half a character in: a terminal glyph is about 0.6 of its
                // line height wide.
                let inset = (h as i32 * 3 / 10).clamp(2, (w as i32 / 2).max(2));
                (rect, (x + inset, y + h as i32 / 2))
            }),
        )
    }

    /// Where a checkbox or radio button is drawn: the square-ish region just
    /// LEFT of its label, three label-heights wide and two tall - where both
    /// a browser and SAP GUI put the box.
    pub(super) fn box_region(label: &OcrHit) -> PixelRect {
        let (x, y, _, h) = label.rect;
        let h = h.max(1) as i32;
        let left = (x - 3 * h).max(0);
        (
            (left),
            (y - h / 2).max(0),
            (x - left).max(1) as u32,
            (2 * h) as u32,
        )
    }

    /// "Ink" in a region of the current frame: pixels dark enough or
    /// coloured enough to be a tick, a dot or a filled box rather than the
    /// white or grey of an empty one.
    pub(super) fn ink(&mut self, (rx, ry, rw, rh): PixelRect) -> Result<u32, DriverError> {
        let frame = self.screen.frame()?;
        let mut ink = 0;
        for py in ry.max(0) as u32..((ry as u32 + rh).min(frame.height())) {
            for px in rx.max(0) as u32..((rx as u32 + rw).min(frame.width())) {
                let [r, g, b, _] = frame.get_pixel(px, py).0;
                let luma = (u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000;
                let chroma = r.max(g).max(b) - r.min(g).min(b);
                if luma < 140 || chroma > 80 {
                    ink += 1;
                }
            }
        }
        Ok(ink)
    }

    /// Click, and check the screen answered. A computer-use model looks at
    /// the screen after every action and clicks again when nothing
    /// happened; replayed over pixels, a click a slow remote session
    /// swallowed passed silently, and the step after it failed for a reason
    /// that was not its own. So the frame before the click - pointer
    /// already resting on the target, its hover tint drawn - is compared
    /// with the frames after it for up to [`VisionScreen::click_wait`], and
    /// a click that changed nothing but a caret is made once more.
    ///
    /// Once more, not until something changes, and never failing: a click
    /// can rightly change nothing (`0` on a Calculator showing 0, a tab
    /// already open), and a second press on a toggle the app took but did
    /// not yet draw would undo it - so the wait is long before the one
    /// retry, and a click still answered by nothing is logged and the step
    /// goes on to be judged by what follows it.
    pub(super) fn press(
        &mut self,
        selector: &UiaSelector,
        (x, y): (i32, i32),
    ) -> Result<(), DriverError> {
        let wait = self.screen.click_wait();
        if wait.is_zero() {
            return self.screen.click(x, y);
        }
        self.screen.point_at(x, y)?;
        self.screen.settle()?;
        let before = self.screen.frame()?;
        for attempt in 0..2 {
            self.screen.click(x, y)?;
            if self.answered(&before, wait)? {
                return Ok(());
            }
            if attempt == 0 {
                vision_log(|| {
                    format!("[{selector}] nothing changed {wait:?} after the click - clicking once more")
                });
            }
        }
        vision_log(|| {
            format!("[{selector}] still nothing changed after a second click - going on: a click may rightly do nothing")
        });
        Ok(())
    }

    /// Whether a frame within `wait` differs from `before` by more than a
    /// caret.
    pub(super) fn answered(
        &mut self,
        before: &RgbaImage,
        wait: Duration,
    ) -> Result<bool, DriverError> {
        let deadline = std::time::Instant::now() + wait;
        loop {
            if !only_caret_differs(before, &self.screen.frame()?) {
                return Ok(true);
            }
            if std::time::Instant::now() >= deadline {
                return Ok(false);
            }
            std::thread::sleep(CLICK_POLL.min(wait));
        }
    }

    /// Empty the cell the cursor was just put on. A terminal field has no
    /// select-all and typing overwrites, so the old tail would survive:
    /// Delete at its first character, once per character it holds, empties
    /// it on every emulator, whatever key each maps to Erase EOF.
    pub(super) fn empty_cell(&mut self) -> Result<(), DriverError> {
        let chars = self.last_cell.as_ref().map_or(0, |c| c.chars);
        for _ in 0..chars {
            self.screen.press_key("Delete", &[])?;
        }
        Ok(())
    }

    /// The action point for a matched anchor, honoring the selector's
    /// spatial relation (`default_relation` when the trace predates it).
    pub(super) fn action_point(
        hit: &OcrHit,
        selector: &UiaSelector,
        default_relation: &str,
    ) -> (i32, i32) {
        if hit.control {
            return hit.center();
        }
        let relation = selector.relation.as_deref().unwrap_or(default_relation);
        let (x, y, w, h) = hit.rect;
        match relation {
            "right_of" => (
                x + w as i32 + (h * RIGHT_OF_GAP_FACTOR) as i32,
                y + h as i32 / 2,
            ),
            // The middle of where an input box sits under its label: one and
            // a half line-heights below the label's bottom edge, the height
            // floored at 14px. Live, OCR measured `Describe:` only 10px tall,
            // and "one height below" landed in the gap ABOVE its box (plan 15,
            // finding 26); earlier, half a height landed above kitchensink's
            // email box. A label's OCR height wobbles; an input box does not.
            "below" => {
                let line = (h as i32).max(14);
                (x + w as i32 / 2, y + h as i32 + line * 3 / 2)
            }
            _ => hit.center(), // "inside" and anything unrecognized
        }
    }
}
