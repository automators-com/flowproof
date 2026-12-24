//! Typing into fields, picking from a suggestion list or a select, clearing
//! text and pressing keys.

use super::*;

impl WebAppDriver {
    pub(super) fn type_text_impl(
        &mut self,
        selector: &UiaSelector,
        text: &str,
    ) -> Result<(), DriverError> {
        self.settle_page()?;
        self.settle_consent()?;
        // A framed target lives in another document. For a real <input>/
        // <textarea>, FRAME_ACT hands back the element's page-absolute
        // point instead of writing the value itself: a real click there,
        // then real keystrokes, so a same-origin frame that tracks changes
        // off actual keyboard events (some legacy widget frameworks do,
        // not just modern ones listening for input/change) sees the same
        // trusted path the top-level document already used. Anything else
        // framed (contenteditable, custom widgets) keeps the synthetic
        // value+event write FRAME_ACT falls back to - documented in
        // docs/authoring.md.
        if let Some(query) = &selector.frame {
            let query = query.clone();
            let result = self.frame_act(&query, "type", serde_json::Value::from(text))?;
            if let Some(point) = result.strip_prefix("point:") {
                let parsed: serde_json::Value = serde_json::from_str(point).map_err(|e| {
                    DriverError::Browser(format!("reading the framed click point: {e}"))
                })?;
                let x = parsed.get("x").and_then(|v| v.as_f64()).unwrap_or_default();
                let y = parsed.get("y").and_then(|v| v.as_f64()).unwrap_or_default();
                self.click_page_point(x, y)?;
                let kind = self.frame_act(&query, "kind", serde_json::Value::Null)?;
                if kind == "native_input:sap_webgui" {
                    // SAP WebGUI validates some fields only when they blur.
                    // A prefilled field can briefly show typed text, then
                    // restore its old value on commit. Use the same keyboard
                    // path a person used live, commit with Tab, then read
                    // back the accepted value before passing.
                    self.press_key("A", &[KeyMod::Ctrl])?;
                    self.press_key("Backspace", &[])?;
                    // Talks to the tab directly, same gap frame_act had before
                    // its own retry: confirmed live, a dropped CDP event here
                    // failed the whole flow on a field that would have typed
                    // fine a moment later.
                    retry_on_transport_fault(|| {
                        self.tab()
                            .map_err(|e| e.to_string())?
                            .type_str(text)
                            .map_err(|e| e.to_string())
                    })
                    .map_err(|e| web_err("typing into the framed SAP field", e))?;
                    self.press_key("Tab", &[])?;
                    // Some SAP WebGUI fields (a material number checked
                    // against the current plant/org, for instance) validate
                    // against the backend on commit, and read back empty for
                    // a moment while that round trip is in flight - not
                    // reverted, just not settled yet. A single fixed sleep
                    // caught that transitional empty state and failed a
                    // field that would have read back correctly moments
                    // later (confirmed live). Poll instead of sampling once.
                    let deadline = std::time::Instant::now() + Duration::from_secs(2);
                    let accepted = loop {
                        let value = self.frame_value(&query)?;
                        if value == text || std::time::Instant::now() >= deadline {
                            break value;
                        }
                        std::thread::sleep(Duration::from_millis(200));
                    };
                    if accepted != text {
                        return Err(DriverError::Browser(format!(
                            "the field inside iframe '{}' accepted a different value after \
                             commit: typed {text:?}, field now reads {accepted:?}",
                            query.frame
                        )));
                    }
                } else {
                    // Select whatever the field already holds AFTER the click
                    // (which itself collapses to a caret) so typing REPLACES
                    // it - the same click -> select -> keystrokes contract the
                    // top-level path below uses, not an append.
                    self.frame_act(&query, "select_all", serde_json::Value::Null)?;
                    retry_on_transport_fault(|| {
                        self.tab()
                            .map_err(|e| e.to_string())?
                            .type_str(text)
                            .map_err(|e| e.to_string())
                    })
                    .map_err(|e| web_err("typing into the framed field", e))?;
                    // An Escape here was tried to dismiss the value-help popup
                    // real keystrokes can trigger on classic SAP GUI screens
                    // (confirmed live), but Escape on these fields REVERTS to
                    // the pre-edit value rather than just closing the popup -
                    // confirmed live too, the worse of the two problems, since
                    // it silently erases what was just typed. Removed.
                }
            }
            return Ok(());
        }
        let locator = Self::locator(selector)?;
        // A native <select> cannot be committed by clicks or keystrokes in
        // headless Chromium (and a coordinate click never fires React's
        // onChange). Committing a value IS a property set + events: match
        // an option by value, then visible text, set through the native
        // setter, and fire input+change like a user's selection would.
        // A STATUS STRING, not a throw and not a bare boolean. A JS
        // exception does not reach Rust as an `Err` here, so throwing on a
        // missing option looked identical to "this is not a <select>" - and
        // fell through to typing the option's name into the dropdown, which
        // keyboard-selects by prefix and lands on whatever starts with the
        // same letters. A wrong option, selected quietly.
        //
        // The two cases are now different answers: `not_select` is the
        // genuine fall-through to typing, `no_option` is a failure.
        const SELECT_COMMIT_JS: &str = r#"function(wanted) {
            if ((this.tagName === 'INPUT' || this.tagName === 'TEXTAREA')
                && this.id !== 'ToolbarOkCode'
                && document.querySelector('#webguiPage0, #webguiform0')) {
                return 'sap_input';
            }
            if (this.tagName !== 'SELECT') { return 'not_select'; }
            const w = String(wanted).trim();
            const options = Array.from(this.options);
            const match = options.find(o => o.value === w)
                || options.find(o => o.textContent.trim() === w)
                || options.find(o => o.textContent.trim().startsWith(w));
            if (!match) { return 'no_option:' + w; }
            const desc = Object.getOwnPropertyDescriptor(
                HTMLSelectElement.prototype, 'value');
            if (desc && desc.set) { desc.set.call(this, match.value); }
            else { this.value = match.value; }
            this.dispatchEvent(new Event('input', { bubbles: true }));
            this.dispatchEvent(new Event('change', { bubbles: true }));
            return 'ok';
        }"#;
        // One round trip where the locator allows it — the resolved element
        // becomes `this` exactly as on the element-handle path. A vanished
        // element makes the call throw, which reads as `not_select` and
        // falls through to the typing path's own find-and-retry.
        let status = if let Some(resolver) = Self::js_resolver(&locator) {
            let wanted = serde_json::Value::from(text).to_string();
            self.tab()?
                .evaluate(
                    &format!("({SELECT_COMMIT_JS}).call(({resolver}), {wanted})"),
                    false,
                )
                .map_err(|e| web_err(&format!("selecting in [{selector}]"), e))?
                .value
        } else {
            self.with_element(&locator, &format!("selecting in [{selector}]"), |element| {
                element.call_js_fn(SELECT_COMMIT_JS, vec![serde_json::json!(text)], false)
            })?
            .value
        };
        let status = status
            .as_ref()
            .and_then(|v| v.as_str())
            .unwrap_or("not_select");
        if status == "ok" {
            return Ok(());
        }
        if let Some(wanted) = status.strip_prefix("no_option:") {
            return Err(DriverError::Browser(format!(
                "no option matching '{wanted}' in [{selector}] - the options are matched by \
                 value, then by visible text; nothing was selected"
            )));
        }
        if status == "sap_input" {
            // Focusing a WebGUI editor can replace it asynchronously. Finish
            // that transition before selecting/typing, then resolve it again.
            self.with_element(&locator, "focusing the SAP editor", click_element)?;
            self.scene()?;
        }
        self.with_element(&locator, &format!("typing into [{selector}]"), |element| {
            // Select what the field holds before the keystrokes land: typing
            // over a selection replaces, so the field ends up reading `text`
            // exactly - the trait's fill contract - while the keys stay REAL.
            // An app filtering on keydown sees the same trusted events it
            // always did; setting `.value` directly would not fire them.
            //
            // `select()` exists on input and textarea and throws on nothing
            // else here; contenteditable and other exotics fall through and
            // keep keystroke-append, which is the old behaviour, not a new
            // wrong one.
            // click -> select -> keystrokes, in that order and WITHOUT
            // `type_into`, which clicks again and would collapse the
            // selection back to a caret - the keystrokes would append, which
            // is the accident this contract removes.
            if status == "sap_input" {
                element.call_js_fn("function() { this.focus(); }", vec![], false)?;
            } else {
                click_element(element)?;
            }
            element
                .call_js_fn(
                    r#"function() {
                        if (typeof this.select === 'function') { this.select(); }
                    }"#,
                    vec![],
                    false,
                )
                .map(|_| ())?;
            element.parent.type_str(text).map(|_| ())
        })?;
        if status == "sap_input" {
            // WebGUI commits fields on blur. The next click can otherwise
            // race the response that replaces the form and erase its input.
            // Match the framed SAP path, then reuse the existing network and
            // scene settling rather than adding a fixed sleep to every field.
            self.press_key("Tab", &[])?;
            self.scene()?;
            // Type leaves the edited field focused. Otherwise a following
            // Enter could activate the next toolbar/section button instead
            // of validating the form. Re-resolve after SAP replaces controls.
            self.with_element(
                &locator,
                "restoring the edited SAP field's focus",
                |element| element.call_js_fn("function() { this.focus(); }", vec![], false),
            )?;
        }
        Ok(())
    }

    pub(super) fn typed_suggestion_impl(
        &mut self,
        field: &UiaSelector,
        typed: &str,
    ) -> Result<Option<String>, DriverError> {
        // A framed field's list lives in another document; not covered.
        if field.frame.is_some() {
            return Ok(None);
        }
        let locator = Self::locator(field)?;
        // Suggestions usually arrive from a request the keystrokes started,
        // so a field that HAS a list (wired by ARIA, or a listbox beside it)
        // is polled briefly. A plain field answers `plain` at once and costs
        // one round trip.
        let deadline = std::time::Instant::now() + SUGGESTION_WAIT;
        loop {
            let status = self
                .with_element(
                    &locator,
                    &format!("reading suggestions of [{field}]"),
                    |element| {
                        element.call_js_fn(
                            TYPED_SUGGESTION_JS,
                            vec![serde_json::json!(typed)],
                            false,
                        )
                    },
                )?
                .value;
            let status = status.as_ref().and_then(|v| v.as_str()).unwrap_or("plain");
            if let Some(label) = status.strip_prefix("pick:") {
                return Ok(Some(label.to_string()));
            }
            if status != "pending" || std::time::Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    pub(super) fn select_options_impl(
        &mut self,
        selector: &UiaSelector,
        values: &[String],
    ) -> Result<(), DriverError> {
        let locator = Self::locator(selector)?;
        let outcome = self.with_element(
            &locator,
            &format!("selecting options in [{selector}]"),
            |element| {
                element.call_js_fn(
                    // The whole selection is set in ONE pass and committed
                    // with ONE input+change pair, because that is what the
                    // app's own handler expects to see: a user finishing a
                    // selection, not four of them.
                    //
                    // Every name is resolved BEFORE anything is selected,
                    // so a typo in the third option leaves the control
                    // untouched rather than half-applied. A step that
                    // failed partway would be worse than one that failed.
                    // Returns a STATUS STRING rather than throwing. A JS
                    // exception does not reach Rust as an `Err` here - the
                    // single-option path quietly falls back to typing when
                    // that happens - so an outcome that must be checked has
                    // to be a value that comes back.
                    r#"function(wanted) {
                        if (this.tagName !== 'SELECT') { return 'not_a_select'; }
                        if (!this.multiple) { return 'not_multiple'; }
                        const options = Array.from(this.options);
                        const pick = (w) => options.find(o => o.value === w)
                            || options.find(o => o.textContent.trim() === w)
                            || options.find(o => o.textContent.trim().startsWith(w));
                        const chosen = [];
                        for (const raw of wanted) {
                            const w = String(raw).trim();
                            const match = pick(w);
                            // Every name is resolved BEFORE anything is
                            // selected, so a typo in the third option
                            // leaves the control untouched rather than
                            // half-applied.
                            if (!match) { return 'no_option:' + w; }
                            chosen.push(match);
                        }
                        // Set-a-state, like Check: what is named becomes
                        // selected and what is not named does not, however
                        // the control arrived.
                        for (const o of options) {
                            o.selected = chosen.indexOf(o) !== -1;
                        }
                        this.dispatchEvent(new Event('input', { bubbles: true }));
                        this.dispatchEvent(new Event('change', { bubbles: true }));
                        // The post-condition, read back from the control
                        // itself: what IS selected now.
                        return 'ok:' + Array.from(this.selectedOptions)
                            .map(o => o.textContent.trim()).join('\u001f');
                    }"#,
                    vec![serde_json::json!(values)],
                    false,
                )
            },
        )?;
        let status = outcome
            .value
            .as_ref()
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let selected = match status.as_str() {
            "not_a_select" => {
                return Err(DriverError::Browser(format!(
                    "[{selector}] is not a <select>, so it has no options to select"
                )))
            }
            "not_multiple" => {
                return Err(DriverError::Browser(format!(
                    "[{selector}] does not allow multiple options - select one option instead"
                )))
            }
            s if s.starts_with("no_option:") => {
                return Err(DriverError::Browser(format!(
                    "no option matching '{}' in [{selector}] - the selection was left untouched",
                    &s["no_option:".len()..]
                )))
            }
            s if s.starts_with("ok:") => s["ok:".len()..].to_string(),
            other => {
                return Err(DriverError::Browser(format!(
                    "selecting options in [{selector}] returned no answer ({other:?})"
                )))
            }
        };
        // Verify the state took, exactly as `Check` does. A control that
        // accepted the assignment and then re-derived its own selection
        // (a framework re-render) must fail here rather than pass on the
        // strength of having been asked.
        let got: Vec<&str> = if selected.is_empty() {
            Vec::new()
        } else {
            selected.split('\u{1f}').collect()
        };
        if got.len() != values.len() {
            return Err(DriverError::Browser(format!(
                "selecting in [{selector}] did not take: asked for {} option(s), \
                 the control now has {} ({})",
                values.len(),
                got.len(),
                got.join(", ")
            )));
        }
        Ok(())
    }

    pub(super) fn clear_text_impl(&mut self, selector: &UiaSelector) -> Result<(), DriverError> {
        if let Some(query) = &selector.frame {
            let query = query.clone();
            self.frame_act(&query, "clear", serde_json::Value::Null)?;
            return Ok(());
        }
        let locator = Self::locator(selector)?;
        // Go through the native value setter so framework-controlled inputs
        // (React et al.) see the change, then fire the events they listen to.
        self.with_element(&locator, &format!("clearing [{selector}]"), |element| {
            element
                .call_js_fn(
                    r#"function() {
                        this.focus();
                        if ('value' in this) {
                            const proto = this.tagName === 'TEXTAREA'
                                ? HTMLTextAreaElement.prototype
                                : HTMLInputElement.prototype;
                            const setter = Object.getOwnPropertyDescriptor(proto, 'value');
                            if (setter && setter.set) { setter.set.call(this, ''); }
                            else { this.value = ''; }
                        } else {
                            this.textContent = '';
                        }
                        this.dispatchEvent(new Event('input', { bubbles: true }));
                        this.dispatchEvent(new Event('change', { bubbles: true }));
                    }"#,
                    vec![],
                    false,
                )
                .map(|_| ())
        })
    }

    pub(super) fn type_focused_impl(&mut self, text: &str) -> Result<(), DriverError> {
        self.tab()?
            .type_str(text)
            .map_err(|e| web_err("typing into the focused element", e))?;
        Ok(())
    }

    pub(super) fn press_key_impl(
        &mut self,
        key: &str,
        modifiers: &[KeyMod],
    ) -> Result<(), DriverError> {
        let mods: Vec<ModifierKey> = modifiers
            .iter()
            .map(|m| match m {
                KeyMod::Ctrl => ModifierKey::Ctrl,
                KeyMod::Alt => ModifierKey::Alt,
                KeyMod::Shift => ModifierKey::Shift,
                KeyMod::Meta => ModifierKey::Meta,
            })
            .collect();
        // CDP's key table uses the literal space as the key value; models
        // and human-authored specs commonly use its code/name instead.
        let browser_key = match key {
            "Space" | "Spacebar" => " ",
            _ => key,
        };
        // Same direct-tab gap type_text's framed path had: no element to
        // re-resolve, so with_element's retry never covered it either -
        // confirmed live, a dropped CDP event on a bare keypress (Tab to
        // commit a field, Ctrl+A to select) failed the whole flow.
        retry_on_transport_fault(|| {
            self.tab()
                .map_err(|e| e.to_string())?
                .press_key_with_modifiers(
                    browser_key,
                    (!mods.is_empty()).then_some(mods.as_slice()),
                )
                .map_err(|e| e.to_string())
        })
        .map_err(|e| web_err(&format!("pressing key '{key}'"), e))?;
        Ok(())
    }
}
