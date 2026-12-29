//! What the vision driver does when an environment variable asks for it:
//! `FLOWPROOF_VISION_LOG` narrates each action to stderr, and
//! `FLOWPROOF_VISION_OCR` pins an OCR engine.
//!
//! Environment variables belong to the whole process, so these tests have a
//! test binary of their own and take a lock: the unit tests in
//! `tests/unit/vision/` run with neither variable set.
#![cfg(feature = "vision")]

use std::sync::Mutex;
use std::time::Duration;

use flowproof_adapters::vision::fake::{FakeOcr, FakeScreen};
use flowproof_adapters::vision::{AccessibleControl, OcrEngine, OcrLine, VisionAppDriver};
use flowproof_driver::{AppDriver, DriverError, PixelRect, UiaSelector};
use image::RgbaImage;

static ENV: Mutex<()> = Mutex::new(());

/// Sets a variable for one test and removes it afterwards.
struct Set(&'static str);

impl Set {
    fn to(name: &'static str, value: &str) -> Self {
        std::env::set_var(name, value);
        Self(name)
    }
}

impl Drop for Set {
    fn drop(&mut self) {
        std::env::remove_var(self.0);
    }
}

fn blank_frame() -> RgbaImage {
    RgbaImage::from_pixel(400, 200, image::Rgba([255, 255, 255, 255]))
}

fn login_lines() -> Vec<OcrLine> {
    vec![
        OcrLine::new("User name", (20, 20, 90, 16)),
        OcrLine::new("Password", (20, 60, 80, 16)),
        OcrLine::new("Sign in", (20, 100, 70, 20)),
        OcrLine::new("Sign in with SSO", (20, 140, 150, 16)),
    ]
}

fn anchor(text: &str) -> UiaSelector {
    UiaSelector {
        name: Some(text.into()),
        ..UiaSelector::default()
    }
}

fn control(name: &str, rect: PixelRect) -> AccessibleControl {
    AccessibleControl {
        name: name.into(),
        control_type: "Button".into(),
        rect,
    }
}

/// A screen that reports every click, key and scroll into a shared record.
#[derive(Default)]
struct Recorded {
    clicks: Vec<(i32, i32)>,
    typed: Vec<String>,
    scrolls: Vec<i32>,
}

struct Watched {
    inner: FakeScreen,
    seen: std::sync::Arc<Mutex<Recorded>>,
}

impl flowproof_adapters::vision::VisionScreen for Watched {
    fn accessible_controls(&mut self) -> Result<Vec<AccessibleControl>, DriverError> {
        self.inner.accessible_controls()
    }

    fn reaches(&mut self, x: i32, y: i32) -> Result<bool, DriverError> {
        self.inner.reaches(x, y)
    }

    fn attach(&mut self, window: &str, timeout: Duration) -> Result<(), DriverError> {
        self.inner.attach(window, timeout)
    }

    fn frame(&mut self) -> Result<RgbaImage, DriverError> {
        self.inner.frame()
    }

    fn click(&mut self, x: i32, y: i32) -> Result<(), DriverError> {
        self.seen.lock().expect("record").clicks.push((x, y));
        self.inner.click(x, y)
    }

    fn double_click(&mut self, x: i32, y: i32) -> Result<(), DriverError> {
        self.inner.double_click(x, y)
    }

    fn right_click(&mut self, x: i32, y: i32) -> Result<(), DriverError> {
        self.inner.right_click(x, y)
    }

    fn type_text(&mut self, text: &str) -> Result<(), DriverError> {
        self.seen.lock().expect("record").typed.push(text.into());
        self.inner.type_text(text)
    }

    fn press_key(
        &mut self,
        key: &str,
        modifiers: &[flowproof_driver::KeyMod],
    ) -> Result<(), DriverError> {
        self.inner.press_key(key, modifiers)
    }

    fn scroll(&mut self, notches: i32) -> Result<(), DriverError> {
        self.seen.lock().expect("record").scrolls.push(notches);
        self.inner.scroll(notches)
    }

    fn click_wait(&self) -> Duration {
        self.inner.click_wait()
    }

    fn window_origin(&mut self) -> Result<(i32, i32), DriverError> {
        self.inner.window_origin()
    }

    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        self.inner.screen_size()
    }
}

/// A driver over `screen` reading `ocr`, and the record of what the screen
/// received.
fn watched<E: OcrEngine>(
    screen: FakeScreen,
    ocr: E,
) -> (VisionAppDriver<Watched, E>, std::sync::Arc<Mutex<Recorded>>) {
    let seen = std::sync::Arc::new(Mutex::new(Recorded::default()));
    let driver = VisionAppDriver::with_parts(
        Watched {
            inner: screen,
            seen: seen.clone(),
        },
        ocr,
    );
    (driver, seen)
}

fn clicks(seen: &std::sync::Arc<Mutex<Recorded>>) -> Vec<(i32, i32)> {
    seen.lock().expect("record").clicks.clone()
}

/// OCR as a text detector behaves on a screen of small text: the whole
/// screen read one way, a piece of it read on its own another, and a
/// closer look at the whole screen reading nothing more.
struct RegionOcr {
    screen: Vec<OcrLine>,
    region: Vec<OcrLine>,
}

impl OcrEngine for RegionOcr {
    fn recognize(&mut self, frame: &RgbaImage) -> Result<Vec<OcrLine>, DriverError> {
        Ok(if frame.dimensions() == (400, 200) {
            self.screen.clone()
        } else {
            self.region.clone()
        })
    }

    fn recognize_closer(
        &mut self,
        _frame: &RgbaImage,
        _scale: u32,
    ) -> Result<Vec<OcrLine>, DriverError> {
        Ok(Vec::new())
    }
}

/// The log is for a person reading stderr; switching it on must not change
/// where anything lands. Each action below is one the log has something to
/// say about, and each does exactly what it does with the log off.
#[test]
fn narrating_to_the_log_changes_nothing_vision_does() {
    let _lock = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let _log = Set::to("FLOWPROOF_VISION_LOG", "1");

    // A click the screen never answers: made twice, then let go.
    let (mut d, seen) = watched(
        FakeScreen {
            click_wait: Duration::from_millis(1),
            ..FakeScreen::with_frames(vec![blank_frame()])
        },
        FakeOcr::with_lines(login_lines()),
    );
    d.invoke(&anchor("Sign in")).expect("clicks");
    assert_eq!(clicks(&seen), vec![(55, 110), (55, 110)]);

    // A point inside the matched text, by percentage.
    let (mut d, seen) = watched(
        FakeScreen::with_frames(vec![blank_frame()]),
        FakeOcr::with_lines(login_lines()),
    );
    d.click_at(&anchor("Sign in with SSO"), 50.0, 50.0)
        .expect("clicks");
    assert_eq!(clicks(&seen), vec![(95, 148)]);

    // A control the tree names exactly, and one it names in words.
    let mut screen = FakeScreen::with_frames(vec![blank_frame()]);
    screen.controls = vec![
        control("Sign in", (300, 100, 60, 40)),
        control("Equals", (300, 150, 60, 40)),
    ];
    let (mut d, seen) = watched(screen, FakeOcr::with_lines(login_lines()));
    d.invoke(&anchor("Sign in")).expect("named exactly");
    d.invoke(&anchor("=")).expect("named in words");
    assert_eq!(clicks(&seen), vec![(330, 120), (330, 170)]);

    // Text that is nowhere: searched for by scrolling, then refused.
    let (mut d, seen) = watched(
        FakeScreen::with_frames(vec![blank_frame()]),
        FakeOcr::with_lines(login_lines()),
    );
    let err = d.invoke(&anchor("Nowhere")).expect_err("not on screen");
    assert!(err.to_string().contains("no OCR line or word"), "{err}");
    assert!(clicks(&seen).is_empty());
    assert!(!seen.lock().expect("record").scrolls.is_empty());

    // Typing into whatever has focus counts the value on screen first.
    d.type_focused("Quokka77").expect("types");
    assert_eq!(seen.lock().expect("record").typed, vec!["Quokka77"]);

    // Text at the very top or bottom of the frame is nudged into view.
    let (mut d, seen) = watched(
        FakeScreen::with_frames(vec![blank_frame()]),
        FakeOcr::with_lines(vec![
            OcrLine::new("Top", (20, -8, 40, 20)),
            OcrLine::new("Bottom", (20, 186, 60, 12)),
        ]),
    );
    d.invoke(&anchor("Top")).expect("clicks");
    d.invoke(&anchor("Bottom")).expect("clicks");
    assert_eq!(seen.lock().expect("record").scrolls, vec![2, 2, -2, -2]);
    assert_eq!(clicks(&seen), vec![(40, 2), (50, 192)]);

    // Small text the screen-wide reading dropped, standing in ink no
    // reading covered.
    let mut frame = blank_frame();
    for x in 300..330 {
        for y in 20..28 {
            frame.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
        }
    }
    let (mut d, seen) = watched(
        FakeScreen::with_frames(vec![frame]),
        RegionOcr {
            screen: vec![OcrLine::new("Name", (20, 20, 40, 8))],
            region: vec![OcrLine::new("Kenn", (624, 36, 120, 24))],
        },
    );
    d.invoke(&anchor("Kenn")).expect("found on its own");
    assert_eq!(clicks(&seen).len(), 1);
}

/// Only Windows has its own OCR engine: asking for it anywhere else is
/// refused by name, before any model is loaded.
#[cfg(not(windows))]
#[test]
fn pinning_the_windows_ocr_engine_is_refused_off_windows() {
    let _lock = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let _pin = Set::to("FLOWPROOF_VISION_OCR", "windows");
    let Err(err) = flowproof_adapters::vision::AutoOcr::new() else {
        panic!("the Windows engine cannot load here");
    };
    assert!(err.to_string().contains("needs Windows"), "{err}");
}
