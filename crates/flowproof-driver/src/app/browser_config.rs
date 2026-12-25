//! What is staged before launch: session, login and browser settings.

/// Pre-launch session state with RESOLVED values (secret references are
/// resolved by the caller before staging — the driver never sees `${VAR}`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebSession {
    /// `(name, value, domain)` — domain None derives from the launch URL.
    pub cookies: Vec<(String, String, Option<String>)>,
    /// Seeded into localStorage before any page script runs.
    pub local_storage: Vec<(String, String)>,
}

/// Login credentials for a surface that authenticates at launch, with
/// RESOLVED values — `${VAR}` references are resolved by the caller before
/// staging, exactly as for [`WebSession`], so resolution happens fresh on
/// record and on every replay and the driver never sees a reference.
///
/// SAP GUI today; `client` and `language` are that login screen's other two
/// fields. Staged state rather than a launch argument because credentials
/// are per-FLOW: the environment pair every SAP flow has always read is
/// process-global, so a test case spanning two users could not name its
/// second one.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct LoginCredentials {
    pub user: String,
    pub password: String,
    pub client: Option<String>,
    pub language: Option<String>,
}

/// Never print the password, not even through `{:?}`: resolving late is
/// pointless if a Debug rendering puts the value in a log line.
impl std::fmt::Debug for LoginCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginCredentials")
            .field("user", &self.user)
            .field("password", &"<redacted>")
            .field("client", &self.client)
            .field("language", &self.language)
            .finish()
    }
}

/// Fully-resolved browser launch/emulation config for the web driver:
/// the driver-side mirror of the trace's `BrowserSetup`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WebBrowserConfig {
    /// `(width, height, device_scale_factor, mobile, touch)`.
    pub viewport: Option<WebViewport>,
    pub user_agent: Option<String>,
    /// Extra Chrome flags — forces a private (non-shared) browser, since
    /// flags only apply at process start.
    pub args: Vec<String>,
    /// A pinned clock, applied before navigation (GAP-P).
    pub clock: Option<WebClock>,
    pub random: Option<WebRandom>,
    /// Where downloaded files land, applied at launch via CDP so
    /// `wait_for_download` has a fixed, known place to look. `None` = the
    /// driver creates its own per-launch temp directory — deterministic
    /// enough for `wait_for_download` (which never needs the path spelled
    /// out, only that nothing else writes there), without forcing every
    /// flow that downloads something to name a directory up front.
    pub downloads_dir: Option<std::path::PathBuf>,
    /// Reject cookie-consent dialogs from known consent managers whenever
    /// they appear (`browser: consent: reject`, the trace's record).
    pub reject_consent: bool,
}

/// A pinned browser clock: the literal instant the page reads as "now" and
/// an optional timezone. Applied identically at record and replay.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WebClock {
    pub at: String,
    pub timezone: Option<String>,
}

/// A pinned `Math.random`, the clock's sibling. `seed` is a literal, never
/// a `${VAR}`: a seed resolved from the environment would make the same
/// trace mean different things on different machines, which is the exact
/// drift pinning exists to remove.
#[derive(Debug, Clone, PartialEq)]
pub struct WebRandom {
    pub seed: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebViewport {
    pub width: u32,
    pub height: u32,
    pub device_scale_factor: f64,
    pub mobile: bool,
    pub touch: bool,
}

impl WebBrowserConfig {
    /// Build from the trace-format setup parts, applying the defaults ONCE
    /// for record AND replay: device scale 1.0, desktop, no touch.
    /// `viewport` is `(width, height, device_scale_factor, mobile, touch)`.
    #[allow(clippy::type_complexity)]
    #[allow(clippy::too_many_arguments)]
    pub fn from_setup_parts(
        viewport: Option<(u32, u32, Option<f64>, Option<bool>, Option<bool>)>,
        user_agent: Option<&str>,
        args: &[String],
        clock: Option<WebClock>,
        random: Option<WebRandom>,
        downloads_dir: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            viewport: viewport.map(|(width, height, dsf, mobile, touch)| WebViewport {
                width,
                height,
                device_scale_factor: dsf.unwrap_or(1.0),
                mobile: mobile.unwrap_or(false),
                touch: touch.unwrap_or(false),
            }),
            user_agent: user_agent.map(str::to_string),
            random,
            args: args.to_vec(),
            clock,
            downloads_dir,
            reject_consent: false,
        }
    }
}

/// One fully-resolved network mock the web driver serves in place of a
/// live response: match by URL substring (+ optional uppercase method),
/// answer with the canned status/content-type/body bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebMock {
    pub url_contains: String,
    pub method: Option<String>,
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl WebMock {
    /// Build from the trace-format rule parts, applying the body
    /// conventions once for record AND replay: a JSON string body is
    /// served verbatim (`text/plain` default), any other JSON serializes
    /// (`application/json` default); an explicit content type overrides.
    pub fn from_rule_parts(
        url_contains: &str,
        method: Option<&str>,
        status: u16,
        content_type: Option<&str>,
        body: Option<&serde_json::Value>,
    ) -> Self {
        let (default_ct, bytes) = match body {
            None => ("text/plain", Vec::new()),
            Some(serde_json::Value::String(s)) => ("text/plain", s.clone().into_bytes()),
            Some(other) => (
                "application/json",
                serde_json::to_vec(other).unwrap_or_default(),
            ),
        };
        Self {
            url_contains: url_contains.to_string(),
            method: method.map(|m| m.to_ascii_uppercase()),
            status,
            content_type: content_type.unwrap_or(default_ct).to_string(),
            body: bytes,
        }
    }
}

/// Failure-time diagnostics a driver can capture. All fields best-effort.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugBundle {
    /// Full serialized DOM (web) or equivalent structural dump.
    pub dom_html: Option<String>,
    /// Recent console/log lines, oldest first (bounded ring buffer).
    pub console: Vec<String>,
}

// These tests live in `tests/unit/app/browser_config.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/app/browser_config.rs"]
mod tests;
