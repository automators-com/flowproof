//! What an OCR reading is: its lines, words and hits, the engine that produces them, and how two readings of one screen merge.

use super::*;

/// One recognized word, in window-relative pixel coordinates. Words are
/// what make a dense screen addressable: a spreadsheet row OCRs as one
/// line, and only its words can be clicked individually.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrWord {
    pub text: String,
    pub rect: PixelRect,
}

/// One recognized line of text, in window-relative pixel coordinates,
/// with the words it is made of.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrLine {
    pub text: String,
    pub rect: PixelRect,
    /// The line's words, left to right. Engines that report per-word boxes
    /// fill this with real geometry; [`OcrLine::new`] estimates it.
    pub words: Vec<OcrWord>,
}

impl OcrLine {
    /// A line whose word boxes are ESTIMATED by splitting its rect in
    /// proportion to each word's character count. Real per-word geometry
    /// is always better, so this is only for engines that cannot report
    /// it; a proportional split is right for a monospaced screen and
    /// approximate for anything else, which is enough to land a click
    /// inside the intended word.
    pub fn new(text: impl Into<String>, rect: PixelRect) -> Self {
        let text = text.into();
        let (x, y, w, h) = rect;
        let total: usize = text.chars().filter(|c| !c.is_whitespace()).count().max(1);
        let per_char = w as f32 / total as f32;
        let mut words = Vec::new();
        let mut consumed = 0usize;
        for word in text.split_whitespace() {
            let len = word.chars().count();
            let start = x + (consumed as f32 * per_char).round() as i32;
            let width = (len as f32 * per_char).round().max(1.0) as u32;
            words.push(OcrWord {
                text: word.to_string(),
                rect: (start, y, width, h),
            });
            consumed += len;
        }
        Self { text, rect, words }
    }
}

/// A resolved anchor: the text that matched and the box it occupies. A
/// hit is a whole line, a single word, or a run of adjacent words - the
/// caller does not care which, it just clicks or reads the box.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct OcrHit {
    pub(super) text: String,
    pub(super) rect: PixelRect,
    /// Sort key for `nth`: the parent line's top edge, then the hit's own
    /// left edge. Fable's ordinal rule is top-to-bottom then
    /// left-to-right, and a word must sort by the ROW it sits in rather
    /// than its own top edge, which wobbles by a pixel or two across a
    /// line of mixed-height glyphs.
    pub(super) order: (i32, i32),
    /// The box is the CONTROL itself - found in the accessibility tree -
    /// not text standing for it. A label's relation (`right_of`, `below`)
    /// says where its field is from the label; a control needs no such
    /// guess, and an action lands inside it whatever the relation.
    pub(super) control: bool,
}

impl OcrHit {
    pub(super) fn center(&self) -> (i32, i32) {
        let (x, y, w, h) = self.rect;
        (x + w as i32 / 2, y + h as i32 / 2)
    }
}

/// The smallest box containing both, used to join a run of adjacent words
/// into one clickable anchor.
pub(crate) fn union(a: PixelRect, b: PixelRect) -> PixelRect {
    let (ax, ay, aw, ah) = a;
    let (bx, by, bw, bh) = b;
    let left = ax.min(bx);
    let top = ay.min(by);
    let right = (ax + aw as i32).max(bx + bw as i32);
    let bottom = (ay + ah as i32).max(by + bh as i32);
    (
        left,
        top,
        (right - left).max(0) as u32,
        (bottom - top).max(0) as u32,
    )
}

/// Text recognition over a captured frame.
pub trait OcrEngine {
    fn recognize(&mut self, frame: &RgbaImage) -> Result<Vec<OcrLine>, DriverError>;

    /// A closer reading of the same frame, `scale` times its size, taken
    /// when a target was not found in the first. Coordinates are the
    /// frame's own.
    fn recognize_closer(
        &mut self,
        frame: &RgbaImage,
        _scale: u32,
    ) -> Result<Vec<OcrLine>, DriverError> {
        self.recognize(frame)
    }

    /// The frame read `scale` times its size because its text is too small
    /// to read well (see [`MIN_TEXT_PX`]) - words, where
    /// [`Self::recognize_closer`] is tuned for lone glyphs such as keys.
    /// Coordinates are the frame's own.
    fn recognize_small_text(
        &mut self,
        frame: &RgbaImage,
        scale: u32,
    ) -> Result<Vec<OcrLine>, DriverError> {
        self.recognize_closer(frame, scale)
    }
}

/// Text below this height, the median OCR box in pixels, is read again
/// enlarged as well. Measured on a host terminal through Citrix: Windows
/// OCR read 12px-tall Consolas right, and 9px-tall Courier - a terminal's
/// font - as `XE30` for `XB30`, `Ahgabe` for `Abgabe`, `o, oo` for
/// `0,00`, its one-pixel strokes too thin to tell `B` from `E`.
pub(super) const MIN_TEXT_PX: f32 = 12.0;

/// The text height small text is enlarged to: three times for 9px text.
pub(super) const SMALL_TEXT_TARGET_PX: f32 = 24.0;

/// `first`'s lines, then each of `second`'s that is not the same text in
/// the same place - a line both read once, so `the 2nd "Total"` still
/// counts what is on screen. Readings that DIFFER where they overlap are
/// both kept: `Sta ndard` from one and `Standard` from the other, and an
/// anchor matches whichever is right.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn merge_readings(first: Vec<OcrLine>, second: Vec<OcrLine>) -> Vec<OcrLine> {
    // Case and punctuation aside - one engine keeps a colon the other
    // drops - but not spacing: `Sta ndard` is a different reading.
    let fold = |t: &str| {
        t.chars()
            .filter(|c| c.is_alphanumeric() || c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let centre_in = |(x, y, w, h): PixelRect, (ox, oy, ow, oh): PixelRect| {
        let (cx, cy) = (x + w as i32 / 2, y + h as i32 / 2);
        cx >= ox && cy >= oy && cx < ox + ow as i32 && cy < oy + oh as i32
    };
    let mut merged = first;
    let kept = merged.len();
    for line in second {
        let seen = merged[..kept].iter().any(|m| {
            fold(&m.text) == fold(&line.text)
                && (centre_in(line.rect, m.rect) || centre_in(m.rect, line.rect))
        });
        if !seen {
            merged.push(line);
        }
    }
    merged
}

// These tests live in `tests/unit/vision/ocr.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/vision/ocr.rs"]
mod tests;
