//! The Windows driver, over UI Automation.

use std::time::{Duration, Instant};

use uiautomation::patterns::{UIInvokePattern, UIValuePattern};
use uiautomation::types::ControlType;
use uiautomation::{UIAutomation, UIElement};

use super::{AppDriver, UiaSelector};
use crate::DriverError;

fn uia_err(context: &str, err: uiautomation::Error) -> DriverError {
    DriverError::Uia(format!("{context}: {err}"))
}

/// Windows UIA implementation of [`AppDriver`].
pub struct UiaAppDriver {
    automation: UIAutomation,
    window: Option<UIElement>,
}

impl UiaAppDriver {
    pub fn new() -> Result<Self, DriverError> {
        let automation =
            UIAutomation::new().map_err(|e| uia_err("initializing UIA COM client", e))?;
        Ok(Self {
            automation,
            window: None,
        })
    }

    fn window(&self) -> Result<&UIElement, DriverError> {
        self.window
            .as_ref()
            .ok_or_else(|| DriverError::Uia("no target window: call launch first".into()))
    }

    fn find(&self, selector: &UiaSelector, timeout_ms: u64) -> Result<UIElement, DriverError> {
        if selector.automation_id.is_none()
            && selector.name.is_none()
            && selector.control_type.is_none()
        {
            return Err(DriverError::Uia(format!(
                "selector [{selector}] has no UIA-matchable fields"
            )));
        }
        let window = self.window()?;
        let mut matcher = self
            .automation
            .create_matcher()
            .from_ref(window)
            .depth(16)
            .timeout(timeout_ms);
        if let Some(id) = selector.automation_id.clone() {
            matcher = matcher.filter_fn(Box::new(move |e: &UIElement| {
                Ok(e.get_automation_id()? == id)
            }));
        }
        if let Some(name) = &selector.name {
            matcher = matcher.name(name.clone());
        }
        if let Some(control_type) = &selector.control_type {
            let ct = parse_control_type(control_type)?;
            matcher = matcher.control_type(ct);
        }
        matcher
            .find_first()
            .map_err(|e| uia_err(&format!("finding element [{selector}]"), e))
    }
}

fn parse_control_type(name: &str) -> Result<ControlType, DriverError> {
    match name {
        "Button" => Ok(ControlType::Button),
        "Edit" => Ok(ControlType::Edit),
        "Text" => Ok(ControlType::Text),
        "Window" => Ok(ControlType::Window),
        other => Err(DriverError::Uia(format!(
            "unsupported control_type '{other}' in selector"
        ))),
    }
}

impl UiaAppDriver {
    /// The driven window, by the title `launch` matched on.
    fn driven_window(&self) -> Result<crate::window::WindowInfo, DriverError> {
        let title = self
            .window
            .as_ref()
            .and_then(|w| w.get_name().ok())
            .ok_or_else(|| DriverError::Uia("no window is attached: call launch first".into()))?;
        crate::window::find_window(&title)?
            .ok_or_else(|| DriverError::Uia(format!("window '{title}' vanished")))
    }
}

impl AppDriver for UiaAppDriver {
    fn set_window_geometry(
        &mut self,
        width: u32,
        height: u32,
        position: Option<(i32, i32)>,
    ) -> Result<(u32, u32, i32, i32), DriverError> {
        self.driven_window()?.set_geometry(width, height, position)
    }

    fn launch(
        &mut self,
        command: &str,
        window_name: &str,
        timeout: Duration,
    ) -> Result<(), DriverError> {
        // Attach if the window already exists; otherwise spawn and wait.
        let deadline = Instant::now() + timeout;
        let existing = self
            .automation
            .create_matcher()
            .depth(2)
            .timeout(0)
            .contains_name(window_name)
            .find_first();
        if existing.is_err() {
            // `command` is a command LINE: split off the program, then
            // hand the remainder over verbatim so the app sees exactly
            // the arguments the spec wrote, quoting and all.
            let (program, args) = crate::app::split_command_line(command)
                .ok_or_else(|| DriverError::Uia("app.command is empty".into()))?;
            let mut spawn = std::process::Command::new(&program);
            if !args.is_empty() {
                use std::os::windows::process::CommandExt;
                spawn.raw_arg(&args);
            }
            spawn
                .spawn()
                .map_err(|e| DriverError::Uia(format!("launching '{command}': {e}")))?;
        }
        loop {
            let found = self
                .automation
                .create_matcher()
                .depth(2)
                .timeout(1000)
                .contains_name(window_name)
                .find_first();
            match found {
                Ok(window) => {
                    let _ = window.try_focus();
                    self.window = Some(window);
                    return Ok(());
                }
                Err(e) if Instant::now() >= deadline => {
                    return Err(uia_err(
                        &format!("waiting for window containing '{window_name}'"),
                        e,
                    ));
                }
                Err(_) => {}
            }
        }
    }

    fn element_exists(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        match self.find(selector, 0) {
            Ok(_) => Ok(true),
            Err(_) => Ok(false),
        }
    }

    fn element_enabled(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        let element = self.find(selector, 3000)?;
        element
            .is_enabled()
            .map_err(|e| uia_err(&format!("reading enabled state of [{selector}]"), e))
    }

    fn invoke(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let element = self.find(selector, 3000)?;
        match element.get_pattern::<UIInvokePattern>() {
            Ok(pattern) => pattern
                .invoke()
                .map_err(|e| uia_err(&format!("invoking [{selector}]"), e)),
            // Fall back to a real click for elements without Invoke.
            Err(_) => element
                .click()
                .map_err(|e| uia_err(&format!("clicking [{selector}]"), e)),
        }
    }

    fn read_text(&mut self, selector: &UiaSelector) -> Result<String, DriverError> {
        let element = self.find(selector, 3000)?;
        if let Ok(value) = element.get_pattern::<UIValuePattern>() {
            if let Ok(text) = value.get_value() {
                if !text.is_empty() {
                    return Ok(text);
                }
            }
        }
        element
            .get_name()
            .map_err(|e| uia_err(&format!("reading text of [{selector}]"), e))
    }

    fn surface_text(&mut self) -> Result<String, DriverError> {
        // The desktop reading of "the surface": every name and value in
        // the foreground window's subtree, top-down. The vision adapter
        // will answer the same question with full-frame OCR.
        let window = self.window()?;
        let elements = self
            .automation
            .create_matcher()
            .from_ref(window)
            .depth(16)
            .timeout(0)
            .filter_fn(Box::new(|_: &UIElement| Ok(true)))
            .find_all()
            .unwrap_or_default();
        let mut parts: Vec<String> = Vec::new();
        for element in elements {
            if let Ok(name) = element.get_name() {
                if !name.is_empty() {
                    parts.push(name);
                }
            }
            if let Ok(value) = element.get_pattern::<UIValuePattern>() {
                if let Ok(text) = value.get_value() {
                    if !text.is_empty() {
                        parts.push(text);
                    }
                }
            }
        }
        Ok(parts.join("\n"))
    }

    fn scene(&mut self) -> Result<Option<String>, DriverError> {
        // The desktop grounding set for LLM authoring: the same window
        // subtree walk as surface_text, filtered to controls a model can
        // act on or read from. Each entry carries the TARGET TOKEN the
        // model must echo — the stable automation id when the element
        // has one, its accessible name otherwise. Elements with
        // neither cannot be addressed and are skipped.
        const INTERACTABLE: &[ControlType] = &[
            ControlType::Button,
            ControlType::Edit,
            ControlType::ComboBox,
            ControlType::CheckBox,
            ControlType::RadioButton,
            ControlType::ListItem,
            ControlType::TabItem,
            ControlType::MenuItem,
            ControlType::Hyperlink,
            ControlType::Text,
        ];
        let window = self.window()?;
        let elements = self
            .automation
            .create_matcher()
            .from_ref(window)
            .depth(16)
            .timeout(0)
            .filter_fn(Box::new(|e: &UIElement| {
                Ok(INTERACTABLE.contains(&e.get_control_type()?))
            }))
            .find_all()
            .unwrap_or_default();
        let mut entries: Vec<serde_json::Value> = Vec::new();
        for element in elements {
            // Same cap as the web scene: enough for any real window,
            // bounded for the model's context.
            if entries.len() >= 100 {
                break;
            }
            let id = element.get_automation_id().unwrap_or_default();
            let name = element.get_name().unwrap_or_default();
            let target = if !id.is_empty() {
                format!("id:{id}")
            } else if !name.is_empty() {
                format!("text:{name}")
            } else {
                continue;
            };
            let mut entry = serde_json::json!({ "target": target });
            if let Ok(control_type) = element.get_control_type() {
                entry["control_type"] = format!("{control_type:?}").into();
                entry["actionable"] = (control_type != ControlType::Text).into();
            }
            if !name.is_empty() {
                entry["text"] = name.into();
            }
            if let Ok(value) = element.get_pattern::<UIValuePattern>() {
                if let Ok(text) = value.get_value() {
                    if !text.is_empty() {
                        entry["value"] = text.into();
                    }
                }
            }
            entries.push(entry);
        }
        serde_json::to_string(&entries)
            .map(Some)
            .map_err(|e| DriverError::Uia(format!("serializing scene: {e}")))
    }

    /// Type into whatever currently holds focus, addressing nothing.
    /// A freshly launched app puts focus on its primary input (Notepad
    /// lands in the editor), so this is what an untargeted `Type ...`
    /// means for an app whose control tree the spec has never named.
    /// It is also the only honest reading: with no selector there is no
    /// element to gate on, so the app decides where the text lands.
    fn type_focused(&mut self, text: &str) -> Result<(), DriverError> {
        let element = self
            .automation
            .get_focused_element()
            .map_err(|e| uia_err("getting the focused element", e))?;
        // Same 10ms keystroke interval as the targeted path: slow Win32
        // message pumps drop text sent faster than they can consume it.
        element
            .send_text(text, 10)
            .map_err(|e| uia_err("typing into the focused element", e))
    }

    /// A key chord to whatever holds focus, via SendInput — UIA has no
    /// "press key on element" primitive, and the focused element is
    /// what a real keyboard hits. Deliberately does NOT re-focus the
    /// window first: `Press Escape` right after `Click "Edit"` must
    /// reach the open menu, and stealing focus back would close it.
    fn press_key(&mut self, key: &str, modifiers: &[crate::KeyMod]) -> Result<(), DriverError> {
        let vk = crate::virtual_key(key)
            .ok_or_else(|| DriverError::Uia(format!("no virtual key for '{key}'")))?;
        let mut backend = crate::PlatformBackend::new();
        let mut inject = |event| crate::Input::inject(&mut backend, &event);
        for m in modifiers {
            inject(crate::InputEvent::KeyDown {
                virtual_key: crate::modifier_virtual_key(m),
            })?;
        }
        inject(crate::InputEvent::KeyDown { virtual_key: vk })?;
        inject(crate::InputEvent::KeyUp { virtual_key: vk })?;
        for m in modifiers.iter().rev() {
            inject(crate::InputEvent::KeyUp {
                virtual_key: crate::modifier_virtual_key(m),
            })?;
        }
        // Give the app's message pump a beat to consume the chord
        // before the next action observes its effect — the same
        // settling interval the vision driver uses.
        std::thread::sleep(std::time::Duration::from_millis(120));
        Ok(())
    }

    fn type_text(&mut self, selector: &UiaSelector, text: &str) -> Result<(), DriverError> {
        let element = self.find(selector, 3000)?;
        element
            .set_focus()
            .map_err(|e| uia_err(&format!("focusing [{selector}]"), e))?;
        // Select what the field holds before the keystrokes land - the
        // trait's fill contract. Typing over a selection replaces, so a
        // prefilled date, a defaulted "0", or a value a correction is
        // overwriting all end up reading exactly `text` - instead of the
        // keystrokes landing AFTER what was there. An empty field selects
        // nothing, and the chord is a no-op.
        self.press_key("A", &[crate::KeyMod::Ctrl])?;
        // 10ms between keystrokes keeps slow Win32 message pumps reliable.
        element
            .send_text(text, 10)
            .map_err(|e| uia_err(&format!("typing into [{selector}]"), e))
    }

    fn clear_text(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let element = self.find(selector, 3000)?;
        element
            .set_focus()
            .map_err(|e| uia_err(&format!("focusing [{selector}]"), e))?;
        // Select-all then Delete: the same recipe the vision driver
        // uses, driven through UIA focus. Closes the standing hole where
        // the Replace/Clear grammar simply erred on this driver.
        self.press_key("A", &[crate::KeyMod::Ctrl])?;
        self.press_key("Delete", &[])
    }

    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        let root = self
            .automation
            .get_root_element()
            .map_err(|e| uia_err("getting desktop root element", e))?;
        let rect = root
            .get_bounding_rectangle()
            .map_err(|e| uia_err("reading desktop bounds", e))?;
        Ok((
            rect.get_width().unsigned_abs(),
            rect.get_height().unsigned_abs(),
        ))
    }

    fn capture(&mut self) -> Result<Option<image::RgbaImage>, DriverError> {
        crate::gdi::capture_screen().map(Some)
    }

    fn element_rect(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<crate::app::PixelRect>, DriverError> {
        match self.find(selector, 0) {
            Ok(element) => {
                let rect = element
                    .get_bounding_rectangle()
                    .map_err(|e| uia_err(&format!("bounds of [{selector}]"), e))?;
                Ok(Some((
                    rect.get_left(),
                    rect.get_top(),
                    rect.get_width().unsigned_abs(),
                    rect.get_height().unsigned_abs(),
                )))
            }
            Err(_) => Ok(None),
        }
    }

    fn password_rects(&mut self) -> Result<Vec<crate::app::PixelRect>, DriverError> {
        let Some(window) = self.window.as_ref() else {
            return Ok(Vec::new());
        };
        let fields = self
            .automation
            .create_matcher()
            .from_ref(window)
            .depth(16)
            .timeout(0)
            .filter_fn(Box::new(|e: &UIElement| e.is_password()))
            .find_all()
            .unwrap_or_default();
        let mut rects = Vec::new();
        for field in fields {
            let rect = field
                .get_bounding_rectangle()
                .map_err(|e| uia_err("bounds of password field", e))?;
            rects.push((
                rect.get_left(),
                rect.get_top(),
                rect.get_width().unsigned_abs(),
                rect.get_height().unsigned_abs(),
            ));
        }
        Ok(rects)
    }
}
