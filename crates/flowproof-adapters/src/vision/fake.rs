use super::*;

/// A screen made of pre-rendered frames. A click inside
/// `advance_on_click` moves to the next frame — the scripted "the app
/// reacted" effect.
#[derive(Default)]
pub struct FakeScreen {
    pub frames: Vec<RgbaImage>,
    pub current: usize,
    pub advance_on_click: Option<PixelRect>,
    /// Typing moves to the next frame: "the field now shows it".
    pub advance_on_type: bool,
    pub attached: Option<String>,
    pub clicks: Vec<(i32, i32)>,
    pub typed: Vec<String>,
    pub keys: Vec<(String, Vec<KeyMod>)>,
    /// Wheel turns received, in order. Each one moves the view a whole
    /// frame: negative to the next frame, positive to the previous,
    /// stopping at either end - a page whose frames ARE its scroll
    /// positions.
    pub scrolls: Vec<i32>,
    pub double_clicks: Vec<(i32, i32)>,
    /// A blinking caret: every other `frame()` returns this instead.
    pub blink_frame: Option<RgbaImage>,
    pub blink_on: bool,
    pub right_clicks: Vec<(i32, i32)>,
    /// What the accessibility tree reports, window-relative.
    pub controls: Vec<AccessibleControl>,
    pub hovers: Vec<(i32, i32)>,
    /// Window-relative areas another window is drawn over.
    pub covered: Vec<PixelRect>,
    pub drags: Vec<((i32, i32), (i32, i32))>,
    /// See [`VisionScreen::click_wait`]; zero, as for most tests,
    /// checks nothing.
    pub click_wait: Duration,
    /// Clicks the "app" takes but does nothing with, first ones first -
    /// what a remote session that swallowed them looks like.
    pub swallow_clicks: usize,
}

impl FakeScreen {
    pub fn with_frames(frames: Vec<RgbaImage>) -> Self {
        Self {
            frames,
            ..Self::default()
        }
    }
}

impl VisionScreen for FakeScreen {
    fn attach(&mut self, window: &str, _timeout: Duration) -> Result<(), DriverError> {
        self.attached = Some(window.to_string());
        Ok(())
    }

    fn frame(&mut self) -> Result<RgbaImage, DriverError> {
        if let Some(alternate) = &self.blink_frame {
            self.blink_on = !self.blink_on;
            if self.blink_on {
                return Ok(alternate.clone());
            }
        }
        self.frames
            .get(self.current)
            .cloned()
            .ok_or_else(|| DriverError::Uia("fake screen has no frame".into()))
    }

    fn click(&mut self, x: i32, y: i32) -> Result<(), DriverError> {
        self.clicks.push((x, y));
        if self.swallow_clicks > 0 {
            self.swallow_clicks -= 1;
            return Ok(());
        }
        if let Some((rx, ry, rw, rh)) = self.advance_on_click {
            let inside = x >= rx && y >= ry && x < rx + rw as i32 && y < ry + rh as i32;
            if inside && self.current + 1 < self.frames.len() {
                self.current += 1;
            }
        }
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<(), DriverError> {
        self.typed.push(text.to_string());
        if self.advance_on_type && self.current + 1 < self.frames.len() {
            self.current += 1;
        }
        Ok(())
    }

    fn press_key(&mut self, key: &str, modifiers: &[KeyMod]) -> Result<(), DriverError> {
        self.keys.push((key.to_string(), modifiers.to_vec()));
        Ok(())
    }

    fn double_click(&mut self, x: i32, y: i32) -> Result<(), DriverError> {
        self.double_clicks.push((x, y));
        Ok(())
    }

    fn right_click(&mut self, x: i32, y: i32) -> Result<(), DriverError> {
        self.right_clicks.push((x, y));
        Ok(())
    }

    fn scroll(&mut self, notches: i32) -> Result<(), DriverError> {
        self.scrolls.push(notches);
        if notches < 0 && self.current + 1 < self.frames.len() {
            self.current += 1;
        } else if notches > 0 && self.current > 0 {
            self.current -= 1;
        }
        Ok(())
    }

    fn window_origin(&mut self) -> Result<(i32, i32), DriverError> {
        Ok((0, 0))
    }

    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        Ok((1920, 1080))
    }

    fn click_wait(&self) -> Duration {
        self.click_wait
    }

    fn accessible_controls(&mut self) -> Result<Vec<AccessibleControl>, DriverError> {
        Ok(self.controls.clone())
    }

    fn reaches(&mut self, x: i32, y: i32) -> Result<bool, DriverError> {
        Ok(!self.covered.iter().any(|&(cx, cy, cw, ch)| {
            x >= cx && y >= cy && x < cx + cw as i32 && y < cy + ch as i32
        }))
    }

    fn move_to(&mut self, x: i32, y: i32) -> Result<(), DriverError> {
        self.hovers.push((x, y));
        Ok(())
    }

    fn drag(&mut self, from: (i32, i32), to: (i32, i32)) -> Result<(), DriverError> {
        self.drags.push((from, to));
        Ok(())
    }
}

/// Scripted OCR: returns a fixed line set per frame content hash — or
/// simply the configured lines, ignoring the frame.
#[derive(Default)]
pub struct FakeOcr {
    pub lines: Vec<OcrLine>,
}

impl FakeOcr {
    pub fn with_lines(lines: Vec<OcrLine>) -> Self {
        Self { lines }
    }
}

impl OcrEngine for FakeOcr {
    fn recognize(&mut self, _frame: &RgbaImage) -> Result<Vec<OcrLine>, DriverError> {
        Ok(self.lines.clone())
    }
}
