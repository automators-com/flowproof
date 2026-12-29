//! The pixels-only view of an app: the screen a vision driver captures and sends input to, and the controls its accessibility tree names.

use super::*;

/// A control the window's accessibility tree names, window-relative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessibleControl {
    pub name: String,
    pub control_type: String,
    pub rect: PixelRect,
}

/// The pixels-only view of an app: frames in, coordinates out.
pub trait VisionScreen {
    /// The named, interactive controls the attached window's accessibility
    /// tree reports, window-relative: a second source of elements beside
    /// OCR, as Microsoft's UFO2 agent fuses UIA with vision on Windows. An
    /// icon-only button has no text for OCR, but has a name. Empty for a
    /// screen with no tree - over Citrix or RDP the client reports one
    /// opaque pane, and vision stays pixels-only there.
    fn accessible_controls(&mut self) -> Result<Vec<AccessibleControl>, DriverError> {
        Ok(Vec::new())
    }
    /// Whether a click at window-relative `(x, y)` reaches this window, not
    /// another drawn over it. Asked before acting on a control found in the
    /// tree, which reports a control under a popup menu as if it showed.
    fn reaches(&mut self, _x: i32, _y: i32) -> Result<bool, DriverError> {
        Ok(true)
    }
    /// Attach to the window whose title contains `window` (bring it to the
    /// foreground). Called by `launch`.
    fn attach(&mut self, window: &str, timeout: Duration) -> Result<(), DriverError>;
    /// Current frame of the attached window (window-relative pixels).
    fn frame(&mut self) -> Result<RgbaImage, DriverError>;
    /// Click at window-relative coordinates.
    fn click(&mut self, x: i32, y: i32) -> Result<(), DriverError>;
    /// Double-click (left) at window-relative coordinates, inside the
    /// system double-click interval.
    fn double_click(&mut self, x: i32, y: i32) -> Result<(), DriverError>;
    /// Right-click at window-relative coordinates.
    fn right_click(&mut self, x: i32, y: i32) -> Result<(), DriverError>;
    /// Type text into whatever has keyboard focus.
    fn type_text(&mut self, text: &str) -> Result<(), DriverError>;
    /// Press a key chord (canonical key names, e.g. `Enter`, `F5`, `a`).
    fn press_key(&mut self, key: &str, modifiers: &[KeyMod]) -> Result<(), DriverError>;
    /// Wait, bounded, for the window to stop changing: an action's effect
    /// (a menu fading in, a page loading, a mode switch redrawing the
    /// keypad) takes frames to finish, and a target read mid-way is read
    /// wrong or not at all. Anthropic's reference computer-use loop waits
    /// after every action for the same reason. A screen that never changes
    /// on its own need not wait.
    fn settle(&mut self) -> Result<(), DriverError> {
        Ok(())
    }
    /// Move the pointer onto window-relative coordinates, pressing nothing:
    /// what opens a tooltip or a hover menu.
    fn move_to(&mut self, _x: i32, _y: i32) -> Result<(), DriverError> {
        Err(DriverError::Uia(
            "vision: this screen cannot move the pointer".into(),
        ))
    }
    /// Press the left button at `from`, move to `to` in steps an app sees as
    /// a drag, release there.
    fn drag(&mut self, _from: (i32, i32), _to: (i32, i32)) -> Result<(), DriverError> {
        Err(DriverError::Uia("vision: this screen cannot drag".into()))
    }
    /// Turn the mouse wheel over the window by `notches` (negative scrolls
    /// the view down) and let the frame settle.
    fn scroll(&mut self, notches: i32) -> Result<(), DriverError>;
    /// How long a click's effect may take to show before the click is taken
    /// to have gone nowhere and is made once more - see
    /// [`VisionAppDriver::press`]. Zero checks nothing.
    fn click_wait(&self) -> Duration {
        Duration::ZERO
    }
    /// Rest the pointer on window-relative `(x, y)` long enough for a hover
    /// tint, not a tooltip, so the frame before a click already shows it.
    fn point_at(&mut self, _x: i32, _y: i32) -> Result<(), DriverError> {
        Ok(())
    }
    /// How long to wait between two captures so a blinking text caret is
    /// on in one and off in the other: half a blink. Zero for a screen
    /// that does not blink.
    fn blink_gap(&self) -> Duration {
        Duration::ZERO
    }
    /// Screen origin of the attached window, for absolute-coordinate
    /// artifacts (element rects in recordings).
    fn window_origin(&mut self) -> Result<(i32, i32), DriverError>;
    /// Primary screen size (trace header resolution).
    fn screen_size(&mut self) -> Result<(u32, u32), DriverError>;
}
