//! The multi-surface driver: one [`SurfaceRegistry`] stands where a single
//! driver otherwise would, routing every call to the ACTIVE surface of a
//! multi-surface flow (docs/multi-surface.md). Exactly one is active at a
//! time — SAP GUI scripting, UIA and vision all inject real input into
//! the FOREGROUND window, so sequential activation is correctness, not a
//! simplification. Launch is lazy; a launched surface is kept alive.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::app::{
    A11yHints, AppDriver, AppTarget, CellHints, CookieProbe, DebugBundle, DialogArm, FiredDialog,
    FrameProbe, FrameQuery, KeyMod, PixelRect, ScopeHints, ScrollTo, UiaSelector, WebBrowserConfig,
    WebMock, WebSession,
};
use crate::DriverError;

/// Builds the driver for a surface at its FIRST activation. What kind a
/// surface gets (CDP, SAP COM, UIA) stays the caller's decision — the
/// CLI closes over its `driver_for`, tests close over mocks.
pub type SurfaceFactory = Box<dyn FnMut(&str) -> Result<Box<dyn AppDriver>, DriverError>>;

struct SurfaceSlot {
    /// The RAW launch target: `command`/`window_name` may still carry
    /// `${VAR}` and `${captured.x}` references. A `web`/`sap`/`vision`
    /// surface arrives here already resolved (nothing left to substitute,
    /// so resolving again is a no-op); a `windows`-mapping surface arrives
    /// raw, because a captured value cannot resolve before the block that
    /// captures it has run. Resolved fresh at EVERY `activate()`, not just
    /// the first — cheap, and it means a surface can be launched more than
    /// once against different captures without special-casing the first
    /// visit.
    target: AppTarget,
    credentials: Option<crate::LoginCredentials>,
    /// `None` until the surface's first activation launches it.
    driver: Option<Box<dyn AppDriver>>,
}

/// Resolve `${captured.x}` from THIS run's captures and `${VAR}` from the
/// environment in one pass, exactly as `TypeText` resolves
/// (`crates/flowproof-replay/src/lib.rs`), so a surface's launch command
/// means the same thing a step's typed text does and a captured value is
/// never read for references. `Err` names whichever side failed: an
/// unresolved capture (the block that mints it never ran, or ran on a later
/// surface) or a missing environment variable.
fn resolve_launch_template(
    text: &str,
    captures: &std::collections::HashMap<String, String>,
) -> Result<String, DriverError> {
    flowproof_trace::captures::resolve(text, captures).map_err(|e| DriverError::Uia(e.to_string()))
}

pub struct SurfaceRegistry {
    surfaces: BTreeMap<String, SurfaceSlot>,
    active: Option<String>,
    factory: SurfaceFactory,
    launch_timeout: Duration,
}

impl SurfaceRegistry {
    /// `surfaces` maps each name to the target its driver launches (or
    /// attaches to); resolution of `${VAR}` refs happened before this.
    pub fn new(
        surfaces: impl IntoIterator<Item = (String, AppTarget)>,
        factory: SurfaceFactory,
        launch_timeout: Duration,
    ) -> Self {
        let slot = |target| SurfaceSlot {
            target,
            credentials: None,
            driver: None,
        };
        Self {
            surfaces: surfaces
                .into_iter()
                .map(|(name, target)| (name, slot(target)))
                .collect(),
            active: None,
            factory,
            launch_timeout,
        }
    }

    /// Make `name` the active surface: build + launch its driver on first
    /// activation, RE-launch (launch-or-attach is [`AppDriver::launch`]'s
    /// contract) on return visits so its window is foreground again. The
    /// parked surface needs no call: foregrounding the next parks it.
    ///
    /// `captures` resolves any `${captured.x}` in the surface's `command`/
    /// `window_title` — the value an earlier `in:` block captured. Resolved
    /// fresh on every call, so a surface whose launch target depends on a
    /// capture can only be activated AFTER the block that mints it; an
    /// earlier or missing capture fails closed, naming what was missing,
    /// rather than launching against a blank command.
    pub fn activate(
        &mut self,
        name: &str,
        captures: &std::collections::HashMap<String, String>,
    ) -> Result<(), DriverError> {
        let Some(slot) = self.surfaces.get_mut(name) else {
            let declared: Vec<&str> = self.surfaces.keys().map(String::as_str).collect();
            return Err(DriverError::Uia(format!(
                "surface '{name}' is not declared (declared: {})",
                declared.join(", ")
            )));
        };
        if slot.driver.is_none() {
            let mut driver = (self.factory)(name)?;
            if let Some(credentials) = &slot.credentials {
                driver.stage_credentials(credentials.clone())?;
            }
            slot.driver = Some(driver);
        }
        let command = resolve_launch_template(&slot.target.command, captures)?;
        let window_name = resolve_launch_template(&slot.target.window_name, captures)?;
        let driver = slot.driver.as_mut().expect("just ensured");
        driver
            .launch(&command, &window_name, self.launch_timeout)
            .map_err(|e| e.masked(&[&slot.target.command, &slot.target.window_name]))?;
        self.active = Some(name.to_string());
        Ok(())
    }

    /// The active surface's name, if one has been activated.
    pub fn active_surface(&self) -> Option<&str> {
        self.active.as_deref()
    }

    /// Surfaces whose first activation has launched them.
    pub fn launched_surfaces(&self) -> Vec<&str> {
        self.surfaces
            .iter()
            .filter(|(_, slot)| slot.driver.is_some())
            .map(|(name, _)| name.as_str())
            .collect()
    }

    /// The active driver — routed calls before a first activation fail
    /// CLOSED: answered from no surface, an assertion would pass against
    /// nothing.
    fn active_mut(&mut self) -> Result<&mut Box<dyn AppDriver>, DriverError> {
        let Some(name) = self.active.as_ref() else {
            return Err(DriverError::Uia(
                "no surface is active — a multi-surface run activates one per `in:` block".into(),
            ));
        };
        Ok(self
            .surfaces
            .get_mut(name)
            .and_then(|slot| slot.driver.as_mut())
            .expect("the active surface was activated"))
    }

    /// Non-`Result` queries (dialog takes) read as 'nothing fired' when
    /// no surface is active — the true answer.
    fn active_opt(&mut self) -> Option<&mut Box<dyn AppDriver>> {
        let name = self.active.clone()?;
        self.surfaces.get_mut(&name).and_then(|s| s.driver.as_mut())
    }
}

/// Writes the routing body for every listed trait method: forward to the
/// ACTIVE surface's driver, failing closed when none is active.
macro_rules! route_to_active {
    ($(fn $name:ident(&mut self $(, $arg:ident: $ty:ty)*) -> $ret:ty;)*) => {
        $(fn $name(&mut self $(, $arg: $ty)*) -> $ret {
            self.active_mut()?.$name($($arg),*)
        })*
    };
}

impl AppDriver for SurfaceRegistry {
    fn agent_segment(
        &mut self,
        steps: &serde_json::Value,
        cassette: Option<&serde_json::Value>,
        captures: &std::collections::HashMap<String, String>,
    ) -> Result<serde_json::Value, DriverError> {
        self.active_mut()?.agent_segment(steps, cassette, captures)
    }

    fn stage_surface_credentials(
        &mut self,
        surface: &str,
        credentials: crate::LoginCredentials,
    ) -> Result<(), DriverError> {
        let slot = self
            .surfaces
            .get_mut(surface)
            .ok_or_else(|| DriverError::Uia(format!("surface '{surface}' is not declared")))?;
        if slot.driver.is_some() {
            return Err(DriverError::Uia(format!(
                "surface '{surface}' has already launched"
            )));
        }
        slot.credentials = Some(credentials);
        Ok(())
    }

    // Not in the routed list: it answers an Option, not a Result.
    fn failure_screen(&mut self) -> Option<crate::FailureScreen> {
        self.active_mut().ok()?.failure_screen()
    }

    // Every ROUTED method is listed once; the macro writes the identical
    // body for each. A method missing from the list falls back to the
    // trait DEFAULT — the silent hole the Box impl warns about — so keep
    // it in step with that impl (the defaulted-method test guards one).
    route_to_active! {
        fn cell_hints(&mut self, selector: &UiaSelector) -> Result<Option<CellHints>, DriverError>;
        fn field_below_label(&mut self, selector: &UiaSelector) -> Result<bool, DriverError>;
        fn scope_hints(&mut self, selector: &UiaSelector) -> Result<Option<ScopeHints>, DriverError>;
        fn a11y_hint(&mut self, selector: &UiaSelector) -> Result<Option<A11yHints>, DriverError>;
        fn native_hint(&mut self, selector: &UiaSelector) -> Result<Option<String>, DriverError>;
        fn fingerprint(&mut self, selector: &UiaSelector) -> Result<Option<flowproof_trace::format::Fingerprint>, DriverError>;
        fn selected_options(&mut self, selector: &UiaSelector) -> Result<Option<Vec<String>>, DriverError>;
        fn probe_frame(&mut self, query: &FrameQuery) -> Result<FrameProbe, DriverError>;
        fn element_exists(&mut self, selector: &UiaSelector) -> Result<bool, DriverError>;
        fn invoke(&mut self, selector: &UiaSelector) -> Result<(), DriverError>;
        fn read_text(&mut self, selector: &UiaSelector) -> Result<String, DriverError>;
        fn type_text(&mut self, selector: &UiaSelector, text: &str) -> Result<(), DriverError>;
        fn clear_text(&mut self, selector: &UiaSelector) -> Result<(), DriverError>;
        fn type_focused(&mut self, text: &str) -> Result<(), DriverError>;
        fn press_key(&mut self, key: &str, modifiers: &[KeyMod]) -> Result<(), DriverError>;
        fn drag(&mut self, from: &UiaSelector, to: &UiaSelector) -> Result<(), DriverError>;
        fn element_enabled(&mut self, selector: &UiaSelector) -> Result<bool, DriverError>;
        fn actionability_gate(&mut self, target: &UiaSelector) -> Result<Option<String>, DriverError>;
        fn element_visible(&mut self, selector: &UiaSelector) -> Result<Option<bool>, DriverError>;
        fn select_options(&mut self, selector: &UiaSelector, values: &[String]) -> Result<(), DriverError>;
        fn click_at(&mut self, selector: &UiaSelector, x_pct: f64, y_pct: f64) -> Result<(), DriverError>;
        fn surface_text(&mut self) -> Result<String, DriverError>;
        fn surface_parts(&mut self) -> Result<Vec<crate::SurfacePart>, DriverError>;
        fn element_checked(&mut self, selector: &UiaSelector) -> Result<Option<bool>, DriverError>;
        fn set_checked(&mut self, selector: &UiaSelector, checked: bool) -> Result<(), DriverError>;
        fn element_attribute(&mut self, selector: &UiaSelector, name: &str) -> Result<Option<String>, DriverError>;
        fn element_computed_style(&mut self, selector: &UiaSelector, prop: &str) -> Result<String, DriverError>;
        fn scroll(&mut self, selector: Option<&UiaSelector>, to: ScrollTo) -> Result<(), DriverError>;
        fn current_url(&mut self) -> Result<String, DriverError>;
        fn reveal(&mut self, selector: &UiaSelector) -> Result<(), DriverError>;
        fn typed_value_arrived(&mut self, text: &str) -> Result<Option<bool>, DriverError>;
        fn page_loading(&mut self) -> Result<bool, DriverError>;
        fn page_size(&mut self) -> Result<Option<(u32, u32, f64)>, DriverError>;
        fn typed_suggestion(&mut self, field: &UiaSelector, typed: &str) -> Result<Option<String>, DriverError>;
        fn reads_text_by_ocr(&mut self) -> Result<bool, DriverError>;
        fn probe_cookie(&mut self, name: &str) -> Result<CookieProbe, DriverError>;
        fn page_title(&mut self) -> Result<String, DriverError>;
        fn stage_session(&mut self, session: WebSession) -> Result<(), DriverError>;
        fn navigate(&mut self, url: &str) -> Result<(), DriverError>;
        fn reload(&mut self) -> Result<(), DriverError>;
        fn screen_size(&mut self) -> Result<(u32, u32), DriverError>;
        fn set_window_geometry(&mut self, width: u32, height: u32, position: Option<(i32, i32)>) -> Result<(u32, u32, i32, i32), DriverError>;
        fn debug_bundle(&mut self) -> Result<Option<DebugBundle>, DriverError>;
        fn capture(&mut self) -> Result<Option<image::RgbaImage>, DriverError>;
        fn element_rect(&mut self, selector: &UiaSelector) -> Result<Option<PixelRect>, DriverError>;
        fn password_rects(&mut self) -> Result<Vec<PixelRect>, DriverError>;
        fn scene(&mut self) -> Result<Option<String>, DriverError>;
        fn element_receives_events(&mut self, selector: &UiaSelector) -> Result<Option<bool>, DriverError>;
        fn element_reachable(&mut self, selector: &UiaSelector) -> Result<Option<bool>, DriverError>;
        fn today(&mut self) -> Result<Option<String>, DriverError>;
        fn occluding_element(&mut self, selector: &UiaSelector) -> Result<Option<String>, DriverError>;
        fn stage_mocks(&mut self, rules: Vec<WebMock>) -> Result<(), DriverError>;
        fn set_files(&mut self, selector: &UiaSelector, paths: &[String]) -> Result<(), DriverError>;
        fn wait_for_download(&mut self, timeout: Duration) -> Result<std::path::PathBuf, DriverError>;
        fn context_click(&mut self, selector: &UiaSelector) -> Result<(), DriverError>;
        fn double_click(&mut self, selector: &UiaSelector) -> Result<(), DriverError>;
        fn hover(&mut self, selector: &UiaSelector) -> Result<(), DriverError>;
        fn arm_dialog(&mut self, arm: DialogArm) -> Result<(), DriverError>;
        fn stage_browser(&mut self, config: WebBrowserConfig) -> Result<(), DriverError>;
    }

    // Deliberately NOT routed: a caller reaching for the single-surface
    // launch got the wrong driver and is told so.
    fn launch(
        &mut self,
        _command: &str,
        _window_name: &str,
        _timeout: Duration,
    ) -> Result<(), DriverError> {
        Err(DriverError::Uia(
            "a surface registry launches per surface, at activation".into(),
        ))
    }

    fn activate_surface(
        &mut self,
        name: &str,
        captures: &std::collections::HashMap<String, String>,
    ) -> Result<(), DriverError> {
        self.activate(name, captures)
    }

    // Not `Result`-shaped, so not routable by the macro: with no active
    // surface these read as "nothing fired", which is the true answer.
    fn take_fired_dialog(&mut self) -> Option<FiredDialog> {
        self.active_opt().and_then(AppDriver::take_fired_dialog)
    }

    fn take_unexpected_dialog(&mut self) -> Option<FiredDialog> {
        self.active_opt()
            .and_then(AppDriver::take_unexpected_dialog)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockAppDriver;

    fn target(command: &str) -> (String, AppTarget) {
        let name = if command.starts_with("http") {
            "portal"
        } else {
            "gui"
        };
        (
            name.to_string(),
            AppTarget {
                command: command.into(),
                window_name: String::new(),
            },
        )
    }

    fn registry() -> SurfaceRegistry {
        let factory: SurfaceFactory = Box::new(|name| {
            Ok(Box::new(match name {
                "gui" => MockAppDriver::new(&["OrderNo"]).with_text("OrderNo", "4711"),
                _ => MockAppDriver::new(&["Search"]).with_text("Search", "portal ready"),
            }))
        });
        SurfaceRegistry::new(
            [target("saplogon.exe"), target("https://portal.test")],
            factory,
            Duration::from_millis(10),
        )
    }

    fn sel(id: &str) -> UiaSelector {
        UiaSelector::automation_id(id)
    }

    fn no_captures() -> std::collections::HashMap<String, String> {
        std::collections::HashMap::new()
    }

    /// Launch is lazy and routing follows activation: nothing launches at
    /// construction, each surface launches at its FIRST activation, and
    /// every routed call answers from the surface that is active NOW.
    #[test]
    fn launches_lazily_and_routes_to_the_active_surface() {
        let mut reg = registry();
        assert!(reg.launched_surfaces().is_empty(), "nothing launched yet");
        assert!(reg.active_surface().is_none());

        reg.activate("gui", &no_captures()).expect("gui activates");
        assert_eq!(reg.launched_surfaces(), vec!["gui"], "portal still cold");
        assert_eq!(reg.read_text(&sel("OrderNo")).expect("gui"), "4711");

        reg.activate("portal", &no_captures())
            .expect("portal activates");
        assert_eq!(reg.launched_surfaces(), vec!["gui", "portal"]);
        assert_eq!(
            reg.read_text(&sel("Search")).expect("portal"),
            "portal ready"
        );
        // The gui element is not on the portal: the registry answers from
        // the ACTIVE surface, never from whichever surface could answer.
        assert!(!reg.element_exists(&sel("OrderNo")).expect("asks portal"));
    }

    /// A return visit resumes the SAME driver — the factory runs once per
    /// surface, so the session (login, page, on-screen state) survives the
    /// blocks spent elsewhere. That is what "kept alive" means.
    #[test]
    fn returning_to_a_surface_resumes_the_same_driver() {
        let builds = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let log = builds.clone();
        let factory: SurfaceFactory = Box::new(move |name| {
            log.borrow_mut().push(name.to_string());
            Ok(Box::new(MockAppDriver::new(&["Field"])))
        });
        let mut reg = SurfaceRegistry::new(
            [target("saplogon.exe"), target("https://portal.test")],
            factory,
            Duration::from_millis(10),
        );
        reg.activate("gui", &no_captures()).expect("gui activates");
        reg.activate("portal", &no_captures())
            .expect("portal activates");
        reg.activate("gui", &no_captures())
            .expect("gui re-activates");
        assert_eq!(
            *builds.borrow(),
            vec!["gui".to_string(), "portal".to_string()],
            "the return visit built NO new driver: same driver, same session"
        );
        assert_eq!(reg.active_surface(), Some("gui"));
    }

    /// A surface's launch command may reference a value an EARLIER block
    /// captured — the whole point of resolving lazily at activation rather
    /// than once at construction. Seeding `captures` before `activate`
    /// mimics what an executor does after an `InSurface` block ran a
    /// `Remember … as` step.
    #[test]
    fn activation_resolves_captured_values_in_the_launch_command() {
        let factory: SurfaceFactory = Box::new(|_| Ok(Box::new(MockAppDriver::new(&[]))));
        let mut reg = SurfaceRegistry::new(
            [(
                "excel".to_string(),
                AppTarget {
                    command: "EXCEL.EXE ${captured.download_path}".into(),
                    window_name: "${captured.download_name} - Excel".into(),
                },
            )],
            factory,
            Duration::from_millis(10),
        );
        let mut captures = std::collections::HashMap::new();
        captures.insert("download_path".to_string(), "C:\\out\\pir.xlsx".to_string());
        captures.insert("download_name".to_string(), "pir".to_string());
        reg.activate("excel", &captures)
            .expect("resolves and launches");
        assert_eq!(reg.active_surface(), Some("excel"));
    }

    /// The mirror case: a capture that was never remembered (the block that
    /// mints it never ran, or ran on a different surface) fails CLOSED and
    /// names the missing capture — never launches against the literal
    /// `${captured.x}` text.
    #[test]
    fn activation_fails_closed_on_a_missing_capture() {
        let factory: SurfaceFactory = Box::new(|_| Ok(Box::new(MockAppDriver::new(&[]))));
        let mut reg = SurfaceRegistry::new(
            [(
                "excel".to_string(),
                AppTarget {
                    command: "EXCEL.EXE ${captured.download_path}".into(),
                    window_name: String::new(),
                },
            )],
            factory,
            Duration::from_millis(10),
        );
        let err = reg
            .activate("excel", &no_captures())
            .expect_err("download_path was never captured");
        assert!(
            err.to_string().contains("download_path"),
            "names the missing capture: {err}"
        );
    }

    /// Every routed call before a first activation fails CLOSED — an
    /// assertion answered from no surface would be a pass against nothing.
    #[test]
    fn calls_before_activation_and_unknown_surfaces_fail_closed() {
        let mut reg = registry();
        let err = reg
            .read_text(&sel("OrderNo"))
            .expect_err("no active surface");
        assert!(
            err.to_string().contains("no surface is active"),
            "says why: {err}"
        );
        let err = reg
            .activate("mainframe", &no_captures())
            .expect_err("undeclared");
        assert!(
            err.to_string().contains("mainframe") && err.to_string().contains("gui, portal"),
            "names the stranger and the declared: {err}"
        );
        let err = reg
            .launch("calc.exe", "Calculator", Duration::from_millis(1))
            .expect_err("registry does not launch");
        assert!(err.to_string().contains("activation"), "{err}");
    }

    /// The `activate_surface` trait hook is the recorder's door in: on the
    /// registry it activates; on any single-surface driver the DEFAULT
    /// refuses by name, so a mis-wired run can never silently keep driving
    /// the wrong app.
    #[test]
    fn the_trait_hook_activates_on_the_registry_and_refuses_elsewhere() {
        let mut reg = registry();
        AppDriver::activate_surface(&mut reg, "gui", &no_captures()).expect("hook activates");
        assert_eq!(reg.active_surface(), Some("gui"));
        let err = MockAppDriver::new(&[])
            .activate_surface("portal", &no_captures())
            .expect_err("single-surface driver refuses");
        assert!(err.to_string().contains("one surface"), "{err}");
    }

    /// Routing must beat the trait DEFAULT for defaulted methods too: a
    /// method missing from the macro list silently answers the default
    /// (`debug_bundle` -> None) instead of the active driver — this is the
    /// regression that a signature-shape change can quietly cause.
    #[test]
    fn defaulted_trait_methods_route_to_the_active_driver_not_the_default() {
        let factory: SurfaceFactory = Box::new(|_| {
            let mut mock = MockAppDriver::new(&[]);
            mock.debug = Some(crate::DebugBundle {
                dom_html: Some("<p>from the active surface</p>".into()),
                console: vec![],
            });
            Ok(Box::new(mock))
        });
        let mut reg = SurfaceRegistry::new(
            [(
                "gui".to_string(),
                AppTarget {
                    command: "x".into(),
                    window_name: String::new(),
                },
            )],
            factory,
            Duration::from_millis(10),
        );
        reg.activate("gui", &no_captures()).expect("activates");
        let bundle = reg
            .debug_bundle()
            .expect("routes")
            .expect("driver answered");
        assert!(bundle
            .dom_html
            .unwrap_or_default()
            .contains("active surface"));
    }

    /// A vision surface in a multi-surface flow must still say its text is
    /// OCR'd: answering the default would put its assertions back on exact
    /// matching, and only for flows that happen to use `surfaces:`.
    #[test]
    fn ocr_provenance_routes_through_the_registry_and_the_box() {
        let factory: SurfaceFactory = Box::new(|_| {
            let mut mock = MockAppDriver::new(&[]);
            mock.ocr = true;
            Ok(Box::new(mock))
        });
        let mut reg = SurfaceRegistry::new(
            [(
                "citrix".to_string(),
                AppTarget {
                    command: "x".into(),
                    window_name: String::new(),
                },
            )],
            factory,
            Duration::from_millis(10),
        );
        reg.activate("citrix", &no_captures()).expect("activates");
        assert!(reg.reads_text_by_ocr().expect("routes"));
    }

    /// A web surface in a multi-surface flow must still offer its field's
    /// suggestion: answering the default would leave an autocomplete typed
    /// but never picked, only for flows that happen to use `surfaces:`.
    #[test]
    fn typed_suggestion_routes_through_the_registry_and_the_box() {
        let factory: SurfaceFactory = Box::new(|_| {
            let mut mock = MockAppDriver::new(&["#street"]);
            mock.suggestions
                .insert("#street".into(), "Schottweg".into());
            Ok(Box::new(mock))
        });
        let target = AppTarget {
            command: "x".into(),
            window_name: String::new(),
        };
        let mut reg = SurfaceRegistry::new(
            [("portal".to_string(), target)],
            factory,
            Duration::from_millis(10),
        );
        reg.activate("portal", &no_captures()).expect("activates");
        let picked = reg
            .typed_suggestion(&UiaSelector::css("#street"), "Schottweg")
            .expect("routes");
        assert_eq!(picked.as_deref(), Some("Schottweg"));
    }

    /// `fingerprint` reaches the active driver through the registry AND the
    /// `Box<dyn AppDriver>` it holds: a delegation missing from either
    /// answers the default, and the recorder stores nothing.
    #[test]
    fn fingerprint_routes_through_the_registry_and_the_box() {
        let factory: SurfaceFactory = Box::new(|_| {
            let mut mock = MockAppDriver::new(&["#make"]);
            mock.fingerprints.insert(
                "#make".into(),
                flowproof_trace::format::Fingerprint {
                    kind: Some("select".into()),
                    ..Default::default()
                },
            );
            mock.selected.insert("#make".into(), vec!["BMW".into()]);
            Ok(Box::new(mock))
        });
        let target = AppTarget {
            command: "x".into(),
            window_name: String::new(),
        };
        let mut reg = SurfaceRegistry::new(
            [("gui".to_string(), target)],
            factory,
            Duration::from_millis(10),
        );
        reg.activate("gui", &no_captures()).expect("activates");
        let fingerprint = reg
            .fingerprint(&UiaSelector::css("#make"))
            .expect("routes")
            .expect("the active driver answered");
        assert_eq!(fingerprint.kind.as_deref(), Some("select"));
        // The same hole, the same guard: what a dropdown has selected.
        let selected = reg
            .selected_options(&UiaSelector::css("#make"))
            .expect("routes")
            .expect("the active driver answered");
        assert_eq!(selected, ["BMW"]);
    }
}
