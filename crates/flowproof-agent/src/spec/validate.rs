//! Flow-level checks run at parse time: clock, random, window, login, control, exports and drags.

use super::*;

/// A `Drag` must be followed by an assertion.
///
/// Every other action has something intrinsic to verify - a click's element
/// was hit, a scroll's offset took, a check's box is checked. A drop does
/// not: its effect is app-defined, and might be a DOM reorder, a mutation
/// that re-renders identically, or nothing at all. "Events dispatched" is
/// not a verification, so a drag that no assertion follows would record
/// green whether or not anything moved - the exact false green this grammar
/// exists to refuse. Requiring the next step to say what the drop did turns
/// a silent no-op red at the assert.
pub(super) fn validate_drags_are_asserted(steps: &[SpecStep]) -> Result<(), SpecError> {
    for (i, step) in steps.iter().enumerate() {
        // Blocks carry their own step lists; a drag inside one needs the
        // assertion inside it too, where the drop actually happened.
        match step {
            SpecStep::Repeat { repeat } => validate_drags_are_asserted(&repeat.steps)?,
            SpecStep::When { when } => validate_drags_are_asserted(&when.steps)?,
            _ => {}
        }
        let text = match step {
            SpecStep::Plain(text) | SpecStep::Rules { rules: text } => text,
            _ => continue,
        };
        if !text.trim_start().to_ascii_lowercase().starts_with("drag ") {
            continue;
        }
        let asserted = matches!(
            steps.get(i + 1),
            Some(SpecStep::Assert { .. })
                | Some(SpecStep::AssertSql { .. })
                | Some(SpecStep::AssertApi { .. })
                | Some(SpecStep::AssertSpreadsheet { .. })
                | Some(SpecStep::AssertScreenshot { .. })
        );
        if !asserted {
            return Err(SpecError::Drag(format!(
                "`{}` must be followed by an assertion. A drop's effect is \
                 app-defined - there is nothing intrinsic to verify, so a drag \
                 nothing asserts records green whether or not anything moved. \
                 Say what the drop did",
                text.trim()
            )));
        }
    }
    Ok(())
}

impl FlowSpec {
    /// Check `browser.clock` (GAP-P). Web-only, both fields are LITERALS
    /// (a determinism precondition cannot vary by environment), and `at`
    /// must be a real RFC 3339 instant - a typo that silently disabled the
    /// pin and ran at wall time is exactly the failure this feature exists
    /// to remove.
    pub(super) fn validate_clock(&self) -> Result<(), SpecError> {
        let Some(clock) = self.browser.as_ref().and_then(|b| b.clock.as_ref()) else {
            return Ok(());
        };
        let bad = |m: String| Err(SpecError::Clock(m));
        if self.app.id() != "web" {
            return bad(format!(
                "clock control is web-only, but this is `app: {}`",
                self.app.id()
            ));
        }
        if clock.at.contains("${") {
            return bad("`at` is a literal instant, never a `${VAR}`: a pinned clock                         that varied by environment would not be deterministic"
                .into());
        }
        if chrono::DateTime::parse_from_rfc3339(&clock.at).is_err() {
            return bad(format!(
                "`{}` is not an RFC 3339 instant (e.g. `2026-01-15T09:00:00Z`)",
                clock.at
            ));
        }
        if let Some(tz) = &clock.timezone {
            if tz.contains("${") {
                return bad("`timezone` is a literal IANA id, never a `${VAR}`".into());
            }
            if tz.trim().is_empty() {
                return bad("`timezone` is empty; omit it or give an IANA id".into());
            }
        }
        Ok(())
    }

    /// Check `browser.random`. Web-only, for the same reason the clock is:
    /// there is no `Math.random` to pin on a desktop window or an OCR
    /// frame, and a block that silently did nothing would be worse than
    /// one that is refused by name.
    pub(super) fn validate_random(&self) -> Result<(), SpecError> {
        let Some(_random) = self.browser.as_ref().and_then(|b| b.random.as_ref()) else {
            return Ok(());
        };
        if self.app.id() != "web" {
            return Err(SpecError::Clock(format!(
                "pinning randomness is web-only, but this is `app: {}`",
                self.app.id()
            )));
        }
        Ok(())
    }

    pub(super) fn validate_window(&self) -> Result<(), SpecError> {
        let Some(window) = &self.window else {
            return Ok(());
        };
        let config = window.config();
        let bad = |m: String| Err(SpecError::Window(m));

        // Shape first: it is the same whatever the app.
        match (config.width, config.height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => {}
            (None, None) => {}
            (Some(0), _) | (_, Some(0)) => return bad("width and height must be positive".into()),
            _ => return bad("width and height go together: give both or neither".into()),
        }
        match (config.x, config.y) {
            (Some(_), Some(_)) if config.width.is_none() => {
                return bad("x and y need width and height to be set too".into())
            }
            (Some(_), None) | (None, Some(_)) => {
                return bad("x and y go together: give both or neither".into())
            }
            _ => {}
        }

        let has_geometry = config.width.is_some();
        let has_title = config.title.is_some();
        match self.app.id() {
            "vision" => Ok(()),
            "web" => {
                if has_title {
                    return bad(
                        "a web flow has no window title: the flow's `url:` selects the page".into(),
                    );
                }
                if has_geometry {
                    return bad(
                        "a web flow sizes its page with `browser: viewport`, not `window:`".into(),
                    );
                }
                Ok(())
            }
            "api" => bad("an api flow has no window".into()),
            "sap" => {
                if has_title {
                    return bad("a sap flow attaches by `connection:`, not a window title".into());
                }
                if has_geometry {
                    return bad("window geometry is not implemented for sap".into());
                }
                Ok(())
            }
            // Windows-driven apps: the registry ids and the `app:` mapping.
            _ => {
                if has_title {
                    return bad(
                        "name the window with `app: {command, window_title}`; `window.title` \
                         is for vision flows, which attach to a window they did not launch"
                            .into(),
                    );
                }
                Ok(())
            }
        }
    }

    /// Check the `control:` block: the id is required, dotted, lowercase
    /// (`[a-z0-9._-]+`), and non-empty. Its ONE hard property is stability
    /// (it is the join key across a suite's coverage map), but the format is
    /// enforced so a stray uppercase or space is a parse error rather than a
    /// silently-unmatchable id. Per-suite UNIQUENESS is a suite-level
    /// property, enforced at suite load by `check_control_ids`, not here.
    /// Check `login:` on a flow and on every surface: SAP-only, both halves
    /// present, and never on an attach-only flow. That last one is the
    /// interesting rule — `login:` without `connection:` reads like it picks
    /// an identity, but there is no connection to open and log in on, so it
    /// could only ever attach to whatever session exists. Naming a user and
    /// silently getting somebody else's session is the exact failure this
    /// feature exists to prevent, so it is a parse error rather than a
    /// surprise at run time.
    pub(super) fn validate_login(&self) -> Result<(), SpecError> {
        let bad = |m: String| Err(SpecError::Login(m));
        let check = |where_: &str,
                     id: &str,
                     login: Option<&LoginSpec>,
                     connection: Option<&String>|
         -> Result<(), SpecError> {
            let Some(login) = login else {
                return Ok(());
            };
            if id != "sap" {
                return bad(format!(
                    "`login:`{where_} means nothing for `app: {id}` — it is sap config \
                     (a web flow starts authenticated with `session:`)"
                ));
            }
            if login.user.trim().is_empty() || login.password.trim().is_empty() {
                return bad(format!(
                    "`login:`{where_} needs both `user:` and `password:` — a half-filled \
                     login would stop at SAP's login screen and time out"
                ));
            }
            if connection.is_none() {
                return bad(format!(
                    "`login:`{where_} needs `connection:` — without one the flow attaches \
                     to whatever SAP session is already open, which may be a different \
                     user than the one named here"
                ));
            }
            Ok(())
        };
        check(
            "",
            self.app.id(),
            self.login.as_ref(),
            self.connection.as_ref(),
        )?;
        for (name, surface) in &self.apps {
            check(
                &format!(" on surface `{name}`"),
                surface.app.id(),
                surface.login.as_ref(),
                surface.connection.as_ref(),
            )?;
        }
        Ok(())
    }

    pub(super) fn validate_control(&self) -> Result<(), SpecError> {
        let Some(control) = &self.control else {
            return Ok(());
        };
        let bad = |m: String| Err(SpecError::Control(m));
        let id = control.id.trim();
        if id.is_empty() {
            return bad("`control.id` is required and must not be empty".into());
        }
        if id != control.id {
            return bad(format!(
                "`control.id` `{}` has leading or trailing whitespace",
                control.id
            ));
        }
        let valid = id.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_' || c == '-'
        });
        if !valid {
            return bad(format!(
                "`control.id` `{id}` must be dotted lowercase, matching [a-z0-9._-]+"
            ));
        }
        Ok(())
    }

    /// Check `exports:`. Each key becomes an environment variable for the
    /// suite's remaining flows, so it must be a legal env name — the same
    /// shape `env_from` output enforces. Whether a `${captured.<name>}` in
    /// a value will resolve is NOT checkable here: a capture may be
    /// authored by the model at record time, so the honest failure is at
    /// the end of the run that owns the captures, naming what was in
    /// scope. `app: agent` is refused outright — an agent flow has no
    /// captures to export from, and a vocabulary that parses but can never
    /// resolve would be a trap.
    pub(super) fn validate_exports(&self) -> Result<(), SpecError> {
        if self.exports.is_empty() {
            return Ok(());
        }
        let bad = |m: String| Err(SpecError::Exports(m));
        if self.app.id() == "agent" {
            return bad(
                "`exports:` resolves from this flow's captures, and an `app: agent` flow \
                 has none — export from the UI or api flow that observes the value"
                    .into(),
            );
        }
        for name in self.exports.keys() {
            let mut chars = name.chars();
            let valid = chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !valid {
                return bad(format!(
                    "`{name}` is not a legal environment variable name \
                     (must match [A-Za-z_][A-Za-z0-9_]*)"
                ));
            }
        }
        Ok(())
    }
}
