//! Unit tests for `src/web/browser.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::{SharedBrowserGuard, GUARD_COUNT};
use std::cell::RefCell;
use std::sync::atomic::Ordering;

use flowproof_driver::DriverError;

struct VisibleWindowProbe {
    calls: RefCell<Vec<&'static str>>,
}

impl super::HeadedTabWindow for VisibleWindowProbe {
    fn maximize(&self) -> Result<(), DriverError> {
        self.calls.borrow_mut().push("maximize");
        Ok(())
    }

    fn foreground(&self) -> Result<(), DriverError> {
        self.calls.borrow_mut().push("foreground");
        Ok(())
    }
}

#[test]
fn visible_flow_window_is_foregrounded_at_launch() {
    let headed = VisibleWindowProbe {
        calls: RefCell::new(Vec::new()),
    };
    super::present_headed_window(&headed, true).expect("present visible window");
    assert_eq!(*headed.calls.borrow(), ["maximize", "foreground"]);

    let headless = VisibleWindowProbe {
        calls: RefCell::new(Vec::new()),
    };
    super::present_headed_window(&headless, false).expect("headless is a no-op");
    assert!(headless.calls.borrow().is_empty());
}

/// The wiring, without starting a browser: `headed` must reach
/// `LaunchOptions.headless` inverted. Asserting on the built options rather
/// than on the boolean that produced them is the point — the previous code
/// passed a literal `true`, and a test of the literal would have proven
/// nothing.
#[test]
fn headed_flips_the_headless_launch_option() {
    let no_args: Vec<std::ffi::OsString> = Vec::new();
    let chrome = || std::path::PathBuf::from("/opt/chrome");

    let headless = super::launch_options_for(&no_args, false, chrome()).expect("options build");
    assert!(headless.headless, "default must stay headless");
    assert_eq!(
        headless.path,
        Some(chrome()),
        "the found browser is the one launched"
    );

    let headed = super::launch_options_for(&no_args, true, chrome()).expect("options build");
    assert!(!headed.headless, "FLOWPROOF_HEADED must show the window");
}

/// The order the browser is chosen in, and what a person reads when there
/// is none. The message must start with `NO_BROWSER`: the CLI and the
/// desktop app recognise the failure by those words alone.
#[test]
fn a_browser_is_chosen_from_chrome_then_the_defaults_then_the_extras() {
    use std::path::{Path, PathBuf};
    let found = |p: &Path| p == Path::new("/set/chrome") || p == Path::new("/extra/brave");
    let default_finds = || -> Result<PathBuf, String> { Ok(PathBuf::from("/default/chrome")) };
    let default_misses =
        || -> Result<PathBuf, String> { Err("Could not auto detect a chrome executable".into()) };
    let extras = [
        PathBuf::from("/extra/missing"),
        PathBuf::from("/extra/brave"),
    ];

    let chosen = super::pick_browser(Some("/set/chrome".into()), default_finds, &extras, found);
    assert_eq!(chosen.expect("CHROME"), PathBuf::from("/set/chrome"));

    // An empty CHROME is unset, not a path.
    let chosen = super::pick_browser(Some("".into()), default_finds, &extras, found);
    assert_eq!(chosen.expect("default"), PathBuf::from("/default/chrome"));

    // headless_chrome's own lookup still comes first, so nobody's browser
    // changes when a second one is installed.
    let chosen = super::pick_browser(None, default_finds, &extras, found);
    assert_eq!(chosen.expect("default"), PathBuf::from("/default/chrome"));

    let chosen = super::pick_browser(None, default_misses, &extras, found);
    assert_eq!(chosen.expect("extra"), PathBuf::from("/extra/brave"));

    let none = super::pick_browser(None, default_misses, &extras[..1], found)
        .expect_err("nothing installed")
        .to_string();
    assert!(none.starts_with(crate::NO_BROWSER), "{none}");
    assert!(none.contains("set CHROME"), "names the way out: {none}");

    // A CHROME pointing nowhere is the person's choice gone wrong: say so
    // rather than quietly launching some other browser.
    let wrong = super::pick_browser(Some("/gone/chrome".into()), default_finds, &extras, found)
        .expect_err("CHROME names nothing")
        .to_string();
    assert!(wrong.starts_with(crate::NO_BROWSER), "{wrong}");
    assert!(
        wrong.contains("/gone/chrome"),
        "names the path it tried: {wrong}"
    );
}

/// The per-user installs are the point: Chrome and Edge installed without
/// admin rights land there, and headless_chrome does not look.
#[test]
fn extra_candidates_cover_per_user_installs_and_brave() {
    use std::ffi::OsString;
    let env = |key: &str| -> Option<OsString> {
        match key {
            "HOME" => Some("/Users/ana".into()),
            "LOCALAPPDATA" => Some("C:\\Users\\ana\\AppData\\Local".into()),
            "PATH" => Some("/usr/bin".into()),
            _ => None,
        }
    };
    let shown = |os: &str| -> Vec<String> {
        super::extra_browser_candidates(os, env)
            .iter()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect()
    };

    let mac = shown("macos");
    assert!(mac.contains(
        &"/Users/ana/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".to_string()
    ));
    assert!(
        mac.contains(&"/Applications/Brave Browser.app/Contents/MacOS/Brave Browser".to_string())
    );

    let windows = shown("windows");
    assert!(windows
        .contains(&"C:/Users/ana/AppData/Local/Google/Chrome/Application/chrome.exe".to_string()));
    assert!(
        windows.iter().all(|p| p.starts_with("C:/Users/ana")),
        "an unset ProgramFiles adds nothing: {windows:?}"
    );

    assert_eq!(shown("linux"), ["/usr/bin/brave-browser", "/usr/bin/brave"]);
}

/// A visible shared browser leaks its keep-alive window into the user's
/// desktop after the flow tab closes. Headless suites retain reuse; either
/// explicit opt-out or headed mode must select one privately-owned process.
#[test]
fn headed_runs_never_use_the_shared_keep_alive_browser() {
    assert!(super::should_share_browser(false, false));
    assert!(!super::should_share_browser(true, false));
    assert!(!super::should_share_browser(false, true));
    assert!(!super::should_share_browser(true, true));
}

/// The headed launch failure must name the display, and must not invent one
/// when headless fails for an unrelated reason.
///
/// The message quoted here is the one actually observed on a display-less
/// host, not a plausible-looking stand-in.
#[test]
fn a_headed_launch_failure_explains_the_missing_display() {
    let real = "There are no available ports between 8000 and 9000 for debugging";

    let headed = super::launch_failure_message(real, true);
    assert!(
        headed.contains(real),
        "the underlying error is still the truth"
    );
    assert!(
        headed.contains("FLOWPROOF_HEADED") && headed.contains("--keep-open"),
        "must name both ways a visible browser can be requested: {headed}"
    );
    assert!(
        headed.contains("desktop session"),
        "must name the actual cause, not just the symptom: {headed}"
    );

    // Headless failures are a different problem and must not be explained
    // away as a display that was never asked for.
    let headless = super::launch_failure_message(real, false);
    assert!(headless.contains(real));
    assert!(
        !headless.contains("FLOWPROOF_HEADED"),
        "headless failures must not blame a variable nobody set: {headless}"
    );
}

/// The variable's NAME, which the option test above cannot cover: a typo in
/// `headed_requested` would leave the feature silently unreachable while
/// every other test still passed.
///
/// Safe to mutate the environment here because no other test in this
/// workspace reads `FLOWPROOF_HEADED`; the value is restored either way.
#[test]
fn visibility_and_keep_open_env_vars_are_wired() {
    let restore = std::env::var_os("FLOWPROOF_HEADED");
    let restore_keep = std::env::var_os("FLOWPROOF_KEEP_BROWSER_OPEN");
    std::env::remove_var("FLOWPROOF_HEADED");
    std::env::remove_var("FLOWPROOF_KEEP_BROWSER_OPEN");
    assert!(!super::headed_requested(), "unset must mean headless");

    // Deliberately "0": a variable someone bothered to set is one they
    // meant, and presence-based matches FLOWPROOF_NO_SHARED_BROWSER.
    std::env::set_var("FLOWPROOF_HEADED", "0");
    assert!(super::headed_requested(), "any value must mean headed");

    std::env::remove_var("FLOWPROOF_HEADED");
    std::env::set_var("FLOWPROOF_KEEP_BROWSER_OPEN", "0");
    assert!(
        super::headed_requested(),
        "keeping a browser open must also make it visible"
    );
    assert!(super::keep_browser_open_requested());

    match restore {
        Some(v) => std::env::set_var("FLOWPROOF_HEADED", v),
        None => std::env::remove_var("FLOWPROOF_HEADED"),
    }
    match restore_keep {
        Some(v) => std::env::set_var("FLOWPROOF_KEEP_BROWSER_OPEN", v),
        None => std::env::remove_var("FLOWPROOF_KEEP_BROWSER_OPEN"),
    }
}

#[test]
fn keep_open_waits_until_the_flow_window_closes() {
    let mut observations = vec![false, true, true];
    let mut pauses = 0;
    super::wait_until_closed(
        || observations.pop().expect("one observation per check"),
        || pauses += 1,
    );
    assert_eq!(pauses, 2, "one pause for each still-open observation");
    assert!(
        observations.is_empty(),
        "the closed observation was consumed"
    );
}

/// The race this reference count exists to prevent, reproduced live the
/// first time `SharedBrowserGuard` existed without it: two concurrent
/// `cargo test` threads share the one process-global browser
/// (`network_idle_e2e`'s two tests, run together - one guard's
/// unconditional drop killed the shared browser mid-launch on the
/// other, "Unable to make method calls because underlying connection is
/// closed"). A held sibling guard must keep the count above zero, so a
/// guard going out of scope while another is still alive must NOT be
/// the one that triggers a shutdown.
#[test]
fn a_held_sibling_guard_keeps_the_count_above_zero() {
    let before = GUARD_COUNT.load(Ordering::SeqCst);
    let first = SharedBrowserGuard::new();
    assert_eq!(GUARD_COUNT.load(Ordering::SeqCst), before + 1);
    {
        let _second = SharedBrowserGuard::new();
        assert_eq!(
            GUARD_COUNT.load(Ordering::SeqCst),
            before + 2,
            "two live guards must both be counted"
        );
    }
    // The second guard is gone, but `first` is still held - the count
    // must reflect exactly that, not have raced to zero.
    assert_eq!(
        GUARD_COUNT.load(Ordering::SeqCst),
        before + 1,
        "one guard still alive must leave the count above zero"
    );
    drop(first);
    assert_eq!(
        GUARD_COUNT.load(Ordering::SeqCst),
        before,
        "the last guard dropping must return the count to its starting point"
    );
}

#[test]
fn private_browser_reuses_startup_tab_without_replacing_a_loaded_page() {
    if std::env::var("FLOWPROOF_E2E").as_deref() != Ok("1") {
        eprintln!("set FLOWPROOF_E2E=1 to run the real browser check");
        return;
    }
    let browser = super::Browser::new(
        super::launch_options_for(&[], true, super::find_browser().expect("a browser"))
            .expect("valid launch options"),
    )
    .expect("browser starts");
    let first = super::private_flow_tab(&browser).expect("flow tab opens");
    assert_eq!(
        browser
            .get_tabs()
            .lock()
            .expect("tab registry is available")
            .len(),
        1
    );
    first
        .navigate_to("data:text/html,<title>Demo</title>Ready")
        .expect("demo page loads");
    first.wait_until_navigated().expect("demo page loads");
    let second = super::private_flow_tab(&browser).expect("flow tab opens");
    assert_ne!(first.get_target_id(), second.get_target_id());
    assert!(first.get_url().starts_with("data:text/html,"));
    assert_eq!(
        browser
            .get_tabs()
            .lock()
            .expect("tab registry is available")
            .len(),
        2
    );
}
