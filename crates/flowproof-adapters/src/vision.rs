//! The pixels-only adapter (`vision`): Citrix, RDP, or any window driven
//! without an accessibility API. Perception is OCR over captured frames;
//! action is OS-level input injection at coordinates. Nothing else — this
//! is the provenance for apps where only pixels exist.
//!
//! Addressing model: OCR lines are the elements. A text anchor matches a
//! line (exact first, then prefix — the same semantics accessible-name
//! anchors have elsewhere), `nth` disambiguates in reading order, and the
//! selector's `relation` says where the ACTION lands relative to the
//! match: `inside` (buttons — click the text itself) or `right_of` (form
//! fields — the input box sits beside its label). Tree-backed drivers
//! ignore `relation`; here it is the difference between clicking a label
//! and clicking the field next to it.
//!
//! Layering mirrors the SAP adapter: [`VisionAppDriver`] is generic over
//! a [`VisionScreen`] (capture + input; Windows impl = GDI + SendInput)
//! and an [`OcrEngine`] ([`OcrsEngine`] — the pure-Rust `ocrs` models —
//! in production, scripted fakes in tests). The full pipeline is
//! exercised with REAL OCR against synthetically rendered screens in CI.

use std::time::Duration;

use flowproof_driver::{AppDriver, DriverError, KeyMod, PixelRect, ScrollTo, UiaSelector};
use image::RgbaImage;

use crate::vision_grid::{
    header_lines, lines_in_reading_order, locate_cell, reading, text_height, text_lines,
    unread_ink, GridCell,
};

mod ocr;
mod start;
pub use ocr::*;
mod screen;
pub use screen::*;
mod ocrs_engine;
pub use ocrs_engine::*;
mod auto_ocr;
pub use auto_ocr::*;
mod look;
mod matching;
mod read;
pub(crate) use matching::*;
mod act;
mod app_driver;

/// A field a label names: its box, and the point that enters it.
type FieldAt = (PixelRect, (i32, i32));

/// An element vision can address on the current frame, and where a click
/// on it lands - both window-relative.
#[derive(Debug, Clone, PartialEq)]
pub struct VisionTarget {
    pub text: String,
    pub rect: PixelRect,
    pub point: (i32, i32),
}

/// How far right of a label's right edge the field click lands, as a
/// multiple of the label's own height — scale-invariant and inside the
/// input box on typical form layouts.
const RIGHT_OF_GAP_FACTOR: u32 = 1;

/// Wheel notches per search step. A browser scrolls about 100px a notch,
/// so five move well under one screen of a maximized window and
/// consecutive frames overlap: a line straddling the fold is read whole in
/// one of them.
const SCROLL_NOTCHES_PER_PAGE: i32 = 5;

/// Search steps per direction before giving up. Bounds the cost of a
/// target that is not on the page at all, and of OCR noise that keeps an
/// edge from ever reading as "no change".
const MAX_SCROLL_PAGES: usize = 20;

/// `FLOWPROOF_VISION_LOG=1` prints, to stderr, what each vision action
/// matched (the OCR text and its box), the point it acted on, each scroll,
/// and the typed-value read-back counts. A pixels-only run has no DOM to
/// inspect afterwards; this is the record of where the clicks went, which
/// is the first question when a Citrix flow misbehaves (plan 15, finding
/// 26). Never the typed text or its read-back keys - the driver sees
/// resolved values, and one may be a password.
fn vision_log(message: impl FnOnce() -> String) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| {
        std::env::var("FLOWPROOF_VISION_LOG").is_ok_and(|v| !v.is_empty() && v != "0")
    }) {
        eprintln!("[vision] {}", message());
    }
}

/// Wheel notches to bring an action point that fell past the window's edge
/// back inside it - a couple of lines, not a page.
const EDGE_NUDGE_NOTCHES: i32 = 2;

/// `AppDriver` over frames + OCR + injected input.
pub struct VisionAppDriver<S: VisionScreen, E: OcrEngine> {
    screen: S,
    ocr: E,
    /// The last `type_text`: its value's read-back keys and how many times
    /// each was on screen BEFORE typing - see `typed_value_arrived`.
    typed_baseline: Option<(Vec<String>, Vec<usize>)>,
    /// Height of the last frame read, to keep action points inside it.
    frame_height: u32,
    /// The last frame read and its reading, at screen size and each closer
    /// scale.
    read_cache: [Option<(RgbaImage, Vec<OcrLine>)>; 1 + CLOSER_SCALES.len()],
    /// The accessible controls read with the last frame, for as long as
    /// that frame is what the screen shows: a tree walk costs more than a
    /// look, and one step looks several times.
    controls_cache: Option<(RgbaImage, Vec<AccessibleControl>)>,
    window_title: Option<String>,
    /// The last table cell a lookup found (see `vision_grid`): where its
    /// first character sits and how wide it is, for the action that follows.
    last_cell: Option<GridCell>,
}

impl<S: VisionScreen, E: OcrEngine> VisionAppDriver<S, E> {
    pub fn with_parts(screen: S, ocr: E) -> Self {
        Self {
            screen,
            ocr,
            typed_baseline: None,
            frame_height: 0,
            read_cache: [None, None, None],
            controls_cache: None,
            window_title: None,
            last_cell: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn screen_for_tests(&self) -> &S {
        &self.screen
    }

    /// Everything on the current frame an anchor could address - each OCR
    /// line and each word of a line with more than one - and the point a
    /// click on it would land, window-relative. What the grounding
    /// benchmark scores; it reads the screen and touches nothing.
    pub fn targets(&mut self) -> Result<Vec<VisionTarget>, DriverError> {
        let target = |text: &str, rect: PixelRect| {
            let (x, y, w, h) = rect;
            VisionTarget {
                text: text.trim().to_string(),
                rect,
                point: (x + w as i32 / 2, y + h as i32 / 2),
            }
        };
        let mut targets = Vec::new();
        let frame = self.screen.frame()?;
        self.frame_height = frame.height();
        for line in self.read(&frame, 1)? {
            if line.text.trim().is_empty() {
                continue;
            }
            targets.push(target(&line.text, line.rect));
            if line.words.len() > 1 {
                targets.extend(line.words.iter().map(|w| target(&w.text, w.rect)));
            }
        }
        for control in self.controls_for(&frame)? {
            targets.push(target(&control.name, control.rect));
        }
        let text: Vec<PixelRect> = targets.iter().map(|t| t.rect).collect();
        for (name, rect) in Self::icons(&frame, &text) {
            targets.push(target(&name, rect));
        }
        Ok(targets)
    }

    /// Where `Click the nth "<name>"` would land on the current frame, window-
    /// relative, without scrolling or clicking - `None` when nothing
    /// matches. The same resolution an action takes, minus the search.
    pub fn locate_point(
        &mut self,
        name: &str,
        nth: u32,
        relation: &str,
    ) -> Result<Option<(i32, i32)>, DriverError> {
        let selector = UiaSelector {
            name: Some(name.to_string()),
            nth: (nth > 1).then_some(nth),
            relation: Some(relation.to_string()),
            ..UiaSelector::default()
        };
        let Some(hit) = self.resolve(&selector)? else {
            return Ok(None);
        };
        let point = Self::action_point(&hit, &selector, relation);
        Ok(Some(
            match self.drawn_field_at(&hit, &selector, relation)? {
                Some((_, at)) => at,
                None => point,
            },
        ))
    }

    /// Screen origin of the attached window.
    pub fn window_origin(&mut self) -> Result<(i32, i32), DriverError> {
        self.screen.window_origin()
    }
}

/// The closer looks a missed target gets, in order: the frame at twice its
/// size, then three times. Calculator's `1` was found at 2x in one framing
/// and only at 3x - read as `I` - in another a few pixels narrower.
const CLOSER_SCALES: [u32; 2] = [2, 3];

/// An anchor naming an icon by its pixels: `icon:` and the icon's hash.
const ICON_PREFIX: &str = "icon:";

/// Bits of an icon hash that may differ and still be the same icon: room
/// for anti-aliasing and a hover tint, not for a different glyph.
const ICON_TOLERANCE: u32 = 10;

/// Two captures of one window that differ in no more than a blinking
/// caret: a 2px-wide, line-tall strip, or a few hundred pixels of a large
/// window. A screen that holds still apart from its caret has settled; one
/// whose caret alone kept frames from matching never would.
#[cfg_attr(not(windows), allow(dead_code))]
fn nearly_same(a: &RgbaImage, b: &RgbaImage) -> bool {
    if a.dimensions() != b.dimensions() {
        return false;
    }
    let allowed = (a.width() as usize * a.height() as usize / 4000).max(64);
    a.pixels()
        .zip(b.pixels())
        .filter(|(p, q)| p != q)
        .take(allowed + 1)
        .count()
        <= allowed
}

/// Two frames the same but for a text caret: nothing differs, or all that
/// differs fits in a strip a caret's width. Stricter than [`nearly_same`],
/// which forgives a few hundred pixels anywhere: a checkbox's tick is fewer
/// than that, and a tick taken for "nothing happened" would be clicked
/// off again.
fn only_caret_differs(a: &RgbaImage, b: &RgbaImage) -> bool {
    if a.dimensions() != b.dimensions() {
        return false;
    }
    let (mut left, mut right, mut top, mut bottom) = (u32::MAX, 0, u32::MAX, 0);
    for ((x, y, p), q) in a.enumerate_pixels().zip(b.pixels()) {
        if p != q {
            left = left.min(x);
            right = right.max(x);
            top = top.min(y);
            bottom = bottom.max(y);
        }
    }
    left == u32::MAX || (right - left < CARET_WIDTH && bottom - top < CARET_HEIGHT)
}

/// A text caret at 150% scaling, with a pixel of anti-aliasing each side.
const CARET_WIDTH: u32 = 4;

/// A caret is a line tall: a large font at 150%, with room.
const CARET_HEIGHT: u32 = 64;

/// How often a click's effect is looked for.
const CLICK_POLL: Duration = Duration::from_millis(100);

/// The top of a frame where a window draws its caption buttons, in
/// physical pixels: 32px tall at 100% scaling, 48px at 150%. Windows
/// reports no button rectangles for a UWP frame (Calculator's come back
/// empty), so the band is fixed rather than asked for.
const CAPTION_BAND: i32 = 48;

/// The production screen on Windows: GDI capture of the attached window +
/// SendInput at absolute coordinates, via the driver crate's backend.
#[cfg(windows)]
pub mod native;

#[cfg(windows)]
impl VisionAppDriver<native::NativeScreen, AutoOcr> {
    /// The production driver: GDI + SendInput + [`AutoOcr`].
    pub fn new() -> Result<Self, DriverError> {
        // Before any window rectangle or capture: at display scaling, an
        // unaware process gets scaled rectangles and physical captures.
        flowproof_driver::gdi::ensure_dpi_aware();
        let ocr = AutoOcr::new()?;
        vision_log(|| format!("reading with {} OCR", ocr.name()));
        Ok(Self::with_parts(native::NativeScreen::new(), ocr))
    }
}

/// Scripted screen and OCR for tests — the whole record→trace→replay
/// pipeline runs against these on any platform (pair the fake screen with
/// the REAL `OcrsEngine` for end-to-end OCR coverage).
pub mod fake;

// These tests live in `tests/unit/vision/model_source_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/vision/model_source_tests.rs"]
mod model_source_tests;

// `tests/unit/vision/tests.rs` holds the helpers the unit tests share and the tests of
// this file's own functions; the other tests sit beside each file under `vision/`.
#[cfg(test)]
#[path = "../tests/unit/vision/tests.rs"]
mod tests;

/// Plan 15, finding 7: a target below the fold. Each fake frame is one
/// scroll position, and its OCR is chosen by the frame itself, so the
/// driver only ever learns what is on screen by scrolling to it.
// These tests live in `tests/unit/vision/scroll_search_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/vision/scroll_search_tests.rs"]
mod scroll_search_tests;

// These tests live in `tests/unit/vision/word_matching_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../tests/unit/vision/word_matching_tests.rs"]
mod word_matching_tests;
