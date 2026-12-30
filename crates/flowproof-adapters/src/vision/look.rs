//! Finding a target on the screen: by text, by the name the accessibility tree gives it, by its shape, and by scrolling when it is not in view.

use super::*;

impl<S: VisionScreen, E: OcrEngine> VisionAppDriver<S, E> {
    /// Match a text anchor over BOTH granularities, strongest first:
    ///
    /// 1. a whole line, exactly;
    /// 2. a whole word, exactly - or a run of adjacent words for a
    ///    multi-word anchor, joined into one box;
    /// 3. a line by prefix.
    ///
    /// An exact whole token always beats an in-line substring, so
    /// `Click "1"` lands on the digit 1 in a keypad row rather than
    /// somewhere inside "12". Prefix stays last and stays LINE-only:
    /// widening it to words would make every anchor ambiguous on a dense
    /// screen, which is the opposite of what word matching is for.
    ///
    /// Within a tier, `nth` counts top-to-bottom then left-to-right. A
    /// tier that has matches but not an `nth`th one falls through to the
    /// next, which is how line-then-prefix already behaved.
    pub(super) fn resolve(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<OcrHit>, DriverError> {
        Ok(self.look(selector)?.1)
    }

    /// One frame's reading and the target in it - read again, closer and
    /// then closer still, when a reading misses it (see
    /// [`OcrEngine::recognize_closer`]). The lines returned are the first
    /// reading's: they describe the screen, and scrolling compares them to
    /// tell whether the view moved.
    ///
    /// An anchor of a character or two is a key, and a key stands alone: it
    /// is looked for as a whole line at every scale before it may match a
    /// character inside a phrase. OCR missed Calculator's `5` key at screen
    /// size and read the Keep-on-top icon beside "Standard" as `5`; the
    /// click put Calculator in compact mode. A dense keypad whose row reads
    /// as one line still resolves by word, after.
    ///
    /// Between the screen-size reading and the closer ones, the window's
    /// accessibility tree is asked (see [`VisionScreen::accessible_controls`]):
    /// a closer look is where OCR misreads - an icon as `5` - and a name the
    /// tree reports is not a guess.
    pub(super) fn look(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<(Vec<OcrLine>, Option<OcrHit>), DriverError> {
        let frame = self.screen.frame()?;
        self.frame_height = frame.height();
        let lines = self.read(&frame, 1)?;
        // A table cell on a character grid: found by its header and a value
        // in its row, then read on its own (see `vision_grid`).
        if let Some(query) = &selector.cell {
            vision_log(|| {
                let read: Vec<String> = lines
                    .iter()
                    .map(|l| format!("{:?}@{:?}", l.text, l.rect))
                    .collect();
                format!("[{selector}] OCR lines: {read:?}")
            });
            // Each header line naming the column is read again on its own:
            // a column's edges come from its neighbours' headers, and a
            // screen-wide reading drops short ones. What that finds is
            // added after the screen's reading, which keeps precedence.
            let headers = header_lines(&lines, &query.column);
            let mut with_headers = lines.clone();
            for (top, height) in &headers {
                let pad = *height as i32 / 4;
                let band = (0, top - pad, frame.width(), height + 2 * pad as u32);
                with_headers.extend(self.read_region(&frame, band));
            }
            let mut cell = locate_cell(&with_headers, query, frame.width());
            // Not found: look closer, as any anchor is looked for again
            // closer when the screen-size reading misses it - and one line
            // at a time. A text detector given the whole screen drops a
            // short word standing alone between wide gaps: the two-letter
            // headers `St` and `KZ` were never read, enlarged or not, while
            // every header beside them was; through JPEG the row anchor
            // `001` read `eel`. First the ink no reading covered is read on
            // its own; then each line of text as its own strip, enlarged,
            // with nothing else in view.
            if cell.is_none() {
                let missed = self.read_unread_ink(&frame, &with_headers);
                with_headers.extend(missed);
                cell = locate_cell(&with_headers, query, frame.width());
            }
            if cell.is_none() {
                let strips = self.line_by_line(&frame, &with_headers);
                with_headers.extend(strips);
                cell = locate_cell(&with_headers, query, frame.width());
            }
            vision_log(|| format!("[{selector}] cell: {cell:?}"));
            let hit = cell.as_ref().map(|c| OcrHit {
                text: self.read_cell(&frame, c),
                rect: c.rect,
                order: (c.rect.1, c.rect.0),
                control: true,
            });
            self.last_cell = cell;
            return Ok((lines, hit));
        }
        // The Windows Start logo has no text to read: it is found by its
        // shape on every look, and never by OCR or the tree.
        if selector.name.as_deref().map(str::trim) == Some(start::LABEL) {
            if selector.nth.unwrap_or(1) != 1 {
                return Ok((lines, None));
            }
            let hit = start::locate(&frame).map(|rect| OcrHit {
                text: start::LABEL.into(),
                rect,
                order: (rect.1, rect.0),
                control: true,
            });
            return Ok((lines, hit));
        }
        let short = selector
            .name
            .as_deref()
            .is_some_and(|name| name.trim().chars().count() <= 2);
        // An icon named by its pixels (see `vision_elements::icon_hash`): the
        // nearest-looking icon on screen, within a tolerance.
        if let Some(hash) = selector
            .name
            .as_deref()
            .and_then(|n| n.trim().strip_prefix(ICON_PREFIX))
        {
            let text: Vec<PixelRect> = lines.iter().map(|l| l.rect).collect();
            let hit = Self::icons(&frame, &text)
                .into_iter()
                .filter_map(|(name, rect)| {
                    crate::vision_elements::hash_distance(&name[ICON_PREFIX.len()..], hash)
                        .filter(|d| *d <= ICON_TOLERANCE)
                        .map(|_| rect)
                })
                .nth(selector.nth.unwrap_or(1).max(1) as usize - 1)
                .map(|rect| OcrHit {
                    text: selector.name.clone().unwrap_or_default(),
                    rect,
                    order: (rect.1, rect.0),
                    control: true,
                });
            return Ok((lines, hit));
        }
        // A control the tree names EXACTLY is the strongest evidence there
        // is: text can repeat - a page heading reads "Windows Update" above
        // the nav item of that name, and reading order took the heading.
        let controls = self.controls_for(&frame)?;
        if let Some(hit) = Self::resolve_named(&controls, selector) {
            let (x, y) = hit.center();
            if self.screen.reaches(x, y)? {
                vision_log(|| {
                    format!(
                        "[{selector}] the accessibility tree names it: {:?}",
                        hit.rect
                    )
                });
                return Ok((lines, Some(hit)));
            }
            vision_log(|| format!("[{selector}] named control at {:?} is covered", hit.rect));
        }
        // An operator key drawn only as strokes, which no OCR reads - and
        // which OCR's look-alike folding would otherwise match to a speck:
        // `−` matched a 5px fragment above Calculator's display, and the
        // subtraction never happened.
        if let Some(symbol) = selector
            .name
            .as_deref()
            .and_then(crate::vision_elements::Symbol::named)
        {
            let text: Vec<PixelRect> = lines.iter().map(|l| l.rect).collect();
            let nth = selector.nth.unwrap_or(1).max(1) as usize;
            let hit = crate::vision_elements::find_symbols(&frame, &text)
                .into_iter()
                // Not the window's minimize button, a bar in the caption.
                .filter(|(s, (_, y, _, _))| *s == symbol && *y >= CAPTION_BAND)
                .nth(nth - 1)
                .map(|(_, rect)| OcrHit {
                    text: selector.name.clone().unwrap_or_default(),
                    rect,
                    order: (rect.1, rect.0),
                    control: false,
                });
            if let Some(hit) = hit {
                vision_log(|| format!("[{selector}] drawn as strokes at {:?}", hit.rect));
                return Ok((lines, Some(hit)));
            }
        }
        // (scale, whole lines only) per OCR look; `None` asks the tree.
        let [near, nearer] = CLOSER_SCALES;
        let attempts: &[Option<(u32, bool)>] = if short {
            &[
                Some((1, true)),
                None,
                Some((near, true)),
                Some((nearer, true)),
                Some((1, false)),
                Some((near, false)),
                Some((nearer, false)),
            ]
        } else {
            &[
                Some((1, false)),
                None,
                Some((near, false)),
                Some((nearer, false)),
            ]
        };
        for attempt in attempts {
            let Some((scale, whole_lines)) = *attempt else {
                if let Some(hit) = Self::resolve_accessible(&controls, selector) {
                    let (x, y) = hit.center();
                    if !self.screen.reaches(x, y)? {
                        continue;
                    }
                    vision_log(|| {
                        format!(
                            "[{selector}] not read by OCR; the accessibility tree names '{}'",
                            hit.text
                        )
                    });
                    return Ok((lines, Some(hit)));
                }
                continue;
            };
            let mut reading = self.read(&frame, scale)?;
            if whole_lines {
                reading.iter_mut().for_each(|line| line.words.clear());
            }
            if let Some(hit) = Self::resolve_in(&reading, selector) {
                if scale > 1 {
                    vision_log(|| format!("[{selector}] found only at {scale}x: '{}'", hit.text));
                }
                return Ok((lines, Some(hit)));
            }
        }
        // Small text, still not found: one line at a time. A text detector
        // given a whole screen of small text drops a short word standing
        // alone - a terminal's `Kenn` label beside its field, its two-letter
        // headers - at every scale, while each line read on its own gives
        // it back. Ordinary screens skip this, so a wait for text not yet
        // drawn costs what it did.
        let words: Vec<OcrWord> = lines.iter().flat_map(|l| l.words.clone()).collect();
        if !words.is_empty() && text_height(&words) < MIN_TEXT_PX {
            let missed = self.read_unread_ink(&frame, &lines);
            if let Some(hit) = Self::resolve_in(&missed, selector) {
                vision_log(|| {
                    format!(
                        "[{selector}] found in ink no reading covered: '{}'",
                        hit.text
                    )
                });
                return Ok((lines, Some(hit)));
            }
            let strips = self.line_by_line(&frame, &lines);
            if let Some(hit) = Self::resolve_in(&strips, selector) {
                vision_log(|| format!("[{selector}] found reading line by line: '{}'", hit.text));
                return Ok((lines, Some(hit)));
            }
        }
        Ok((lines, None))
    }

    /// Every icon on the frame - a small shape that is not text - named by
    /// its pixels, in reading order. Below the caption band: the window's
    /// own buttons are not a step's target.
    pub(super) fn icons(frame: &RgbaImage, text: &[PixelRect]) -> Vec<(String, PixelRect)> {
        crate::vision_elements::detect(frame, text)
            .into_iter()
            .filter(|e| {
                e.kind == crate::vision_elements::ElementKind::Icon && e.rect.1 >= CAPTION_BAND
            })
            .map(|e| {
                (
                    format!(
                        "{ICON_PREFIX}{}",
                        crate::vision_elements::icon_hash(frame, e.rect)
                    ),
                    e.rect,
                )
            })
            .collect()
    }

    /// The accessible controls of the window as `frame` shows it, inside it
    /// and below its caption buttons.
    pub(super) fn controls_for(
        &mut self,
        frame: &RgbaImage,
    ) -> Result<Vec<AccessibleControl>, DriverError> {
        if let Some((cached, controls)) = &self.controls_cache {
            if cached == frame {
                return Ok(controls.clone());
            }
        }
        let (w, h) = (frame.width() as i32, frame.height() as i32);
        let controls: Vec<AccessibleControl> = self
            .screen
            .accessible_controls()?
            .into_iter()
            .filter(|c| {
                let (x, y, cw, ch) = c.rect;
                let (cx, cy) = (x + cw as i32 / 2, y + ch as i32 / 2);
                !c.name.trim().is_empty() && cx >= 0 && cy >= 0 && cx < w && cy < h
            })
            .collect();
        self.controls_cache = Some((frame.clone(), controls.clone()));
        Ok(controls)
    }

    /// [`Self::resolve`], but a target that is not on screen is looked for
    /// by scrolling: down a page at a time to the bottom, then up to the
    /// top. A web driver scrolls an element into view before acting on it;
    /// pixels have no element to scroll to, so the only way to find text
    /// below the fold is to bring it into the frame and read again. Without
    /// this, every field below the first screen of a long form was "not on
    /// the current screen" (plan 15, finding 7).
    ///
    /// Deterministic for replay: a replay starts from the same page state
    /// the recording did and runs the same search, so it stops at the same
    /// scroll position. An edge is detected by the OCR'd text not changing
    /// across a scroll, and [`MAX_SCROLL_PAGES`] bounds the search when OCR
    /// noise keeps two frames of one position from reading identically.
    ///
    /// Only actions search. `element_exists` stays a pure read of the
    /// current frame, because it is what auto-wait polls: a poll that
    /// scrolled would move the page on every tick.
    pub(super) fn resolve_scrolling(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<OcrHit>, DriverError> {
        let (mut lines, hit) = self.look(selector)?;
        // The taskbar does not scroll, and the Start logo is never text a
        // scrolled reading could stand in for.
        if hit.is_some() || selector.name.as_deref().map(str::trim) == Some(start::LABEL) {
            return Ok(hit);
        }
        vision_log(|| {
            let read: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
            format!("[{selector}] not on screen - searching by scrolling. OCR read: {read:?}")
        });
        for notches in [-SCROLL_NOTCHES_PER_PAGE, SCROLL_NOTCHES_PER_PAGE] {
            for _ in 0..MAX_SCROLL_PAGES {
                self.screen.scroll(notches)?;
                let next = self.lines()?;
                if let Some(hit) = Self::resolve_in(&next, selector) {
                    return Ok(Some(hit));
                }
                let edge = Self::same_text(&next, &lines);
                lines = next;
                if edge {
                    break;
                }
            }
        }
        Ok(None)
    }

    /// Scroll one way until the view stops moving (or the page bound).
    pub(super) fn scroll_to_edge(&mut self, notches: i32) -> Result<(), DriverError> {
        let mut lines = self.lines()?;
        for _ in 0..MAX_SCROLL_PAGES {
            self.screen.scroll(notches)?;
            let next = self.lines()?;
            if Self::same_text(&next, &lines) {
                return Ok(());
            }
            lines = next;
        }
        Ok(())
    }

    pub(super) fn require(&mut self, selector: &UiaSelector) -> Result<OcrHit, DriverError> {
        self.resolve_scrolling(selector)?.ok_or_else(|| {
            if selector.name.as_deref().map(str::trim) == Some(start::LABEL) {
                return DriverError::Uia(
                    "vision: Windows Start button unavailable: expected one visible bottom-taskbar logo"
                        .into(),
                );
            }
            // Calculator's `=` and `−` are never read at all: a glyph made
            // only of strokes is not text to an OCR detector. Saying so
            // beats leaving an author to hunt for a key that is on screen.
            let symbol_only = selector.name.as_deref().is_some_and(|name| {
                !name.trim().is_empty() && !name.chars().any(char::is_alphanumeric)
            });
            DriverError::Uia(format!(
                "vision: no OCR line or word matches selector [{selector}], \
                 after scrolling the window to the bottom and back to the top{}",
                if symbol_only {
                    ". OCR often cannot read a control that shows only a symbol; if the \
                     app takes keyboard input, a bare `Type <symbol>` presses that key instead"
                } else {
                    ""
                }
            ))
        })
    }
}

// These tests live in `tests/unit/vision/look.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/vision/look.rs"]
mod tests;

// These tests live in `tests/unit/vision/word_matching_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/vision/word_matching_tests.rs"]
mod word_matching_tests;
