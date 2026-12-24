//! Clicking, double and context clicks, hovering and dragging, with the
//! check that an element can take the action before it is sent.

use super::*;

/// Element::click performs its own native scroll, even after an actionability
/// check. Keep all click paths (including the click before typing) on the same
/// scrollbar-aware path as double-click and explicit scrolling.
pub(super) fn click_element(element: &headless_chrome::Element<'_>) -> anyhow::Result<()> {
    scroll_element_into_view(element)?;
    element.parent.click_point(element.get_midpoint()?)?;
    Ok(())
}

impl WebAppDriver {
    /// The mouse drag. Two things make it land where an earlier attempt
    /// managed 4 drops in 8, and neither of them is pacing:
    ///
    /// 1. Both midpoints are read in ONE layout. Scrolling the target into
    ///    view after computing the source's point moves the source out from
    ///    under the press about to be dispatched at it.
    /// 2. Every intermediate move names the held button. A mouse-family
    ///    library reads a move whose `which` is 0 as the button having come
    ///    up and abandons the drag, and CDP reports none held unless told.
    ///    Measured: dropping it takes the fixture from 10/10 to 0/10.
    ///
    /// Measured 20/20 against a live jQuery UI `sortable` with
    /// `connectToSortable`; recorded in `internal/design.md`.
    pub(crate) fn drag_mouse(
        &mut self,
        from: &UiaSelector,
        to: &UiaSelector,
    ) -> Result<(), DriverError> {
        // Enough moves for a sortable to compute intersection on the way in,
        // and enough dwell at the end for it to settle a placeholder before
        // the release.
        let (steps, dwell) = (20u32, 4u32);
        // Both midpoints, with the ONE scroll happening first: reading the
        // second after a scroll of its own would move the first out from
        // under the press that has already been dispatched at it.
        let b = self.midpoint_of(to)?;
        let a = self.midpoint_no_scroll(from)?;
        let tab = self.tab()?.clone();
        use Input::DispatchMouseEventTypeOption as K;
        let mouse = |kind: K, x: f64, y: f64, held: bool| Input::DispatchMouseEvent {
            Type: kind.clone(),
            x,
            y,
            button: held.then_some(Input::MouseButton::Left),
            // Redundant but explicit: Chrome derives `buttons` from `button`
            // above, and dropping BOTH is what takes the drop rate to zero.
            buttons: held.then_some(1),
            click_count: Some(1),
            modifiers: None,
            timestamp: None,
            force: None,
            tangential_pressure: None,
            tilt_x: None,
            tilt_y: None,
            twist: None,
            delta_x: None,
            delta_y: None,
            pointer_Type: None,
        };
        let send = |e| {
            tab.call_method(e)
                .map(|_| ())
                .map_err(|err| web_err("dragging", err))
        };
        send(mouse(K::MouseMoved, a.0, a.1, false))?;
        send(mouse(K::MousePressed, a.0, a.1, true))?;
        // Clear the library's distance threshold before aiming anywhere.
        send(mouse(K::MouseMoved, a.0 + 6.0, a.1 + 6.0, true))?;
        for i in 1..=steps {
            let t = f64::from(i) / f64::from(steps);
            send(mouse(
                K::MouseMoved,
                a.0 + (b.0 - a.0) * t,
                a.1 + (b.1 - a.1) * t,
                true,
            ))?;
        }
        // Dwell inside the target: a sortable computes intersection on move,
        // so the last position needs more than one event to settle on.
        for i in 0..dwell {
            let nudge = f64::from(i % 2);
            send(mouse(K::MouseMoved, b.0 + nudge, b.1 + nudge, true))?;
        }
        send(mouse(K::MouseReleased, b.0, b.1, true))?;
        Ok(())
    }

    /// Viewport-space midpoint WITHOUT scrolling - for the second of a pair
    /// that must be read in the same layout.
    pub(super) fn midpoint_no_scroll(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<(f64, f64), DriverError> {
        self.midpoint_inner(selector, false)
    }

    /// Viewport-space midpoint of an element, after scrolling it into view.
    pub(super) fn midpoint_of(
        &mut self,
        selector: &UiaSelector,
    ) -> Result<(f64, f64), DriverError> {
        self.midpoint_inner(selector, true)
    }

    pub(super) fn midpoint_inner(
        &mut self,
        selector: &UiaSelector,
        scroll: bool,
    ) -> Result<(f64, f64), DriverError> {
        let locator = Self::locator(selector)?;
        let got = self.with_element(&locator, &format!("locating [{selector}]"), |element| {
            if scroll {
                scroll_element_into_view(element)?;
            }
            let v = element.call_js_fn(
                r#"function() {
                    const r = this.getBoundingClientRect();
                    return JSON.stringify({ x: r.x + r.width / 2, y: r.y + r.height / 2 });
                }"#,
                vec![],
                false,
            )?;
            Ok(v.value.and_then(|v| v.as_str().map(str::to_string)))
        })?;
        let raw = got.ok_or_else(|| DriverError::Browser(format!("[{selector}] has no box")))?;
        let parsed: serde_json::Value = serde_json::from_str(&raw)
            .map_err(|e| DriverError::Browser(format!("reading the midpoint: {e}")))?;
        Ok((
            parsed
                .get("x")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or_default(),
            parsed
                .get("y")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or_default(),
        ))
    }

    pub(super) fn actionability_gate_impl(
        &mut self,
        target: &UiaSelector,
    ) -> Result<Option<String>, DriverError> {
        // Replay's gate before every targeted step: a consent dialog due on
        // this page is let in and rejected first (#815).
        self.settle_page()?;
        self.settle_consent()?;
        // The enabled → stable → receives-events pass in ONE round trip,
        // including the stability interval (it elapses inside the page).
        // Same questions, same order, same answers as the composed default
        // — which remains the path for the locator shapes the in-page
        // resolver does not cover, and for framed targets.
        let resolver = (target.frame.is_none())
            .then(|| {
                Self::locator_of(target)
                    .as_ref()
                    .and_then(Self::js_resolver)
            })
            .flatten();
        let Some(resolver) = resolver else {
            return self.composed_readiness(target);
        };
        let gate_js = format!(
            "(async el => {{
                if (!el) {{ return 'missing'; }}
                if (el.disabled === true || el.getAttribute('aria-disabled') === 'true'
                    || el.closest('fieldset[disabled]')) {{ return 'disabled'; }}
                // The composed gate uses the custom scrollbar-aware scroll
                // path. Native scrolling here would corrupt SAP's grid before
                // replay even dispatches its click.
                if (document.querySelector('#webguiPage0, #webguiform0')
                    && el.closest('[id$=\"-mrss-cont-none\"]')) {{ return 'sap_grid'; }}
                const a = el.getBoundingClientRect();
                await new Promise(tick => setTimeout(tick, {interval}));
                const b = el.getBoundingClientRect();
                if (a.x !== b.x || a.y !== b.y || a.width !== b.width
                    || a.height !== b.height) {{ return 'unstable'; }}
                // Scroll first, exactly as the click itself will —
                // elementFromPoint outside the viewport returns null, and an
                // element below the fold must not read as obscured.
                if (el.scrollIntoViewIfNeeded) {{ el.scrollIntoViewIfNeeded(); }}
                else {{ el.scrollIntoView({{ block: 'center', inline: 'center' }}); }}
                const r = el.getBoundingClientRect();
                if (r.width === 0 || r.height === 0) {{ return 'obscured'; }}
                const hit = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
                return ({forwards}) ? 'ok' : 'obscured';
            }})({resolver})",
            interval = flowproof_driver::STABILITY_INTERVAL.as_millis(),
            forwards = FORWARDS_CLICK_JS,
        );
        let value = self
            .tab()?
            .evaluate(&gate_js, true)
            .map_err(|e| web_err(&format!("actionability of [{target}]"), e))?;
        let verdict = value.value.and_then(|v| v.as_str().map(str::to_string));
        Ok(match verdict.as_deref() {
            Some("sap_grid") => return self.composed_readiness(target),
            Some("ok") => None,
            Some("disabled") => Some("disabled".into()),
            Some("unstable") => Some("unstable (still moving/animating)".into()),
            Some("obscured") => Some("obscured (another element would receive the click)".into()),
            // The target resolved a moment ago and is gone now: keep the
            // gate polling — a re-render usually brings it back.
            Some("missing") => Some("no longer present (was removed from the DOM)".into()),
            other => {
                return Err(DriverError::Browser(format!(
                    "actionability of [{target}]: unexpected gate answer {other:?}"
                )))
            }
        })
    }

    pub(super) fn invoke_impl(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        // A framed target has no `Element` handle - it lives in another
        // document, so FRAME_ACT resolves it and hands back a page-absolute
        // point, then a real trusted click lands there. The same mechanism
        // the framed-typing fix already uses.
        if let Some(query) = &selector.frame {
            let query = query.clone();
            let result = self.frame_act(&query, "click", serde_json::Value::Null)?;
            if let Some(point) = result.strip_prefix("point:") {
                let parsed: serde_json::Value = serde_json::from_str(point).map_err(|e| {
                    DriverError::Browser(format!("reading the framed click point: {e}"))
                })?;
                let x = parsed.get("x").and_then(|v| v.as_f64()).unwrap_or_default();
                let y = parsed.get("y").and_then(|v| v.as_f64()).unwrap_or_default();
                self.click_page_point(x, y)?;
            }
            return Ok(());
        }
        let locator = Self::locator(selector)?;
        self.with_element(&locator, &format!("clicking [{selector}]"), |element| {
            click_element(element)
        })
    }

    pub(super) fn context_click_impl(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let locator = Self::locator(selector)?;
        let tab = self.tab()?.clone();
        self.with_element(
            &locator,
            &format!("right-clicking [{selector}]"),
            |element| {
                scroll_element_into_view(element)?;
                let point = element.get_midpoint()?;
                for kind in [
                    Input::DispatchMouseEventTypeOption::MousePressed,
                    Input::DispatchMouseEventTypeOption::MouseReleased,
                ] {
                    tab.call_method(Input::DispatchMouseEvent {
                        Type: kind,
                        x: point.x,
                        y: point.y,
                        button: Some(Input::MouseButton::Right),
                        click_count: Some(1),
                        modifiers: None,
                        timestamp: None,
                        buttons: None,
                        force: None,
                        tangential_pressure: None,
                        tilt_x: None,
                        tilt_y: None,
                        twist: None,
                        delta_x: None,
                        delta_y: None,
                        pointer_Type: None,
                    })?;
                }
                Ok(())
            },
        )
    }

    pub(super) fn double_click_impl(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let locator = Self::locator(selector)?;
        let tab = self.tab()?.clone();
        self.with_element(
            &locator,
            &format!("double-clicking [{selector}]"),
            |element| {
                scroll_element_into_view(element)?;
                let point = element.get_midpoint()?;
                // Match a real pointer interaction (and ordinary click): grid
                // editors may choose their active cell during pointer motion.
                tab.move_mouse_to_point(point)?;
                // A real `dblclick` is two full press/release pairs at the
                // same point; Chromium raises the DOM `dblclick` on the
                // SECOND release when its click_count reaches 2. Mirrors the
                // context_click CDP shape, left button, click counts 1,1,2,2.
                for (kind, click_count) in [
                    (Input::DispatchMouseEventTypeOption::MousePressed, 1),
                    (Input::DispatchMouseEventTypeOption::MouseReleased, 1),
                    (Input::DispatchMouseEventTypeOption::MousePressed, 2),
                    (Input::DispatchMouseEventTypeOption::MouseReleased, 2),
                ] {
                    tab.call_method(Input::DispatchMouseEvent {
                        Type: kind,
                        x: point.x,
                        y: point.y,
                        button: Some(Input::MouseButton::Left),
                        click_count: Some(click_count),
                        modifiers: None,
                        timestamp: None,
                        buttons: None,
                        force: None,
                        tangential_pressure: None,
                        tilt_x: None,
                        tilt_y: None,
                        twist: None,
                        delta_x: None,
                        delta_y: None,
                        pointer_Type: None,
                    })?;
                }
                Ok(())
            },
        )
    }

    pub(super) fn hover_impl(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        let locator = Self::locator(selector)?;
        let tab = self.tab()?.clone();
        // The closure returns the `:hover` self-check so the caller can turn
        // a false into a clear DriverError, exactly as `scroll` turns a
        // failed edge-check into one. A bare "dispatch succeeded" would pass
        // even when the move landed on an occluder, so hover VERIFIES.
        let hovered =
            self.with_element(&locator, &format!("hovering [{selector}]"), |element| {
                scroll_element_into_view(element)?;
                // NOT-OBSCURED gate: hovering an obscured element is
                // meaningless because the occluder receives the `mouseover`,
                // not our target. Same Playwright-style `elementFromPoint`
                // check the click path uses.
                let visible = element.call_js_fn(
                    r#"function() {
                    const r = this.getBoundingClientRect();
                    if (r.width === 0 || r.height === 0) { return false; }
                    const t = document.elementFromPoint(
                        r.x + r.width / 2, r.y + r.height / 2);
                    return !!(t && (t === this || this.contains(t) || t.contains(this)));
                }"#,
                    vec![],
                    false,
                )?;
                if visible.value.and_then(|v| v.as_bool()) != Some(true) {
                    anyhow::bail!("the element is obscured; a hover would land on the occluder");
                }
                let point = element.get_midpoint()?;
                // A single `mouseMoved` at the element's center: no
                // press/release, and no synthesized intermediate moves. The
                // browser derives `mouseover`/`mouseenter` itself, and the
                // hover state PERSISTS until the author's next explicit
                // pointer action, because nothing else moves the pointer.
                tab.call_method(Input::DispatchMouseEvent {
                    Type: Input::DispatchMouseEventTypeOption::MouseMoved,
                    x: point.x,
                    y: point.y,
                    button: None,
                    click_count: None,
                    modifiers: None,
                    timestamp: None,
                    buttons: None,
                    force: None,
                    tangential_pressure: None,
                    tilt_x: None,
                    tilt_y: None,
                    twist: None,
                    delta_x: None,
                    delta_y: None,
                    pointer_Type: None,
                })?;
                // THE VERIFY: `:hover` is true only if the hit test at the pointer
                // landed on this element or a descendant. Mirrors how `scroll`
                // proves its effect took, instead of trusting the dispatch.
                element.call_js_fn(
                    "function() { return this.matches(':hover'); }",
                    vec![],
                    false,
                )
            })?;
        if hovered.value.and_then(|v| v.as_bool()) != Some(true) {
            return Err(DriverError::Browser(format!(
                "[{selector}] is not hovered after the pointer move (the hit test landed elsewhere)"
            )));
        }
        Ok(())
    }

    pub(super) fn click_at_impl(
        &mut self,
        selector: &UiaSelector,
        x_pct: f64,
        y_pct: f64,
    ) -> Result<(), DriverError> {
        let locator = Self::locator(selector)?;
        let tab = self.tab()?.clone();
        // Resolve the point IN THE PAGE, and verify the hit test lands on
        // this element before dispatching. A click at an offset can leave
        // the element entirely (a rounded corner, an overlapping sibling),
        // and a click that lands on the occluder while reporting success is
        // the false green `Hover` already guards against the same way.
        let point = self.with_element(
            &locator,
            &format!("locating the click point in [{selector}]"),
            |element| {
                scroll_element_into_view(element)?;
                let got = element.call_js_fn(
                    r#"function(xp, yp) {
                        const r = this.getBoundingClientRect();
                        if (r.width === 0 || r.height === 0) { return null; }
                        const x = r.x + r.width * xp / 100;
                        const y = r.y + r.height * yp / 100;
                        const hit = document.elementFromPoint(x, y);
                        const mine = !!(hit && (hit === this || this.contains(hit)));
                        return JSON.stringify({ x: x, y: y, mine: mine });
                    }"#,
                    vec![serde_json::json!(x_pct), serde_json::json!(y_pct)],
                    false,
                )?;
                Ok(got.value.and_then(|v| v.as_str().map(str::to_string)))
            },
        )?;
        let point = point.ok_or_else(|| {
            DriverError::Browser(format!("[{selector}] has no box to click inside"))
        })?;
        let parsed: serde_json::Value = serde_json::from_str(&point)
            .map_err(|e| DriverError::Browser(format!("reading the click point: {e}")))?;
        if parsed.get("mine").and_then(|v| v.as_bool()) != Some(true) {
            return Err(DriverError::Browser(format!(
                "{x_pct}%,{y_pct}% of [{selector}] is not on the element - the point lands \
                 on something else, so the click would go to the wrong target"
            )));
        }
        let (x, y) = (
            parsed.get("x").and_then(|v| v.as_f64()).unwrap_or_default(),
            parsed.get("y").and_then(|v| v.as_f64()).unwrap_or_default(),
        );
        let mouse = |kind, button| Input::DispatchMouseEvent {
            Type: kind,
            x,
            y,
            button,
            click_count: Some(1),
            modifiers: None,
            timestamp: None,
            buttons: None,
            force: None,
            tangential_pressure: None,
            tilt_x: None,
            tilt_y: None,
            twist: None,
            delta_x: None,
            delta_y: None,
            pointer_Type: None,
        };
        tab.call_method(mouse(Input::DispatchMouseEventTypeOption::MouseMoved, None))
            .map_err(|e| web_err("moving onto the click point", e))?;
        tab.call_method(mouse(
            Input::DispatchMouseEventTypeOption::MousePressed,
            Some(Input::MouseButton::Left),
        ))
        .map_err(|e| web_err("pressing at the click point", e))?;
        tab.call_method(mouse(
            Input::DispatchMouseEventTypeOption::MouseReleased,
            Some(Input::MouseButton::Left),
        ))
        .map_err(|e| web_err("releasing at the click point", e))?;
        Ok(())
    }
}
