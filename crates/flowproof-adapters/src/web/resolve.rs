//! Finding the element a step names: table cells, scoped targets, the
//! accessibility tree, plain CSS and text, and waiting for the page and its
//! consent banner to settle first.

use super::*;

impl WebAppDriver {
    pub(super) fn locator_of(selector: &UiaSelector) -> Option<WebLocator> {
        let nth = selector.nth;
        if let Some(cell) = &selector.cell {
            return Some(WebLocator {
                css: None,
                text: None,
                nth: None,
                cell: Some(cell.clone()),
                scope: None,
                role: None,
            });
        }
        if let Some(scope) = &selector.scope {
            return Some(WebLocator {
                css: None,
                text: None,
                nth: None,
                cell: None,
                scope: Some(scope.clone()),
                role: None,
            });
        }
        // The `a11y` tier: its own dedicated `role` field (not
        // `control_type`, which the structural rung already sets for web
        // steps too), paired with `name`. Checked before the css/
        // automation_id fallback below, since an a11y selector's payload
        // never sets `css`/`automation_id` anyway — order here is about
        // clarity, not precedence.
        if let (Some(role), Some(name)) = (&selector.role, &selector.name) {
            return Some(WebLocator {
                css: None,
                text: None,
                nth,
                cell: None,
                scope: None,
                role: Some(A11yLocator {
                    role: role.clone(),
                    name: name.clone(),
                    ancestor_name: selector.ancestor_name.clone(),
                    ancestor_role: selector.ancestor_role.clone(),
                }),
            });
        }
        if let Some(css) = selector.css_selector() {
            return Some(WebLocator {
                css: Some(css),
                text: None,
                nth,
                cell: None,
                scope: None,
                role: None,
            });
        }
        // Text anchor: find by visible text / accessible label / placeholder
        // — how humans (and Playwright's getByText/getByPlaceholder/getByRole
        // name matching) address elements on pages without ids.
        selector.name.as_ref().map(|text| WebLocator {
            css: None,
            text: Some(text.clone()),
            nth,
            cell: None,
            scope: None,
            role: None,
        })
    }

    pub(super) fn locator(selector: &UiaSelector) -> Result<WebLocator, DriverError> {
        Self::locator_of(selector).ok_or_else(|| {
            DriverError::Browser(format!(
                "selector [{selector}] has no css, automation_id, or text"
            ))
        })
    }

    /// Resolve a table cell by IDENTITY (#58): run a JS pass that finds the
    /// column by header text and the row by anchor, TAGS the cell with a
    /// unique attribute, and reports status; then find the tagged element
    /// through the normal CSS path. Ambiguity is a hard error (Fable), a
    /// clean miss returns `Ok(None)` like any element miss.
    /// The resolver JS call for a cell, with its params JSON-injected.
    pub(super) fn cell_resolver_js(cell: &flowproof_driver::CellQuery) -> String {
        let opt = |v: &Option<String>| {
            v.as_deref()
                .map(|x| serde_json::Value::from(x).to_string())
                .unwrap_or_else(|| "null".into())
        };
        format!(
            "({CELL_RESOLVER})({col},{anchor},{field},{rowid},{also})",
            col = serde_json::Value::from(cell.column.as_str()),
            anchor = serde_json::Value::from(cell.anchor.as_str()),
            field = opt(&cell.column_field),
            rowid = opt(&cell.row_id),
            also = serde_json::Value::from(cell.also.clone()),
        )
    }

    /// Run the resolver, which TAGS the winning cell, and return the status.
    /// Shared by resolve_cell (which then finds the tag) and cell_hints
    /// (which reads attributes off the tag).
    pub(super) fn tag_cell(
        &self,
        cell: &flowproof_driver::CellQuery,
    ) -> Result<String, DriverError> {
        Ok(self
            .tab()?
            .evaluate(&Self::cell_resolver_js(cell), false)
            .map_err(|e| web_err("resolving a table cell", e))?
            .value
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default())
    }

    pub(super) fn resolve_cell(
        &self,
        cell: &flowproof_driver::CellQuery,
    ) -> Result<Option<headless_chrome::Element<'_>>, DriverError> {
        let status = self.tag_cell(cell)?;
        match status.as_str() {
            "ok" => {
                // Tagged; resolve it through the ordinary path.
                self.try_find(&WebLocator {
                    css: Some("[data-flowproof-cell]".into()),
                    text: None,
                    nth: None,
                    cell: None,
                    scope: None,
                    role: None,
                })
            }
            // A miss is a miss - the auto-wait loop will retry, and the
            // final error names the cell.
            "no_match" | "no_row" | "no_column" | "no_header" => Ok(None),
            other => {
                // Ambiguity and duplicate headers are hard errors: the
                // spec named an identity that does not uniquely resolve.
                let detail = if let Some(n) = other.strip_prefix("ambiguous_row:") {
                    format!(
                        "row anchor '{}' matches {n} rows - use a more specific anchor",
                        cell.anchor
                    )
                } else if other == "dup_header" {
                    format!(
                        "column header '{}' is not unique - use a `css:` selector for this table",
                        cell.column
                    )
                } else {
                    format!("could not resolve the cell ({other})")
                };
                Err(DriverError::Browser(detail))
            }
        }
    }

    /// The container-resolver JS call, with its params JSON-injected.
    pub(super) fn scope_resolver_js(scope: &flowproof_driver::ScopeQuery) -> String {
        let opt = |v: &Option<String>| {
            v.as_deref()
                .map(|x| serde_json::Value::from(x).to_string())
                .unwrap_or_else(|| "null".into())
        };
        format!(
            "({SCOPE_RESOLVER})({container},{anchor},{id},{items},{also})",
            container = serde_json::Value::from(scope.container.as_str()),
            anchor = serde_json::Value::from(scope.anchor.as_str()),
            id = opt(&scope.container_id),
            items = serde_json::Value::from(ITEM_CONTAINERS),
            also = serde_json::Value::from(scope.also.clone()),
        )
    }

    /// Run the container resolver, which TAGS the winning container, and
    /// return its status. Shared by resolve_scope and scope_hints.
    pub(super) fn tag_scope(
        &self,
        scope: &flowproof_driver::ScopeQuery,
    ) -> Result<String, DriverError> {
        Ok(self
            .tab()?
            .evaluate(&Self::scope_resolver_js(scope), false)
            .map_err(|e| web_err("resolving a scoped container", e))?
            .value
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default())
    }

    /// Resolve a scoped-container target: find the container by identity,
    /// TAG it, then run the ORDINARY resolution ladder rooted at the tag -
    /// the same tag-then-find trick `resolve_cell` uses. Ambiguity is a
    /// hard error; a clean miss returns `Ok(None)` like any element miss.
    pub(super) fn resolve_scope(
        &self,
        scope: &flowproof_driver::ScopeQuery,
    ) -> Result<Option<headless_chrome::Element<'_>>, DriverError> {
        let status = self.tag_scope(scope)?;
        match status.as_str() {
            "ok" => {
                if let Some(css) = scope.inner_css_selector() {
                    return self.try_find(&WebLocator {
                        css: Some(format!("[data-flowproof-scope] {css}")),
                        text: None,
                        nth: None,
                        cell: None,
                        scope: None,
                        role: None,
                    });
                }
                let Some(text) = &scope.inner_text else {
                    return Err(DriverError::Browser(
                        "a scoped target needs an inner css, id, or text".into(),
                    ));
                };
                let tab = self.tab()?;
                for xpath in text_xpaths(text) {
                    if let Ok(element) = tab.find_element_by_xpath(&rooted_xpath(&xpath)) {
                        return Ok(Some(element));
                    }
                }
                Ok(None)
            }
            // Both are misses: the auto-wait loop retries, and the failure
            // message names the container. `anchor_without_container` is
            // still a miss - it only changes what the TIMEOUT says.
            "no_match" | "anchor_without_container" => Ok(None),
            other => {
                let detail = if let Some(n) = other.strip_prefix("ambiguous:") {
                    format!(
                        "container anchor '{}' matches {n} items - use a more specific anchor \
                         or a css: container",
                        scope.anchor
                    )
                } else if other == "bad_container" {
                    format!(
                        "'{}' is not a usable container - use the word `item` or a \
                         \"css:<selector>\"",
                        scope.container
                    )
                } else {
                    format!("could not resolve the container ({other})")
                };
                Err(DriverError::Browser(detail))
            }
        }
    }

    /// Resolve an `a11y`-tier target: read the whole accessibility tree,
    /// find the node matching `role`+`name` (narrowed by `ancestor_name`
    /// when that pair alone matches more than one node), then turn its
    /// `backendDOMNodeId` into a live `Element` the same way
    /// `headless_chrome::Element::new` does internally (`DOM.describeNode`
    /// for `node_id`/`attributes`/`tag_name`, `DOM.resolveNode` for the
    /// remote object id) - built by hand here because `Element::new` only
    /// takes a `node_id` (the querySelector-style kind), and the only
    /// identifier the accessibility tree hands back is a `backendDOMNodeId`.
    pub(super) fn resolve_a11y(
        &self,
        wanted: &A11yLocator,
        nth: Option<u32>,
    ) -> Result<Option<headless_chrome::Element<'_>>, DriverError> {
        let tab = self.tab()?;
        let _ = tab.call_method(Accessibility::Enable(None));
        let nodes = tab
            .call_method(GetFullAxTreeRaw { depth: None })
            .map_err(|e| web_err("reading the accessibility tree", e))?
            .nodes;

        let by_id: std::collections::HashMap<&str, &serde_json::Value> = nodes
            .iter()
            .filter_map(|n| Some((n.get("nodeId")?.as_str()?, n)))
            .collect();
        // A candidate's ancestor chain matches when SOME ancestor's own
        // accessible name equals `ancestor_name` - walking parentId links
        // rather than assuming any particular depth, and bounded so a
        // malformed/cyclic chain can't spin forever.
        let ancestor_matches = |node: &serde_json::Value| -> bool {
            let Some(wanted_ancestor) = &wanted.ancestor_name else {
                return true;
            };
            let mut current = node;
            for _ in 0..64 {
                let Some(parent_id) = current.get("parentId").and_then(|v| v.as_str()) else {
                    return false;
                };
                let Some(parent) = by_id.get(parent_id) else {
                    return false;
                };
                if ax_node_value_string(parent, "name").as_deref() == Some(wanted_ancestor.as_str())
                    && wanted.ancestor_role.as_ref().is_none_or(|role| {
                        ax_node_value_string(parent, "role").as_ref() == Some(role)
                    })
                {
                    return true;
                }
                current = parent;
            }
            false
        };

        let matches: Vec<&serde_json::Value> = nodes
            .iter()
            .filter(|node| {
                node.get("ignored").and_then(|v| v.as_bool()) != Some(true)
                    && ax_node_value_string(node, "role").as_deref() == Some(wanted.role.as_str())
                    && ax_node_value_string(node, "name").as_deref() == Some(wanted.name.as_str())
                    && ancestor_matches(node)
            })
            .collect();
        let chosen = match nth {
            Some(n) => matches.get(n.saturating_sub(1) as usize),
            // A hint may fall back to a precise recorded selector; guessing
            // the first duplicate can click a different business record.
            None if matches.len() == 1 => matches.first(),
            None => None,
        };
        let Some(node) = chosen else {
            return Ok(None);
        };
        let Some(backend_node_id) = node.get("backendDOMNodeId").and_then(|v| v.as_u64()) else {
            // An AX node with no DOM counterpart (a pure accessibility-tree
            // construct) can't become a clickable element - not a resolution
            // failure, just nothing this tier can act on for this node.
            return Ok(None);
        };
        let backend_node_id = backend_node_id as headless_chrome::protocol::cdp::DOM::BackendNodeId;

        let described = tab
            .call_method(DOM::DescribeNode {
                node_id: None,
                backend_node_id: Some(backend_node_id),
                object_id: None,
                depth: None,
                pierce: None,
            })
            .map_err(|e| web_err("describing the accessibility-matched node", e))?
            .node;
        let object = tab
            .call_method(DOM::ResolveNode {
                node_id: None,
                backend_node_id: Some(backend_node_id),
                object_group: None,
                execution_context_id: None,
            })
            .map_err(|e| web_err("resolving the accessibility-matched node", e))?
            .object;
        let Some(remote_object_id) = object.object_id else {
            return Ok(None);
        };
        Ok(Some(headless_chrome::Element {
            remote_object_id,
            backend_node_id: described.backend_node_id,
            node_id: described.node_id,
            parent: tab,
            attributes: described.attributes,
            tag_name: described.node_name,
            value: object
                .value
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default(),
        }))
    }

    /// One resolution attempt, in preference order: css, then exact text
    /// anchor, then prefix text anchor (Playwright's name matching accepts
    /// a leading match when the accessible name carries trailing detail —
    /// catalog cards, chips like `ID: …`).
    pub(super) fn try_find(
        &self,
        locator: &WebLocator,
    ) -> Result<Option<headless_chrome::Element<'_>>, DriverError> {
        let tab = self.tab()?;
        if let Some(cell) = &locator.cell {
            return self.resolve_cell(cell);
        }
        if let Some(scope) = &locator.scope {
            return self.resolve_scope(scope);
        }
        if let Some(role) = &locator.role {
            return self.resolve_a11y(role, locator.nth);
        }
        if let Some(css) = &locator.css {
            return Ok(match locator.nth {
                None => tab.find_element(css).ok(),
                Some(n) => tab
                    .find_elements(css)
                    .ok()
                    .and_then(|found| found.into_iter().nth(n.saturating_sub(1) as usize)),
            });
        }
        if let Some(text) = &locator.text {
            for xpath in text_xpaths(text) {
                let xpath = match locator.nth {
                    Some(n) => format!("({xpath})[{n}]"),
                    None => xpath,
                };
                if let Ok(element) = tab.find_element_by_xpath(&xpath) {
                    return Ok(Some(element));
                }
            }
        }
        Ok(None)
    }

    pub(super) fn find(
        &self,
        locator: &WebLocator,
    ) -> Result<headless_chrome::Element<'_>, DriverError> {
        let deadline = std::time::Instant::now() + FIND_TIMEOUT;
        loop {
            if let Some(element) = self.try_find(locator)? {
                return Ok(element);
            }
            if std::time::Instant::now() >= deadline {
                return Err(DriverError::Browser(format!("no element for {locator}")));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub(super) fn exists(&self, locator: &WebLocator) -> Result<bool, DriverError> {
        Ok(self.try_find(locator)?.is_some())
    }

    /// The in-page mirror of `try_find` for css and text-anchor locators:
    /// one JS expression that resolves to the element or `null`. `None`
    /// for the locator shapes it does not cover (cell, scope) — those stay
    /// on the element-handle path.
    ///
    /// This exists because the CDP transport pays a fixed latency per
    /// round trip, and `find_element` alone is four of them. Probes that
    /// only need an answer — exists, the actionability gate — ask the page
    /// once instead.
    pub(super) fn js_resolver(locator: &WebLocator) -> Option<String> {
        if locator.cell.is_some() || locator.scope.is_some() {
            return None;
        }
        let nth = locator
            .nth
            .map_or_else(|| "null".to_string(), |n| n.to_string());
        if let Some(css) = &locator.css {
            let css = serde_json::Value::from(css.as_str()).to_string();
            return Some(format!(
                "((css, nth) => nth ? (document.querySelectorAll(css)[nth - 1] || null) \
                 : document.querySelector(css))({css}, {nth})"
            ));
        }
        let text = locator.text.as_deref()?;
        // The SAME xpath ladder try_find walks, evaluated in order in one
        // pass: the first rung with a match wins.
        let xpaths = serde_json::Value::from(text_xpaths(text)).to_string();
        Some(format!(
            "((xpaths, nth) => {{
                for (const xp of xpaths) {{
                    const q = nth ? '(' + xp + ')[' + nth + ']' : xp;
                    const found = document.evaluate(
                        q, document, null, XPathResult.FIRST_ORDERED_NODE_TYPE, null);
                    if (found.singleNodeValue) {{ return found.singleNodeValue; }}
                }}
                return null;
            }})({xpaths}, {nth})"
        ))
    }

    // These probes run before dispatching any input. A control without a
    // box during a redraw is not ready; let the bounded actionability wait
    // re-resolve it, without retrying a click or masking transport errors.
    pub(super) fn composed_readiness(
        &mut self,
        target: &UiaSelector,
    ) -> Result<Option<String>, DriverError> {
        match flowproof_driver::composed_actionability_gate(self, target) {
            Err(DriverError::Browser(message))
                if message.contains("box model of [")
                    && message.contains("Could not compute box model") =>
            {
                Ok(Some(
                    "not rendered (target has no box during redraw)".into(),
                ))
            }
            result => result,
        }
    }

    /// Run an element operation with the shared transport-fault retry
    /// policy (see [`retry_on_transport_fault`]): re-resolve the element
    /// (its object id may be gone with the dead connection) and try again
    /// before failing the step.
    pub(super) fn with_element<T>(
        &self,
        locator: &WebLocator,
        context: &str,
        op: impl Fn(&headless_chrome::Element<'_>) -> Result<T, anyhow::Error>,
    ) -> Result<T, DriverError> {
        retry_on_transport_fault(|| {
            let element = self.find(locator).map_err(|e| e.to_string())?;
            op(&element).map_err(|e| e.to_string())
        })
        .map_err(|e| web_err(context, e))
    }

    /// Wait while a consent dialog is still to come or still on screen, so
    /// its rejection never lands in the middle of a step. One round trip when
    /// nothing is pending, which is every page without a known manager.
    pub(super) fn settle_page(&mut self) -> Result<(), DriverError> {
        // A page's own scripts wire up its controls as it loads. Clicked
        // while it was still `interactive`, Stadtwerke Flensburg's
        // "Produkte" menu opened 1 time in 5; once it was `complete`, 5 in
        // 5. Recording never saw it, because a model-authored step takes
        // seconds; replay acts the moment the button exists.
        let read = |driver: &Self| -> Option<(f64, bool)> {
            let raw = driver
                .tab()
                .ok()?
                .evaluate(PAGE_READY_JS, false)
                .ok()?
                .value?;
            let parsed: serde_json::Value = serde_json::from_str(raw.as_str()?).ok()?;
            Some((parsed["origin"].as_f64()?, parsed["ready"].as_bool()?))
        };
        let deadline = std::time::Instant::now() + PAGE_READY_WAIT;
        loop {
            match read(self) {
                Some((origin, _)) if self.ready_document == Some(origin) => return Ok(()),
                Some((origin, true)) => {
                    self.ready_document = Some(origin);
                    return Ok(());
                }
                Some((origin, false)) if std::time::Instant::now() >= deadline => {
                    self.ready_document = Some(origin);
                    return Ok(());
                }
                // Mid-navigation, a reading can fail; that is not a ready page.
                None if std::time::Instant::now() >= deadline => return Ok(()),
                _ => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    pub(super) fn settle_consent(&self) -> Result<(), DriverError> {
        let deadline = std::time::Instant::now() + CONSENT_SETTLE;
        loop {
            let pending = self
                .tab()?
                .evaluate(CONSENT_PENDING_JS, false)
                .ok()
                .and_then(|r| r.value)
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !pending || std::time::Instant::now() >= deadline {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
}

// These tests live in `tests/unit/web/resolve.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/web/resolve.rs"]
mod tests;
