//! A boxed driver forwards every method to the driver inside it.

use super::*;

// Allow callers to select a driver implementation at runtime.
impl AppDriver for Box<dyn AppDriver> {
    fn cell_hints(&mut self, selector: &UiaSelector) -> Result<Option<CellHints>, DriverError> {
        (**self).cell_hints(selector)
    }

    fn field_below_label(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        (**self).field_below_label(selector)
    }

    // Every trait method needs its delegation here: a missing one silently
    // falls back to the DEFAULT body, which no mock-driver test can catch.
    fn scope_hints(&mut self, selector: &UiaSelector) -> Result<Option<ScopeHints>, DriverError> {
        (**self).scope_hints(selector)
    }

    fn a11y_hint(&mut self, selector: &UiaSelector) -> Result<Option<A11yHints>, DriverError> {
        (**self).a11y_hint(selector)
    }

    fn native_hint(&mut self, selector: &UiaSelector) -> Result<Option<String>, DriverError> {
        (**self).native_hint(selector)
    }

    fn fingerprint(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<flowproof_trace::format::Fingerprint>, DriverError> {
        (**self).fingerprint(selector)
    }

    fn selected_options(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<Vec<String>>, DriverError> {
        (**self).selected_options(selector)
    }

    fn surface_parts(&mut self) -> Result<Vec<SurfacePart>, DriverError> {
        (**self).surface_parts()
    }

    fn failure_screen(&mut self) -> Option<FailureScreen> {
        (**self).failure_screen()
    }

    fn probe_frame(&mut self, query: &FrameQuery) -> Result<FrameProbe, DriverError> {
        (**self).probe_frame(query)
    }

    fn agent_segment(
        &mut self,
        steps: &serde_json::Value,
        cassette: Option<&serde_json::Value>,
        captures: &std::collections::HashMap<String, String>,
    ) -> Result<serde_json::Value, DriverError> {
        (**self).agent_segment(steps, cassette, captures)
    }

    fn activate_surface(
        &mut self,
        name: &str,
        captures: &std::collections::HashMap<String, String>,
    ) -> Result<(), DriverError> {
        (**self).activate_surface(name, captures)
    }

    fn launch(
        &mut self,
        command: &str,
        window_name: &str,
        timeout: Duration,
    ) -> Result<(), DriverError> {
        (**self).launch(command, window_name, timeout)
    }

    fn element_exists(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        (**self).element_exists(selector)
    }

    fn invoke(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        (**self).invoke(selector)
    }

    fn read_text(&mut self, selector: &UiaSelector) -> Result<String, DriverError> {
        (**self).read_text(selector)
    }

    fn type_text(&mut self, selector: &UiaSelector, text: &str) -> Result<(), DriverError> {
        (**self).type_text(selector, text)
    }

    fn clear_text(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        (**self).clear_text(selector)
    }

    fn type_focused(&mut self, text: &str) -> Result<(), DriverError> {
        (**self).type_focused(text)
    }

    fn press_key(&mut self, key: &str, modifiers: &[KeyMod]) -> Result<(), DriverError> {
        (**self).press_key(key, modifiers)
    }

    fn drag(&mut self, from: &UiaSelector, to: &UiaSelector) -> Result<(), DriverError> {
        (**self).drag(from, to)
    }

    fn element_enabled(&mut self, selector: &UiaSelector) -> Result<bool, DriverError> {
        (**self).element_enabled(selector)
    }

    fn actionability_gate(&mut self, target: &UiaSelector) -> Result<Option<String>, DriverError> {
        (**self).actionability_gate(target)
    }

    fn element_visible(&mut self, selector: &UiaSelector) -> Result<Option<bool>, DriverError> {
        (**self).element_visible(selector)
    }

    fn select_options(
        &mut self,
        selector: &UiaSelector,
        values: &[String],
    ) -> Result<(), DriverError> {
        (**self).select_options(selector, values)
    }

    fn click_at(
        &mut self,
        selector: &UiaSelector,
        x_pct: f64,
        y_pct: f64,
    ) -> Result<(), DriverError> {
        (**self).click_at(selector, x_pct, y_pct)
    }

    fn surface_text(&mut self) -> Result<String, DriverError> {
        (**self).surface_text()
    }

    fn set_window_geometry(
        &mut self,
        width: u32,
        height: u32,
        position: Option<(i32, i32)>,
    ) -> Result<(u32, u32, i32, i32), DriverError> {
        (**self).set_window_geometry(width, height, position)
    }

    fn element_checked(&mut self, selector: &UiaSelector) -> Result<Option<bool>, DriverError> {
        (**self).element_checked(selector)
    }

    fn set_checked(&mut self, selector: &UiaSelector, checked: bool) -> Result<(), DriverError> {
        (**self).set_checked(selector, checked)
    }

    // Must forward explicitly, like `debug_bundle` below: a boxed driver
    // otherwise hits the trait DEFAULT and reports the web adapter's DOM
    // capabilities as unsupported.
    fn element_attribute(
        &mut self,
        selector: &UiaSelector,
        name: &str,
    ) -> Result<Option<String>, DriverError> {
        (**self).element_attribute(selector, name)
    }

    fn element_computed_style(
        &mut self,
        selector: &UiaSelector,
        prop: &str,
    ) -> Result<String, DriverError> {
        (**self).element_computed_style(selector, prop)
    }

    fn scroll(&mut self, selector: Option<&UiaSelector>, to: ScrollTo) -> Result<(), DriverError> {
        (**self).scroll(selector, to)
    }

    fn current_url(&mut self) -> Result<String, DriverError> {
        (**self).current_url()
    }

    fn reveal(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        (**self).reveal(selector)
    }

    fn typed_value_arrived(&mut self, text: &str) -> Result<Option<bool>, DriverError> {
        (**self).typed_value_arrived(text)
    }

    fn page_loading(&mut self) -> Result<bool, DriverError> {
        (**self).page_loading()
    }

    fn page_size(&mut self) -> Result<Option<(u32, u32, f64)>, DriverError> {
        (**self).page_size()
    }

    fn typed_suggestion(
        &mut self,
        field: &UiaSelector,
        typed: &str,
    ) -> Result<Option<String>, DriverError> {
        (**self).typed_suggestion(field, typed)
    }

    fn reads_text_by_ocr(&mut self) -> Result<bool, DriverError> {
        (**self).reads_text_by_ocr()
    }

    fn probe_cookie(&mut self, name: &str) -> Result<CookieProbe, DriverError> {
        (**self).probe_cookie(name)
    }

    fn page_title(&mut self) -> Result<String, DriverError> {
        (**self).page_title()
    }

    fn stage_session(&mut self, session: WebSession) -> Result<(), DriverError> {
        (**self).stage_session(session)
    }

    // Must forward explicitly: a boxed driver otherwise hits the trait
    // DEFAULT, which REFUSES — and every real run holds a `Box<dyn AppDriver>`.
    fn stage_credentials(&mut self, credentials: LoginCredentials) -> Result<(), DriverError> {
        (**self).stage_credentials(credentials)
    }

    fn stage_surface_credentials(
        &mut self,
        surface: &str,
        credentials: LoginCredentials,
    ) -> Result<(), DriverError> {
        (**self).stage_surface_credentials(surface, credentials)
    }

    fn navigate(&mut self, url: &str) -> Result<(), DriverError> {
        (**self).navigate(url)
    }

    fn reload(&mut self) -> Result<(), DriverError> {
        (**self).reload()
    }

    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        (**self).screen_size()
    }

    fn capture(&mut self) -> Result<Option<image::RgbaImage>, DriverError> {
        (**self).capture()
    }

    fn element_rect(&mut self, selector: &UiaSelector) -> Result<Option<PixelRect>, DriverError> {
        (**self).element_rect(selector)
    }

    fn password_rects(&mut self) -> Result<Vec<PixelRect>, DriverError> {
        (**self).password_rects()
    }

    fn scene(&mut self) -> Result<Option<String>, DriverError> {
        (**self).scene()
    }

    fn debug_bundle(&mut self) -> Result<Option<DebugBundle>, DriverError> {
        // Must forward explicitly: a boxed driver otherwise hits the trait
        // DEFAULT (None) and silently drops the web driver's capture.
        (**self).debug_bundle()
    }

    fn element_receives_events(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<Option<bool>, DriverError> {
        (**self).element_receives_events(selector)
    }

    fn element_reachable(&mut self, selector: &UiaSelector) -> Result<Option<bool>, DriverError> {
        (**self).element_reachable(selector)
    }

    fn today(&mut self) -> Result<Option<String>, DriverError> {
        (**self).today()
    }

    fn occluding_element(&mut self, selector: &UiaSelector) -> Result<Option<String>, DriverError> {
        (**self).occluding_element(selector)
    }

    fn stage_mocks(&mut self, rules: Vec<WebMock>) -> Result<(), DriverError> {
        (**self).stage_mocks(rules)
    }

    fn set_files(&mut self, selector: &UiaSelector, paths: &[String]) -> Result<(), DriverError> {
        (**self).set_files(selector, paths)
    }

    fn wait_for_download(&mut self, timeout: Duration) -> Result<std::path::PathBuf, DriverError> {
        (**self).wait_for_download(timeout)
    }

    fn context_click(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        (**self).context_click(selector)
    }

    fn double_click(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        (**self).double_click(selector)
    }

    fn hover(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        (**self).hover(selector)
    }

    // Must forward explicitly: a boxed driver otherwise hits the trait
    // DEFAULT and reports "dialog handling is web-only" even for the web
    // adapter, so no armed dialog would ever be handled.
    fn arm_dialog(&mut self, arm: DialogArm) -> Result<(), DriverError> {
        (**self).arm_dialog(arm)
    }

    fn take_fired_dialog(&mut self) -> Option<FiredDialog> {
        (**self).take_fired_dialog()
    }

    fn take_unexpected_dialog(&mut self) -> Option<FiredDialog> {
        (**self).take_unexpected_dialog()
    }

    fn stage_browser(&mut self, config: WebBrowserConfig) -> Result<(), DriverError> {
        (**self).stage_browser(config)
    }
}

// These tests live in `tests/unit/app/boxed.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/app/boxed.rs"]
mod tests;
