//! The OCR engine vision picks for itself: Windows' own where it exists, `ocrs` everywhere.

use super::*;

/// The production OCR. On Windows, BOTH engines, merged: Windows' own
/// reads interface text faster and better - a menu, a grey caption, a
/// tinted button - but drops a glyph standing alone, and a keypad is
/// nothing but; `ocrs` reads those. Measured on Windows Calculator: `ocrs`
/// found text inside 81% of the keys, Windows OCR 6%. A reading is every
/// Windows line plus each `ocrs` line it did not already read, and the
/// closer second looks are `ocrs`'s, which is what finds a thin `1`.
///
/// `FLOWPROOF_VISION_OCR=ocrs` or `=windows` pins one engine - the second
/// an error when Windows cannot read the profile's languages. Elsewhere,
/// and where Windows has no OCR language, `ocrs` alone.
pub enum AutoOcr {
    #[cfg(windows)]
    Windows(crate::vision_winocr::WindowsOcr),
    #[cfg(windows)]
    Both(crate::vision_winocr::WindowsOcr, OcrsEngine),
    Ocrs(OcrsEngine),
}

impl AutoOcr {
    pub fn new() -> Result<Self, DriverError> {
        let wanted = std::env::var("FLOWPROOF_VISION_OCR").unwrap_or_default();
        #[cfg(windows)]
        if wanted != "ocrs" {
            match crate::vision_winocr::WindowsOcr::new() {
                Ok(engine) if wanted == "windows" => return Ok(Self::Windows(engine)),
                Ok(engine) => return Ok(Self::Both(engine, OcrsEngine::new()?)),
                Err(e) if wanted == "windows" => return Err(e),
                Err(e) => vision_log(|| format!("{e} - reading with ocrs alone")),
            }
        }
        #[cfg(not(windows))]
        if wanted == "windows" {
            return Err(DriverError::Uia(
                "vision: FLOWPROOF_VISION_OCR=windows needs Windows".into(),
            ));
        }
        Ok(Self::Ocrs(OcrsEngine::new()?))
    }

    /// Which engine reads: `windows+ocrs`, `windows` or `ocrs`.
    pub fn name(&self) -> &'static str {
        match self {
            #[cfg(windows)]
            Self::Windows(_) => "windows",
            #[cfg(windows)]
            Self::Both(..) => "windows+ocrs",
            Self::Ocrs(_) => "ocrs",
        }
    }
}

impl OcrEngine for AutoOcr {
    fn recognize(&mut self, frame: &RgbaImage) -> Result<Vec<OcrLine>, DriverError> {
        match self {
            #[cfg(windows)]
            Self::Windows(e) => e.recognize(frame),
            #[cfg(windows)]
            Self::Both(windows, ocrs) => {
                let first = windows.recognize(frame)?;
                Ok(merge_readings(first, ocrs.recognize(frame)?))
            }
            Self::Ocrs(e) => e.recognize(frame),
        }
    }

    fn recognize_closer(
        &mut self,
        frame: &RgbaImage,
        scale: u32,
    ) -> Result<Vec<OcrLine>, DriverError> {
        match self {
            #[cfg(windows)]
            Self::Windows(e) => e.recognize_closer(frame, scale),
            #[cfg(windows)]
            Self::Both(_, ocrs) => ocrs.recognize_closer(frame, scale),
            Self::Ocrs(e) => e.recognize_closer(frame, scale),
        }
    }

    /// Words go to Windows OCR, the engine that reads them: ocrs is the
    /// closer engine for lone glyphs, and on a terminal screen it read
    /// noise in boxes several rows tall.
    fn recognize_small_text(
        &mut self,
        frame: &RgbaImage,
        scale: u32,
    ) -> Result<Vec<OcrLine>, DriverError> {
        match self {
            #[cfg(windows)]
            Self::Windows(e) | Self::Both(e, _) => e.recognize_closer(frame, scale),
            Self::Ocrs(e) => e.recognize_closer(frame, scale),
        }
    }
}
