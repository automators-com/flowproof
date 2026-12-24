//! Acting on an element inside a same-origin iframe, and clicking a point
//! the frame script worked out.

use super::*;

/// The frame prober, run in the page. It answers THREE distinct states in
/// one round trip, so the caller never has to conflate them:
/// `no_frame:<names>`, `cross_origin`, or `ok:<json>` with the inner
/// target's presence and text. The inner lookup happens INSIDE the frame's
/// own document: there is deliberately no fallback to the main document, so
/// a target that is not in the frame reads as absent rather than silently
/// matching a same-named element on the page outside it.
/// The frame-miss wording lives in the driver crate so record time and
/// replay report the same reason.
pub(super) fn cross_origin(frame: &str) -> DriverError {
    DriverError::Browser(flowproof_driver::frame_miss(
        frame,
        &flowproof_driver::FrameProbe::CrossOrigin,
    ))
}

impl WebAppDriver {
    /// Run one framed operation and turn its status into a result.
    ///
    /// `op` is `type`, `clear` or `scroll`; `arg` is the text or the pixel
    /// offset. Every failure is named, because "it did not work" inside a
    /// frame is the hardest thing to diagnose from outside one.
    pub(super) fn frame_act(
        &mut self,
        query: &flowproof_driver::FrameQuery,
        op: &str,
        arg: serde_json::Value,
    ) -> Result<String, DriverError> {
        let js = |v: &Option<String>| {
            v.as_deref()
                .map(|x| serde_json::Value::from(x).to_string())
                .unwrap_or_else(|| "null".into())
        };
        let call = format!(
            "({FRAME_ACT})({frame},{css},{id},{text},{op},{arg})",
            frame = serde_json::Value::from(query.frame.as_str()),
            css = js(&query.inner_css),
            id = js(&query.inner_id),
            text = js(&query.inner_text),
            op = serde_json::Value::from(op),
            arg = arg,
        );
        // Same gap `probe_frame` had (see docs/fiori-reliability/FINDINGS.md):
        // this talks to the tab directly, with no element to re-resolve, so
        // it never went through with_element's retry either - one transient
        // CDP hiccup here (this is the exact call `type_text`'s framed path
        // uses for every field inside an iframe) killed the whole flow. A
        // single retry was also not enough on its own (issue #608) - this
        // is the call site that failed twice in a row live.
        let tab = self.tab().map(Arc::clone).map_err(|e| e.to_string());
        let status = retry_on_transport_fault(|| {
            let tab = tab.clone()?;
            let call = call.clone();
            // issue #616: this call can stall for minutes on a dead
            // connection before the vendored transport's own much larger
            // timeout gives up - bound the wait from this side instead.
            with_cdp_timeout(move || tab.evaluate(&call, false).map_err(|e| e.to_string()))
        })
        .map_err(|e| web_err("acting inside an iframe", e))?
        .value
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
        let frame = &query.frame;
        match status.as_str() {
            "cross_origin" => Err(cross_origin(frame)),
            "frame_hidden" => Err(DriverError::Browser(format!(
                "iframe '{frame}' is not rendered, so driving it would act on a surface \
                 nobody can see"
            ))),
            "no_element" => Err(DriverError::Browser(format!(
                "the target was not found inside iframe '{frame}'"
            ))),
            "disabled" => Err(DriverError::Browser(format!(
                "the target inside iframe '{frame}' is disabled - real typing would be \
                 ignored, so setting its value would be a lie"
            ))),
            "readonly" => Err(DriverError::Browser(format!(
                "the target inside iframe '{frame}' is read-only"
            ))),
            "not_scrollable" => Err(DriverError::Browser(format!(
                "the target inside iframe '{frame}' is not a scroll container (its content \
                 fits), so scrolling it would pass without moving anything"
            ))),
            "no_box" => Err(DriverError::Browser(format!(
                "the target inside iframe '{frame}' has no box to click inside"
            ))),
            s if s.starts_with("no_frame:") => {
                let available: Vec<String> =
                    serde_json::from_str(&s["no_frame:".len()..]).unwrap_or_default();
                // The same wording an assertion gives, so a missing frame
                // reads identically whichever half of the grammar met it.
                Err(DriverError::Browser(
                    flowproof_driver::frame_miss(
                        frame,
                        &flowproof_driver::FrameProbe::NoFrame { available },
                    )
                    .to_string(),
                ))
            }
            s if s.starts_with("clamped:") => Err(DriverError::Browser(format!(
                "the target inside iframe '{frame}' stops at {}px",
                &s["clamped:".len()..]
            ))),
            s if s.starts_with("took:") => Err(DriverError::Browser(format!(
                "the value did not take inside iframe '{frame}': it now reads '{}'",
                &s["took:".len()..]
            ))),
            _ => Ok(status),
        }
    }

    pub(super) fn frame_value(
        &mut self,
        query: &flowproof_driver::FrameQuery,
    ) -> Result<String, DriverError> {
        let status = self.frame_act(query, "value", serde_json::Value::Null)?;
        let Some(raw) = status.strip_prefix("value:") else {
            return Ok(status);
        };
        serde_json::from_str(raw)
            .map_err(|e| DriverError::Browser(format!("reading framed value: {e}")))
    }

    /// A real mouse click at page-absolute coordinates - the same three
    /// `Input.dispatchMouseEvent` calls the top-level click path uses,
    /// factored out so the framed-typing path (which has no `Element`
    /// handle for something living in another document) can reach it too.
    pub(super) fn click_page_point(&mut self, x: f64, y: f64) -> Result<(), DriverError> {
        let tab = self.tab()?.clone();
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
            .map_err(|e| web_err("moving onto the framed click point", e))?;
        tab.call_method(mouse(
            Input::DispatchMouseEventTypeOption::MousePressed,
            Some(Input::MouseButton::Left),
        ))
        .map_err(|e| web_err("pressing at the framed click point", e))?;
        tab.call_method(mouse(
            Input::DispatchMouseEventTypeOption::MouseReleased,
            Some(Input::MouseButton::Left),
        ))
        .map_err(|e| web_err("releasing at the framed click point", e))?;
        Ok(())
    }
}
