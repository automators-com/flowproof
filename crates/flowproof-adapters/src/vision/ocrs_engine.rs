//! The production OCR engine: the `ocrs` models, how they are downloaded and checked, and how their output becomes lines and words.

use super::*;

/// The production OCR engine: `ocrs` (pure-Rust ONNX inference via rten).
/// Models are cached under `FLOWPROOF_OCR_MODEL_DIR` (default
/// `~/.cache/flowproof/ocrs`) and downloaded on first use — fail-closed
/// with a clear message when offline.
pub struct OcrsEngine {
    engine: ocrs::OcrEngine,
}

/// The current ocrs models (the `.onnx` files `ocrs-cli` downloads, as
/// published 2026-09-13), attached unmodified to a release of this
/// repository so the bytes cannot change under us; see that release's
/// NOTICE.md (CC BY-SA 4.0). Neither upstream source works on its own: the
/// author's S3 bucket names only "the latest" models and has refused the
/// `.rten` names (#806), and the Hugging Face repository holds the January
/// 2024 models, which this ocrs misreads - every cold vision run failed on
/// them from the day they replaced a cached S3 copy.
pub(super) const MODEL_BASE_URL: &str =
    "https://github.com/automators-com/flowproof/releases/download/ocrs-models-2026-09-13";
/// Each model as `(cached name, published name, SHA-256 of its bytes)`.
/// rten picks the format from the extension, so these are cached as
/// `.onnx`; an older `.rten` cache is not used.
pub(super) type Model = (&'static str, &'static str, &'static str);
pub(super) const DETECTION_MODEL: Model = (
    "text-detection.onnx",
    "text-detection.onnx",
    "a917b23dbd9524b465df7e922641b3ff2981623df4ded5a0234004ef2fee7cfe",
);
pub(super) const RECOGNITION_MODEL: Model = (
    "text-recognition.onnx",
    "text-recognition.onnx",
    "86c145c2edb96c8caed5b1ebb8f44d706408922211451c309c625157dd6061c5",
);

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(super) fn model_url(published: &str) -> String {
    format!("{MODEL_BASE_URL}/{published}")
}

impl OcrsEngine {
    pub fn new() -> Result<Self, DriverError> {
        let dir = Self::model_dir()?;
        let detection = Self::ensure_model(&dir, DETECTION_MODEL)?;
        let recognition = Self::ensure_model(&dir, RECOGNITION_MODEL)?;
        let load = |path: &std::path::Path| {
            rten::Model::load_file(path)
                .map_err(|e| DriverError::Uia(format!("vision: loading {}: {e}", path.display())))
        };
        let engine = ocrs::OcrEngine::new(ocrs::OcrEngineParams {
            detection_model: Some(load(&detection)?),
            recognition_model: Some(load(&recognition)?),
            ..Default::default()
        })
        .map_err(|e| DriverError::Uia(format!("vision: initializing OCR engine: {e}")))?;
        Ok(Self { engine })
    }

    pub(super) fn model_dir() -> Result<std::path::PathBuf, DriverError> {
        if let Ok(dir) = std::env::var("FLOWPROOF_OCR_MODEL_DIR") {
            return Ok(std::path::PathBuf::from(dir));
        }
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .map_err(|_| {
                DriverError::Uia(
                    "vision: cannot locate a model cache dir (set FLOWPROOF_OCR_MODEL_DIR)".into(),
                )
            })?;
        Ok(std::path::PathBuf::from(home)
            .join(".cache")
            .join("flowproof")
            .join("ocrs"))
    }

    pub(super) fn ensure_model(
        dir: &std::path::Path,
        model: Model,
    ) -> Result<std::path::PathBuf, DriverError> {
        Self::ensure_model_from(dir, model, &model_url(model.1))
    }

    /// The model at `dir/<cached name>`, downloaded from `url` when it is
    /// missing or is not the pinned bytes.
    ///
    /// Two installs at once used to write the same `<name>.part` and rename
    /// it into place: the second rename found it gone ("installing
    /// text-detection.rten: No such file or directory"), or a rename landed
    /// while the other was still writing and a torn model was installed and
    /// trusted for good - OCR then read garbage. Every install now writes
    /// its own temp file, and only bytes matching the pinned SHA-256 are
    /// installed or trusted.
    pub(super) fn ensure_model_from(
        dir: &std::path::Path,
        (name, _, sha256): Model,
        url: &str,
    ) -> Result<std::path::PathBuf, DriverError> {
        let path = dir.join(name);
        if std::fs::read(&path).is_ok_and(|bytes| sha256_hex(&bytes) == sha256) {
            return Ok(path);
        }
        std::fs::create_dir_all(dir)
            .map_err(|e| DriverError::Uia(format!("vision: creating {}: {e}", dir.display())))?;
        // One retry: model downloads are ~10 MB and a transient hiccup
        // should not fail a whole recording session. A download that ends
        // early is a hiccup too, and the checksum is what catches it.
        let mut bytes = Vec::new();
        let mut last_err = String::new();
        for attempt in 0..2 {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_secs(2));
                bytes.clear();
            }
            let result = ureq::get(url)
                .call()
                .map_err(|e| e.to_string())
                .and_then(|response| {
                    std::io::Read::read_to_end(&mut response.into_body().into_reader(), &mut bytes)
                        .map_err(|e| e.to_string())
                })
                .and_then(|_| {
                    let got = sha256_hex(&bytes);
                    if got == sha256 {
                        Ok(())
                    } else {
                        Err(format!(
                            "{} bytes with SHA-256 {got}, not the pinned {sha256}",
                            bytes.len()
                        ))
                    }
                });
            match result {
                Ok(_) => break,
                Err(e) if attempt == 0 => last_err = e,
                Err(e) => {
                    return Err(DriverError::Uia(format!(
                        "vision: downloading OCR model {url}: {e} (first attempt: {last_err}) — \
                         download that file yourself and save it as {name} in {}, \
                         or point FLOWPROOF_OCR_MODEL_DIR at a folder holding it",
                        dir.display()
                    )));
                }
            }
        }
        // Write-then-rename so a torn write never poses as a model, through
        // a temp file of this install's own: a concurrent install of the
        // same model writes and renames its own, and both renames place the
        // same verified bytes.
        static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let tmp = dir.join(format!(
            "{name}.{}-{}.part",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::write(&tmp, &bytes)
            .map_err(|e| DriverError::Uia(format!("vision: writing {}: {e}", tmp.display())))?;
        std::fs::rename(&tmp, &path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            DriverError::Uia(format!("vision: installing {name}: {e}"))
        })?;
        Ok(path)
    }
}

/// Assign each recognized character to the DETECTED word box it sits in,
/// giving every word both its text and its true geometry.
///
/// The two facts that force this shape:
///
/// - ocrs infers words purely from space characters the recognizer emits,
///   and on a sparse layout it emits none. A 3x3 digit grid with 120px
///   between columns came back as the single words `4 56` and `789`,
///   leaving every cell but the first unaddressable.
/// - Its per-character rects cannot rescue that, because they are
///   APPROXIMATE: the recognizer spreads them evenly across the line, so
///   two digits a hundred pixels apart report touching boxes and there is
///   no gap left to split on.
///
/// The detection stage, though, found the real boxes before recognition
/// ever ran, and `find_text_lines` keeps them. So the geometry comes from
/// detection and only the text comes from recognition. A character is
/// placed in the box it overlaps most; one that overlaps nothing (it fell
/// in a gap) joins the word being built, so no text is ever dropped.
pub(super) fn segment_words(chars: &[ocrs::TextChar], boxes: &[PixelRect]) -> Vec<OcrWord> {
    if boxes.is_empty() {
        return Vec::new();
    }
    let mut text: Vec<String> = vec![String::new(); boxes.len()];
    let mut last = 0usize;
    for c in chars {
        if c.char == ' ' {
            continue;
        }
        let (left, right) = (c.rect.left(), c.rect.right());
        let best = boxes
            .iter()
            .enumerate()
            .map(|(i, (bx, _, bw, _))| {
                let overlap = (right.min(bx + *bw as i32) - left.max(*bx)).max(0);
                (i, overlap)
            })
            .max_by_key(|(_, overlap)| *overlap)
            .filter(|(_, overlap)| *overlap > 0)
            .map(|(i, _)| i)
            .unwrap_or(last);
        text[best].push(c.char);
        last = best;
    }
    boxes
        .iter()
        .zip(text)
        .filter_map(|(rect, text)| {
            let text = text.trim().to_string();
            if text.is_empty() {
                return None;
            }
            Some(OcrWord { text, rect: *rect })
        })
        .collect()
}

/// The axis-aligned box around a detected word's corners.
pub(super) fn corner_bounds(points: impl Iterator<Item = (f32, f32)>) -> PixelRect {
    let (mut left, mut top, mut right, mut bottom) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for (x, y) in points {
        left = left.min(x);
        right = right.max(x);
        top = top.min(y);
        bottom = bottom.max(y);
    }
    to_rect(
        left.round() as i32,
        top.round() as i32,
        right.round() as i32,
        bottom.round() as i32,
    )
}

/// A gap wider than this many line heights ends a line. Words in running
/// text sit a fraction of a height apart; separate controls on one row - a
/// keypad's buttons, a toolbar, a grid's columns - sit several apart.
pub(super) const LINE_BREAK_GAPS: f32 = 2.0;

/// Cut a detected line, as runs of word indices, wherever two neighbours
/// stand further apart than any words of one phrase. ocrs groups every
/// word on a row into one line, so a Calculator keypad row became the
/// single line `7 8 9 ×`, recognised as `8 9X` - the `7` lost across the
/// gaps and the `8` reachable only as part of a phrase. Recognised apart,
/// each button is a line of its own, the way a person reads it.
pub(crate) fn split_at_gaps(boxes: &[PixelRect]) -> Vec<std::ops::Range<usize>> {
    let mut runs = Vec::new();
    let mut start = 0;
    for i in 1..boxes.len() {
        let (px, _, pw, ph) = boxes[i - 1];
        let (x, _, _, h) = boxes[i];
        let gap = (x - (px + pw as i32)) as f32;
        if gap > LINE_BREAK_GAPS * ph.max(h).max(1) as f32 {
            runs.push(start..i);
            start = i;
        }
    }
    if !boxes.is_empty() {
        runs.push(start..boxes.len());
    }
    runs
}

/// ocrs reports bounding boxes as edges; flowproof rects are
/// origin + size. Takes the edges rather than ocrs' rect type, which
/// comes from a transitive crate this one does not depend on directly.
pub(super) fn to_rect(left: i32, top: i32, right: i32, bottom: i32) -> PixelRect {
    (
        left,
        top,
        (right - left).max(0) as u32,
        (bottom - top).max(0) as u32,
    )
}

impl OcrEngine for OcrsEngine {
    fn recognize(&mut self, frame: &RgbaImage) -> Result<Vec<OcrLine>, DriverError> {
        self.recognize_raw(frame, false)
    }

    /// The frame read at `scale` times its size, each lone glyph with a
    /// margin. A thin glyph alone on a button - Calculator's `1` - is too
    /// slight for the text detector at screen size; enlarged and given the
    /// margin a line of text would have, it is found. Reading every frame
    /// this way instead loses ordinary text, and costs far more time, so
    /// these are second looks, not the first.
    fn recognize_closer(
        &mut self,
        frame: &RgbaImage,
        scale: u32,
    ) -> Result<Vec<OcrLine>, DriverError> {
        let scale = scale.max(1);
        let enlarged = image::imageops::resize(
            frame,
            frame.width() * scale,
            frame.height() * scale,
            image::imageops::FilterType::CatmullRom,
        );
        let s = scale as i32;
        let shrink = |(x, y, w, h): PixelRect| (x / s, y / s, w / scale, h / scale);
        let mut lines = self.recognize_raw(&enlarged, true)?;
        for line in &mut lines {
            line.rect = shrink(line.rect);
            for word in &mut line.words {
                word.rect = shrink(word.rect);
            }
        }
        Ok(lines)
    }
}

impl OcrsEngine {
    pub(super) fn recognize_raw(
        &mut self,
        frame: &RgbaImage,
        pad: bool,
    ) -> Result<Vec<OcrLine>, DriverError> {
        use ocrs::TextItem;

        let rgb = image::DynamicImage::ImageRgba8(frame.clone()).into_rgb8();
        let source = ocrs::ImageSource::from_bytes(rgb.as_raw(), rgb.dimensions())
            .map_err(|e| DriverError::Uia(format!("vision: preparing OCR input: {e}")))?;
        let input = self
            .engine
            .prepare_input(source)
            .map_err(|e| DriverError::Uia(format!("vision: preparing OCR input: {e}")))?;
        let words = self
            .engine
            .detect_words(&input)
            .map_err(|e| DriverError::Uia(format!("vision: detecting words: {e}")))?;
        let line_rects: Vec<_> = self
            .engine
            .find_text_lines(&input, &words)
            .into_iter()
            .flat_map(|line| {
                let boxes: Vec<PixelRect> = line
                    .iter()
                    .map(|w| corner_bounds(w.corners().iter().map(|p| (p.x, p.y))))
                    .collect();
                split_at_gaps(&boxes)
                    .into_iter()
                    .map(|run| match &line[run.clone()] {
                        // A lone glyph cut out tight to its box touches the
                        // edges of the crop, and the recogniser, trained on
                        // lines of text with margins, misreads it. Half a
                        // height of margin each side, on the closer look.
                        [word] if pad => vec![word.expanded(word.height(), word.height() * 0.3)],
                        words => words.to_vec(),
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let lines = self
            .engine
            .recognize_text(&input, &line_rects)
            .map_err(|e| DriverError::Uia(format!("vision: recognizing text: {e}")))?;
        // `line_rects[i]` holds the DETECTED word boxes for line `i`, and
        // recognition returns one entry per line, so the two zip.
        Ok(line_rects
            .iter()
            .zip(lines)
            .filter_map(|(detected, line)| {
                let line = line?;
                let text = line.to_string();
                if text.trim().is_empty() {
                    return None;
                }
                let boxes: Vec<PixelRect> = detected
                    .iter()
                    .map(|w| corner_bounds(w.corners().iter().map(|p| (p.x, p.y))))
                    .collect();
                let words = segment_words(line.chars(), &boxes);
                Some(OcrLine {
                    text,
                    rect: {
                        let r = line.bounding_rect();
                        to_rect(r.left(), r.top(), r.right(), r.bottom())
                    },
                    words,
                })
            })
            .collect())
    }
}

// These tests live in `tests/unit/vision/ocrs_engine.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/vision/ocrs_engine.rs"]
mod tests;

// These tests live in `tests/unit/vision/model_source_tests.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/vision/model_source_tests.rs"]
mod model_source_tests;
