//! The JavaScript the web adapter runs inside the page: hit tests, consent
//! handling, cell and scope resolvers, the frame scripts and the clock and
//! randomness shims. Text only; the Rust that sends each script lives beside
//! the step that uses it.

/// Would a click at the element's centre reach it? Playwright's obscured
/// check, run with the element as `this`: `elementFromPoint` there must be
/// the element or a relative of it, or a label the browser forwards the
/// click through. Shared by the gate before a click (which scrolls first)
/// and the pure reading guards take (which never moves the page).
pub(super) const HIT_TEST_JS: &str = r#"function() {
    const r = this.getBoundingClientRect();
    if (r.width === 0 || r.height === 0) { return false; }
    const t = document.elementFromPoint(
        r.x + r.width / 2, r.y + r.height / 2);
    if (!t) { return false; }
    if (t === this || this.contains(t) || t.contains(this)) { return true; }
    // A custom-styled checkbox or radio: the real input is
    // visually replaced by a sibling inside its own label,
    // so the hit is neither ancestor nor descendant. The
    // browser forwards a click anywhere in the label to the
    // input, which is exactly how a person ticks the box -
    // and how the hand-written spec for this same form does
    // it, by targeting the label instead. Refusing here
    // makes every styled control unrecordable.
    //
    // Forwarded on the BROWSER's terms, not on the mere
    // presence of a label, because a click the label does
    // not forward is a click that does nothing - and
    // recording it as a success is the false green this
    // gate exists to prevent. Two shapes look identical
    // from the element and behave nothing alike:
    //
    //  - a label labels ONE control (the `for` target,
    //    else its first labelable descendant), so a label
    //    wrapping several cannot lend its area to the
    //    others. `labels` is that relation read from this
    //    end, which is why it is asked instead of walking
    //    up to the nearest `<label>`;
    //  - interactive content inside a label keeps the
    //    activation for itself. A hit on a link, a button
    //    or the OTHER input in there follows its own
    //    behaviour and leaves this control untouched.
    const label = t.closest('label');
    const labels = this.labels ? Array.from(this.labels) : [];
    if (!label || !labels.includes(label)) { return false; }
    // `area[href]` is interactive content too - it extends
    // HTMLAnchorElement - and `img[usemap]` never catches it:
    // elementFromPoint returns the AREA, whose ancestors run
    // map -> label, so the image is a sibling never visited.
    const INTERACTIVE = 'a[href], area[href], button, details, \
        embed, iframe, select, textarea, audio[controls], \
        video[controls], img[usemap], input:not([type=hidden])';
    for (let node = t; node && node !== label;
         node = node.parentElement) {
        if (node.matches(INTERACTIVE)) { return false; }
    }
    return true;
}"#;

/// Installed before any page script when a flow rejects consent dialogs
/// (`browser: consent: reject`, the default a web flow records with). It
/// presses each known consent manager's own "reject all" control, found by
/// the markup the manager ships, never by guessing at button text: an
/// unknown dialog is left alone and fails the flow as it always did.
///
/// It keeps looking for as long as the page lives, because a dialog loads
/// after the page (consentmanager on Stadtwerke Flensburg covered the price
/// calculator a second after load) and appears again on another domain of
/// the same flow (that site's order portal). Each manager is listed only
/// once it has been seen to work on a live site: consentmanager on
/// stadtwerke-flensburg.de (after "Reject all" only its strictly necessary
/// purpose stays granted), OneTrust on onetrust.com, Cookiebot on
/// cookiebot.com. `window.__flowproofConsent.handled` names what was pressed.
///
/// `pending()` says a dialog is on its way or on screen and not yet
/// rejected, for [`CONSENT_PENDING_JS`]: the driver waits it out before
/// acting, so a rejection never lands mid-step. On Stadtwerke Flensburg the
/// dialog appeared a second after replay's first click, and rejecting it
/// closed the "Produkte" menu that click had just opened.
pub(super) const CONSENT_JS: &str = r#"(() => {
  if (window.__flowproofConsent) { return; }
  const shown = el => !!el && el.getClientRects().length > 0
    && getComputedStyle(el).visibility !== 'hidden';
  window.__flowproofConsent = {
    handled: [],
    pending: () => {
      // A manager that has not shown anything 8 s into a page is not
      // coming; steps after that never wait.
      if (performance.now() > 8000) { return false; }
      // consentmanager's API is there before its dialog, and says whether
      // a decision exists yet.
      if (typeof window.__cmp === 'function') {
        try {
          const data = window.__cmp('getCMPData');
          if (!data || (data.gdprApplies !== false && !data.consentExists)) { return true; }
        } catch (e) { return true; }
      }
      return shown(document.getElementById('onetrust-banner-sdk'))
        || shown(document.getElementById('CybotCookiebotDialog'));
    },
  };
  const inShadow = (host, selector) => {
    const el = document.querySelector(host);
    return el && el.shadowRoot ? el.shadowRoot.querySelector(selector) : null;
  };
  const managers = [
    ['consentmanager', () => inShadow('#cmpwrapper', '.cmpboxbtnno')
      || document.querySelector('#cmpbox .cmpboxbtnno')],
    ['onetrust', () => document.getElementById('onetrust-reject-all-handler')],
    ['cookiebot', () => document.getElementById('CybotCookiebotDialogBodyButtonDecline')],
  ];
  const sweep = () => {
    for (const [name, find] of managers) {
      try {
        const reject = find();
        if (shown(reject)) {
          reject.click();
          window.__flowproofConsent.handled.push(name);
        }
      } catch (e) { /* a manager mid-render; the next sweep retries */ }
    }
  };
  setInterval(sweep, 400);
  document.addEventListener('DOMContentLoaded', sweep);
})();"#;

/// Whether a consent dialog is still to come or still on screen; `false`
/// where the watcher is not installed (`browser: consent: keep`, or a trace
/// from before consent handling).
pub(super) const CONSENT_PENDING_JS: &str =
    "(() => { const c = window.__flowproofConsent; return !!(c && c.pending()); })()";

/// The document's identity and whether it has finished loading.
pub(super) const PAGE_READY_JS: &str =
    "JSON.stringify({ origin: performance.timeOrigin, ready: document.readyState === 'complete' })";

/// Run with the typed-into field as `this`. Answers `plain` (nothing to pick
/// and nothing worth waiting for: no list belongs to this field, or the
/// match is ambiguous), `pending` (it has a list, but no visible option
/// reads the typed text yet) or `pick:<label>`.
///
/// The list is the field's own: named by `aria-controls`/`aria-owns`, or a
/// `role=listbox` in the field's nearest wrapper that holds no other field.
/// Stadtwerke Flensburg's address fields carry no ARIA at all - a bare
/// input beside a `div role=listbox` of buttons - so the wrapper rule is
/// load-bearing, not a fallback for the odd page.
///
/// Only an EXACT match (case and whitespace aside) is offered, and only when
/// its text names no other clickable on the page: the recorder clicks it by
/// that text, and a text target takes the first match in document order.
/// Search boxes are left alone - picking a suggestion there runs the search.
pub(super) const TYPED_SUGGESTION_JS: &str = r#"function(typed) {
    const norm = s => String(s || '').replace(/\u00ad/g, '').replace(/\s+/g, ' ').trim();
    const want = norm(typed).toLowerCase();
    if (!want || document.querySelector('#webguiPage0, #webguiform0')) { return 'plain'; }
    if (this.type === 'search' || this.getAttribute('role') === 'searchbox'
        || this.closest('[role=search], search')) { return 'plain'; }
    const lists = [];
    for (const attr of ['aria-controls', 'aria-owns']) {
        for (const id of (this.getAttribute(attr) || '').split(/\s+/)) {
            const el = id && document.getElementById(id);
            if (el) { lists.push(el); }
        }
    }
    if (!lists.length) {
        const fields = 'input:not([type=hidden]):not([type=button]):not([type=submit])'
            + ':not([type=reset]):not([type=checkbox]):not([type=radio]), textarea, select';
        let box = this.parentElement;
        for (let depth = 0; box && depth < 4; depth++, box = box.parentElement) {
            if (box.querySelectorAll(fields).length > 1) { break; }
            const found = box.querySelectorAll('[role=listbox]');
            if (found.length) { lists.push(...found); break; }
        }
    }
    if (!lists.length) { return 'plain'; }
    const shown = el => {
        const r = el.getBoundingClientRect();
        if (r.width === 0 || r.height === 0) { return false; }
        const s = getComputedStyle(el);
        return s.visibility !== 'hidden' && s.display !== 'none';
    };
    const clickable = 'button, a, [role=option], [role=button]';
    const reads = el => norm(el.textContent).toLowerCase() === want
        || norm(el.getAttribute('aria-label')).toLowerCase() === want;
    const hits = [];
    for (const list of lists) {
        if (!shown(list)) { continue; }
        for (const el of list.querySelectorAll(clickable)) {
            if (shown(el) && reads(el) && !el.querySelector(clickable)) { hits.push(el); }
        }
    }
    // None yet may still be loading; two, or a namesake elsewhere, will not
    // get better by waiting, and guessing between them is the wrong pick.
    if (!hits.length) { return 'pending'; }
    if (hits.length > 1) { return 'plain'; }
    const namesake = Array.from(document.querySelectorAll(clickable + ', summary, [role=tab], [type=submit]'))
        .filter(el => reads(el) && !el.querySelector(clickable));
    if (namesake.length !== 1 || namesake[0] !== hits[0]) { return 'plain'; }
    return 'pick:' + norm(hits[0].textContent || hits[0].getAttribute('aria-label'));
}"#;

/// Read a checkbox-like control's state from an element that may be the
/// control itself OR a wrapper around it. Covers the three shapes real apps
/// use: a native `input[type=checkbox|radio]`, an ARIA widget carrying
/// `aria-checked` (`role=checkbox|radio|switch`), and the MUI pattern of a
/// visually hidden input inside a styled span. Returns null when the target
/// is none of those, so the caller can say so precisely.
pub(super) const CHECKED_STATE_JS: &str = r#"function() {
    const native = (el) =>
        el && el.tagName === 'INPUT' && (el.type === 'checkbox' || el.type === 'radio')
            ? el : null;
    let control = native(this) || this.querySelector('input[type=checkbox],input[type=radio]');
    if (control) { return !!control.checked; }
    const role = this.getAttribute('role');
    const aria = this.hasAttribute('aria-checked')
        ? this
        : this.querySelector('[role=checkbox],[role=radio],[role=switch]');
    if (aria && aria.hasAttribute('aria-checked')) {
        return aria.getAttribute('aria-checked') === 'true';
    }
    if (role === 'checkbox' || role === 'radio' || role === 'switch') { return false; }
    return null;
}"#;

/// Wrap a browser-driver failure. Transport faults (a dead CDP websocket,
/// a dropped event) are classified apart from app observations: an
/// assertion polling inside its recorded wait budget tolerates the former
/// as a miss, because a call that never reached the page learned nothing
/// about it.
/// The cell resolver, run in the page. Implements Fable's algorithm:
/// column by header text (exact-after-trim, then unique-contains, then a
/// `column_field` fallback), row by the four-branch id/anchor resolution,
/// then tags the winning cell with `data-flowproof-cell`. Returns a status
/// string: `ok`, `no_column`/`no_row`/`no_header`/`no_match`,
/// `ambiguous_row:<n>`, or `dup_header`.
pub(super) const CELL_HINTS: &str = r#"function(){
  var c = document.querySelector('[data-flowproof-cell]');
  if (!c) return 'null';
  function fieldOf(e){
    if (e.getAttribute){
      var f = e.getAttribute('data-field') || e.getAttribute('col-id');
      if (f) return f;
      var cls = (e.className||'').toString().match(/column-([\w-]+)/);
      if (cls) return cls[1];
    }
    return null;
  }
  var row = c.closest ? c.closest('tr, [role=row]') : null;
  var id = row && row.getAttribute ? (row.getAttribute('id') || row.getAttribute('data-id') || row.getAttribute('row-id')) : null;
  return JSON.stringify({ field: fieldOf(c), id: id });
}"#;

pub(super) const CELL_RESOLVER: &str = r#"function(COL, ANCHOR, COLFIELD, ROWID, ALSO){
  document.querySelectorAll('[data-flowproof-cell]').forEach(function(e){
    e.removeAttribute('data-flowproof-cell');
  });
  function txt(e){ return (e.textContent||'').trim(); }
  function fieldOf(e){
    if (e.getAttribute){
      var f = e.getAttribute('data-field') || e.getAttribute('col-id');
      if (f) return f;
      var cls = (e.className||'').toString().match(/column-([\w-]+)/);
      if (cls) return cls[1];
    }
    return null;
  }
  function idOf(e){
    return (e.getAttribute && (e.getAttribute('id') || e.getAttribute('data-id') || e.getAttribute('row-id'))) || null;
  }
  // Every cell of a row, header cells INCLUDED. Counting `td` alone on the
  // data side and `th` alone on the header side silently misaligns the two
  // whenever a row mixes them.
  function cellsIn(r){
    return r.querySelectorAll('td, th, [role=gridcell], [role=cell], [role=columnheader], [role=rowheader]');
  }
  var tables = document.querySelectorAll('table, [role=grid], [role=table], [role=treegrid]');
  var sawHeader = false;
  for (var t=0; t<tables.length; t++){
    var table = tables[t];
    var headers = table.querySelectorAll('th, [role=columnheader]');
    if (!headers.length) continue;
    sawHeader = true;
    var exact=[], part=[], byField=-1;
    for (var i=0;i<headers.length;i++){
      var h = txt(headers[i]);
      if (h === COL) exact.push(i);
      else if (h.indexOf(COL) !== -1) part.push(i);
      if (COLFIELD && fieldOf(headers[i]) === COLFIELD) byField = i;
    }
    if (exact.length > 1) return 'dup_header';
    var colIdx = exact.length===1 ? exact[0] : (part.length===1 ? part[0] : byField);
    if (colIdx < 0) continue;
    // A column's POSITION is its header's index inside the header's OWN row,
    // not its index among the table's header elements. A schedule-style grid
    // opens its header row with a plain stub above the row-label column
    // (`<tr><td></td><th>Monday</th>…`), so the Nth `th` sits over the N+1th
    // cell of every data row. Indexing `th`s against `td`s reads one column
    // to the left - and returns a real cell, which passes as confidently as
    // the right one. Both sides count th+td together, so they line up.
    var hdr = headers[colIdx];
    var hdrRow = hdr.closest ? hdr.closest('tr, [role=row]') : null;
    var colPos = colIdx;
    if (hdrRow){
      var hcells = cellsIn(hdrRow);
      for (var k=0;k<hcells.length;k++){
        if (hcells[k] === hdr) { colPos = k; break; }
      }
    }
    var rows = [];
    table.querySelectorAll('tr, [role=row]').forEach(function(r){
      if (r.querySelectorAll('td, [role=gridcell], [role=cell]').length) rows.push(r);
    });
    if (!rows.length) continue;
    var idRow = ROWID ? rows.find(function(r){ return idOf(r) === ROWID; }) : null;
    // EVERY anchor must be in the SAME row. One column is often not
    // unique - two people called John, two called Doe - and requiring the
    // conjunction is how a row is named without falling back to position.
    var anchorRows = rows.filter(function(r){
      var t = txt(r);
      if (t.indexOf(ANCHOR) === -1) return false;
      for (var a = 0; a < (ALSO || []).length; a++) {
        if (t.indexOf(ALSO[a]) === -1) return false;
      }
      return true;
    });
    var chosen = null;
    if (idRow){
      if (txt(idRow).indexOf(ANCHOR) !== -1) chosen = idRow;
      else if (anchorRows.length === 0) chosen = idRow;
      else if (anchorRows.length === 1) chosen = anchorRows[0];
      else return 'ambiguous_row:'+anchorRows.length;
    } else {
      if (anchorRows.length === 0) continue;
      if (anchorRows.length > 1) return 'ambiguous_row:'+anchorRows.length;
      chosen = anchorRows[0];
    }
    var cells = cellsIn(chosen);
    if (colPos >= cells.length) continue;
    cells[colPos].setAttribute('data-flowproof-cell','1');
    return 'ok';
  }
  return sawHeader ? 'no_match' : 'no_header';
}"#;

/// The rung-2 container list: what the bare word `item` means. CLOSED by
/// design - a heuristic ("the nearest ancestor that looks like a card")
/// resolves differently as the DOM drifts, which is exactly the silent
/// wrong-element class this target exists to remove. Anything else is
/// named explicitly with `css:`.
pub(super) const ITEM_CONTAINERS: &str =
    "li, [role=listitem], [role=row], [role=option], [role=article], tr";

/// The container resolver, run in the page. Candidates come from ONE of two
/// rungs (explicit selector, or the closed `item` list); survivors are those
/// whose trimmed subtree text CONTAINS the anchor - the same substring rule
/// the row resolver uses - and a survivor that CONTAINS another survivor is
/// discarded, so the INNERMOST wins. Exactly one must remain. Returns a
/// status: `ok`, `no_match`, `anchor_without_container`, `ambiguous:<n>`,
/// or `bad_container`.
pub(super) const SCOPE_RESOLVER: &str = r#"function(CONTAINER, ANCHOR, CONTAINERID, ITEMS, ALSO){
  document.querySelectorAll('[data-flowproof-scope]').forEach(function(e){
    e.removeAttribute('data-flowproof-scope');
  });
  function txt(e){ return (e.textContent||'').trim(); }
  function idOf(e){
    if (!e.getAttribute) return null;
    return e.getAttribute('id') || e.getAttribute('data-id')
      || e.getAttribute('data-test') || e.getAttribute('data-testid') || null;
  }
  var selector = null;
  if (CONTAINER === 'item') selector = ITEMS;
  else if (CONTAINER.indexOf('css:') === 0) selector = CONTAINER.slice(4);
  else if (CONTAINER.indexOf('id:') === 0) selector = '#' + CONTAINER.slice(3).replace(/([^\w-])/g, '\\$1');
  if (!selector) return 'bad_container';
  var candidates;
  try { candidates = Array.prototype.slice.call(document.querySelectorAll(selector)); }
  catch (e) { return 'bad_container'; }
  // Every anchor in the SAME container - see the cell resolver.
  var matching = candidates.filter(function(c){
    var t = txt(c);
    if (t.indexOf(ANCHOR) === -1) return false;
    for (var a = 0; a < (ALSO || []).length; a++) {
      if (t.indexOf(ALSO[a]) === -1) return false;
    }
    return true;
  });
  // Innermost wins: drop any survivor that contains another survivor.
  var inner = matching.filter(function(c){
    return !matching.some(function(o){ return o !== c && c !== o && c.contains(o); });
  });
  var idEl = CONTAINERID
    ? candidates.filter(function(c){ return idOf(c) === CONTAINERID; })[0]
    : null;
  var chosen = null;
  if (idEl){
    if (txt(idEl).indexOf(ANCHOR) !== -1) chosen = idEl;
    else if (inner.length === 0) chosen = idEl;
    else if (inner.length === 1) chosen = inner[0];
    else return 'ambiguous:'+inner.length;
  } else {
    if (inner.length > 1) return 'ambiguous:'+inner.length;
    if (inner.length === 0){
      var surface = (document.body && document.body.textContent) || '';
      return surface.indexOf(ANCHOR) !== -1 ? 'anchor_without_container' : 'no_match';
    }
    chosen = inner[0];
  }
  chosen.setAttribute('data-flowproof-scope','1');
  return 'ok';
}"#;

/// Read the container's record-time hint off the tagged element: the first
/// present of id/data-id/data-test/data-testid (the `row_id` analog).
pub(super) const SCOPE_HINTS: &str = r#"function(){
  var c = document.querySelector('[data-flowproof-scope]');
  if (!c || !c.getAttribute) return 'null';
  var id = c.getAttribute('id') || c.getAttribute('data-id')
    || c.getAttribute('data-test') || c.getAttribute('data-testid') || null;
  return JSON.stringify({ id: id });
}"#;

/// What an element is, for `fingerprint` (plans/014): labels, never values.
/// An input's value, a textarea's content and a select's options are never
/// read; visible text is read only from controls whose text IS their label.
/// One macro so the top-level read and the framed one (`FRAME_ACT`'s
/// `fingerprint` op) describe an element identically. `title` and `app` are
/// the page's: for an element inside a frame, still the tab's own page.
macro_rules! describe_element_js {
    () => {
        r#"function(el) {
    const tag = el.tagName.toLowerCase(), role = el.getAttribute('role');
    const kind = tag === 'input'
        ? 'input[' + (el.getAttribute('type') || 'text').toLowerCase() + ']'
        : role ? tag + '[role=' + role + ']' : tag;
    const labelled = ['button', 'a', 'option', 'summary', 'label'].includes(tag)
        || ['button', 'link', 'tab', 'menuitem', 'option', 'checkbox', 'radio'].includes(role);
    const label = (el.labels && el.labels[0] && el.labels[0].innerText)
        || el.getAttribute('aria-label') || el.getAttribute('placeholder')
        || (labelled ? el.innerText : '') || '';
    // A UI5 control's root element carries `data-sap-ui`; the control
    // registry names its class (#912). Read from the element's own window,
    // so a UI5 app inside a frame is asked about its own controls.
    let ui5Type = '';
    const win = el.ownerDocument && el.ownerDocument.defaultView;
    const ui5 = win && win.sap && win.sap.ui;
    if (ui5 && el.id && el.hasAttribute('data-sap-ui')) {
        try {
            const Element = typeof ui5.require === 'function' && ui5.require('sap/ui/core/Element');
            const control = Element && typeof Element.getElementById === 'function'
                ? Element.getElementById(el.id)
                : typeof ui5.getCore === 'function' && ui5.getCore().byId(el.id);
            if (control && typeof control.getDomRef === 'function' && control.getDomRef() === el) {
                ui5Type = String(control.getMetadata().getName() || '');
            }
        } catch (e) { ui5Type = ''; }
    }
    return JSON.stringify({kind, name: el.getAttribute('name') || '',
        label: label.trim().replace(/\s+/g, ' '), title: document.title, app: location.origin,
        ui5_type: ui5Type});
}"#
    };
}

/// Act on an element INSIDE a same-origin frame, in ONE round trip.
///
/// Resolve, guard, act and read back happen together deliberately: an
/// iframe can navigate between calls, and a setter write into a detached
/// document succeeds and reads back correctly while touching nothing.
///
/// No coordinates are computed, so the false green the v1 refusal named -
/// an action dispatched at a point resolved against the MAIN document -
/// cannot occur. The other channels each get a guard here instead:
///
/// - the frame must be RENDERED (a `display:none` iframe has a perfectly
///   reachable `contentDocument`, and driving it would be acting on a
///   surface no user can see);
/// - the target must not be `disabled`/`readonly`. This is not theoretical:
///   `input.value = x` succeeds on a disabled control and reads back green,
///   where the trusted keyboard input the main document uses would simply
///   have been ignored;
/// - the value is read BACK from the element after the write, and a
///   mismatch fails.
///
/// Returns a STATUS STRING, never a throw: an exception inside
/// `call_js_fn` does not reach Rust as an `Err`, which has produced a
/// silent green in this adapter before.
pub(super) const FRAME_ACT: &str = concat!(
    r#"function(FRAME, CSS, ID, TEXT, OP, ARG){
  function norm(s){ return String(s || '').replace(/\u00ad/g, '').trim(); }
  function nameOf(f){
    return f.getAttribute('title') || f.getAttribute('name') || f.getAttribute('id')
      || f.getAttribute('aria-label') || '';
  }
  var frames = Array.prototype.slice.call(document.querySelectorAll('iframe, frame'));
  var chosen = null;
  if (FRAME.indexOf('css:') === 0){
    try { chosen = document.querySelector(FRAME.slice(4)); } catch (e) { chosen = null; }
    if (chosen && chosen.tagName !== 'IFRAME' && chosen.tagName !== 'FRAME') chosen = null;
  } else {
    var exact = frames.filter(function(f){ return nameOf(f) === FRAME; });
    var loose = frames.filter(function(f){ return nameOf(f).indexOf(FRAME) !== -1; });
    chosen = exact.length ? exact[0] : (loose.length === 1 ? loose[0] : null);
  }
  if (!chosen){
    return 'no_frame:' + JSON.stringify(frames.map(nameOf).filter(function(n){ return n; }));
  }
  // A frame nobody can see is not one an action may drive.
  if (typeof chosen.checkVisibility === 'function' && !chosen.checkVisibility()){
    return 'frame_hidden';
  }
  var doc = null;
  try { doc = chosen.contentDocument; } catch (e) { doc = null; }
  if (!doc) { return 'cross_origin'; }
  var el = null;
  if (CSS) { try { el = doc.querySelector(CSS); } catch (e) { el = null; } }
  else if (ID) { el = doc.getElementById(ID); }
  else if (TEXT) {
    // A form control's VISIBLE label is rarely its own textContent - it is
    // a sibling <label for=id> (or an ancestor <label>), which scene()
    // already resolves via the native `.labels` association when it
    // reports this same field's label back to authoring. Matching by raw
    // textContent instead finds the label element itself, not the field it
    // labels - fine for read-only text, wrong for every value-driving op
    // this function performs, so those look for the control FIRST.
    var want = norm(TEXT);
    var fields = Array.prototype.slice.call(doc.querySelectorAll('input, select, textarea'));
    var byLabel = fields.filter(function(f){
      var lbl = f.labels && f.labels[0] ? norm(f.labels[0].textContent) : '';
      return lbl === want || norm(f.getAttribute('aria-label')) === want
        || norm(f.getAttribute('placeholder')) === want;
    });
    if (byLabel.length) {
      el = byLabel[0];
    } else {
      var all = Array.prototype.slice.call(doc.querySelectorAll('*'));
      el = all.filter(function(n){ return norm(n.textContent) === want; })[0] || null;
    }
  }
  if (!el) { return 'no_element'; }
  var win = doc.defaultView;
  function isSapWebGui(){
    return !!doc.querySelector(
      '#webguiPage0, #webguiform0, [id^="webgui"], #Cua2Fiori2Toolbar, '
      + '.urMnu, .lsPOMNContainer, [id^="ARIA_"], [id*="SAPGUI"]'
    );
  }
  // The classic value-help ("F4") popup's own filter input is a document-
  // level match for isSapWebGui() too (it renders inside the same WebGUI
  // frame), but it does NOT commit on blur like an ordinary screen field -
  // it commits on an explicit Go/search button click, which the recorded
  // flow already does as its own separate step. Confirmed live: typing a
  // value then tabbing out of one of these (the sap_webgui path's blur+
  // verify dance) left the field empty rather than reformatted, failing a
  // spec that never asked for a Tab here at all. `NSH`-prefixed ids and
  // `SHLP`/search-help markers are SAP's own standard naming for this popup
  // across systems, not something specific to one client's screens.
  function isValueHelpPopupField(){
    return !!el.closest('[id^="NSH"], [id*="SHLP"], [id*="F4Help"], [class*="shlp"]');
  }
  if (OP === 'kind'){
    var nativeInput = el.tagName === 'INPUT' || el.tagName === 'TEXTAREA';
    return (nativeInput ? 'native_input' : 'other') + ':'
      + (isSapWebGui() && !isValueHelpPopupField() ? 'sap_webgui' : 'generic');
  }
  if (OP === 'value'){
    var value = ('value' in el)
      ? String(el.value)
      : String(el.innerText !== undefined ? el.innerText : (el.textContent || ''));
    return 'value:' + JSON.stringify(value);
  }
"#,
    "  if (OP === 'fingerprint'){\n    return 'fingerprint:' + (",
    describe_element_js!(),
    ")(el);\n  }\n",
    r#"  if (OP === 'scroll'){
    var target = el;
    // In standards mode `body.scrollTop` is inert; the scrolling element
    // is what actually moves.
    if (target === doc.body && doc.scrollingElement) { target = doc.scrollingElement; }
    if (target.scrollHeight <= target.clientHeight) { return 'not_scrollable'; }
    var max = target.scrollHeight - target.clientHeight;
    if (ARG > max) { return 'clamped:' + max; }
    target.scrollTo({ top: ARG, behavior: 'instant' });
    return 'at:' + target.scrollTop;
  }
  // Value-driving ops from here on.
  if (OP === 'enabled'){
    return (el.disabled === true || el.readOnly === true) ? 'not_enabled' : 'enabled';
  }
  if (el.disabled === true) { return 'disabled'; }
  if (el.readOnly === true) { return 'readonly'; }
  // `click` hands back a page-absolute point exactly like `type` does
  // below, for the same reason: a synthetic click has `isTrusted` false,
  // which an application checking it can ignore while the step still
  // passes. Any visible element can be a click target, not only form
  // controls - a tab strip item is typically a plain div/span/a.
  if (OP === 'click'){
    var cRect = chosen.getBoundingClientRect();
    var clRect = el.getBoundingClientRect();
    if (clRect.width === 0 || clRect.height === 0) { return 'no_box'; }
    var cx = cRect.left + clRect.left + clRect.width / 2;
    var cy = cRect.top + clRect.top + clRect.height / 2;
    return 'point:' + JSON.stringify({ x: cx, y: cy });
  }
  // `type` hands back a page-absolute point instead of writing the value
  // itself: some same-origin frames (legacy widget frameworks, not just
  // modern SAPUI5) track field changes off real keyboard events, and never
  // see a value this function sets directly - the synthetic input/change
  // below is invisible to them. The caller clicks the point for real and
  // types for real, the same trusted path the top-level document already
  // uses; only elements with no native keystroke target (not INPUT/TEXTAREA)
  // keep the synthetic write.
  if (OP === 'type' && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA')){
    var fRect = chosen.getBoundingClientRect();
    var eRect = el.getBoundingClientRect();
    if (eRect.width === 0 || eRect.height === 0) { return 'no_box'; }
    var px = fRect.left + eRect.left + eRect.width / 2;
    var py = fRect.top + eRect.top + eRect.height / 2;
    return 'point:' + JSON.stringify({ x: px, y: py });
  }
  if (OP === 'select_all'){
    if (typeof el.select === 'function') { el.select(); }
    return 'ok';
  }
  var proto = el.tagName === 'TEXTAREA'
    ? win.HTMLTextAreaElement.prototype : win.HTMLInputElement.prototype;
  var desc = Object.getOwnPropertyDescriptor(proto, 'value');
  var next = OP === 'clear' ? '' : String(ARG);
  if (desc && desc.set) { desc.set.call(el, next); } else { el.value = next; }
  el.dispatchEvent(new win.Event('input', { bubbles: true }));
  el.dispatchEvent(new win.Event('change', { bubbles: true }));
  // Read BACK from the element, so a control that rejected or rewrote the
  // value fails here rather than passing on the strength of the write.
  return el.value === next ? 'ok' : 'took:' + el.value;
}"#
);

pub(super) const FRAME_PROBE: &str = r#"function(FRAME, CSS, ID, TEXT){
  function norm(s){ return String(s || '').replace(/\u00ad/g, '').trim(); }
  function nameOf(f){
    return f.getAttribute('title') || f.getAttribute('name') || f.getAttribute('id')
      || f.getAttribute('aria-label') || '';
  }
  var frames = Array.prototype.slice.call(document.querySelectorAll('iframe, frame'));
  var chosen = null;
  if (FRAME.indexOf('css:') === 0){
    try { chosen = document.querySelector(FRAME.slice(4)); } catch (e) { chosen = null; }
    if (chosen && chosen.tagName !== 'IFRAME' && chosen.tagName !== 'FRAME') chosen = null;
  } else {
    var exact = frames.filter(function(f){ return nameOf(f) === FRAME; });
    var loose = frames.filter(function(f){ return nameOf(f).indexOf(FRAME) !== -1; });
    chosen = exact.length ? exact[0] : (loose.length === 1 ? loose[0] : null);
  }
  if (!chosen){
    return 'no_frame:' + JSON.stringify(frames.map(nameOf).filter(function(n){ return n; }));
  }
  var doc = null;
  // A cross-origin frame throws OR yields null - both mean walled off.
  try { doc = chosen.contentDocument; } catch (e) { doc = null; }
  if (!doc) return 'cross_origin';
  var el = null;
  if (CSS){ try { el = doc.querySelector(CSS); } catch (e) { el = null; } }
  else if (ID){ try { el = doc.getElementById(ID); } catch (e) { el = null; } }
  else if (TEXT){
    // A form control's own effective label (native `.labels` association,
    // same as scene() already reports it) is tried FIRST: reading "the
    // Material field" should mean the field's value, not its label
    // element's own text, whenever a control actually owns that label.
    // Nothing here changes for text with no associated control - it falls
    // through to the same innermost-text search as before.
    var want = norm(TEXT);
    var fields = Array.prototype.slice.call(doc.querySelectorAll('input, textarea, select'));
    var byLabel = fields.filter(function(f){
      var lbl = f.labels && f.labels[0] ? norm(f.labels[0].textContent) : '';
      return lbl === want || norm(f.getAttribute('aria-label')) === want
        || norm(f.getAttribute('placeholder')) === want || norm(f.getAttribute('name')) === want;
    });
    if (byLabel.length) {
      el = byLabel[0];
    } else {
      var all = Array.prototype.slice.call(doc.querySelectorAll('*'));
      // Innermost element whose own text is the anchor, mirroring the
      // page-level text rung.
      var hits = all.filter(function(e){
        return norm(e.textContent).indexOf(want) !== -1
          && !Array.prototype.some.call(e.children, function(c){
               return norm(c.textContent).indexOf(want) !== -1; });
      });
      el = hits.length ? hits[0] : null;
    }
  }
  if (!el) return 'ok:' + JSON.stringify({ present: false, text: '' });
  var tag = el.tagName;
  var text = (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT')
    ? el.value
    : (el.innerText !== undefined ? el.innerText : (el.textContent || ''));
  return 'ok:' + JSON.stringify({ present: true, text: text });
}"#;

/// The Date-pinning shim (GAP-P), injected before any page script. It reads
/// `at` with the REAL date parser, computes a fixed offset against the real
/// clock ONCE, and overrides `Date` so the page's "now" starts at `at` and
/// advances at real wall rate. `Date.parse`/`Date.UTC` and explicit
/// `new Date(args)` pass through unchanged - only the zero-arg "now" moves.
/// A workers-see-real-time / performance.now-unpinned limitation is
/// documented, not coded around.
pub(super) fn clock_shim(at: &str) -> String {
    let at = serde_json::Value::from(at);
    format!(
        r#"(function(){{
  var RealDate = Date;
  var target = RealDate.parse({at});
  if (isNaN(target)) return;
  var delta = target - RealDate.now();
  function FakeDate() {{
    if (arguments.length === 0) return new RealDate(RealDate.now() + delta);
    return new (Function.prototype.bind.apply(
      RealDate, [null].concat(Array.prototype.slice.call(arguments))))();
  }}
  FakeDate.prototype = RealDate.prototype;
  FakeDate.now = function() {{ return RealDate.now() + delta; }};
  FakeDate.parse = RealDate.parse;
  FakeDate.UTC = RealDate.UTC;
  try {{ Object.defineProperty(window, 'Date', {{ value: FakeDate, writable: true, configurable: true }}); }}
  catch (e) {{ window.Date = FakeDate; }}
}})();"#
    )
}

/// The randomness-pinning shim, injected before any page script for the
/// same reason the clock's is: a page that has already called `Math.random`
/// cannot be un-randomised afterwards.
///
/// Same argument as the pinned clock, applied to the other source of
/// per-run drift. A page that mints a value from `Math.random` shows
/// something different on every run, so the only honest thing to write
/// against it is another read - and for a value the flow must ENTER rather
/// than compare, there is nothing to read. Pinned, the value is a constant
/// the author can write by hand, and record and replay see the same one.
///
/// mulberry32: tiny, well-distributed, and exactly reproducible from a
/// 32-bit seed. The page keeps getting plausible-looking numbers; it just
/// gets the SAME ones.
///
/// Deliberately narrow, and documented as such: `crypto.getRandomValues` is
/// untouched (it is a security primitive, not a convenience), workers get
/// their own real `Math.random`, and server-side randomness is `mock:`'s
/// job. A shim that quietly covered less than it claimed would be worse
/// than one with a stated edge.
pub(super) fn random_shim(seed: u32) -> String {
    format!(
        r#"(function(){{
  var a = {seed} >>> 0;
  Math.random = function() {{
    a |= 0; a = (a + 0x6D2B79F5) | 0;
    var t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  }};
  window.__flowproofRandomPinned = true;
}})();"#
    )
}

/// [`describe_element_js`] for an element handle (`call_js_fn`'s `this`).
pub(super) const FINGERPRINT_JS: &str = concat!(
    "function() { return (",
    describe_element_js!(),
    ")(this); }"
);

/// Would a click at `el`'s centre reach `el`?
///
/// Shared verbatim by the two callers that ask it, because they are supposed
/// to agree and did not: recording asks through `element_receives_events`,
/// replay through the single-round-trip `actionability_gate`, and the gate
/// kept an older copy of the rule. A styled radio was therefore recordable
/// and unreplayable — the record accepted the click, the replay refused it,
/// and the trace was correct all along.
///
/// `el` is the element; `hit` is what `elementFromPoint` returned for its
/// centre. Written as a JS expression body over those two names.
pub(super) const FORWARDS_CLICK_JS: &str = r#"
    (() => {
        if (!hit) { return false; }
        if (hit === el || el.contains(hit) || hit.contains(el)) { return true; }
        // A custom-styled checkbox or radio: the real input is visually
        // replaced by a sibling inside its own label, so the hit is neither
        // ancestor nor descendant. The browser forwards a click anywhere in
        // the label to the input - which is how a person ticks the box.
        //
        // On the BROWSER's terms, not on the mere presence of a label. A
        // label labels ONE control, so a label wrapping several cannot lend
        // its area to the others; and interactive content inside a label
        // keeps the activation for itself, so a hit on a link or a button
        // there leaves this control untouched.
        const label = hit.closest('label');
        const labels = el.labels ? Array.from(el.labels) : [];
        if (!label || !labels.includes(label)) { return false; }
        const INTERACTIVE = 'a[href], area[href], button, details, embed, iframe, \
            select, textarea, audio[controls], video[controls], img[usemap], \
            input:not([type=hidden])';
        for (let node = hit; node && node !== label; node = node.parentElement) {
            if (node.matches(INTERACTIVE)) { return false; }
        }
        return true;
    })()
"#;
