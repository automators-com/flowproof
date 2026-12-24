//! Scrolling: the page, an element, a container inside an iframe, and the
//! SAP WebGUI grids that need their own scrollbar moved.

use super::*;

/// WebGUI table controls use a separate draggable scrollbar. Native
/// scrollIntoView scrolls their overflow:hidden body without updating the
/// header or SAP's column position, so the next click edits the wrong cell.
/// Move the rendered scrollbar instead; never call SAP application internals.
pub(super) fn scroll_element_into_view(
    element: &headless_chrome::Element<'_>,
) -> anyhow::Result<()> {
    const PLAN: &str = r#"function() { return JSON.stringify((() => {
        if (!document.querySelector('#webguiPage0, #webguiform0')) return {kind:'native'};
        const pane=this.closest('[id$="-mrss-cont-none"]');
        if (!pane) return {kind:'native'};
        const prefix=pane.id.slice(0,-'-mrss-cont-none'.length);
        const bar=document.getElementById(prefix+'_hscroll-bar');
        const thumb=document.getElementById(prefix+'_hscroll-hdl');
        const content=document.getElementById(pane.id+'-content');
        if (!bar || !thumb || !content) return {kind:'native'};
        pane.scrollIntoView({block:'nearest',inline:'nearest',behavior:'instant'});
        const p=pane.getBoundingClientRect(),r=this.getBoundingClientRect();
        if (r.left>=p.left-1 && r.right<=p.right+1) return {kind:'ready'};
        const b=bar.getBoundingClientRect(),h=thumb.getBoundingClientRect();
        const width=content.getBoundingClientRect().width;
        if (b.width<=h.width || h.width<=0 || h.height<=0 || width<=p.width)
            return {kind:'unavailable'};
        const travel=b.width-h.width;
        const delta=(r.left+r.width/2)-(p.left+p.width/2);
        const current=h.left-b.left;
        const next=Math.max(0,Math.min(travel,current+delta*travel/(width-p.width)));
        if (Math.abs(next-current)<1) return {kind:'unavailable'};
        return {kind:'drag',x:h.left+h.width/2,y:h.top+h.height/2,
            toX:b.left+next+h.width/2};
    })()); }"#;
    for _ in 0..6 {
        let result = element.call_js_fn(PLAN, vec![], false)?;
        let raw = result
            .value
            .and_then(|v| v.as_str().map(str::to_owned))
            .ok_or_else(|| anyhow::anyhow!("no grid scroll plan"))?;
        let plan: serde_json::Value = serde_json::from_str(&raw)?;
        match plan["kind"].as_str() {
            Some("native") => {
                element.scroll_into_view()?;
                return Ok(());
            }
            Some("ready") => return Ok(()),
            Some("drag") => {}
            _ => anyhow::bail!("SAP grid's horizontal scrollbar cannot expose the target cell"),
        }
        let x = plan["x"]
            .as_f64()
            .ok_or_else(|| anyhow::anyhow!("no scrollbar x"))?;
        let y = plan["y"]
            .as_f64()
            .ok_or_else(|| anyhow::anyhow!("no scrollbar y"))?;
        let to_x = plan["toX"]
            .as_f64()
            .ok_or_else(|| anyhow::anyhow!("no scrollbar destination"))?;
        let send = |kind, at_x, pressed| {
            element.parent.call_method(Input::DispatchMouseEvent {
                Type: kind,
                x: at_x,
                y,
                button: Some(if pressed {
                    Input::MouseButton::Left
                } else {
                    Input::MouseButton::None
                }),
                buttons: Some(if pressed { 1 } else { 0 }),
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
            })
        };
        send(Input::DispatchMouseEventTypeOption::MouseMoved, x, false)?;
        send(Input::DispatchMouseEventTypeOption::MousePressed, x, true)?;
        for step in 1..=8 {
            send(
                Input::DispatchMouseEventTypeOption::MouseMoved,
                x + (to_x - x) * f64::from(step) / 8.0,
                true,
            )?;
        }
        // MouseReleased still names the released button, but no button is held.
        element.parent.call_method(Input::DispatchMouseEvent {
            Type: Input::DispatchMouseEventTypeOption::MouseReleased,
            x: to_x,
            y,
            button: Some(Input::MouseButton::Left),
            buttons: Some(0),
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
        })?;
        std::thread::sleep(Duration::from_millis(50));
    }
    anyhow::bail!("SAP grid cell did not enter the viewport after scrolling")
}

/// "bottom" or "top", for a scroll failure message.
pub(super) fn edge_word(to_bottom: bool) -> &'static str {
    if to_bottom {
        "bottom"
    } else {
        "top"
    }
}

impl WebAppDriver {
    pub(super) fn scroll_impl(
        &mut self,
        selector: Option<&UiaSelector>,
        to: ScrollTo,
    ) -> Result<(), DriverError> {
        // A framed scroll goes through the frame's own document, and picks
        // the scrolling element rather than `body` - in standards mode
        // `body.scrollTop` is inert, so the same spelling would silently do
        // nothing one doctype away.
        if let (Some(sel), ScrollTo::Offset(px)) = (selector, to) {
            if let Some(query) = &sel.frame {
                let query = query.clone();
                let status = self.frame_act(&query, "scroll", serde_json::json!(px))?;
                let at: f64 = status
                    .strip_prefix("at:")
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(|| {
                        DriverError::Browser(format!(
                            "scrolling inside iframe '{}' returned no answer ({status:?})",
                            query.frame
                        ))
                    })?;
                if (at - f64::from(px)).abs() > 1.0 {
                    return Err(DriverError::Browser(format!(
                        "the target inside iframe '{}' did not scroll to {px}px - it is at \
                         {at}px",
                        query.frame
                    )));
                }
                return Ok(());
            }
        }
        // Instant scroll, no settle-wait: the next assertion auto-waits. Every
        // form verifies the scroll took (position reached the edge, or the
        // rect is within the viewport), so a scroll that did nothing fails.
        match selector {
            // The page itself: `Scroll to the top|bottom`.
            None => {
                let to_bottom = matches!(to, ScrollTo::Bottom);
                let ok = self
                    .tab()?
                    .evaluate(
                        &format!(
                            r#"(() => {{
                                const el = document.scrollingElement || document.documentElement;
                                el.scrollTop = {target};
                                const atBottom = el.scrollTop + el.clientHeight >= el.scrollHeight - 2;
                                const atTop = el.scrollTop <= 2;
                                return {which};
                            }})()"#,
                            target = if to_bottom { "el.scrollHeight" } else { "0" },
                            which = if to_bottom { "atBottom" } else { "atTop" },
                        ),
                        false,
                    )
                    .map_err(|e| web_err("scrolling the page", e))?;
                if ok.value.and_then(|v| v.as_bool()) != Some(true) {
                    return Err(DriverError::Browser(
                        "the page did not reach the requested edge".into(),
                    ));
                }
                Ok(())
            }
            Some(sel) => {
                let locator = Self::locator(sel)?;
                match to {
                    // Bring an in-DOM element into the viewport.
                    ScrollTo::IntoView => {
                        let sap = self
                            .tab()?
                            .evaluate(
                                "!!document.querySelector('#webguiPage0, #webguiform0')",
                                false,
                            )
                            .map_err(|e| web_err("checking the scroll surface", e))?
                            .value
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        if sap {
                            self.scene()?;
                        }
                        self.with_element(
                            &locator,
                            "scrolling the target",
                            scroll_element_into_view,
                        )?;
                        // SAP may replace the table after scrolling/validation.
                        // Settle that response and inspect a freshly resolved
                        // element, not the detached pre-scroll handle.
                        if sap {
                            self.scene()?;
                        }
                        let value = self.with_element(
                            &locator,
                            &format!("scrolling [{sel}] into view"),
                            |element| {
                                element.call_js_fn(
                                    r#"function() {
                                        const r = this.getBoundingClientRect();
                                        const vw = window.innerWidth
                                            || document.documentElement.clientWidth;
                                        const vh = window.innerHeight
                                            || document.documentElement.clientHeight;
                                        return r.bottom > 0 && r.right > 0
                                            && r.top < vh && r.left < vw;
                                    }"#,
                                    vec![],
                                    false,
                                )
                            },
                        )?;
                        if value.value.and_then(|v| v.as_bool()) != Some(true) {
                            return Err(DriverError::Browser(format!(
                                "[{sel}] is not in the viewport after scrolling"
                            )));
                        }
                        Ok(())
                    }
                    // Scroll the container to an EXACT offset.
                    ScrollTo::Offset(px) => {
                        let status = self.with_element(
                            &locator,
                            &format!("scrolling [{sel}] to {px}px"),
                            |element| {
                                element.call_js_fn(
                                    // A STATUS STRING, because a JS throw
                                    // does not reach Rust as an Err and a
                                    // bare bool cannot say WHY.
                                    r#"function(px) {
                                        // Address the scrolling element, not
                                        // `body`: in standards mode
                                        // `body.scrollTop` is inert, so the
                                        // same spelling would silently do
                                        // nothing on a page one doctype away.
                                        var el = this;
                                        if (el === (el.ownerDocument.body)
                                            && el.ownerDocument.scrollingElement) {
                                            el = el.ownerDocument.scrollingElement;
                                        }
                                        if (el.scrollHeight <= el.clientHeight) {
                                            return 'not_scrollable';
                                        }
                                        var max = el.scrollHeight - el.clientHeight;
                                        if (px > max) { return 'clamped:' + max; }
                                        // `instant`: a container with
                                        // `scroll-behavior: smooth` animates a
                                        // bare assignment, and the readback
                                        // below would catch it mid-flight.
                                        el.scrollTo({ top: px, behavior: 'instant' });
                                        return 'at:' + el.scrollTop;
                                    }"#,
                                    vec![serde_json::json!(px)],
                                    false,
                                )
                            },
                        )?;
                        let status = status
                            .value
                            .as_ref()
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();
                        if status == "not_scrollable" {
                            return Err(DriverError::Browser(format!(
                                "[{sel}] is not a scroll container (its content fits), so \
                                 scrolling it to {px}px would pass without moving anything"
                            )));
                        }
                        if let Some(max) = status.strip_prefix("clamped:") {
                            return Err(DriverError::Browser(format!(
                                "[{sel}] cannot scroll to {px}px - it stops at {max}px"
                            )));
                        }
                        let at: f64 = status
                            .strip_prefix("at:")
                            .and_then(|v| v.parse().ok())
                            .ok_or_else(|| {
                                DriverError::Browser(format!(
                                    "scrolling [{sel}] returned no answer ({status:?})"
                                ))
                            })?;
                        // A tolerance, not equality: `scrollTop` is
                        // fractional under a non-integer device pixel ratio,
                        // so 147 legitimately reads back as 146.99…
                        if (at - f64::from(px)).abs() > 1.0 {
                            return Err(DriverError::Browser(format!(
                                "[{sel}] did not scroll to {px}px - it is at {at}px"
                            )));
                        }
                        Ok(())
                    }
                    // Scroll the element AS A CONTAINER to an edge.
                    _ => {
                        let to_bottom = matches!(to, ScrollTo::Bottom);
                        let value = self.with_element(
                            &locator,
                            &format!("scrolling [{sel}] to the {}", edge_word(to_bottom)),
                            |element| {
                                element.call_js_fn(
                                    r#"function(toBottom) {
                                        this.scrollTop = toBottom ? this.scrollHeight : 0;
                                        const atBottom = this.scrollTop + this.clientHeight
                                            >= this.scrollHeight - 2;
                                        const atTop = this.scrollTop <= 2;
                                        return toBottom ? atBottom : atTop;
                                    }"#,
                                    vec![serde_json::json!(to_bottom)],
                                    false,
                                )
                            },
                        )?;
                        if value.value.and_then(|v| v.as_bool()) != Some(true) {
                            return Err(DriverError::Browser(format!(
                                "[{sel}] did not reach the {}",
                                edge_word(to_bottom)
                            )));
                        }
                        Ok(())
                    }
                }
            }
        }
    }
}

// These tests live in `tests/unit/web/scroll.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/web/scroll.rs"]
mod tests;
