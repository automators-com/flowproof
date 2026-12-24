//! How a step's selector becomes something the page can be searched by: the
//! locator a selector resolves to, the XPath built for a text anchor, and the
//! native CSS hint read from an element.

/// An `AXNode`'s `role.value`/`name.value` as a string, read from the raw
/// JSON node without decoding the rest of the node's shape. `value` is
/// CDP's deliberately untyped "any" (role/name values are always strings in
/// practice, but the protocol doesn't promise it), so this is a narrowing
/// read, not a decode that can fail loudly - an absent or non-string value
/// just means no accessibility hint for that node, not an error.
/// The resolved element's own DOM `id` and `name`, each with the CSS that
/// addresses it and whether that CSS matches this element and nothing else
/// in the document (#907). `CSS.escape` builds the CSS, so an id with a
/// leading digit or a dot still round-trips. Judging whether a value LOOKS
/// generated is left to [`native_css`], where it can be tested.
pub(super) const NATIVE_JS: &str = r#"function() {
    const el = this, tag = el.tagName.toLowerCase();
    const only = css => {
        try {
            const all = document.querySelectorAll(css);
            return all.length === 1 && all[0] === el;
        } catch (_) { return false; }
    };
    const id = el.getAttribute('id') || '', name = el.getAttribute('name') || '';
    const idCss = id ? '#' + CSS.escape(id) : '';
    const nameCss = name ? tag + '[name="' + CSS.escape(name) + '"]' : '';
    return JSON.stringify({id, id_css: idCss, id_unique: !!idCss && only(idCss),
        name, name_css: nameCss, name_unique: !!nameCss && only(nameCss)});
}"#;

/// The native CSS [`NATIVE_JS`]'s report supports: the element's id when it
/// is unique and does not look generated, else its `name` on the same terms,
/// else nothing.
pub(super) fn native_css(report: &serde_json::Value) -> Option<String> {
    let pick = |value: &str, css: &str, unique: &str| {
        let value = report[value].as_str().filter(|v| !v.is_empty())?;
        let css = report[css].as_str().filter(|c| !c.is_empty())?;
        (report[unique].as_bool() == Some(true) && !looks_generated(value)).then(|| css.to_string())
    };
    pick("id", "id_css", "id_unique").or_else(|| pick("name", "name_css", "name_unique"))
}

/// Whether an id or name was most likely minted by a framework at render
/// time, so the next session renders the same control under another one:
/// UI5's `__xmlview0--…` and `__button3`, SAP WebGUI's `M0:46:::1:34`,
/// React's `:r1:`, and counters such as `ember1234` or `input-1683`. Such a
/// value is not recorded at all: a rung that only ever matched once is not
/// identity, and an exporter would carry it into another tool.
pub(super) fn looks_generated(value: &str) -> bool {
    let longest_digit_run = value
        .split(|c: char| !c.is_ascii_digit())
        .map(str::len)
        .max()
        .unwrap_or(0);
    value.starts_with("__")
        || value.contains(':')
        || value.contains("__clone")
        || longest_digit_run >= 3
}

/// How a [`UiaSelector`] resolves on a page: a CSS selector or a text
/// anchor, optionally narrowed to the nth match (1-based).
pub(super) struct WebLocator {
    pub(super) css: Option<String>,
    pub(super) text: Option<String>,
    pub(super) nth: Option<u32>,
    pub(super) cell: Option<flowproof_driver::CellQuery>,
    pub(super) scope: Option<flowproof_driver::ScopeQuery>,
    /// The `a11y` tier: role + accessible name (+ optional nearest named
    /// ancestor), resolved via the browser's own accessibility tree rather
    /// than css/text. `None` for every other locator shape.
    pub(super) role: Option<A11yLocator>,
}

#[derive(Debug, Clone)]
pub(super) struct A11yLocator {
    pub(super) role: String,
    pub(super) name: String,
    pub(super) ancestor_name: Option<String>,
    pub(super) ancestor_role: Option<String>,
}

/// Root every union branch of a text-anchor XPath under the tagged
/// container, so the ordinary ladder searches INSIDE the scope instead of
/// page-wide. Branches are joined with ` | ` and each starts at the
/// document root; splitting on ` | //` (not ` | `) keeps a literal that
/// happens to contain a pipe from being mistaken for a branch break.
pub(super) fn rooted_xpath(xpath: &str) -> String {
    const ROOT: &str = "//*[@data-flowproof-scope]";
    xpath
        .split(" | //")
        .enumerate()
        .map(|(i, branch)| {
            if i == 0 {
                format!("{ROOT}{branch}")
            } else {
                format!("{ROOT}//{branch}")
            }
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

impl std::fmt::Display for WebLocator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(cell) = &self.cell {
            return write!(
                f,
                "the \"{}\" column of the row containing \"{}\"",
                cell.column, cell.anchor
            );
        }
        if let Some(scope) = &self.scope {
            let inner = scope
                .inner_css_selector()
                .or_else(|| scope.inner_text.clone())
                .unwrap_or_default();
            return write!(
                f,
                "the \"{inner}\" in the {} containing \"{}\"",
                scope.container, scope.anchor
            );
        }
        if let Some(role) = &self.role {
            write!(f, "a11y role '{}' name '{}'", role.role, role.name)?;
            if let Some(ancestor) = &role.ancestor_name {
                write!(f, " inside '{ancestor}'")?;
            }
            return Ok(());
        }
        match (&self.css, &self.text) {
            (Some(css), _) => write!(f, "css '{css}'")?,
            (None, Some(text)) => write!(f, "text '{text}'")?,
            (None, None) => write!(f, "empty locator")?,
        }
        if let Some(n) = self.nth {
            write!(f, " (match #{n})")?;
        }
        Ok(())
    }
}

/// XPaths matching an interactable element by its visible text, accessible
/// label, or placeholder — Playwright's text/placeholder addressing —
/// tried in order: (1) exact match on the element's DIRECT text nodes (its
/// own text, so a sibling avatar's initials can never fuse with a label
/// into "ETE2E Test Runner's Team"); (2) exact match on the concatenated
/// subtree text (covers labels wrapped in spans); (3) `<label>` association
/// by the label's exact text — both the wrapping form
/// `<label>Name: <input/></label>` and `<label for>`/`id` pairing; (4) and
/// (5) the own-text/subtree rungs as prefix matches (a leading match is
/// accepted when the accessible name carries trailing detail — catalog
/// cards, chips like `ID: …`); (6) label association as a prefix match
/// (so `Name` finds the field labelled `Name:`); (7) and (8) ASCII
/// case-insensitive fallbacks of the exact and prefix rungs — role names
/// are case-insensitive in Playwright, and real pages disagree with specs
/// about capitalization ("Close Account" vs "Close account"). A
/// case-sensitive match always wins over a case-insensitive one.
///
/// Button-type inputs (`type=submit|button|reset`) are void elements whose
/// accessible name comes from the `value` attribute (HTML-AAM), so every
/// build rung also matches them by `@value` with the rung's own comparison
/// (exact, prefix, or case-insensitive). Only those three types: text-like
/// inputs hold user data in `value`, not a name.
pub(super) fn text_xpaths(text: &str) -> Vec<String> {
    const UPPER: &str = "'ABCDEFGHIJKLMNOPQRSTUVWXYZ'";
    const LOWER: &str = "'abcdefghijklmnopqrstuvwxyz'";
    let text = flowproof_driver::normalize_visible_text(text);
    let lit = xpath_literal(&text);
    let lower_lit = xpath_literal(&text.to_ascii_lowercase());
    let soft_hyphen = xpath_literal("\u{00ad}");
    let clean = |expr: &str| format!("translate({expr}, {soft_hyphen}, '')");
    let norm = |expr: &str| format!("normalize-space({})", clean(expr));
    let ci = |expr: &str| format!("translate({}, {UPPER}, {LOWER})={lower_lit}", clean(expr));
    let ci_norm = |expr: &str| format!("translate({}, {UPPER}, {LOWER})={lower_lit}", norm(expr));
    let ci_prefix = |expr: &str| {
        format!(
            "starts-with(translate({}, {UPPER}, {LOWER}), {lower_lit})",
            clean(expr)
        )
    };
    let ci_norm_prefix = |expr: &str| {
        format!(
            "starts-with(translate({}, {UPPER}, {LOWER}), {lower_lit})",
            norm(expr)
        )
    };
    let build = |by_text: String, by_label: String, by_placeholder: String, by_value: String| {
        format!(
            "//*[self::button or self::a or self::summary or @role='button' or \
             @role='tab' or @role='option' or @type='submit']\
             [{by_text} or {by_label}] | \
             //input[(@type='submit' or @type='button' or @type='reset') and {by_value}] | \
             //input[{by_placeholder} or {by_label}] | \
             //textarea[{by_placeholder} or {by_label}]"
        )
    };
    // Fields addressed by their <label>: the wrapping form associates by
    // containment, the `for` form by id. XPath 1.0 node-set comparison
    // makes `@id = //label[…]/@for` "any label whose for equals this id".
    let by_label_assoc = |label_text: String| {
        ["input", "textarea", "select"]
            .map(|tag| {
                format!(
                    "//label[{label_text}]//{tag} | \
                     //{tag}[@id = //label[{label_text}]/@for]"
                )
            })
            .join(" | ")
    };
    vec![
        build(
            format!("text()[{}={lit}]", norm(".")),
            format!("{}={lit}", clean("@aria-label")),
            format!("{}={lit}", clean("@placeholder")),
            format!("{}={lit}", clean("@value")),
        ),
        build(
            format!("{}={lit}", norm(".")),
            format!("{}={lit}", clean("@aria-label")),
            format!("{}={lit}", clean("@placeholder")),
            format!("{}={lit}", clean("@value")),
        ),
        by_label_assoc(format!("{}={lit}", norm("."))),
        build(
            format!("text()[starts-with({}, {lit})]", norm(".")),
            format!("starts-with({}, {lit})", clean("@aria-label")),
            format!("starts-with({}, {lit})", clean("@placeholder")),
            format!("starts-with({}, {lit})", clean("@value")),
        ),
        build(
            format!("starts-with({}, {lit})", norm(".")),
            format!("starts-with({}, {lit})", clean("@aria-label")),
            format!("starts-with({}, {lit})", clean("@placeholder")),
            format!("starts-with({}, {lit})", clean("@value")),
        ),
        by_label_assoc(format!("starts-with({}, {lit})", norm("."))),
        format!(
            "{} | {}",
            build(
                ci_norm("."),
                ci("@aria-label"),
                ci("@placeholder"),
                ci("@value"),
            ),
            by_label_assoc(ci_norm(".")),
        ),
        format!(
            "{} | {}",
            build(
                ci_norm_prefix("."),
                ci_prefix("@aria-label"),
                ci_prefix("@placeholder"),
                ci_prefix("@value"),
            ),
            by_label_assoc(ci_norm_prefix(".")),
        ),
    ]
}

/// Quote `text` as an XPath string literal, handling embedded quotes.
pub(super) fn xpath_literal(text: &str) -> String {
    if !text.contains('\'') {
        format!("'{text}'")
    } else if !text.contains('"') {
        format!("\"{text}\"")
    } else {
        let parts: Vec<String> = text.split('\'').map(|p| format!("'{p}'")).collect();
        format!("concat({})", parts.join(", \"'\", "))
    }
}

// These tests live in `tests/unit/web/locator.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/web/locator.rs"]
mod tests;
