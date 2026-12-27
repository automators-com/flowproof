//! Which app a flow drives, and its login, window and saved-session settings.

use super::*;

/// `app:` is either a registry id (`web`, `calc`, `notepad`, `sap`,
/// `vision`, `api`) or a Windows launch mapping. The scalar form is what
/// every existing spec uses and its meaning is unchanged. `fiori` is read as
/// `web`: a Fiori launchpad is a web app, and naming it is how flows written
/// for Fiori (the desktop app writes `app: fiori`) say so.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, from = "AppSpecSource")]
pub enum AppSpec {
    Id(String),
    /// `app: {command, window_title}` - drive an arbitrary Windows program.
    /// Both fields may carry `${VAR}`, resolved at launch and stored RAW.
    ///
    /// `command` is executed code: the same trust surface as `env_from`.
    /// A spec is code.
    Launch {
        command: String,
        window_title: String,
    },
}

/// `app:` as written, before [`AppSpec`] reads `fiori` as `web`.
#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum AppSpecSource {
    Id(String),
    Launch {
        command: String,
        window_title: String,
    },
}

impl From<AppSpecSource> for AppSpec {
    fn from(source: AppSpecSource) -> Self {
        match source {
            AppSpecSource::Id(id) if id == "fiori" => AppSpec::Id("web".into()),
            AppSpecSource::Id(id) => AppSpec::Id(id),
            AppSpecSource::Launch {
                command,
                window_title,
            } => AppSpec::Launch {
                command,
                window_title,
            },
        }
    }
}

impl Default for AppSpec {
    /// The UNSET sentinel, never a real app: it exists so `app:` can be
    /// omitted when a flow gives `apps:` instead, and `validate_surfaces`
    /// refuses a flow where neither (or both) is given.
    fn default() -> Self {
        AppSpec::Id(String::new())
    }
}

impl AppSpec {
    /// Whether this is the unset sentinel (no `app:` in the spec).
    pub fn is_unset(&self) -> bool {
        matches!(self, AppSpec::Id(id) if id.is_empty())
    }

    /// The app id a driver is selected by. The mapping form reports the
    /// reserved id `windows`.
    pub fn id(&self) -> &str {
        match self {
            AppSpec::Id(id) => id,
            AppSpec::Launch { .. } => "windows",
        }
    }

    pub fn launch_parts(&self) -> Option<(&str, &str)> {
        match self {
            AppSpec::Id(_) => None,
            AppSpec::Launch {
                command,
                window_title,
            } => Some((command, window_title)),
        }
    }
}

/// Who a SAP flow logs in as. Every value may carry `${VAR}` references,
/// resolved at record time and again at every replay — but none of them has
/// to: a flow may carry its credentials outright and run with no environment
/// configured anywhere.
///
/// What holds regardless: **the password never enters the trace.** It is not
/// a header field, so there is nothing to redact and nothing to leak into a
/// committed artifact. Only `user` travels, because a recording that cannot
/// say which identity produced it is not reviewable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginSpec {
    pub user: String,
    pub password: String,
    /// SAP's client field (`RSYST-MANDT`), when the system needs one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// SAP's language field (`RSYST-LANGU`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

impl LoginSpec {
    /// Resolve every `${VAR}` reference and hand the driver real values —
    /// the same moment-of-use resolution `session:` cookies get, so an unset
    /// variable fails closed by name instead of typing `${…}` at SAP.
    pub fn resolved(
        &self,
    ) -> Result<flowproof_driver::LoginCredentials, flowproof_trace::secret::MissingSecret> {
        use flowproof_trace::secret::{resolve_refs, MissingSecret};
        let optional = |value: &Option<String>| -> Result<Option<String>, MissingSecret> {
            value.as_deref().map(resolve_refs).transpose()
        };
        Ok(flowproof_driver::LoginCredentials {
            user: resolve_refs(&self.user)?,
            password: resolve_refs(&self.password)?,
            client: optional(&self.client)?,
            language: optional(&self.language)?,
        })
    }
}

impl From<&str> for AppSpec {
    fn from(id: &str) -> Self {
        AppSpec::Id(id.to_string())
    }
}

impl From<String> for AppSpec {
    fn from(id: String) -> Self {
        AppSpec::Id(id)
    }
}

impl std::fmt::Display for AppSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.id())
    }
}

/// `window:` is either a bare title (vision shorthand) or a mapping of
/// title and/or geometry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WindowSpec {
    Title(String),
    Full(WindowConfig),
}

/// The mapping form of `window:`. Geometry values are literal integers, not
/// `${VAR}` references: geometry is a determinism precondition, and a
/// precondition that varies by environment is not one.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
}

impl WindowSpec {
    pub fn title(&self) -> Option<&str> {
        match self {
            WindowSpec::Title(t) => Some(t),
            WindowSpec::Full(c) => c.title.as_deref(),
        }
    }

    pub fn config(&self) -> WindowConfig {
        match self {
            WindowSpec::Title(t) => WindowConfig {
                title: Some(t.clone()),
                ..WindowConfig::default()
            },
            WindowSpec::Full(c) => c.clone(),
        }
    }
}

/// `session:` is an untagged string-or-mapping, distinguished by YAML type
/// the same way `app:` and `window:` are: a bare STRING names a declared
/// suite identity (resolved at flow load), a MAPPING is an inline session
/// setup exactly as before this feature. Nothing shipped changes meaning -
/// every existing spec wrote the mapping form, which stays `Inline`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SessionRef {
    /// A bare name resolved against the suite's `identities:` at flow load.
    Named(String),
    /// An inline session setup, the shipped shape.
    Inline(flowproof_trace::format::SessionSetup),
}

impl SessionRef {
    /// The inline session setup, if this ref is already an inline mapping
    /// (or was dereferenced from a named identity). A still-unresolved
    /// `Named` ref returns `None`; load-time dereference turns every `Named`
    /// into `Inline` before record, so record never sees a `Named`.
    pub fn inline(&self) -> Option<&flowproof_trace::format::SessionSetup> {
        match self {
            SessionRef::Inline(setup) => Some(setup),
            SessionRef::Named(_) => None,
        }
    }

    /// The identity name this ref points at, if it is still a bare name.
    pub fn name(&self) -> Option<&str> {
        match self {
            SessionRef::Named(name) => Some(name),
            SessionRef::Inline(_) => None,
        }
    }
}

// These tests live in `tests/unit/spec/app.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/spec/app.rs"]
mod tests;
