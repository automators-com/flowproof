//! Native driver for flowproof: screen capture (DXGI), input injection
//! (SendInput), and UI Automation (UIA) client access.
//!
//! The real backend is Windows-only. On other platforms a stub backend is
//! compiled so the workspace always builds (e.g. on Linux CI); every
//! operation on the stub returns [`DriverError::UnsupportedPlatform`].

pub mod app;
mod backend;
#[cfg(windows)]
pub mod gdi;
pub mod mock;
#[cfg(feature = "oob")]
pub mod oob;
pub mod recording;
pub mod redact;
pub mod surface;
#[cfg(windows)]
pub mod uia_scan;
pub mod visual;
#[cfg(windows)]
pub mod window;

pub use app::{
    absolute_url, attribute_value_matches, capture_matches, composed_actionability_gate,
    cookie_verdict, count_matching, frame_miss, normalize_visible_text, numeric_value, ocr_fold,
    ocr_text_contains, parse_css_color, resolve_app, secure_over_http_warning, split_command_line,
    style_matches, text_contains, text_occurrences, url_matches, url_origin, verify_dialog,
    visible_now, A11yHints, AppDriver, AppTarget, CellHints, CellQuery, CookieFacts, CookieProbe,
    DebugBundle, DialogArm, DialogDisposition, FailureScreen, FiredDialog, FrameProbe, FrameQuery,
    KeyMod, LoginCredentials, NoOpDriver, PixelRect, PopupText, ScopeHints, ScopeQuery, ScrollTo,
    StatusMessage, SurfacePart, UiaAppDriver, UiaSelector, WebBrowserConfig, WebClock, WebMock,
    WebRandom, WebSession, WebViewport, COUNT_DIAGNOSTIC_CAP, STABILITY_INTERVAL, STYLE_PROPS,
};
pub use backend::PlatformBackend;
pub use recording::{
    FrameRef, Recording, RecordingDetail, RecordingOptions, RunRecorder, StepTiming,
};
pub use redact::{RedactMode, RedactTarget, RedactionRule};

/// A captured frame of the target screen or window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// RGBA8 pixel data, row-major, `width * height * 4` bytes.
    pub data: Vec<u8>,
}

/// A keyboard/mouse input event to inject. `Text` types layout-independent
/// Unicode packets; `KeyText` types the same text as real key strokes (see
/// [`plan_key_text`]), which is what a Citrix or RDP client forwards.
/// `Wheel` turns the vertical wheel under the cursor by whole notches, in
/// Windows' sign convention: negative scrolls the view down, positive up.
#[derive(Debug, Clone, PartialEq)]
pub enum InputEvent {
    MouseMove { x: i32, y: i32 },
    MouseDown { button: MouseButton },
    MouseUp { button: MouseButton },
    KeyDown { virtual_key: u16 },
    KeyUp { virtual_key: u16 },
    Text { text: String },
    KeyText { text: String },
    Wheel { notches: i32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// Canonical key name → Windows virtual-key code. One table for every
/// SendInput-based driver (UIA, vision), so `Press Escape` means the same
/// keystroke on each. Names are the grammar's canonical spellings.
pub fn virtual_key(key: &str) -> Option<u16> {
    let named = match key {
        "Enter" => 0x0D,
        "Escape" => 0x1B,
        "Tab" => 0x09,
        "Backspace" => 0x08,
        "Delete" => 0x2E,
        "Space" => 0x20,
        "Meta" | "Win" | "Windows" => 0x5B,
        "ArrowLeft" => 0x25,
        "ArrowUp" => 0x26,
        "ArrowRight" => 0x27,
        "ArrowDown" => 0x28,
        "Home" => 0x24,
        "End" => 0x23,
        "PageUp" => 0x21,
        "PageDown" => 0x22,
        _ => 0,
    };
    if named != 0 {
        return Some(named);
    }
    if let Some(n) = key
        .strip_prefix(['F', 'f'])
        .and_then(|n| n.parse::<u16>().ok())
    {
        if (1..=12).contains(&n) {
            return Some(0x6F + n); // F1 = 0x70
        }
    }
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() => {
            Some(c.to_ascii_uppercase() as u16) // VK for A-Z/0-9 equals ASCII
        }
        _ => None,
    }
}

/// Modifier → its virtual-key code (left-hand variants).
/// One injected key event, as [`plan_key_text`] lays them out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyStroke {
    Down(u16),
    Up(u16),
    /// A UTF-16 unit with no plain key on the active layout, sent as a
    /// Unicode packet - the one fallback a remote client may still drop.
    Unicode(u16),
}

const VK_SHIFT: u16 = 0x10;

/// Text as the key strokes a keyboard would make. A Citrix or RDP client
/// forwards keyboard input by scan code from its keyboard hook, and Unicode
/// packets (`VK_PACKET`) carry none, so typed text never reached the remote
/// session (plan 15, finding 2). `key_for` maps a character to its virtual
/// key and whether it needs Shift (`VkKeyScanW` on Windows); a character it
/// cannot map - one needing AltGr, an emoji - falls back to Unicode on its
/// own, so the rest of the text still goes as keys.
pub fn plan_key_text(text: &str, key_for: impl Fn(char) -> Option<(u16, bool)>) -> Vec<KeyStroke> {
    let mut strokes = Vec::new();
    for c in text.chars() {
        match key_for(c) {
            Some((vk, shift)) => {
                if shift {
                    strokes.push(KeyStroke::Down(VK_SHIFT));
                }
                strokes.push(KeyStroke::Down(vk));
                strokes.push(KeyStroke::Up(vk));
                if shift {
                    strokes.push(KeyStroke::Up(VK_SHIFT));
                }
            }
            None => {
                let mut units = [0u16; 2];
                strokes.extend(
                    c.encode_utf16(&mut units)
                        .iter()
                        .map(|u| KeyStroke::Unicode(*u)),
                );
            }
        }
    }
    strokes
}

/// Keys a keyboard sends with the extended-key prefix (E0): the arrow,
/// navigation and Windows keys. Without the flag a remote session reads
/// them as their numeric-keypad twins - ArrowLeft as keypad 4.
pub fn is_extended_key(vk: u16) -> bool {
    matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0x5B | 0x5C | 0x5D)
}

/// A screen point as `SendInput`'s absolute coordinates over the VIRTUAL
/// desktop `(x, y, width, height)`: 0..=65535 across every monitor. Over
/// the primary screen alone, a point on a second monitor could not be
/// reached at all (plan 15, finding 3).
pub fn absolute_on_desktop(x: i32, y: i32, desktop: (i32, i32, i32, i32)) -> (i32, i32) {
    let (left, top, width, height) = desktop;
    let scale =
        |offset: i32, span: i32| ((i64::from(offset) * 65535) / i64::from(span.max(2) - 1)) as i32;
    (scale(x - left, width), scale(y - top, height))
}

pub fn modifier_virtual_key(m: &KeyMod) -> u16 {
    match m {
        KeyMod::Ctrl => 0x11,
        KeyMod::Alt => 0x12,
        KeyMod::Shift => 0x10,
        KeyMod::Meta => 0x5B,
    }
}

#[cfg(test)]
mod key_text_tests {
    use super::*;

    /// A US-layout stand-in for `VkKeyScanW`.
    fn us(c: char) -> Option<(u16, bool)> {
        match c {
            'a'..='z' => Some((c.to_ascii_uppercase() as u16, false)),
            'A'..='Z' => Some((c as u16, true)),
            '0'..='9' => Some((c as u16, false)),
            '@' => Some((0x32, true)),
            '.' => Some((0xBE, false)),
            _ => None,
        }
    }

    #[test]
    fn text_types_as_keys_with_shift_around_capitals_and_symbols() {
        use KeyStroke::{Down, Up};
        assert_eq!(
            plan_key_text("Ab@.", us),
            vec![
                Down(0x10),
                Down(0x41),
                Up(0x41),
                Up(0x10),
                Down(0x42),
                Up(0x42),
                Down(0x10),
                Down(0x32),
                Up(0x32),
                Up(0x10),
                Down(0xBE),
                Up(0xBE),
            ]
        );
    }

    #[test]
    fn an_unmappable_character_alone_falls_back_to_unicode() {
        use KeyStroke::{Down, Unicode, Up};
        assert_eq!(
            plan_key_text("a€b", us),
            vec![Down(0x41), Up(0x41), Unicode(0x20AC), Down(0x42), Up(0x42)]
        );
        let emoji = plan_key_text("😀", us);
        assert_eq!(emoji.len(), 2, "a surrogate pair is two units: {emoji:?}");
    }

    #[test]
    fn navigation_keys_are_extended_and_letters_are_not() {
        for vk in [0x25, 0x26, 0x27, 0x28, 0x24, 0x23, 0x21, 0x22, 0x2E, 0x2D] {
            assert!(is_extended_key(vk), "{vk:#x}");
        }
        for vk in [0x41, 0x0D, 0x1B, 0x09, 0x10, 0x70] {
            assert!(!is_extended_key(vk), "{vk:#x}");
        }
    }
}

#[cfg(test)]
mod desktop_tests {
    use super::absolute_on_desktop;

    #[test]
    fn a_single_monitor_maps_as_before() {
        let primary = (0, 0, 1920, 1080);
        assert_eq!(absolute_on_desktop(0, 0, primary), (0, 0));
        assert_eq!(absolute_on_desktop(1919, 1079, primary), (65535, 65535));
    }

    /// A second monitor LEFT of the primary starts at x = -1920.
    #[test]
    fn a_monitor_left_of_the_primary_is_reachable() {
        let two = (-1920, 0, 3840, 1080);
        assert_eq!(absolute_on_desktop(-1920, 0, two), (0, 0));
        let (x, _) = absolute_on_desktop(0, 0, two);
        assert!(
            (32700..=32800).contains(&x),
            "primary's left edge mid-desktop: {x}"
        );
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("driver backend not supported on this platform (Windows-only feature)")]
    UnsupportedPlatform,
    #[error("capture failed: {0}")]
    Capture(String),
    #[error("input injection failed: {0}")]
    Input(String),
    #[error("UIA query failed: {0}")]
    Uia(String),
    /// A browser-driver fault. Distinct from [`DriverError::Uia`] so a web
    /// flow never reports the Windows adapter's name (a field report caught
    /// `UIA query failed` on a headless Chrome run).
    #[error("browser driver failed: {0}")]
    Browser(String),
    /// A fault of the DRIVER TRANSPORT itself (a dead CDP websocket, a
    /// dropped event) rather than an observation about the app. Callers
    /// polling inside an auto-wait budget treat this as a MISS and keep
    /// polling: the app was never asked, so nothing was learned about it.
    #[error("driver transport fault: {0}")]
    Transport(String),
}

impl DriverError {
    /// Is this a transport fault - one that says nothing about the app and
    /// may well be gone on the next poll? Assertion loops tolerate these
    /// within their recorded wait budget; every other error propagates.
    pub fn is_transient(&self) -> bool {
        matches!(self, DriverError::Transport(_))
    }

    /// The same error with every `${VAR}` value `templates` reference put
    /// back as its reference (see `secret::mask_values`). A driver is only
    /// handed resolved values, so an error that quotes one - `navigating to
    /// https://user:token@host/` - is masked by the caller holding the
    /// templates, before it reaches a report, stdout or the repair loop.
    pub fn masked(self, templates: &[&str]) -> Self {
        let mask = |message: String| flowproof_trace::secret::mask_values(&message, templates);
        match self {
            DriverError::UnsupportedPlatform => DriverError::UnsupportedPlatform,
            DriverError::Capture(m) => DriverError::Capture(mask(m)),
            DriverError::Input(m) => DriverError::Input(mask(m)),
            DriverError::Uia(m) => DriverError::Uia(mask(m)),
            DriverError::Browser(m) => DriverError::Browser(mask(m)),
            DriverError::Transport(m) => DriverError::Transport(mask(m)),
        }
    }
}

/// Screen/window capture source.
pub trait Capture {
    fn capture_frame(&mut self) -> Result<Frame, DriverError>;
}

/// Input injection sink.
pub trait Input {
    fn inject(&mut self, event: &InputEvent) -> Result<(), DriverError>;
}

/// Read access to the UI Automation tree of the target application.
pub trait UiaTree {
    /// Serialized snapshot of the accessibility tree (JSON), used to build
    /// the scene graph.
    fn snapshot(&mut self) -> Result<String, DriverError>;
}

/// Entry point: constructs the platform backend.
pub fn platform_backend() -> PlatformBackend {
    PlatformBackend::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_windows_key_uses_the_same_mapping_as_the_modifier() {
        for name in ["Meta", "Win", "Windows"] {
            assert_eq!(virtual_key(name), Some(modifier_virtual_key(&KeyMod::Meta)));
        }
        assert_eq!(virtual_key("not-a-key"), None);
    }

    #[test]
    fn masked_puts_a_url_secret_back_as_its_reference() {
        std::env::set_var("FP_DRIVER_MASK_USER", "alice");
        std::env::set_var("FP_DRIVER_MASK_TOKEN", "s3cr3t-tok");
        let template = "https://${FP_DRIVER_MASK_USER}:${FP_DRIVER_MASK_TOKEN}@portal.invalid/?t=${FP_DRIVER_MASK_TOKEN}";
        let err = DriverError::Browser(
            "navigating to https://alice:s3cr3t-tok@portal.invalid/?t=s3cr3t-tok: Navigate failed"
                .into(),
        )
        .masked(&[template]);
        assert_eq!(
            err.to_string(),
            "browser driver failed: navigating to https://${FP_DRIVER_MASK_USER}:${FP_DRIVER_MASK_TOKEN}@portal.invalid/?t=${FP_DRIVER_MASK_TOKEN}: Navigate failed"
        );
        // The variant survives, so a transport fault is still retried.
        assert!(DriverError::Transport("x".into())
            .masked(&[template])
            .is_transient());
    }

    #[test]
    fn stub_backend_reports_unsupported_off_windows() {
        let mut backend = platform_backend();
        let result = backend.capture_frame();
        if cfg!(windows) {
            // The Windows backend captures via GDI — succeeds on a real
            // desktop session, errors headless. Either way it must not
            // claim the platform is unsupported.
            assert!(!matches!(result, Err(DriverError::UnsupportedPlatform)));
        } else {
            assert!(matches!(result, Err(DriverError::UnsupportedPlatform)));
        }
    }

    /// The grammar authors `F1`–`F12` (#289); this is the other half of that
    /// round trip. `VK_F1` is 0x70 and the codes run contiguously to `VK_F12`
    /// at 0x7B — a mapping that is one off-by-one away from silently pressing
    /// the wrong key, which no assertion downstream would catch.
    #[test]
    fn function_keys_map_to_their_virtual_key_codes() {
        assert_eq!(virtual_key("F1"), Some(0x70));
        assert_eq!(virtual_key("F4"), Some(0x73));
        assert_eq!(virtual_key("F12"), Some(0x7B));
        // Canonical spelling is what the trace stores, but the table is
        // tolerant of the other one rather than silently pressing nothing.
        assert_eq!(virtual_key("f5"), virtual_key("F5"));
        // Closed range: no F0, no F13.
        assert_eq!(virtual_key("F13"), None);
        assert_eq!(virtual_key("F0"), None);
    }

    #[test]
    fn input_event_roundtrips_clone() {
        let ev = InputEvent::Text {
            text: "hello".into(),
        };
        assert_eq!(ev.clone(), ev);
    }
}
