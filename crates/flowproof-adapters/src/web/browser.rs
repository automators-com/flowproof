//! The browser process itself: finding the Chromium binary, launching it,
//! the one browser a suite shares and its shutdown, the visible window of a
//! headed run, and killing a browser that will not close.

use super::*;

/// How long the CDP transport may sit without a BROWSER-level event before
/// headless_chrome reaps its listener thread. Its default is 30 seconds,
/// which is a live grenade for real test flows:
///
/// 1. a flow spends 30+ seconds doing page-level work (typing, polling an
///    auto-waiting assertion) without producing a single browser-level
///    event, so the listener thread times out and exits;
/// 2. the next navigation fires `TargetInfoChanged` - a browser-level
///    event - and the transport cannot deliver it to the receiver that
///    just went away;
/// 3. it treats that undeliverable event as fatal, shuts the whole message
///    loop down, and every later call fails with "Unable to make method
///    calls because underlying connection is closed", permanently.
///
/// That is the entire mechanism behind the round-3 field blocker: EVERY
/// flow that logged in recorded fine and then failed to replay, because
/// the login redirect is exactly a post-idle navigation. Silence is not
/// evidence of a dead browser - a browser that actually dies closes the
/// socket, which surfaces immediately and through a different path.
///
/// Choosing the value is a genuine trade-off, because headless_chrome
/// OVERLOADS this one knob across three jobs with opposite needs:
///
/// - `Browser`'s event-listener reap and the transport's idle reap want it
///   LONG (that is the bug above);
/// - `Transport::call_method` uses it as the bound on waiting for a call's
///   RESPONSE, which wants it SHORT: a response that never arrives blocks
///   for exactly this long. Setting it to "effectively never" turned a
///   failing CI job into one that hung for over three hours.
///
/// So: comfortably longer than any real gap between browser-level events
/// (the field flows idled 30-90 s; `Wait until` defaults to a 60 s bound),
/// and short enough that a lost response fails visibly instead of hanging.
/// A flow that deliberately waits longer than this in one step without
/// touching the browser is the case to revisit if it ever shows up.
pub(super) const BROWSER_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// Show the browser window instead of running headless.
///
/// An environment variable rather than a spec field, deliberately. Watching a
/// browser drive is a property of the *run you are supervising*, not of the
/// flow: recording is the one human-in-the-loop step, and a committed
/// `headed: true` would follow the flow into CI, where there is no one to
/// watch and no display to watch on.
///
/// Presence-based, matching `FLOWPROOF_NO_SHARED_BROWSER` — `FLOWPROOF_HEADED=0`
/// still means headed, because a variable someone bothered to set is a
/// variable they meant.
///
/// **Headed and headless windows differ in size.** Headed Chromium sizes its
/// window from the desktop; headless uses a small fixed default. A single-
/// surface web flow that pins no `browser.viewport` records the size its page
/// had, and replay emulates it, so both lay the page out the same way.
pub(super) fn headed_requested() -> bool {
    std::env::var_os("FLOWPROOF_HEADED").is_some() || keep_browser_open_requested()
}

/// Keep a privately-owned visible browser available for inspection after its
/// flow completes. Presence implies headed mode; a headless window cannot be
/// inspected. The CLI exposes this as `--keep-open`.
pub(super) fn keep_browser_open_requested() -> bool {
    std::env::var_os("FLOWPROOF_KEEP_BROWSER_OPEN").is_some()
}

/// Headed runs are deliberately private. A shared browser isolates each flow
/// in an incognito context, which Chromium presents as a second window. When
/// the flow tab closes, the original window (including the keep-alive tab)
/// becomes visible again and looks like a leaked browser. A visible run is for
/// a person to watch, so cold-start reuse is worth less than owning one window
/// whose lifetime exactly matches the flow.
pub(super) fn should_share_browser(headed: bool, no_shared: bool) -> bool {
    !headed && !no_shared
}

/// The small visible-window surface used at launch. Keeping it behind a trait
/// makes the important ordering testable without starting Chromium: maximize
/// first, then activate the flow tab before the app begins navigating.
pub(super) trait HeadedTabWindow {
    fn maximize(&self) -> Result<(), DriverError>;
    fn foreground(&self) -> Result<(), DriverError>;
}

impl HeadedTabWindow for Tab {
    fn maximize(&self) -> Result<(), DriverError> {
        self.set_bounds(Bounds::Maximized)
            .map(|_| ())
            .map_err(|e| web_err("maximizing headed browser window", e))
    }

    fn foreground(&self) -> Result<(), DriverError> {
        // Target.activate selects the new flow target; Page.bringToFront asks
        // Chromium to activate the native window as well as its tab.
        self.activate()
            .map_err(|e| web_err("activating headed browser tab", e))?;
        self.bring_to_front()
            .map(|_| ())
            .map_err(|e| web_err("bringing headed browser window to the foreground", e))
    }
}

pub(super) fn present_headed_window(
    window: &impl HeadedTabWindow,
    headed: bool,
) -> Result<(), DriverError> {
    if headed {
        window.maximize()?;
        window.foreground()?;
    }
    Ok(())
}

/// What a person reads when no browser is found: which browsers work, and the
/// two ways to give flowproof one.
pub(super) const NO_BROWSER_HELP: &str =
    "web flows run in Google Chrome, Microsoft Edge, Chromium or \
     Brave, and none is installed where flowproof looks. Install one, or set CHROME to the \
     path of one.";

/// The browser to launch. `CHROME` wins when set, and a `CHROME` naming a file
/// that is not there is an error rather than a quiet fall-back to whatever
/// else is installed: the person asked for that browser. Otherwise the places
/// headless_chrome looks, first and unchanged, so nobody's browser changes
/// under them; then the Chromium browsers it misses.
pub(super) fn find_browser() -> Result<std::path::PathBuf, AdapterError> {
    pick_browser(
        std::env::var_os("CHROME"),
        headless_chrome::browser::default_executable,
        &extra_browser_candidates(std::env::consts::OS, std::env::var_os),
        |path| path.is_file(),
    )
}

/// [`find_browser`] with the environment, the default lookup and the
/// filesystem passed in, so every branch is testable on any host.
pub(super) fn pick_browser(
    chrome: Option<std::ffi::OsString>,
    default: impl FnOnce() -> Result<std::path::PathBuf, String>,
    extra: &[std::path::PathBuf],
    exists: impl Fn(&std::path::Path) -> bool,
) -> Result<std::path::PathBuf, AdapterError> {
    if let Some(chrome) = chrome.filter(|c| !c.is_empty()) {
        let path = std::path::PathBuf::from(chrome);
        if exists(&path) {
            return Ok(path);
        }
        return Err(AdapterError::NoBrowser(format!(
            "CHROME is set to {}, and there is no browser there. Point it at a Chrome, \
             Edge, Chromium or Brave executable, or unset it to let flowproof look.",
            path.display()
        )));
    }
    if let Ok(path) = default() {
        return Ok(path);
    }
    extra
        .iter()
        .find(|path| exists(path))
        .cloned()
        .ok_or_else(|| AdapterError::NoBrowser(NO_BROWSER_HELP.into()))
}

/// Chromium browsers headless_chrome does not look for: per-user installs of
/// Chrome, Edge and Chromium (where they land without admin rights) and Brave.
/// Other Chromium browsers stay out until one is seen driving a flow.
pub(super) fn extra_browser_candidates(
    os: &str,
    env: impl Fn(&'static str) -> Option<std::ffi::OsString>,
) -> Vec<std::path::PathBuf> {
    let dir = |key: &'static str| {
        env(key)
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    };
    let mut candidates = Vec::new();
    match os {
        "macos" => {
            // The app bundle and its executable share a name for all four.
            let apps = [
                "Google Chrome",
                "Microsoft Edge",
                "Chromium",
                "Brave Browser",
            ];
            let user_apps = dir("HOME").map(|home| home.join("Applications"));
            for root in user_apps
                .into_iter()
                .chain([std::path::PathBuf::from("/Applications")])
            {
                for app in apps {
                    candidates.push(root.join(format!("{app}.app/Contents/MacOS/{app}")));
                }
            }
        }
        "windows" => {
            let chrome = ["Google", "Chrome", "Application", "chrome.exe"];
            let edge = ["Microsoft", "Edge", "Application", "msedge.exe"];
            let brave = ["BraveSoftware", "Brave-Browser", "Application", "brave.exe"];
            let installs: [(&str, &[[&str; 4]]); 3] = [
                ("LOCALAPPDATA", &[chrome, edge, brave]),
                ("ProgramFiles", &[chrome, edge, brave]),
                ("ProgramFiles(x86)", &[chrome, brave]),
            ];
            for (key, browsers) in installs {
                let Some(root) = dir(key) else { continue };
                for parts in browsers {
                    candidates.push(
                        parts
                            .iter()
                            .fold(root.clone(), |path, part| path.join(part)),
                    );
                }
            }
        }
        _ => {
            if let Some(path) = env("PATH") {
                for bin in std::env::split_paths(&path) {
                    for name in ["brave-browser", "brave"] {
                        candidates.push(bin.join(name));
                    }
                }
            }
        }
    }
    candidates
}

/// Build the launch options, split out from [`launch_browser`] so the headless
/// decision is testable without starting a browser.
pub(super) fn launch_options_for(
    os_args: &[std::ffi::OsString],
    headed: bool,
    path: std::path::PathBuf,
) -> Result<LaunchOptions<'_>, AdapterError> {
    let mut options = LaunchOptions::default_builder();
    options.headless(!headed).sandbox(false);
    options.idle_browser_timeout(BROWSER_IDLE_TIMEOUT);
    options.args(os_args.iter().map(AsRef::as_ref).collect());
    options.path(Some(path));
    options
        .build()
        .map_err(|e| AdapterError::Web(format!("building launch options: {e}")))
}

/// Explain a launch failure that only happens because the window was asked for.
///
/// Measured, not guessed: with `FLOWPROOF_HEADED=1` and no `DISPLAY`, Chromium
/// exits during startup, and the launcher — which is meanwhile scanning for the
/// DevTools port Chromium never opens — reports
/// `There are no available ports between 8000 and 9000 for debugging` after
/// several minutes. Nothing in that sentence mentions a display, so the obvious
/// reading is a port conflict, and the obvious fix is to go hunting for one.
///
/// This is the defect class `CHARTER.md` Milestone 1 names: a real upstream
/// failure presenting as a flowproof problem. The underlying error is kept —
/// it is still the truth — with the cause that actually explains it appended.
pub(super) fn launch_failure_message(err: &str, headed: bool) -> String {
    if !headed {
        return format!("launching browser: {err}");
    }
    format!(
        "launching browser: {err}\n\
         note: Chromium was asked for a VISIBLE window by FLOWPROOF_HEADED or --keep-open. \
         A host with no desktop session (SSH, a container, a CI runner) cannot give it \
         one, and Chromium exits during startup — which surfaces as a port or timeout \
         error rather than as a missing display. Unset FLOWPROOF_HEADED to run headless."
    )
}

pub(super) fn wait_until_closed(mut is_open: impl FnMut() -> bool, mut pause: impl FnMut()) {
    while is_open() {
        pause();
    }
}

/// Launch a fresh Chromium (`CHROME` env var overrides the binary), optionally
/// with extra command-line flags. Headless unless `FLOWPROOF_HEADED` is set.
pub(crate) fn launch_browser(extra_args: &[String]) -> Result<Browser, AdapterError> {
    let headed = headed_requested();
    let os_args: Vec<std::ffi::OsString> = extra_args.iter().map(Into::into).collect();
    let options = launch_options_for(&os_args, headed, find_browser()?)?;
    Browser::new(options)
        .map_err(|e| AdapterError::Web(launch_failure_message(&e.to_string(), headed)))
}

/// Reuse Chromium's startup page in a privately owned browser. Never use
/// this for shared contexts: each flow there must keep its isolated storage.
pub(crate) fn private_flow_tab(browser: &Browser) -> anyhow::Result<Arc<Tab>> {
    // This API is deprecated in favor of new_tab(), but waiting for and reusing
    // the startup target is intentional: new_tab() leaves an extra visible tab.
    #[allow(deprecated)]
    let initial = browser.wait_for_initial_tab()?;
    match initial.get_url().as_str() {
        "about:blank" | "chrome://newtab/" | "chrome://new-tab-page/" => Ok(initial),
        _ => browser.new_tab(),
    }
}

/// A private per-launch downloads directory when the flow didn't pin one via
/// `browser.downloads_dir`. Unique per launch (pid + a monotonic counter) so
/// two flows sharing the same shared-browser process never race over the
/// same directory.
pub(super) fn fresh_downloads_dir() -> std::path::PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("flowproof-downloads-{}-{n}", std::process::id()))
}

/// Hold a keep-alive blank tab forever: headless Chrome exits when its LAST
/// target closes, so as flows open and close their own tabs this one keeps
/// the process — and its warm connection — alive (Playwright keeps the
/// browser independent of pages the same way).
pub(super) type SharedCell = Mutex<Option<(Browser, Arc<Tab>)>>;

pub(super) static SHARED: OnceLock<SharedCell> = OnceLock::new();

/// One Chromium process for the whole run, reused across flows. Each flow
/// gets an isolated incognito CONTEXT (its own cookies/cache), so reuse is
/// invisible to specs but the ~seconds-long cold start is paid ONCE per
/// suite instead of once per flow. `Browser` is a cloneable Arc handle;
/// holding one in the static keeps the process alive until the test binary
/// exits. Opt out with `FLOWPROOF_NO_SHARED_BROWSER=1`.
pub(super) fn shared_browser() -> Result<Browser, AdapterError> {
    let cell = SHARED.get_or_init(|| Mutex::new(None));
    let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
    // Reuse only while the process is actually alive: a cheap CDP round
    // trip proves the transport. If Chrome exited (or the socket died),
    // relaunch transparently — the caller never sees a dead handle.
    if let Some((browser, _keepalive)) = guard.as_ref() {
        if browser.get_version().is_ok() {
            return Ok(browser.clone());
        }
    }
    let browser = launch_browser(&[])?;
    let keepalive = browser
        .new_tab()
        .map_err(|e| AdapterError::Web(format!("opening keep-alive tab: {e}")))?;
    *guard = Some((browser.clone(), keepalive));
    Ok(browser)
}

/// Terminate the shared browser's OS process, if `shared_browser` ever
/// launched one in this process. Call exactly once, right before the whole
/// `flowproof` CLI process exits (see `flowproof-cli`'s `run_cli`).
///
/// `shared_browser`'s own doc comment says holding a `Browser` in the
/// static "keeps the process alive until the test binary exits" - that is
/// only half true. A child process is not killed automatically when its
/// parent exits on macOS or Linux; it is reparented to init and keeps
/// running as an orphan. And even if it were, the underlying
/// `headless_chrome` fork's own `Drop` only asks Chrome to close itself
/// gracefully over CDP and silently ignores failure - it never force-kills
/// the process. Combined with a `static` never running its destructor on
/// a normal process exit, `shared_browser` alone gave zero cleanup
/// attempts, graceful or otherwise: every invocation that used it leaked a
/// full Chrome process tree and its temp profile directory. This closes
/// that gap with an explicit, unconditional kill by PID.
pub fn shutdown_shared_browser() {
    let Some(cell) = SHARED.get() else {
        return;
    };
    let taken = cell.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some((browser, keepalive)) = taken else {
        return;
    };
    let pid = browser.get_process_id();
    // Give the graceful path its normal chance first - closes tabs/cache
    // cleanly when Chrome is responsive - then force-kill regardless of
    // whether it worked, since silent failure is exactly the bug this
    // function exists to cover.
    drop(keepalive);
    drop(browser);
    if let Some(pid) = pid {
        force_kill_pid(pid);
    }
}

/// Reference count of live `SharedBrowserGuard`s. `cargo test` runs `#[test]`
/// functions concurrently by default, and the shared browser is one
/// process-global static (see `shared_browser`) - a guard in test A that
/// unconditionally killed it on drop would race test B, still mid-launch on
/// the very same browser, and that race is not hypothetical: it reproduced
/// live the first time this existed (network_idle_e2e's two tests, run
/// together, one killing the shared browser out from under the other -
/// "Unable to make method calls because underlying connection is closed").
/// Only the LAST guard to drop may actually shut anything down.
pub(super) static GUARD_COUNT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Hold one of these (via [`SharedBrowserGuard::new`]) for the lifetime of
/// anything that might launch the shared browser. The last one dropped
/// calls `shutdown_shared_browser` for you - including on an early return
/// or a panic, unlike a plain call at the end of a function body.
/// `flowproof-cli::run_cli` holds one for the whole CLI process (where
/// there is only ever one); any test that constructs a `WebAppDriver` on
/// the shared path (the default - see `should_share_browser`) should hold
/// one too, or it leaks a full Chrome process tree exactly like the CLI
/// used to before this existed. Concurrent tests each holding their own
/// guard are safe BECAUSE of the reference count above: the browser
/// outlives every guard still alive, not just the one that happens to drop
/// first.
#[must_use = "holds the shared browser's cleanup for as long as this value lives - binding it to `_` is correct (that is what runs the guard for the rest of the scope); dropping it immediately with `drop(SharedBrowserGuard::new())` defeats the point"]
pub struct SharedBrowserGuard(());

impl SharedBrowserGuard {
    pub fn new() -> Self {
        GUARD_COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(())
    }
}

impl Default for SharedBrowserGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SharedBrowserGuard {
    fn drop(&mut self) {
        if GUARD_COUNT.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            shutdown_shared_browser();
        }
    }
}

/// Send an unconditional, immediate kill to a process by OS PID. Best
/// effort: a PID that is already gone is not an error, and there is
/// nothing useful to do with one that resists a kill signal/call.
pub(super) fn force_kill_pid(pid: u32) {
    // Both this process's stdout/stderr are inherited by default, and the
    // common case here is a PID that is already gone (the graceful CDP
    // close above usually worked) - `kill`/`taskkill` printing "No such
    // process" to OUR stderr on every routine success was real noise,
    // observed leaking into flowproof's own error reports when this ran
    // from inside a record/run invocation. Discard both explicitly.
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

// These tests live in `tests/unit/web/browser.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/web/browser.rs"]
mod tests;
