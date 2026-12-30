use std::time::{Duration, Instant};

use flowproof_driver::window::{find_window, WindowInfo};
use flowproof_driver::{DriverError, Input, InputEvent, KeyMod, MouseButton, PlatformBackend};
use image::RgbaImage;

use super::{vision_log, AccessibleControl, VisionScreen};

// Key mapping lives in the driver crate (`virtual_key`,
// `modifier_virtual_key`) — one table for every SendInput-based
// driver, so `Press Escape` means the same keystroke on each.
use flowproof_driver::{modifier_virtual_key as modifier_key, virtual_key};

pub struct NativeScreen {
    backend: PlatformBackend,
    window: Option<WindowInfo>,
}

impl NativeScreen {
    pub fn new() -> Self {
        Self {
            backend: PlatformBackend::new(),
            window: None,
        }
    }

    fn window(&mut self) -> Result<&mut WindowInfo, DriverError> {
        self.window
            .as_mut()
            .ok_or_else(|| DriverError::Uia("vision: not attached: call launch first".into()))
    }

    /// The attached window, raised again first if another process has
    /// taken the foreground since the last look. Capture copies the
    /// screen and input goes to whatever is in front, so a window
    /// covered mid-run - by a notification, or by the terminal the
    /// run was started from - would otherwise be read and clicked as
    /// the window on top.
    fn front(&mut self) -> Result<&mut WindowInfo, DriverError> {
        let window = self.window()?;
        if !window.holds_foreground() {
            vision_log(|| {
                format!(
                    "'{}' lost the foreground to '{}' - raising it",
                    window.title,
                    flowproof_driver::window::foreground_title()
                )
            });
            window.focus()?;
            Self::settle_window(window)?;
        }
        self.window()
    }

    /// Wait for a just-raised window to finish painting over what
    /// covered it. Being the foreground window is not being on screen:
    /// Windows animates the switch, and the first capture of a Calculator
    /// run, taken 200ms after it was raised, still showed the window
    /// in front of it. Two identical captures 100ms apart mean the
    /// switch is over; bounded, because a window with an animation of
    /// its own never holds still.
    fn settle_window(window: &mut WindowInfo) -> Result<(), DriverError> {
        let grab = |window: &mut WindowInfo| -> Result<RgbaImage, DriverError> {
            let (x, y, w, h) = window.refresh_rect()?;
            flowproof_driver::gdi::capture_region(x, y, w as i32, h as i32)
        };
        let deadline = Instant::now() + Duration::from_millis(1500);
        let mut last = grab(window)?;
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
            let next = grab(window)?;
            if super::nearly_same(&next, &last) {
                return Ok(());
            }
            last = next;
        }
        Ok(())
    }

    fn inject(&mut self, event: InputEvent) -> Result<(), DriverError> {
        self.backend.inject(&event)
    }

    /// Move onto the point, then `presses` down/up pairs of `button`.
    /// The pairs are 40ms apart - well inside the system double-click
    /// interval (500ms by default) even with a remote display's input
    /// latency in between, since the client forwards them in order.
    fn press_at(
        &mut self,
        x: i32,
        y: i32,
        button: MouseButton,
        presses: u32,
    ) -> Result<(), DriverError> {
        let (wx, wy, _, _) = self.front()?.refresh_rect()?;
        self.inject(InputEvent::MouseMove {
            x: wx + x,
            y: wy + y,
        })?;
        std::thread::sleep(Duration::from_millis(60));
        for _ in 0..presses {
            self.inject(InputEvent::MouseDown { button })?;
            std::thread::sleep(Duration::from_millis(20));
            self.inject(InputEvent::MouseUp { button })?;
            std::thread::sleep(Duration::from_millis(40));
        }
        std::thread::sleep(Duration::from_millis(120));
        Ok(())
    }
}

impl Default for NativeScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl VisionScreen for NativeScreen {
    fn attach(&mut self, window: &str, timeout: Duration) -> Result<(), DriverError> {
        if window.trim().is_empty() {
            return Err(DriverError::Uia(
                "vision: spec needs `window:` — the title (substring) of the window to drive"
                    .into(),
            ));
        }
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(mut info) = find_window(window)? {
                info.focus()?;
                Self::settle_window(&mut info)?;
                self.window = Some(info);
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(DriverError::Uia(format!(
                    "vision: no visible window with '{window}' in its title"
                )));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn frame(&mut self) -> Result<RgbaImage, DriverError> {
        // The window's own rectangle, wherever it is on the desktop:
        // the same origin `click` adds, so OCR coordinates and clicks
        // agree on every monitor (plan 15, finding 3).
        let (x, y, w, h) = self.front()?.refresh_rect()?;
        flowproof_driver::gdi::capture_region(x, y, w as i32, h as i32)
    }

    fn click(&mut self, x: i32, y: i32) -> Result<(), DriverError> {
        let (wx, wy, _, _) = self.front()?.refresh_rect()?;
        let (ax, ay) = (wx + x, wy + y);
        self.inject(InputEvent::MouseMove { x: ax, y: ay })?;
        std::thread::sleep(Duration::from_millis(60));
        self.inject(InputEvent::MouseDown {
            button: MouseButton::Left,
        })?;
        std::thread::sleep(Duration::from_millis(40));
        self.inject(InputEvent::MouseUp {
            button: MouseButton::Left,
        })?;
        std::thread::sleep(Duration::from_millis(120));
        Ok(())
    }

    fn double_click(&mut self, x: i32, y: i32) -> Result<(), DriverError> {
        self.press_at(x, y, MouseButton::Left, 2)
    }

    fn right_click(&mut self, x: i32, y: i32) -> Result<(), DriverError> {
        self.press_at(x, y, MouseButton::Right, 1)
    }

    fn type_text(&mut self, text: &str) -> Result<(), DriverError> {
        // As key strokes, not Unicode packets: the window is usually a
        // Citrix or RDP client, and those forward scan codes only.
        self.front()?;
        self.inject(InputEvent::KeyText {
            text: text.to_string(),
        })?;
        std::thread::sleep(Duration::from_millis(120));
        Ok(())
    }

    fn press_key(&mut self, key: &str, modifiers: &[KeyMod]) -> Result<(), DriverError> {
        let vk = virtual_key(key)
            .ok_or_else(|| DriverError::Uia(format!("vision: no virtual key for '{key}'")))?;
        self.front()?;
        for m in modifiers {
            self.inject(InputEvent::KeyDown {
                virtual_key: modifier_key(m),
            })?;
        }
        self.inject(InputEvent::KeyDown { virtual_key: vk })?;
        self.inject(InputEvent::KeyUp { virtual_key: vk })?;
        for m in modifiers.iter().rev() {
            self.inject(InputEvent::KeyUp {
                virtual_key: modifier_key(m),
            })?;
        }
        std::thread::sleep(Duration::from_millis(120));
        Ok(())
    }

    fn settle(&mut self) -> Result<(), DriverError> {
        Self::settle_window(self.front()?)
    }

    fn move_to(&mut self, x: i32, y: i32) -> Result<(), DriverError> {
        let (wx, wy, _, _) = self.front()?.refresh_rect()?;
        self.inject(InputEvent::MouseMove {
            x: wx + x,
            y: wy + y,
        })?;
        // Long enough for a tooltip or a hover menu to open.
        std::thread::sleep(Duration::from_millis(600));
        Ok(())
    }

    /// A drag an app recognises as one: Windows starts a drag only once
    /// the pointer has moved a few pixels with the button down
    /// (SM_CXDRAG), and drop targets track the pointer as it moves, so
    /// the path is walked in steps rather than jumped.
    fn drag(&mut self, from: (i32, i32), to: (i32, i32)) -> Result<(), DriverError> {
        let (wx, wy, _, _) = self.front()?.refresh_rect()?;
        let at = |(x, y): (i32, i32)| InputEvent::MouseMove {
            x: wx + x,
            y: wy + y,
        };
        self.inject(at(from))?;
        std::thread::sleep(Duration::from_millis(80));
        self.inject(InputEvent::MouseDown {
            button: MouseButton::Left,
        })?;
        std::thread::sleep(Duration::from_millis(120));
        const STEPS: i32 = 16;
        for i in 1..=STEPS {
            let point = (
                from.0 + (to.0 - from.0) * i / STEPS,
                from.1 + (to.1 - from.1) * i / STEPS,
            );
            self.inject(at(point))?;
            std::thread::sleep(Duration::from_millis(25));
        }
        // Let the target see the pointer settle over it before the drop.
        std::thread::sleep(Duration::from_millis(150));
        self.inject(InputEvent::MouseUp {
            button: MouseButton::Left,
        })?;
        std::thread::sleep(Duration::from_millis(200));
        Ok(())
    }

    fn scroll(&mut self, notches: i32) -> Result<(), DriverError> {
        // The wheel goes to whatever is under the cursor, so park it
        // mid-window first: over the content, not the title bar.
        let (wx, wy, w, h) = self.front()?.refresh_rect()?;
        self.inject(InputEvent::MouseMove {
            x: wx + w as i32 / 2,
            y: wy + h as i32 / 2,
        })?;
        std::thread::sleep(Duration::from_millis(60));
        self.inject(InputEvent::Wheel { notches })?;
        // Smooth scrolling animates for ~150ms in a browser, and a
        // remote display adds its own repaint latency on top.
        std::thread::sleep(Duration::from_millis(400));
        Ok(())
    }

    fn reaches(&mut self, x: i32, y: i32) -> Result<bool, DriverError> {
        let window = self.front()?;
        let (wx, wy, _, _) = window.refresh_rect()?;
        Ok(flowproof_driver::window::root_window_at(wx + x, wy + y) == window.hwnd())
    }

    /// `FLOWPROOF_VISION_UIA=0` keeps vision to pixels alone, as it is
    /// over a remote session anyway - to measure what the tree adds, or
    /// to prove a flow does not lean on it.
    fn accessible_controls(&mut self) -> Result<Vec<AccessibleControl>, DriverError> {
        if std::env::var("FLOWPROOF_VISION_UIA").is_ok_and(|v| v == "0") {
            return Ok(Vec::new());
        }
        let window = self.front()?;
        let (wx, wy, _, _) = window.refresh_rect()?;
        // A tree that cannot be read is no tree: pixels still work.
        let Ok(controls) = flowproof_driver::uia_scan::window_controls(window.hwnd()) else {
            return Ok(Vec::new());
        };
        Ok(controls
            .into_iter()
            .filter(|c| c.is_interactive() && c.enabled && !c.name.is_empty())
            .map(|c| AccessibleControl {
                name: c.name,
                control_type: c.control_type,
                rect: (c.rect.0 - wx, c.rect.1 - wy, c.rect.2, c.rect.3),
            })
            .collect())
    }

    fn click_wait(&self) -> Duration {
        // Long, before the one retry it decides: over Citrix a click
        // can take a second to draw, and pressed again before it does,
        // a toggle is undone.
        Duration::from_millis(1500)
    }
    fn point_at(&mut self, x: i32, y: i32) -> Result<(), DriverError> {
        let (wx, wy, _, _) = self.front()?.refresh_rect()?;
        self.inject(InputEvent::MouseMove {
            x: wx + x,
            y: wy + y,
        })?;
        // A hover tint fades in over about 150ms; a tooltip waits 400.
        std::thread::sleep(Duration::from_millis(150));
        Ok(())
    }
    fn blink_gap(&self) -> Duration {
        // Windows' default caret blink: 530ms on, 530ms off. Two
        // captures 300ms apart straddle a transition far more often
        // than not, and cost little on a screen that is not blinking.
        Duration::from_millis(300)
    }

    fn window_origin(&mut self) -> Result<(i32, i32), DriverError> {
        let (x, y, _, _) = self.window()?.refresh_rect()?;
        Ok((x, y))
    }

    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        let screen = flowproof_driver::gdi::capture_screen()?;
        Ok((screen.width(), screen.height()))
    }
}
