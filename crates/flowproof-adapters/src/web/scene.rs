//! Reading the page inventory the recorder and replayer compare, waiting
//! for it to settle, and locating password fields so they can be masked.

use super::*;

/// One reading of the page's inventory, with the load state that says whether
/// it is worth believing yet.
pub(super) struct SceneSample {
    pub(super) ready: bool,
    pub(super) entries: Vec<serde_json::Value>,
}

/// How many settling rounds before the inventory is captured regardless when
/// the page is quiet (no request in flight): a ticker, a carousel, or a
/// spinner never truly stops changing, so settling is best-effort with a
/// bound even then. Deliberately small - a page with nothing pending that
/// still hasn't agreed on its own shape after 2 seconds is one of those, not
/// one that's still loading, and `SCENE_SETTLE_BUSY_ROUNDS` is what covers
/// the "still loading" case.
pub(super) const SCENE_SETTLE_ROUNDS: usize = 20;

/// The bound while a request IS in flight (H2's fix): 30 seconds, not 2.
/// This is a safety ceiling, not the operative wait - the loop exits the
/// instant the network goes quiet and the shape agrees, same as it always
/// has for a fast page. It only gets used for a page that is GENUINELY still
/// loading, which `SCENE_SETTLE_ROUNDS` was never long enough to see through
/// (a real login observed taking ~13s to render its first tiles; the
/// account's own hand-tuned spec budgeted up to 120s for a slow day - see
/// docs/fiori-reliability/FINDINGS.md). Not raising the timeout as the fix
/// (forbidden as a *primary* fix) - the fix is `network_idle`; this is the
/// ceiling a real signal-driven wait needs to be allowed to reach before it
/// means anything.
pub(super) const SCENE_SETTLE_BUSY_ROUNDS: usize = 300;

/// Gap between readings. Long enough for a framework's show/hide pass to land
/// between two of them, short enough that an already-settled page pays one
/// extra round trip rather than a pause a person would notice.
pub(super) const SCENE_SETTLE_INTERVAL: Duration = Duration::from_millis(100);

/// The target tokens a reading offers — what an authoring model may ground
/// against, and the only part of the scene whose churn matters here. A clock,
/// a character counter, or a field the user is typing into changes text and
/// values on every reading without changing which elements exist, and waiting
/// for those to hold still would mean waiting forever.
pub(super) fn scene_shape(entries: &[serde_json::Value]) -> Vec<&str> {
    entries
        .iter()
        .filter_map(|entry| entry["target"].as_str())
        .collect()
}

/// Read the inventory only once the page has stopped rearranging it.
///
/// The scene is the grounding set an authoring model must choose from, so it
/// has to describe the page the chosen actions will actually run on. A step
/// that navigates leaves the next step's scene racing the new page: a server
/// that renders every variant of a form and hides the irrelevant ones in
/// script briefly presents *all* of them as rendered. A model handed that
/// union grounds faithfully onto a control that is about to disappear, and
/// the recorder then fails to find an element the model was entitled to
/// choose — blaming the model for the scene's mistake.
///
/// Two readings agreeing on their shape, with the document loaded AND no
/// request in flight, is the signal that the rearranging is done. That third
/// condition, `network_idle`, is H2's actual fix: `document.readyState` says
/// the initial HTML parsed, not that the OData batch it then kicks off has
/// come back - a growing table or a just-logged-in shell can report `ready`
/// while its real content hasn't arrived yet.
///
/// `quiet_rounds` bounds a page that was NEVER seen busy (a ticker, a
/// carousel - something that will never agree with itself regardless of the
/// network) at the original, short budget. The instant a round observes a
/// request in flight, the budget switches to the much longer `busy_rounds`
/// for the rest of this call: a page caught actually loading earns the
/// patience to be waited for, properly, rather than a blind bigger number
/// applied to every page whether it needed it or not.
pub(super) fn settled_scene(
    mut sample: impl FnMut() -> Result<SceneSample, DriverError>,
    mut pause: impl FnMut(),
    mut network_idle: impl FnMut() -> bool,
    quiet_rounds: usize,
    busy_rounds: usize,
) -> Result<Vec<serde_json::Value>, DriverError> {
    let mut previous = sample()?;
    let mut ever_busy = !network_idle();
    let mut round = 0usize;
    loop {
        pause();
        let current = sample()?;
        let idle = network_idle();
        ever_busy |= !idle;
        if previous.ready
            && current.ready
            && idle
            && scene_shape(&previous.entries) == scene_shape(&current.entries)
        {
            return Ok(current.entries);
        }
        previous = current;
        round += 1;
        if round >= if ever_busy { busy_rounds } else { quiet_rounds } {
            return Ok(previous.entries);
        }
    }
}

impl WebAppDriver {
    pub(super) fn scene_impl(&mut self) -> Result<Option<String>, DriverError> {
        // Enumerate visible interactable elements plus readable leaf text —
        // the grounding set an authoring model must choose targets from.
        // Static text matters for natural `Remember the order number` steps,
        // not only for assertions.
        // `target` is the provenance-neutral token the model echoes; the
        // bare `css` key is kept one release for older agents.
        const SCENE_JS: &str = r#"
            (() => {
              // An id minted per page load (a PHP uniqid, a UUID, a timestamp,
              // React's useId) is a different string on replay: a selector
              // built on it can never match again. Stadtwerke Flensburg's
              // postcode field was `#user-widget-location-6af44f6a60bf3` on
              // one load and `...6af44caceba0d` on the next.
              function generatedId(id) {
                return /\d{6,}/.test(id)
                  || /(?=[0-9a-f]*\d)(?=[0-9a-f]*[a-f])[0-9a-f]{8,}/i.test(id)
                  || /^:r[0-9a-z]*:$/i.test(id);
              }
              function semanticCss(el) {
                if (el.id && !generatedId(el.id)) return '#' + CSS.escape(el.id);
                for (const attr of ['data-testid', 'data-test', 'data-qa', 'aria-label', 'name']) {
                  const value = el.getAttribute(attr);
                  if (value) {
                    const candidate = el.tagName.toLowerCase() + '[' + attr + '="' +
                      CSS.escape(value) + '"]';
                    if (document.querySelectorAll(candidate).length === 1) return candidate;
                  }
                }
                for (const cls of Array.from(el.classList)) {
                  const candidate = el.tagName.toLowerCase() + '.' + CSS.escape(cls);
                  if (document.querySelectorAll(candidate).length === 1) return candidate;
                }
                return null;
              }
              function cssPath(el) {
                const semantic = semanticCss(el);
                if (semantic) return semantic;
                const parts = [];
                while (el && el.nodeType === 1 && el !== document.body) {
                  const tag = el.tagName.toLowerCase();
                  const siblings = Array.from(el.parentElement.children)
                    .filter(s => s.tagName === el.tagName);
                  parts.unshift(tag + ':nth-of-type(' + (siblings.indexOf(el) + 1) + ')');
                  el = el.parentElement;
                }
                return 'body > ' + parts.join(' > ');
              }
              function compoundCss(el) {
                const classes = Array.from(el.classList);
                if (!classes.length) return null;
                return el.tagName.toLowerCase() + classes.map(cls => '.' + CSS.escape(cls)).join('');
              }
              function relativeCss(el, container) {
                const semantic = semanticCss(el);
                if (semantic && container.querySelectorAll(semantic).length === 1) return semantic;
                const compound = compoundCss(el);
                if (!compound) return null;
                if (container.querySelectorAll(compound).length === 1) return compound;

                // A value cell often shares its base classes with the label
                // beside it, while the label has one extra presentation class
                // (`bg-info`, for example). Excluding that distinguishing
                // class gives the scoped target a stable, non-positional inner
                // selector without smuggling visible text into CSS.
                const extras = new Set();
                for (const other of container.querySelectorAll(compound)) {
                  if (other === el) continue;
                  for (const cls of other.classList) {
                    if (!el.classList.contains(cls)) extras.add(cls);
                  }
                }
                for (const extra of extras) {
                  const candidate = compound + ':not(.' + CSS.escape(extra) + ')';
                  if (container.querySelectorAll(candidate).length === 1) return candidate;
                }
                return null;
              }
              function scopedReadable(el) {
                const container = el.parentElement;
                if (!container) return null;
                const containerCss = semanticCss(container) || compoundCss(container);
                const innerCss = relativeCss(el, container);
                if (!containerCss || !innerCss) return null;

                // Use a neighbouring leaf as the row/card identity. Require
                // that the anchor identifies one matching container on the
                // current screen; runtime scoped resolution will enforce the
                // same relationship again on every replay.
                const siblings = Array.from(container.children);
                const before = siblings.slice(0, siblings.indexOf(el)).reverse();
                const after = siblings.slice(siblings.indexOf(el) + 1);
                for (const anchorEl of before.concat(after)) {
                  const anchor = (anchorEl.textContent || '').trim();
                  if (!anchor || anchor.length > 120) continue;
                  const matching = Array.from(document.querySelectorAll(containerCss)).filter(candidate =>
                    Array.from(candidate.children).some(child =>
                      child !== el && (child.textContent || '').trim() === anchor
                    )
                  );
                  if (matching.length !== 1 || matching[0] !== container) continue;
                  const containerTarget = 'css:' + containerCss;
                  const innerTarget = 'css:' + innerCss;
                  return {
                    token: 'scoped:' + containerTarget + ' containing ' + JSON.stringify(anchor) +
                      ' > ' + innerTarget,
                    container: containerTarget,
                    anchor,
                    inner: innerTarget,
                  };
                }
                return null;
              }
              const all = Array.from(document.querySelectorAll('body *'));
              const styledLeaf = el => el.children.length === 0 &&
                ['DIV', 'SPAN'].includes(el.tagName) &&
                /(?:background|color)\s*:/i.test(el.getAttribute('style') || '');
              // What the PAGE says about a field, in its own words.
              //
              // Validation frameworks mark the WRAPPER, not the control - the
              // control's own class stays empty - so looking only at the
              // element finds nothing and reports a rejected form as a clean
              // one. They also publish the rule they enforced ("Must be a
              // number between 1 and 2000"), which is worth more than the
              // boolean: it lets a value be chosen correctly the first time
              // rather than guessed at after a refusal.
              const MARKED_BAD = /(^|\s)(invalid|error|has-error|is-invalid)(\s|$)/;
              const invalidity = el => {
                let host = el;
                for (let depth = 0; host && depth < 4; depth++) {
                  if (MARKED_BAD.test(host.className || '')) { return true; }
                  host = host.parentElement;
                }
                return false;
              };
              const fieldRule = el => {
                const wrap = el.closest('.field') || el.parentElement;
                if (!wrap) { return null; }
                const msg = wrap.querySelector('.error, .hint, .help, .invalid-feedback');
                if (!msg) { return null; }
                const text = (msg.textContent || '').trim();
                return text ? text.slice(0, 100) : null;
              };
              const isRendered = el => {
                const s = getComputedStyle(el);
                const r = el.getBoundingClientRect();
                return s.display !== 'none' && s.visibility !== 'hidden' &&
                  Number(s.opacity) > 0 && r.width > 0 && r.height > 0;
              };
              // A control the page has hidden and replaced with styling -
              // a custom checkbox, radio, or a price option drawn as a table
              // cell. The control itself is zero-sized, so it never reaches
              // this inventory, and neither does its label when the label is
              // only a wrapper around the same styling. The option then
              // cannot be chosen at all: a model asked to "pick one of the
              // price options" is offered nothing that is one, and reaches
              // for whatever else carries that name.
              //
              // What a person clicks is the nearest thing that IS rendered -
              // the label, else the cell or wrapper around it - and the
              // browser forwards the click to the control. That element
              // stands in for the one that cannot be seen.
              // Interactive content keeps a click for itself, so a host
              // containing any of it cannot speak for the control behind it.
              const CONSUMES_CLICK = 'a[href], area[href], button, details, embed, \
                  iframe, audio[controls], video[controls], img[usemap]';
              const standInHosts = new Set();
              for (const control of document.querySelectorAll('input, select, textarea')) {
                if (control.type === 'hidden' || isRendered(control)) { continue; }
                // A disabled control has NO activation behaviour, so forwarding
                // is a no-op: the click lands, nothing changes, and the step is
                // written down as a success. An out-of-stock option in a styled
                // radio group is exactly this shape.
                if (control.disabled || control.closest('fieldset[disabled]')) { continue; }
                // Only a LABEL forwards a click to its control. A cell or a
                // wrapper div forwards nothing unless the page happens to have
                // its own handler, and recording a click that does nothing is
                // the failure this inventory exists to avoid.
                const host = control.closest('label');
                if (!host || !isRendered(host)) { continue; }
                const labels = control.labels ? Array.from(control.labels) : [];
                if (!labels.includes(host)) { continue; }
                // More than one control under the same label, and activation
                // goes to the first - not necessarily this one.
                if (host.querySelectorAll('input, select, textarea').length !== 1) { continue; }
                if (host.querySelector(CONSUMES_CLICK)) { continue; }
                standInHosts.add(host);
              }
              const interactive = el => el.matches(
                'input, button, a, select, textarea, [role=textbox], [role=combobox], [role=button], [role=checkbox], [role=radio], [role=menuitem], [draggable], [ondrop], .draggable-row, .droparea'
              ) || (!!el.id && el.children.length === 0 && ['DIV', 'SPAN'].includes(el.tagName)) ||
                styledLeaf(el) || standInHosts.has(el);
              const readableLeaf = el => {
                if (['SCRIPT', 'STYLE', 'NOSCRIPT'].includes(el.tagName)) return false;
                const text = (el.textContent || '').trim();
                return text && !Array.from(el.children).some(child =>
                  (child.textContent || '').trim()
                ) && (semanticCss(el) || scopedReadable(el));
              };
              // Empty custom grid editors are controls too. Keep the first
              // editable row ahead of decorative toolbar leaves so the scene
              // budget cannot remove the fields needed to create an item.
              const firstGridRows = new Set();
              for (const editor of all.filter(el => el.matches('[role=textbox], [role=combobox]'))) {
                if (!isRendered(editor)) continue;
                const cell = editor.closest('[role=gridcell]');
                const row = cell && cell.closest('tr, [role=row]');
                const grid = cell && cell.closest('table, [role=grid]');
                if (row && grid && !Array.from(firstGridRows).some(r => r.closest('table, [role=grid]') === grid)) {
                  firstGridRows.add(row);
                }
              }
              const priorityField = el => el.matches('input, select, textarea') ||
                (el.matches('[role=textbox], [role=combobox]') &&
                  firstGridRows.has(el.closest('tr, [role=row]')));
              const ordered = all.filter(priorityField).concat(all.filter(interactive),
                all.filter(el => !interactive(el) && readableLeaf(el))
              );
              const hitTestableTick = el => {
                if (!el.matches('input[type=checkbox], input[type=radio]')) return false;
                const r = el.getBoundingClientRect();
                // Transparent native controls often overlay a drawn checkbox.
                // Include only controls that really receive the pointer here.
                return r.width > 1 && r.height > 1 &&
                  document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2) === el;
              };
              const seen = new Set();
              const chosen = ordered.filter(el => {
                const r = el.getBoundingClientRect();
                const style = getComputedStyle(el);
                // Authoring inventories the rendered PAGE, not only the
                // current viewport. A user naturally says "enter the date"
                // even when the field starts below the fold, and every web
                // action already scrolls its target into view before acting.
                const rendered = style.display !== 'none' && style.visibility !== 'hidden' &&
                  (Number(style.opacity) > 0 || hitTestableTick(el)) && r.width > 0 && r.height > 0;
                if (!rendered || seen.has(el)) return false;
                seen.add(el);
                return true;
              }).slice(0, 100);
              // A step meaning "fill in this form" needs the state of the
              // form, not only its shape: which fields are empty, which the
              // page demands, which boxes are ticked, and — for a dropdown —
              // the exact option strings. Without the options an authoring
              // model guesses a label, and a <select> refuses a name it does
              // not have. A password's value is never reported: the scene
              // travels to a model.
              const fieldValue = el => {
                const tag = el.tagName;
                if (!['INPUT', 'SELECT', 'TEXTAREA'].includes(tag)) return undefined;
                if (tag === 'INPUT' && ['checkbox', 'radio', 'password'].includes(el.type)) {
                  return undefined;
                }
                return (el.value || '').trim().slice(0, 80) || undefined;
              };
              const entries = chosen.map(el => {
                const css = cssPath(el);
                const scoped = !interactive(el) && !semanticCss(el) ? scopedReadable(el) : null;
                const labelledBy = (el.getAttribute('aria-labelledby') || '').split(/\s+/)
                  .map(id => document.getElementById(id)?.textContent?.trim() || '').filter(Boolean).join(' ');
                // `title` last: SAP WebGUI names many fields only by their
                // title, and a field the model sees without a name is one it
                // can only address by id, which then lands in the flow.
                const label = el.labels && el.labels[0] ? el.labels[0].textContent.trim()
                    : (el.getAttribute('aria-label') || labelledBy || el.getAttribute('placeholder')
                      || el.getAttribute('title') || '');
                const gridCell = el.closest('[role=gridcell]');
                const rowIndex = gridCell && (gridCell.getAttribute('aria-rowindex') ||
                  gridCell.getAttribute('lsmatrixrowindex') ||
                  gridCell.closest('[role=row]')?.getAttribute('aria-rowindex'));

                const ticks = el.tagName === 'INPUT' && ['checkbox', 'radio'].includes(el.type);
                const isField = ['INPUT', 'SELECT', 'TEXTAREA'].includes(el.tagName);
                const entry = {
                    target: scoped ? scoped.token : 'css:' + css,
                    css,
                    tag: el.tagName.toLowerCase(),
                    actionable: interactive(el),
                    type: el.getAttribute('type') || undefined,
                    text: (el.textContent || '').trim().slice(0, 80) || undefined,
                    label: label.trim().slice(0, 160) || undefined,
                    row: rowIndex || undefined,
                    role: el.getAttribute('role') || undefined,
                    value: fieldValue(el),
                    checked: ticks ? el.checked : undefined,
                    required: el.required || undefined,
                    // Only a CONTROL can be rejected, and only a control can
                    // be corrected. The marker sits on a wrapper, so asking
                    // this of every element also flags the label and the error
                    // message inside it - naming one bad field three times,
                    // two of them things nothing can type into. A model handed
                    // that list spends its one correction on a <span>.
                    invalid: (isField ? invalidity(el) : false) || undefined,
                    rule: (isField ? fieldRule(el) : null) || undefined,
                    options: el.tagName === 'SELECT'
                      ? Array.from(el.options)
                          .map(option => (option.textContent || '').trim())
                          .filter(Boolean)
                          .slice(0, 60)
                      : undefined,
                    background_color: styledLeaf(el) ? getComputedStyle(el).backgroundColor : undefined,
                };
                if (scoped) entry.scope = {
                  container: scoped.container,
                  anchor: scoped.anchor,
                  inner: scoped.inner,
                };
                return entry;
              });

              // A human can ask for the number of displayed rows or the
              // final cell without naming one current row. Represent those
              // collection identities directly so the model can ground the
              // intent without inventing a selector from today's DOM.
              // Keep empty list identities available for assertions. A model
              // must not invent a selector just because the last item vanished.
              for (const list of document.querySelectorAll('ul, ol, [role="list"]')) {
                const listCss = semanticCss(list);
                if (!listCss) continue;
                const itemCss = listCss + ' > :is(li, [role="listitem"])';
                entries.push({
                  target: 'css:' + itemCss,
                  css: itemCss,
                  tag: 'collection',
                  actionable: false,
                  count: list.querySelectorAll(':scope > :is(li, [role="listitem"])').length,
                  label: 'items in ' + (list.getAttribute('aria-label') || listCss),
                });
              }

              for (const table of document.querySelectorAll('table')) {
                const tableCss = semanticCss(table);
                if (!tableCss) continue;
                const rows = Array.from(table.querySelectorAll('tr'));
                if (rows.length) {
                  const css = tableCss + ' tr';
                  entries.push({
                    target: 'css:' + css,
                    css,
                    tag: 'collection',
                    actionable: false,
                    count: rows.length,
                    label: 'rows in ' + tableCss,
                  });
                }
                const lastCell = table.querySelector('tr:last-child td:last-child');
                if (lastCell) {
                  const css = tableCss + ' tr:last-child td:last-child';
                  entries.push({
                    target: 'css:' + css,
                    css,
                    tag: 'td',
                    actionable: false,
                    text: (lastCell.textContent || '').trim().slice(0, 80) || undefined,
                    label: 'last cell in the final row of ' + tableCss,
                  });
                }
              }

              // Same-origin iframe values are a normal part of the live
              // scene. Their synthetic token is translated to Target::Framed
              // before tracing, just like a scoped row token; no synthetic
              // authoring syntax is persisted or shown to the human.
              for (const frameEl of document.querySelectorAll('iframe, frame')) {
                const frameRect = frameEl.getBoundingClientRect();
                const frameStyle = getComputedStyle(frameEl);
                if (frameStyle.display === 'none' || frameStyle.visibility === 'hidden' ||
                    Number(frameStyle.opacity) <= 0 || frameRect.width <= 0 || frameRect.height <= 0) {
                  continue;
                }
                const frame = frameEl.getAttribute('title') || frameEl.getAttribute('name') ||
                  frameEl.id || frameEl.getAttribute('aria-label');
                if (!frame) continue;
                let frameDoc;
                try { frameDoc = frameEl.contentDocument; } catch (_) { continue; }
                if (!frameDoc || !frameDoc.body) continue;
                const inner = [frameDoc.body].concat(Array.from(frameDoc.querySelectorAll(
                  'input, button, select, textarea, a, [role=button], [role=checkbox], [role=radio], [role=menuitem], [id]'
                )));
                for (const el of inner) {
                  const style = frameDoc.defaultView.getComputedStyle(el);
                  const rect = el.getBoundingClientRect();
                  if (style.display === 'none' || style.visibility === 'hidden' ||
                      Number(style.opacity) <= 0 || rect.width <= 0 || rect.height <= 0) {
                    continue;
                  }
                  let css = el === frameDoc.body ? 'body' : null;
                  if (!css && el.id && !generatedId(el.id)) css = '#' + CSS.escape(el.id);
                  if (!css) {
                    for (const attr of ['data-testid', 'data-test', 'data-qa', 'aria-label', 'name']) {
                      const value = el.getAttribute(attr);
                      if (!value) continue;
                      const candidate = el.tagName.toLowerCase() + '[' + attr + '="' +
                        CSS.escape(value) + '"]';
                      if (frameDoc.querySelectorAll(candidate).length === 1) {
                        css = candidate;
                        break;
                      }
                    }
                  }
                  if (!css) continue;
                  const innerTarget = 'css:' + css;
                  const token = 'framed:' + JSON.stringify(frame) + ' > ' + innerTarget;
                  const actionable = el.matches(
                    'input, button, select, textarea, a, [role=button], [role=checkbox], [role=radio], [role=menuitem]'
                  );
                  const label = el.labels && el.labels[0] ? el.labels[0].textContent.trim()
                    : (el.getAttribute('aria-label') || el.getAttribute('placeholder')
                      || el.getAttribute('title') || '');
                  // As on the page itself: a password's value is never
                  // reported, because the scene travels to a model.
                  const password = el.tagName === 'INPUT' && el.type === 'password';
                  entries.push({
                    target: token,
                    css,
                    tag: el.tagName.toLowerCase(),
                    actionable,
                    text: el === frameDoc.body || password ? undefined
                      : (el.value || el.textContent || '').trim().slice(0, 80) || undefined,
                    label: label || (el === frameDoc.body ? 'scroll surface' : undefined),
                    scope: { frame, inner: innerTarget },
                  });
                }
              }
              return JSON.stringify({
                ready: document.readyState === 'complete',
                entries,
              });
            })()
        "#;
        let tab = Arc::clone(self.tab()?);
        let sample = || {
            let tab = Arc::clone(&tab);
            // Replay now asks for a settled scene before judging text after
            // navigation. Keep that defensive wait from opening another
            // unbounded direct-CDP path: if this read stalls, the assertion
            // falls back to its ordinary recorded polling window.
            let value =
                with_cdp_timeout(move || tab.evaluate(SCENE_JS, false).map_err(|e| e.to_string()))
                    .map_err(|e| web_err("evaluating scene script", e))?;
            let raw = value
                .value
                .and_then(|v| v.as_str().map(str::to_string))
                .ok_or_else(|| DriverError::Browser("scene script returned no value".into()))?;
            let parsed: serde_json::Value = serde_json::from_str(&raw)
                .map_err(|e| DriverError::Browser(format!("scene script returned no JSON: {e}")))?;
            Ok(SceneSample {
                ready: parsed["ready"].as_bool().unwrap_or(true),
                entries: parsed["entries"].as_array().cloned().unwrap_or_default(),
            })
        };
        let mut entries = settled_scene(
            sample,
            || std::thread::sleep(SCENE_SETTLE_INTERVAL),
            || self.network_idle(),
            SCENE_SETTLE_ROUNDS,
            SCENE_SETTLE_BUSY_ROUNDS,
        )?;
        for entry in entries.iter().filter(|e| e["tag"] == "collection") {
            if !self
                .observed_collections
                .iter()
                .any(|old| old["target"] == entry["target"])
                && self.observed_collections.len() < 50
            {
                self.observed_collections.push(entry.clone());
            }
        }
        // Some apps remove the whole list when its last item is deleted.
        // Retain only collection identities seen in this browser session,
        // and re-count the DOM now; never infer absence from missing inventory.
        let missing: Vec<_> = self
            .observed_collections
            .iter()
            .filter(|old| !entries.iter().any(|e| e["target"] == old["target"]))
            .cloned()
            .collect();
        if !missing.is_empty() {
            let input =
                serde_json::to_string(&missing).map_err(|e| DriverError::Browser(e.to_string()))?;
            let script = format!("JSON.stringify(({input}).map(e => ({{...e, count: document.querySelectorAll(e.css).length, observed_before: true}})))");
            let value = self
                .tab()?
                .evaluate(&script, false)
                .map_err(|e| web_err("counting previously observed lists", e))?;
            let previous: Vec<serde_json::Value> = serde_json::from_str(
                value
                    .value
                    .as_ref()
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| DriverError::Browser("collection counts missing".into()))?,
            )
            .map_err(|e| DriverError::Browser(format!("collection counts: {e}")))?;
            entries.extend(previous);
        }
        let json = serde_json::to_string(&entries)
            .map_err(|e| DriverError::Browser(format!("re-serialising scene: {e}")))?;
        Ok(Some(json))
    }

    pub(super) fn password_rects_impl(&mut self) -> Result<Vec<PixelRect>, DriverError> {
        let tab = self.tab()?;
        // A page with no password input is the ordinary case and has nothing
        // to mask; headless_chrome's find_elements reports an empty match as
        // an error, so only genuine CDP failures may abort the resolution.
        let fields = match tab.find_elements("input[type=password]") {
            Ok(fields) => fields,
            Err(e) if e.downcast_ref::<NoElementFound>().is_some() => Vec::new(),
            Err(e) => return Err(web_err("finding password fields", e)),
        };
        let mut rects = Vec::new();
        for field in fields {
            // Hidden wizard pages still contain password inputs, but have no
            // layout box. Only positively identified non-rendered fields may
            // be skipped; failed visibility probes must still drop the frame.
            let rendered = field
                .call_js_fn(
                    "function() { return this.getClientRects().length > 0; }",
                    vec![],
                    false,
                )
                .map_err(|e| web_err("checking password field layout", e))?
                .value
                .and_then(|v| v.as_bool())
                .ok_or_else(|| DriverError::Browser("password field layout unavailable".into()))?;
            if !rendered {
                continue;
            }
            let quad = field
                .get_box_model()
                .map_err(|e| web_err("box model of password field", e))?
                .content;
            rects.push((
                quad.most_left().floor() as i32,
                quad.most_top().floor() as i32,
                quad.width().ceil() as u32,
                quad.height().ceil() as u32,
            ));
        }
        Ok(rects)
    }
}

// These tests live in `tests/unit/web/scene.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/web/scene.rs"]
mod tests;
