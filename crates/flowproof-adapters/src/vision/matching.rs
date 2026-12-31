//! Matching an anchor to what was read: whole lines, whole words, a line's start, and the names a control goes by.

use super::*;

/// Glyphs OCR reads as one another, folded to one: on Calculator's keypad
/// `×` read as `X`, and its thin `1` as `I`, and an author writes what the
/// key shows. Terminal fonts draw zero with a slash, and OCR reads it as
/// `Ø`: a table's `001` read `ØØ1` through a JPEG-compressed Citrix frame.
/// Not `O` as `0`: OCR misread Calculator's `9` as `O`, and that fold would
/// have clicked the wrong key. Not `|` as `1`: a toolbar's separators stand
/// alone. Case kept: the italic `x` of `x²` beside the keypad is a letter,
/// and matched `×` when the fold lowercased.
pub(crate) fn look_alike(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '×' | 'X' | '*' => 'X',
            '−' | '–' | '—' => '-',
            '÷' => '/',
            'I' | 'l' => '1',
            'Ø' => '0',
            other => other,
        })
        .collect()
}

/// The name a key is spoken by in an accessibility tree, for an anchor
/// that is the glyph on the key - what Windows Calculator, and screen
/// readers generally, call them.
pub(super) fn spoken_key_name(glyph: &str) -> Option<&'static str> {
    Some(match glyph.trim() {
        "0" => "zero",
        "1" => "one",
        "2" => "two",
        "3" => "three",
        "4" => "four",
        "5" => "five",
        "6" => "six",
        "7" => "seven",
        "8" => "eight",
        "9" => "nine",
        "+" => "plus",
        "-" | "\u{2212}" | "\u{2013}" => "minus",
        "*" | "x" | "X" | "\u{d7}" => "multiply by",
        "/" | "\u{f7}" => "divide by",
        "=" => "equals",
        "." | "," => "decimal separator",
        "%" => "percent",
        "\u{b1}" | "+/-" => "positive negative",
        "C" => "clear",
        "CE" => "clear entry",
        "\u{232b}" => "backspace",
        _ => return None,
    })
}

impl<S: VisionScreen, E: OcrEngine> VisionAppDriver<S, E> {
    /// A control the anchor names: its accessible name exactly, ignoring
    /// case and punctuation at word edges; then by the name a key is SPOKEN
    /// by - Calculator names its `=` key `Equals` and its `7` `Seven`, and an
    /// author writes what the key shows; then a name the anchor begins on a
    /// word boundary (`Save` for `Save as`), for three characters or more.
    /// `nth` counts top-to-bottom, left-to-right, as for text.
    pub(super) fn resolve_accessible(
        controls: &[AccessibleControl],
        selector: &UiaSelector,
    ) -> Option<OcrHit> {
        Self::resolve_controls(controls, selector, false)
    }

    /// The exact-name tier of [`Self::resolve_accessible`] alone.
    pub(super) fn resolve_named(
        controls: &[AccessibleControl],
        selector: &UiaSelector,
    ) -> Option<OcrHit> {
        Self::resolve_controls(controls, selector, true)
    }

    pub(super) fn resolve_controls(
        controls: &[AccessibleControl],
        selector: &UiaSelector,
        exact_only: bool,
    ) -> Option<OcrHit> {
        let needle = selector.name.as_deref().map(str::trim)?;
        let nth = selector.nth.unwrap_or(1).max(1) as usize;
        let norm = |text: &str| {
            text.split_whitespace()
                .map(|w| {
                    w.trim_matches(|c: char| c.is_ascii_punctuation() && !"+=-*/%.".contains(c))
                })
                .filter(|w| !w.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        };
        let wanted = norm(needle);
        let spoken = spoken_key_name(needle);
        let exact = |name: &str| !wanted.is_empty() && name == wanted;
        let said = |name: &str| spoken.is_some_and(|s| name == s);
        let begun = |name: &str| {
            wanted.chars().count() >= 3
                && name.starts_with(&wanted)
                && name[wanted.len()..].starts_with(' ')
        };
        let tiers: [&dyn Fn(&str) -> bool; 3] = [&exact, &said, &begun];
        let tiers = if exact_only { &tiers[..1] } else { &tiers[..] };
        for matches in tiers {
            let mut hits: Vec<OcrHit> = controls
                .iter()
                .filter(|c| matches(&norm(&c.name)))
                .map(|c| OcrHit {
                    text: c.name.clone(),
                    rect: c.rect,
                    order: (c.rect.1, c.rect.0),
                    control: true,
                })
                .collect();
            hits.sort_by_key(|h| h.order);
            if let Some(hit) = hits.into_iter().nth(nth - 1) {
                return Some(hit);
            }
        }
        None
    }

    pub(super) fn resolve_in(lines: &[OcrLine], selector: &UiaSelector) -> Option<OcrHit> {
        let needle = selector.name.as_deref().map(str::trim)?;
        if needle.is_empty() {
            return None;
        }
        let nth = selector.nth.unwrap_or(1).max(1) as usize;
        // A window's minimize, maximize and close buttons are glyphs OCR
        // reads as a character or two, and they are read first, top to
        // bottom: `0` matched Calculator's maximize box and maximised it,
        // `×` its close button and closed it. No step means the window's
        // chrome; words up there - the title - stay.
        let lines: Vec<OcrLine> = lines
            .iter()
            .filter(|l| l.rect.1 >= CAPTION_BAND || l.text.trim().chars().count() > 2)
            .cloned()
            .collect();
        let lines = lines.as_slice();
        // Strongest first, each a fallback for the one before: as written;
        // then case-insensitive - OCR's capitals wobble between runs, a field
        // recorded as `Fake@email.com` read back as `fake@email.com`; then
        // also ignoring punctuation at the edges of words - OCR drops a
        // label's trailing colon, so `Describe:` read as `Describe` and the
        // field could not be found at all (plan 15, finding 26), and labels
        // ending in a colon are the norm on SAP and business forms. A hit
        // keeps the screen's own spelling.
        let fold = |text: &str| text.to_lowercase();
        let loosen = |text: &str| {
            text.split_whitespace()
                .map(|word| word.trim_matches(|c: char| c.is_ascii_punctuation()))
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        };
        // Last, glyphs OCR reads as one another (see `look_alike`), for
        // whole lines and words only.
        let look_alike = |text: &str| look_alike(text);
        // Also ignoring spaces, for an anchor of three characters or more:
        // OCR breaks a name after its underscores, and File Explorer's
        // `ssis_pc_data` read as `ssis_ pc_ data`.
        let squeeze = |text: &str| {
            let squeezed: String = text.split_whitespace().collect();
            if squeezed.chars().count() < 3 {
                String::new()
            } else {
                squeezed.to_lowercase()
            }
        };
        // Every whole match before any prefix: with the prefix tried first,
        // that `ssis_ pc_ data` lost to the file `ssis_pc_data.dtproj`, and
        // the click opened the project instead of the folder.
        Self::match_tiers(lines, needle, nth, false)
            .or_else(|| Self::match_reshaped(lines, needle, nth, fold, false))
            .or_else(|| Self::match_reshaped(lines, needle, nth, loosen, false))
            .or_else(|| Self::match_reshaped(lines, needle, nth, squeeze, false))
            .or_else(|| Self::match_reshaped(lines, needle, nth, look_alike, false))
            .or_else(|| Self::match_tiers(lines, needle, nth, true))
            .or_else(|| Self::match_reshaped(lines, needle, nth, fold, true))
            .or_else(|| Self::match_reshaped(lines, needle, nth, loosen, true))
    }

    /// [`Self::match_tiers`] over lines and needle passed through `shape`,
    /// handing back the matched line's original text.
    pub(super) fn match_reshaped(
        lines: &[OcrLine],
        needle: &str,
        nth: usize,
        shape: impl Fn(&str) -> String,
        prefix: bool,
    ) -> Option<OcrHit> {
        let shaped_needle = shape(needle);
        if shaped_needle.is_empty() {
            return None;
        }
        let shaped: Vec<OcrLine> = lines
            .iter()
            .map(|l| OcrLine {
                text: shape(&l.text),
                rect: l.rect,
                words: l
                    .words
                    .iter()
                    .map(|w| OcrWord {
                        text: shape(&w.text),
                        rect: w.rect,
                    })
                    .filter(|w| !w.text.is_empty())
                    .collect(),
            })
            .collect();
        let hit = Self::match_tiers(&shaped, &shaped_needle, nth, prefix)?;
        let text = lines
            .iter()
            .find(|l| l.rect == hit.rect)
            .map_or_else(|| hit.text.clone(), |l| l.text.clone());
        Some(OcrHit { text, ..hit })
    }

    /// `prefix: false` keeps to whole lines and words.
    pub(super) fn match_tiers(
        lines: &[OcrLine],
        needle: &str,
        nth: usize,
        prefix: bool,
    ) -> Option<OcrHit> {
        let all = [Self::exact_lines, Self::exact_words, Self::prefix_lines];
        let tiers = if prefix { &all[..] } else { &all[..2] };
        for tier in tiers {
            let mut hits = tier(lines, needle);
            hits.sort_by_key(|h| h.order);
            if let Some(hit) = hits.into_iter().nth(nth - 1) {
                return Some(hit);
            }
        }
        None
    }

    pub(super) fn same_text(a: &[OcrLine], b: &[OcrLine]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.text == y.text)
    }

    pub(super) fn exact_lines(lines: &[OcrLine], needle: &str) -> Vec<OcrHit> {
        lines
            .iter()
            .filter(|l| l.text.trim() == needle)
            .map(|l| OcrHit {
                text: l.text.clone(),
                rect: l.rect,
                order: (l.rect.1, l.rect.0),
                control: false,
            })
            .collect()
    }

    /// Whole-token matches inside a line. A single-token anchor matches
    /// one word; a multi-token anchor matches a run of ADJACENT words and
    /// takes the union of their boxes, so `Click "Total Due"` clicks the
    /// middle of the phrase rather than either word alone.
    pub(super) fn exact_words(lines: &[OcrLine], needle: &str) -> Vec<OcrHit> {
        let wanted: Vec<&str> = needle.split_whitespace().collect();
        if wanted.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for line in lines {
            if line.words.len() < wanted.len() {
                continue;
            }
            for start in 0..=(line.words.len() - wanted.len()) {
                let run = &line.words[start..start + wanted.len()];
                if !run.iter().zip(&wanted).all(|(w, t)| w.text.trim() == *t) {
                    continue;
                }
                let rect = run
                    .iter()
                    .skip(1)
                    .fold(run[0].rect, |acc, w| union(acc, w.rect));
                hits.push(OcrHit {
                    text: needle.to_string(),
                    rect,
                    // The parent line's top edge is the row key, so words
                    // on one visual row sort left to right among
                    // themselves regardless of glyph height.
                    order: (line.rect.1, rect.0),
                    control: false,
                });
            }
        }
        hits
    }

    /// Needs a needle of three characters or more: a shorter one is a key
    /// on a keypad, not the start of a label, and `1` matched Calculator's
    /// `1/x` button.
    pub(super) fn prefix_lines(lines: &[OcrLine], needle: &str) -> Vec<OcrHit> {
        if needle.chars().count() < 3 {
            return Vec::new();
        }
        lines
            .iter()
            .filter(|l| l.text.trim().starts_with(needle))
            .map(|l| OcrHit {
                text: l.text.clone(),
                rect: l.rect,
                order: (l.rect.1, l.rect.0),
                control: false,
            })
            .collect()
    }
}

// These tests live in `tests/unit/vision/matching.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/vision/matching.rs"]
mod tests;
