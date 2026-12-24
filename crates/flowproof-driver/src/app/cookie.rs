//! Cookie facts and the verdict on one of them.

/// Drives a single application window through UIA.
/// The security-relevant facts about one cookie. Deliberately NO value: a
/// session cookie's value is a credential, and a fact that cannot be
/// compared cannot leak into a trace or a failure message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieFacts {
    pub http_only: bool,
    pub secure: bool,
    /// Has an explicit expiry, so it outlives the browser session.
    pub persistent: bool,
}

/// What a cookie probe learned. `Absent` carries the NAMES present on the
/// page, which is the debugging affordance a failure needs - names only,
/// never values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CookieProbe {
    Found(CookieFacts),
    Absent { present: Vec<String> },
}

/// Judge one cookie fact. Shared by record and replay so the two phases
/// cannot disagree, and value-free by construction: the probe carries no
/// value to compare or print.
///
/// Returns `Ok(())`, or the reason it failed. `present` names are the
/// debugging affordance for a missing cookie - names only.
pub fn cookie_verdict(name: &str, fact: &str, probe: &CookieProbe) -> Result<(), String> {
    let facts = match probe {
        CookieProbe::Found(facts) => facts,
        CookieProbe::Absent { present } => {
            let seen = if present.is_empty() {
                "no cookies are set on this page".to_string()
            } else {
                format!("cookies present: {}", present.join(", "))
            };
            return Err(format!("cookie '{name}' was never set ({seen})"));
        }
    };
    let (held, label) = match fact {
        "exists" => (true, "present"),
        "http_only" => (facts.http_only, "httpOnly"),
        "secure" => (facts.secure, "secure"),
        "persistent" => (facts.persistent, "persistent"),
        other => return Err(format!("unknown cookie fact '{other}'")),
    };
    if held {
        Ok(())
    } else {
        Err(format!("cookie '{name}' is set, but not {label}"))
    }
}

/// `is secure` can pass without certifying anything: browsers exempt
/// localhost from the secure requirement, so a cookie can carry the flag
/// over plain http and prove nothing about production. The step still
/// passes - teams do run TLS-terminated staging - but the run says so.
pub fn secure_over_http_warning(fact: &str, url: &str) -> Option<String> {
    if fact != "secure" || url.starts_with("https://") {
        return None;
    }
    Some(format!(
        "warning: `is secure` passed over {}, not https - browsers exempt localhost from the \
         secure requirement, so this run does not certify production behaviour",
        url.split('/').take(3).collect::<Vec<_>>().join("/")
    ))
}

// These tests live in `tests/unit/app/cookie.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/app/cookie.rs"]
mod tests;
