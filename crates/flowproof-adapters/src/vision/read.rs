//! Reading the screen: one OCR pass per distinct frame, closer looks, a region or a cell read on its own, and the read-back count after typing.

use super::*;

impl<S: VisionScreen, E: OcrEngine> VisionAppDriver<S, E> {
    /// How a typed value is recognised on screen: letters and digits only,
    /// lowercased, because OCR drops punctuation (plan 15, finding 6). A
    /// value of eight or more gives TWO keys, either of which will do: its
    /// first six, and the six before its last two. The head, because a
    /// value's last characters are where OCR stumbles - `Quokka77` was read
    /// `Quokka/`; the near-tail, because a value longer than its field
    /// scrolls and leaves only the end in view. A shorter value is its own
    /// key; under three characters, none - too short to tell from the page.
    ///
    /// Arithmetic operators split a value into pieces keyed apart: keystrokes
    /// like `12+30=` are an instruction to the app, not text it shows back -
    /// Calculator showed `42`, and the key `1230` failed a typing that had
    /// worked.
    ///
    /// Keys and the screen are compared with OCR's look-alike glyphs folded
    /// on both sides (see `key_count` and `flowproof_driver::ocr_fold`): typed `5,00` read
    /// back as `5, oo` on a terminal screen, and was taken for a typing
    /// that never arrived.
    pub(super) fn readback_keys(text: &str) -> Vec<String> {
        let mut keys: Vec<String> = text
            .split(['+', '*', '/', '=', '×', '÷'])
            .flat_map(|piece| {
                let chars: Vec<char> = piece
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .flat_map(char::to_lowercase)
                    .collect();
                let n = chars.len();
                match n {
                    0..=2 => Vec::new(),
                    3..=7 => vec![chars.iter().collect()],
                    _ => vec![
                        chars[..6].iter().collect(),
                        chars[n - 8..n - 2].iter().collect(),
                    ],
                }
            })
            .collect();
        keys.dedup();
        keys
    }

    /// Note how often a value's read-back keys are on screen just before it
    /// is typed - the baseline `typed_value_arrived` compares against.
    pub(super) fn count_before_typing(&mut self, text: &str) -> Result<(), DriverError> {
        vision_log(|| format!("typing {} character(s)", text.chars().count()));
        let keys = Self::readback_keys(text);
        self.typed_baseline = if keys.is_empty() {
            None
        } else {
            let before = self.readback_counts(&keys)?;
            Some((keys, before))
        };
        Ok(())
    }

    /// How many times each key is on screen now. Across a caret blink both
    /// readings count, and the higher one is the answer.
    pub(super) fn readback_counts(&mut self, keys: &[String]) -> Result<Vec<usize>, DriverError> {
        let readings = self.steady_lines()?;
        let counts: Vec<usize> = keys
            .iter()
            .map(|key| {
                readings
                    .iter()
                    .map(|lines| Self::key_count(lines, key))
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        vision_log(|| {
            format!(
                "read-back: {} key(s) on screen {counts:?} times",
                keys.len()
            )
        });
        Ok(counts)
    }

    pub(super) fn key_count(lines: &[OcrLine], key: &str) -> usize {
        lines
            .iter()
            .map(|l| {
                let text: String = l
                    .text
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .flat_map(char::to_lowercase)
                    .collect();
                let key = flowproof_driver::ocr_fold(key);
                flowproof_driver::ocr_fold(&text).matches(&key).count()
            })
            .sum()
    }

    /// OCR a frame, reusing the reading of the last identical one. OCR is
    /// deterministic, and one step reads the same screen several times -
    /// reveal, wait, act - so a replayed Calculator flow spent a minute and
    /// a half re-reading pixels it had already read, its closer looks the
    /// costliest of all.
    pub(super) fn read(
        &mut self,
        frame: &RgbaImage,
        scale: u32,
    ) -> Result<Vec<OcrLine>, DriverError> {
        let slot = CLOSER_SCALES
            .iter()
            .position(|s| *s == scale)
            .map_or(0, |i| i + 1);
        if let Some((cached, lines)) = &self.read_cache[slot] {
            if cached == frame {
                return Ok(lines.clone());
            }
        }
        let lines = if scale > 1 {
            self.ocr.recognize_closer(frame, scale)?
        } else {
            let first = self.ocr.recognize(frame)?;
            self.with_small_text_enlarged(frame, first)
        };
        self.read_cache[slot] = Some((frame.clone(), lines.clone()));
        Ok(lines)
    }

    /// A screen whose text is too small to read well is read again,
    /// enlarged until its text is [`SMALL_TEXT_TARGET_PX`] tall, and that
    /// reading leads: OCR engines lose the strokes that tell letters apart
    /// on small text. The screen-size reading follows it (see
    /// `merge_readings`), so whatever it read stays readable - a widening,
    /// never a loss. Screens of ordinary text are read once, as before.
    pub(super) fn with_small_text_enlarged(
        &mut self,
        frame: &RgbaImage,
        first: Vec<OcrLine>,
    ) -> Vec<OcrLine> {
        let words: Vec<OcrWord> = first.iter().flat_map(|l| l.words.clone()).collect();
        if words.is_empty() {
            return first;
        }
        let height = text_height(&words);
        if height >= MIN_TEXT_PX {
            return first;
        }
        let scale = (SMALL_TEXT_TARGET_PX / height).ceil().clamp(2.0, 3.0) as u32;
        match self.ocr.recognize_small_text(frame, scale) {
            Ok(enlarged) if !enlarged.is_empty() => {
                vision_log(|| format!("text {height}px tall: also read at {scale}x"));
                merge_readings(enlarged, first)
            }
            _ => first,
        }
    }

    pub(super) fn lines(&mut self) -> Result<Vec<OcrLine>, DriverError> {
        let frame = self.screen.frame()?;
        self.frame_height = frame.height();
        self.read(&frame, 1)
    }

    /// One reading per distinct frame across a caret blink. A text caret
    /// blinking beside freshly typed text merges with its last characters:
    /// `Quokka77` beside the caret was read as `Quokka/` (plan 15). Two
    /// captures half a blink apart differ only when something blinks, and
    /// then both are read, so a check sees the caret-free reading too. An
    /// unchanging screen costs one OCR pass, as before.
    pub(super) fn steady_lines(&mut self) -> Result<Vec<Vec<OcrLine>>, DriverError> {
        let first = self.screen.frame()?;
        let gap = self.screen.blink_gap();
        if !gap.is_zero() {
            std::thread::sleep(gap);
        }
        let second = self.screen.frame()?;
        self.frame_height = second.height();
        let mut readings = vec![self.read(&second, 1)?];
        if first != second {
            readings.push(self.read(&first, 1)?);
        }
        Ok(readings)
    }

    /// The ink on screen that no reading in `lines` covers (see
    /// `vision_grid::unread_ink`), each run read on its own, enlarged.
    pub(super) fn read_unread_ink(&mut self, frame: &RgbaImage, lines: &[OcrLine]) -> Vec<OcrLine> {
        let mut found = Vec::new();
        for spot in unread_ink(frame, lines) {
            let read = self.read_region(frame, spot);
            vision_log(|| {
                let texts: Vec<&str> = read.iter().map(|l| l.text.as_str()).collect();
                format!("unread ink at {spot:?} reads {texts:?}")
            });
            found.extend(read);
        }
        found
    }

    /// Each line of text in `lines` read again as its own strip of the
    /// frame, enlarged, with nothing else in view (see `read_region`).
    pub(super) fn line_by_line(&mut self, frame: &RgbaImage, lines: &[OcrLine]) -> Vec<OcrLine> {
        let mut strips = Vec::new();
        for (top, height) in text_lines(lines) {
            let pad = height as i32 / 2;
            let strip = (0, top - pad, frame.width(), height + 2 * pad as u32);
            strips.extend(self.read_region(frame, strip));
        }
        strips
    }

    /// One rectangle of the frame read on its own, by the same engines as
    /// the screen, its boxes back in window coordinates. It is enlarged
    /// three times and set in a margin of its own background: a text
    /// detector needs clear space around text. A read that fails is
    /// nothing read.
    pub(super) fn read_region(&mut self, frame: &RgbaImage, rect: PixelRect) -> Vec<OcrLine> {
        const SCALE: u32 = 3;
        let (x, y, w, h) = rect;
        let (fw, fh) = frame.dimensions();
        let x0 = x.clamp(0, fw as i32 - 1) as u32;
        let y0 = y.clamp(0, fh as i32 - 1) as u32;
        let (w, h) = (w.min(fw - x0).max(1), h.min(fh - y0).max(1));
        let crop = image::imageops::crop_imm(frame, x0, y0, w, h).to_image();
        let big = image::imageops::resize(
            &crop,
            w * SCALE,
            h * SCALE,
            image::imageops::FilterType::CatmullRom,
        );
        let margin = h * SCALE / 2;
        let background = *big.get_pixel(0, 0);
        let mut canvas = RgbaImage::from_pixel(
            big.width() + 2 * margin,
            big.height() + 2 * margin,
            background,
        );
        image::imageops::overlay(&mut canvas, &big, margin as i64, margin as i64);
        let back = |(cx, cy, cw, ch): PixelRect| -> PixelRect {
            let scale = SCALE as i32;
            (
                x0 as i32 + (cx - margin as i32) / scale,
                y0 as i32 + (cy - margin as i32) / scale,
                (cw / SCALE).max(1),
                (ch / SCALE).max(1),
            )
        };
        let lines = self.ocr.recognize(&canvas).unwrap_or_default();
        lines
            .into_iter()
            .map(|l| OcrLine {
                rect: back(l.rect),
                words: l
                    .words
                    .into_iter()
                    .map(|w| OcrWord {
                        rect: back(w.rect),
                        text: w.text,
                    })
                    .collect(),
                text: l.text,
            })
            .collect()
    }

    /// A cell's text. The screen-size reading comes first: it is the
    /// reading that found the cell's header and row, and on a Windows
    /// runner it read every cell right where a crop read with ocrs alone
    /// gave `Z830` for `XB30`, and an enlarged crop through JPEG gave `83`.
    /// The cell's own box is read only when that reading put nothing in it,
    /// as with a short value a screen-wide pass can drop.
    pub(super) fn read_cell(&mut self, frame: &RgbaImage, cell: &GridCell) -> String {
        if !cell.text.is_empty() {
            return cell.text.clone();
        }
        let lines = self.read_region(frame, cell.rect);
        let text = reading(&lines);
        vision_log(|| format!("cell {:?} read on its own as {text:?}", cell.rect));
        text
    }
}

// These tests live in `tests/unit/vision/read.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/vision/read.rs"]
mod tests;
