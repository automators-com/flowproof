//! `AppDriver` for the vision driver: each step's action in terms of looking, locating and acting on pixels.

use super::*;

impl<S: VisionScreen, E: OcrEngine> AppDriver for VisionAppDriver<S, E> {
    fn launch(
        &mut self,
        _command: &str,
        window_name: &str,
        timeout: Duration,
    ) -> Result<(), DriverError> {
        // Pixels mode never spawns processes: the Citrix/RDP client (or
        // target window) is already on screen; we attach by title.
        self.screen.attach(window_name, timeout)?;
        self.window_title = Some(window_name.to_lowercase());
        Ok(())
    }

    fn element_exists(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        Ok(self.resolve(selector)?.is_some())
    }

    fn invoke(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let (_, (x, y)) = self.locate(selector, "inside")?;
        self.press(selector, (x, y))
    }

    fn read_text(&mut self, selector: &UiaSelector) -> Result<String, DriverError> {
        if selector.name.as_deref().map(str::trim) == Some(start::LABEL) {
            return Err(DriverError::Uia("vision: the Start icon has no readable text; use a visibility check or check the opened menu".into()));
        }
        Ok(self.require(selector)?.text)
    }

    fn type_text(&mut self, selector: &UiaSelector, text: &str) -> Result<(), DriverError> {
        // A field is addressed by its label; the input box sits beside it.
        let (_, (x, y)) = self.locate(selector, "right_of")?;
        self.screen.click(x, y)?;
        if selector.cell.is_some() {
            self.empty_cell()?;
            if text.is_empty() {
                self.typed_baseline = None;
                return Ok(());
            }
            self.count_before_typing(text)?;
            return self.screen.type_text(text);
        }
        // Select what the field holds before the keystrokes land - the
        // trait's fill contract, by the same chord clear_text below already
        // uses. Pixels give no way to read the field first, which is exactly
        // why the recipe must not depend on knowing: select-all over an
        // empty field is a no-op, over a filled one it is the replace.
        self.screen.press_key("a", &[KeyMod::Ctrl])?;
        // Typing NOTHING over a selection replaces nothing: the old value
        // stayed selected and on screen. A clear is recorded as typing ""
        // with replace, so this is the path every vision clear takes
        // (plan 15) - delete the selection instead.
        if text.is_empty() {
            self.typed_baseline = None;
            return self.screen.press_key("Delete", &[]);
        }
        // Empty the field, then count the value's read-back key on screen:
        // counted after the delete, a field that already held the value does
        // not inflate the baseline, so re-typing it still reads as arrived.
        self.screen.press_key("Delete", &[])?;
        self.count_before_typing(text)?;
        self.screen.type_text(text)
    }

    /// Plan 15, finding 21: with the field's label ABOVE the box, the click
    /// landed beside the label, select-all took the whole page, and the
    /// value was typed into nothing - and the flow replayed green. Arrived
    /// means the value's key is on screen MORE often than before typing,
    /// so a page that already prints the value elsewhere (a code sample, a
    /// summary panel) cannot vouch for it.
    fn typed_value_arrived(&mut self, text: &str) -> Result<Option<bool>, DriverError> {
        let Some((keys, before)) = self.typed_baseline.clone() else {
            return Ok(None);
        };
        if Self::readback_keys(text) != keys {
            return Ok(None);
        }
        let now = self.readback_counts(&keys)?;
        Ok(Some(
            now.iter().zip(&before).any(|(now, before)| now > before),
        ))
    }

    fn clear_text(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let (_, (x, y)) = self.locate(selector, "right_of")?;
        self.screen.click(x, y)?;
        if selector.cell.is_some() {
            return self.empty_cell();
        }
        self.screen.press_key("a", &[KeyMod::Ctrl])?;
        self.screen.press_key("Delete", &[])
    }

    /// Read back too: a bare `Type X` after a double-click that did NOT open
    /// its input typed into nothing and passed (plan 15). Typing appends at
    /// the caret, so arrival is the same "more often than before" test.
    fn type_focused(&mut self, text: &str) -> Result<(), DriverError> {
        self.count_before_typing(text)?;
        self.screen.type_text(text)
    }

    fn press_key(&mut self, key: &str, modifiers: &[KeyMod]) -> Result<(), DriverError> {
        // A symbol has no key NAME - `*` is Shift+8 on one layout and its
        // own key on another - so it goes out as the keystroke that types
        // it. A model asked to "Press times" on Calculator answered `*`, and
        // the step failed for want of a virtual key.
        let mut chars = key.chars();
        if let (Some(c), None, true) = (chars.next(), chars.next(), modifiers.is_empty()) {
            if !c.is_alphanumeric() && !c.is_whitespace() {
                return self.screen.type_text(key);
            }
        }
        self.screen.press_key(key, modifiers)
    }

    fn reveal(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        self.resolve_scrolling(selector).map(|_| ())
    }

    fn double_click(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let (_, (x, y)) = self.locate(selector, "inside")?;
        self.screen.double_click(x, y)
    }

    /// A point inside the matched text's box. OCR reads a Calculator keypad
    /// row as one line - `7 8 9 ×` - and a model shown that line reaches the
    /// `8` as a click a third of the way along it. Refused, the simplest
    /// calculator flow failed on its first step.
    fn click_at(
        &mut self,
        selector: &UiaSelector,
        x_pct: f64,
        y_pct: f64,
    ) -> Result<(), DriverError> {
        let (hit, _) = self.locate(selector, "inside")?;
        let (x, y, w, h) = hit.rect;
        let at = |origin: i32, extent: u32, pct: f64| {
            origin + (f64::from(extent) * pct.clamp(0.0, 100.0) / 100.0).round() as i32
        };
        let point = (at(x, w, x_pct), at(y, h, y_pct));
        vision_log(|| {
            format!(
                "[{selector}] clicking {x_pct}%,{y_pct}% of {:?} at {point:?}",
                hit.rect
            )
        });
        self.press(selector, point)
    }

    /// SET-state from pixels (plan 15, finding 15). Pixels give no checkbox
    /// state to read, but they do show which way a click flipped it: a tick,
    /// dot or fill appearing beside the label is more ink, its disappearing
    /// less. Click, look; if that is the wrong way, click again and confirm
    /// it came back. A click that changes nothing visible is refused rather
    /// than assumed - a disabled box, or a radio button already selected,
    /// cannot be told apart from a miss.
    fn set_checked(&mut self, selector: &UiaSelector, checked: bool) -> Result<(), DriverError> {
        let (hit, (x, y)) = self.locate(selector, "inside")?;
        let region = Self::box_region(&hit);
        let threshold = (region.2 * region.3 / 50).max(4);
        let before = self.ink(region)?;
        self.screen.click(x, y)?;
        let after = self.ink(region)?;
        if before.abs_diff(after) < threshold {
            return Err(DriverError::Uia(format!(
                "vision: clicking [{selector}] changed nothing visible beside it, so whether it \
                 is now {} cannot be told - a disabled box, a radio button already selected, or \
                 a click that missed",
                if checked { "checked" } else { "unchecked" }
            )));
        }
        if (after > before) == checked {
            return Ok(());
        }
        // It already held the wanted state, and the click flipped it away.
        self.screen.click(x, y)?;
        let restored = self.ink(region)?;
        if restored.abs_diff(before) < threshold {
            Ok(())
        } else {
            Err(DriverError::Uia(format!(
                "vision: [{selector}] did not return to {} on a second click",
                if checked { "checked" } else { "unchecked" }
            )))
        }
    }

    fn context_click(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let (_, (x, y)) = self.locate(selector, "inside")?;
        self.screen.right_click(x, y)
    }

    /// The pointer onto the matched text, nothing pressed - a tooltip, a
    /// menu that opens on hover. Computer-use agents have `mouse_move` for
    /// exactly this; vision refused it.
    fn hover(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let (_, (x, y)) = self.locate(selector, "inside")?;
        self.screen.move_to(x, y)
    }

    /// Press on one anchor, release on the other: a file onto a folder, a
    /// card onto a column, a slider's thumb along its track. Both are found
    /// before the button goes down, so a target that is not there fails
    /// the step without leaving anything half-dragged.
    fn drag(&mut self, from: &UiaSelector, to: &UiaSelector) -> Result<(), DriverError> {
        let (_, start) = self.locate(from, "inside")?;
        let (_, end) = self.locate(to, "inside")?;
        vision_log(|| format!("dragging from {start:?} to {end:?}"));
        self.screen.drag(start, end)
    }

    fn scroll(&mut self, selector: Option<&UiaSelector>, to: ScrollTo) -> Result<(), DriverError> {
        match (selector, to) {
            (Some(selector), ScrollTo::IntoView) => self.require(selector).map(|_| ()),
            (None, ScrollTo::Top) => self.scroll_to_edge(SCROLL_NOTCHES_PER_PAGE),
            (None, ScrollTo::Bottom) => self.scroll_to_edge(-SCROLL_NOTCHES_PER_PAGE),
            (_, to) => Err(DriverError::Uia(format!(
                "vision: cannot scroll {to:?}{}: pixels give no scroll container or offset, \
                 only the window's wheel - scroll the page to top/bottom or a text into view",
                if selector.is_some() {
                    " inside an element"
                } else {
                    ""
                }
            ))),
        }
    }

    /// OCR'd text, so text assertions take the punctuation-forgiving rung
    /// (`flowproof_driver::ocr_text_contains`).
    fn reads_text_by_ocr(&mut self) -> Result<bool, DriverError> {
        Ok(true)
    }

    fn surface_text(&mut self) -> Result<String, DriverError> {
        // The OCR'd frame IS the surface - reading order, one line each.
        // Across a caret blink both readings are kept, so a check is judged
        // against the one the caret did not garble. Each reading is also
        // given as screen lines rebuilt from its words, left to right: OCR
        // splits a line at its gaps and lists the pieces apart, and a
        // terminal's status bar `Status bereit` came back as `Status` and
        // `bereit` with other lines between, so `page shows Status bereit`
        // never held.
        let readings = self.steady_lines()?;
        let mut text: Vec<String> = Vec::new();
        for lines in &readings {
            text.extend(lines.iter().map(|l| l.text.clone()));
        }
        for lines in &readings {
            text.extend(lines_in_reading_order(lines));
        }
        Ok(text
            .into_iter()
            .filter(|t| !t.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n"))
    }

    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        self.screen.screen_size()
    }

    fn capture(&mut self) -> Result<Option<RgbaImage>, DriverError> {
        self.screen.frame().map(Some)
    }

    fn field_below_label(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        if selector.relation.is_some() {
            return Ok(false);
        }
        let Some(hit) = self.resolve(selector)? else {
            return Ok(false);
        };
        if self.drawn_field_at(&hit, selector, "right_of")?.is_some() {
            return Ok(false);
        }
        let below = selector.clone().with_relation(Some("below".into()));
        Ok(self.drawn_field_at(&hit, &below, "below")?.is_some())
    }

    fn element_rect(&mut self, selector: &UiaSelector) -> Result<Option<PixelRect>, DriverError> {
        let Some(line) = self.resolve(selector)? else {
            return Ok(None);
        };
        let (ox, oy) = self.screen.window_origin()?;
        let (x, y, w, h) = line.rect;
        Ok(Some((x + ox, y + oy, w, h)))
    }

    fn scene(&mut self) -> Result<Option<String>, DriverError> {
        // The grounding set for LLM authoring: every OCR line is offered
        // as a `text:` TARGET TOKEN — the same neutral contract as every
        // other provenance; the agent needs no vision-specific handling.
        let mut entries: Vec<serde_json::Value> = Vec::new();
        let frame = self.screen.frame()?;
        self.frame_height = frame.height();
        let lines = self.read(&frame, 1)?;
        // A text shown more than once is offered once per place, each with
        // its ordinal - `nth:2:text:Home` - counted the way resolution counts
        // (top to bottom, then left to right, the caption's glyphs aside).
        // A computer-use model tells two "Home"s apart by where they are;
        // offered alike as `text:Home`, every one it picked replayed as the
        // first.
        let reachable = |l: &OcrLine| l.rect.1 >= CAPTION_BAND || l.text.trim().chars().count() > 2;
        if let Some(rect) = start::locate(&frame) {
            entries.push(serde_json::json!({
                "target": format!("text:{}", start::LABEL),
                "label": start::LABEL, "tag": "button", "actionable": true,
                "source": "visual_icon", "rect": [rect.0, rect.1, rect.2, rect.3],
            }));
        }
        for line in &lines {
            if entries.len() >= 100 {
                break;
            }
            let text = line.text.trim();
            if text.is_empty() || text == start::LABEL {
                continue;
            }
            let nth = 1 + lines
                .iter()
                .filter(|m| {
                    reachable(m)
                        && m.text.trim() == text
                        && (m.rect.1, m.rect.0) < (line.rect.1, line.rect.0)
                })
                .count();
            let target = if nth > 1 && reachable(line) {
                format!("nth:{nth}:text:{text}")
            } else {
                format!("text:{text}")
            };
            // The window's own title, read in a Citrix client's caption, is
            // not a button: a model anchored a Start click to it.
            let actionable = !(line.rect.1 < 64
                && self
                    .window_title
                    .as_ref()
                    .is_some_and(|title| !title.is_empty() && text.to_lowercase().contains(title)));
            entries.push(serde_json::json!({
                "target": target,
                "text": text,
                "rect": [line.rect.0, line.rect.1, line.rect.2, line.rect.3],
                "actionable": actionable,
            }));
        }
        // What OCR did not read but the accessibility tree names - an icon
        // button, a key drawn as a symbol - offered by that name, which is
        // what resolution falls back to. A control whose name OCR already
        // read inside it is listed once, as the text.
        let read_inside = |c: &AccessibleControl| {
            let name = c.name.trim().to_lowercase();
            lines.iter().any(|l| {
                let (x, y, w, h) = l.rect;
                let (cx, cy, cw, ch) = c.rect;
                let (mx, my) = (x + w as i32 / 2, y + h as i32 / 2);
                l.text.trim().to_lowercase() == name
                    && mx >= cx
                    && my >= cy
                    && mx < cx + cw as i32
                    && my < cy + ch as i32
            })
        };
        for control in self.controls_for(&frame)? {
            if entries.len() >= 150 {
                break;
            }
            if read_inside(&control) {
                continue;
            }
            let (x, y, w, h) = control.rect;
            entries.push(serde_json::json!({
                "target": format!("text:{}", control.name.trim()),
                "text": control.name.trim(),
                "rect": [x, y, w, h],
                "control_type": control.control_type,
                "source": "accessibility",
            }));
        }
        // Icons, named by their pixels - which icon is which is for the
        // model to see in the screenshot. Not one the tree already named: a
        // name a person can read beats a hash.
        let text: Vec<PixelRect> = lines.iter().map(|l| l.rect).collect();
        let named: Vec<PixelRect> = self.controls_for(&frame)?.iter().map(|c| c.rect).collect();
        let icons = Self::icons(&frame, &text);
        for (i, (name, rect)) in icons.iter().enumerate() {
            if entries.len() >= 200 {
                break;
            }
            // Two icons alike - a toolbar's identical buttons - are told apart
            // by ordinal, as resolution counts: the alike icons before it.
            let hash = &name[ICON_PREFIX.len()..];
            let nth = 1 + icons[..i]
                .iter()
                .filter(|(other, _)| {
                    crate::vision_elements::hash_distance(&other[ICON_PREFIX.len()..], hash)
                        .is_some_and(|d| d <= ICON_TOLERANCE)
                })
                .count();
            let target = if nth > 1 {
                format!("nth:{nth}:text:{name}")
            } else {
                format!("text:{name}")
            };
            let (x, y, w, h) = *rect;
            let (cx, cy) = (x + w as i32 / 2, y + h as i32 / 2);
            let inside_named = named.iter().any(|&(nx, ny, nw, nh)| {
                cx >= nx && cy >= ny && cx < nx + nw as i32 && cy < ny + nh as i32
            });
            if inside_named {
                continue;
            }
            entries.push(serde_json::json!({
                "target": target,
                "rect": [x, y, w, h],
                "kind": "icon",
            }));
        }
        serde_json::to_string(&entries)
            .map(Some)
            .map_err(|e| DriverError::Uia(format!("vision: serializing scene: {e}")))
    }
}

// These tests live in `tests/unit/vision/app_driver.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/vision/app_driver.rs"]
mod tests;

/// Plan 15, finding 7: a target below the fold. Each fake frame is one
/// scroll position, and its OCR is chosen by the frame itself, so the
/// driver only ever learns what is on screen by scrolling to it.
// These tests live in `tests/unit/vision/scroll_search_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/vision/scroll_search_tests.rs"]
mod scroll_search_tests;
