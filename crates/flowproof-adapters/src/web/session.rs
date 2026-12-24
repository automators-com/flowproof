//! Starting a driver: a fresh one, or one on a browser kept open by an
//! earlier run, and putting a staged session (cookies and storage) in place
//! before the page runs.

use super::*;

impl WebAppDriver {
    /// A driver on the shared browser (isolated context per flow), or a
    /// private browser when `FLOWPROOF_NO_SHARED_BROWSER=1` or the browser is
    /// headed. Headed ownership prevents the keep-alive window from surviving
    /// after the visible flow window closes.
    pub fn new() -> Result<Self, AdapterError> {
        if let Some(path) = std::env::var_os(crate::kept_browser::ATTACH_ENV) {
            return Self::on_kept_browser(std::path::Path::new(&path), true);
        }
        if let Some(path) = std::env::var_os(crate::kept_browser::LEAVE_OPEN_ENV) {
            return Self::on_kept_browser(std::path::Path::new(&path), false);
        }
        if !should_share_browser(
            headed_requested(),
            std::env::var_os("FLOWPROOF_NO_SHARED_BROWSER").is_some(),
        ) {
            return Ok(Self {
                browser: launch_browser(&[])?,
                context_id: None,
                tab: None,
                staged_session: None,
                seed_script: None,
                console: Default::default(),
                staged_mocks: Vec::new(),
                staged_browser: None,
                dialogs: Default::default(),
                downloads_dir: None,
                claimed_downloads: Default::default(),
                network_inflight: Default::default(),
                ready_document: None,
                observed_collections: Vec::new(),
                kept: false,
                attached: false,
                kept_headed: None,
            });
        }
        let browser = shared_browser()?;
        let context = browser
            .new_context()
            .map_err(|e| AdapterError::Web(format!("creating browser context: {e}")))?;
        let context_id = context.get_id().to_string();
        Ok(Self {
            browser,
            context_id: Some(context_id),
            tab: None,
            staged_session: None,
            seed_script: None,
            console: Default::default(),
            staged_mocks: Vec::new(),
            staged_browser: None,
            dialogs: Default::default(),
            downloads_dir: None,
            claimed_downloads: Default::default(),
            network_inflight: Default::default(),
            ready_document: None,
            observed_collections: Vec::new(),
            kept: false,
            attached: false,
            kept_headed: None,
        })
    }

    /// A driver on a kept browser: a new one recorded in `path`
    /// (`run --leave-open`), or the one `path` already records (`--attach`).
    pub(super) fn on_kept_browser(
        path: &std::path::Path,
        attach: bool,
    ) -> Result<Self, AdapterError> {
        use crate::kept_browser;
        let session = if attach {
            let session = kept_browser::read(path).map_err(AdapterError::Web)?;
            if !session.is_alive() {
                return Err(AdapterError::Web(
                    "the browser an earlier run left open is gone (closed, or the computer \
                     restarted); run the flow from the start"
                        .into(),
                ));
            }
            session
        } else {
            if std::fs::symlink_metadata(path).is_ok() {
                return Err(AdapterError::Web(format!(
                    "{} already records a kept browser; close it first with \
                     `flowproof session close {}`",
                    path.display(),
                    path.display()
                )));
            }
            // Kept and shown are separate choices: `--leave-open` keeps the
            // browser, `FLOWPROOF_HEADED` (the CLI's resolved --headed /
            // --headless) decides whether it has a window.
            let session = kept_browser::spawn(&find_browser()?, !headed_requested())
                .map_err(AdapterError::Web)?;
            if let Err(e) = kept_browser::write(path, &session) {
                kept_browser::discard(&session);
                return Err(AdapterError::Web(e));
            }
            session
        };
        let browser =
            Browser::connect_with_timeout(session.ws_url.clone(), BROWSER_IDLE_TIMEOUT)
                .map_err(|e| AdapterError::Web(format!("connecting to the kept browser: {e}")))?;
        Ok(Self {
            browser,
            context_id: None,
            tab: None,
            staged_session: None,
            seed_script: None,
            console: Default::default(),
            staged_mocks: Vec::new(),
            staged_browser: None,
            dialogs: Default::default(),
            downloads_dir: None,
            claimed_downloads: Default::default(),
            network_inflight: Default::default(),
            ready_document: None,
            observed_collections: Vec::new(),
            kept: true,
            attached: attach,
            kept_headed: Some(!session.headless),
        })
    }

    /// The page an attached run carries on in: the one the earlier run left.
    pub(super) fn kept_page(&self) -> anyhow::Result<Arc<Tab>> {
        // A fresh connection learns the browser's existing pages from its
        // target discovery events, which arrive just after connecting.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let page = self
                .browser
                .get_tabs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|tab| !tab.get_url().starts_with("devtools://"))
                .cloned();
            if let Some(page) = page {
                return Ok(page);
            }
            if Instant::now() > deadline {
                anyhow::bail!("the kept browser has no page open");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Apply staged session state to a fresh tab BEFORE navigation: cookies
    /// via CDP, localStorage via an on-new-document script (Playwright's
    /// addInitScript pattern — it runs before any page script on every
    /// navigation, so the app boots already seeded).
    ///
    /// The script re-runs on EVERY document in the tab (CDP semantics), but
    /// seeding is a one-time fixture, not an invariant: a flow that seeds a
    /// cart, mutates it through the UI, then navigates must KEEP the
    /// mutation. So the registration id comes back to the caller, which
    /// drops the script once the first document has it (see
    /// `drop_seed_script`).
    ///
    /// It used to guard itself with a `sessionStorage` sentinel instead.
    /// That made seeding depend on the PAGE's storage semantics, which do
    /// not hold where it matters: sessionStorage is per ORIGIN, so any
    /// navigation that crosses one (a login host to an app host, or two
    /// `file://` documents, which modern Chrome treats as separate origins)
    /// could not see the sentinel, re-seeded, and silently overwrote the
    /// user's mutation. Removing the script instead is decided entirely on
    /// our side of the boundary, so no page or origin can defeat it.
    pub(super) fn apply_session(
        tab: &Arc<Tab>,
        session: &WebSession,
        url: &str,
    ) -> Result<Option<String>, DriverError> {
        let mut seed_script = None;
        if !session.local_storage.is_empty() {
            let mut source = String::from("try{");
            for (key, value) in &session.local_storage {
                let key = serde_json::to_string(key).unwrap_or_default();
                let value = serde_json::to_string(value).unwrap_or_default();
                source.push_str(&format!("localStorage.setItem({key},{value});"));
            }
            source.push_str("}catch(e){}");
            let added = tab
                .call_method(Page::AddScriptToEvaluateOnNewDocument {
                    source,
                    world_name: None,
                    include_command_line_api: None,
                    run_immediately: None,
                })
                .map_err(|e| web_err("seeding localStorage", e))?;
            seed_script = Some(added.identifier);
        }
        if !session.cookies.is_empty() {
            let cookies = session
                .cookies
                .iter()
                .map(|(name, value, domain)| Network::CookieParam {
                    name: name.clone(),
                    value: value.clone(),
                    // Without an explicit domain the cookie binds to the
                    // launch URL's host.
                    url: domain.is_none().then(|| url.to_string()),
                    domain: domain.clone(),
                    path: None,
                    secure: None,
                    http_only: None,
                    same_site: None,
                    expires: None,
                    priority: None,
                    same_party: None,
                    source_scheme: None,
                    source_port: None,
                    partition_key: None,
                })
                .collect();
            tab.set_cookies(cookies)
                .map_err(|e| web_err("setting session cookies", e))?;
        }
        Ok(seed_script)
    }

    /// Drop the seed script once the first document has run it, so no later
    /// navigation re-seeds over what the flow has since changed. Best
    /// effort: if the removal fails the run is still correct for the common
    /// same-origin case, and failing the flow over a cleanup call would be
    /// worse than the stale registration.
    pub(super) fn drop_seed_script(&mut self) {
        let Some(identifier) = self.seed_script.take() else {
            return;
        };
        if let Ok(tab) = self.tab() {
            let _ = tab.call_method(Page::RemoveScriptToEvaluateOnNewDocument { identifier });
        }
    }
}
