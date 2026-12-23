//! The browsers a web flow can run in besides the shared one: a kept browser
//! (`run --leave-open`, carried on in by `run --attach`) and a private one
//! (`FLOWPROOF_NO_SHARED_BROWSER`).
//!
//! The CLI chooses between them with environment variables, so these tests
//! set process-wide state: they run one at a time, and each puts the
//! environment back and closes the browser it kept, pass or fail. A kept
//! browser is headless unless a run asks for a window, and none here does.
#![cfg(feature = "web")]

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use flowproof_adapters::kept_browser::{self, ATTACH_ENV, LEAVE_OPEN_ENV};
use flowproof_adapters::WebAppDriver;
use flowproof_driver::{AppDriver, UiaSelector, WebBrowserConfig};

const NO_SHARED_ENV: &str = "FLOWPROOF_NO_SHARED_BROWSER";
const BROWSER_ENVS: [&str; 5] = [
    LEAVE_OPEN_ENV,
    ATTACH_ENV,
    NO_SHARED_ENV,
    "FLOWPROOF_HEADED",
    "FLOWPROOF_KEEP_BROWSER_OPEN",
];

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Holds the environment for one test. Dropping it closes the kept browser
/// the session file records, removes the file and clears the variables.
struct Scene {
    session_file: PathBuf,
    _turn: MutexGuard<'static, ()>,
}

impl Scene {
    fn new(name: &str) -> Self {
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        clear_env();
        let session_file = std::env::temp_dir().join(format!(
            "flowproof-kept-e2e-{name}-{}.json",
            std::process::id()
        ));
        let _ = kept_browser::close(&session_file);
        Self {
            session_file,
            _turn: turn,
        }
    }

    /// The next driver starts a kept browser and records it.
    fn leave_open(&self) {
        clear_env();
        // SAFETY: `ONE_AT_A_TIME` is held, so no other test reads or writes
        // the environment while this one does.
        unsafe { std::env::set_var(LEAVE_OPEN_ENV, &self.session_file) };
    }

    /// The next driver carries on in the recorded browser.
    fn attach(&self) {
        clear_env();
        // SAFETY: as in `leave_open`.
        unsafe { std::env::set_var(ATTACH_ENV, &self.session_file) };
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        clear_env();
        let _ = kept_browser::close(&self.session_file);
        let _ = std::fs::remove_file(&self.session_file);
    }
}

fn clear_env() {
    for name in BROWSER_ENVS {
        // SAFETY: only called while `ONE_AT_A_TIME` is held.
        unsafe { std::env::remove_var(name) };
    }
}

/// A page that counts, in localStorage, how often this browser has opened it,
/// with a field to leave something in.
const PAGE: &str = r#"<!doctype html><html><body><div id="visits"></div><input id="note">
    <script>
      localStorage.setItem('visits', String(Number(localStorage.getItem('visits') || 0) + 1));
      document.getElementById('visits').textContent = localStorage.getItem('visits');
    </script></body></html>"#;

fn serve() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                PAGE.len(),
                PAGE
            );
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// A new driver, launched on `url`.
fn open(url: &str) -> WebAppDriver {
    let mut driver = WebAppDriver::new().expect("a browser is there");
    driver
        .launch(url, "", Duration::from_secs(30))
        .expect("page opens");
    driver
}

fn read(driver: &mut WebAppDriver, css: &str) -> String {
    driver.read_text(&UiaSelector::css(css)).expect("reads")
}

/// Open `url` in a new driver and return how many visits the page counted.
fn visit(url: &str) -> String {
    read(&mut open(url), "#visits")
}

/// Why no driver could be made, or empty if one was.
fn refused_driver() -> String {
    WebAppDriver::new()
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default()
}

fn alive(session_file: &Path) -> bool {
    kept_browser::read(session_file).is_ok_and(|session| session.is_alive())
}

/// Whether the browser stops answering within ten seconds. `close` asks it to
/// quit, force-kills it after three seconds and returns without waiting for
/// the kill to land, so it can still answer for a moment afterwards.
fn stops(session: &kept_browser::KeptSession) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while session.is_alive() {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

fn e2e_enabled() -> bool {
    std::env::var("FLOWPROOF_E2E").as_deref() == Ok("1")
}

#[test]
fn a_kept_browser_outlives_its_run_and_the_next_run_carries_on_in_it() {
    if !e2e_enabled() {
        return;
    }
    let scene = Scene::new("carry-on");
    let url = serve();

    scene.leave_open();
    let mut first = open(&url);
    first
        .type_text(&UiaSelector::css("#note"), "carried")
        .expect("types");
    drop(first);
    assert!(
        alive(&scene.session_file),
        "the browser must still be there after its driver is gone"
    );

    // An attached run carries on from the page the browser is on: it does
    // not open the flow's url again, so the page was loaded once and still
    // holds what the first run typed.
    scene.attach();
    let mut second = open(&url);
    assert_eq!(read(&mut second, "#note"), "carried");
    assert_eq!(
        read(&mut second, "#visits"),
        "1",
        "the page was not reloaded"
    );
    drop(second);
    assert!(alive(&scene.session_file), "attaching does not close it");

    let session = kept_browser::read(&scene.session_file).expect("session file");
    kept_browser::close(&scene.session_file).expect("closes");
    assert!(stops(&session), "closing stops the browser");
    assert!(!scene.session_file.exists(), "and removes the file");
    assert!(!session.profile_dir.exists(), "and its profile");
}

#[test]
fn runs_a_kept_browser_cannot_serve_are_refused() {
    if !e2e_enabled() {
        return;
    }
    let scene = Scene::new("refusals");
    let url = serve();
    scene.leave_open();
    assert_eq!(visit(&url), "1");

    // The file already records a browser: a second one would orphan it.
    let taken = refused_driver();
    assert!(taken.contains("already records a kept browser"), "{taken}");

    // Extra browser flags only apply to a browser flowproof starts itself.
    scene.attach();
    let mut driver = WebAppDriver::new().expect("attaches");
    driver
        .stage_browser(WebBrowserConfig {
            args: vec!["--lang=de".into()],
            ..WebBrowserConfig::default()
        })
        .expect("config is staged");
    let flags = driver
        .launch(&url, "", Duration::from_secs(30))
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(flags.contains("cannot keep its browser open"), "{flags}");
    drop(driver);

    // A session file whose browser has gone.
    let session = kept_browser::read(&scene.session_file).expect("session file");
    kept_browser::close(&scene.session_file).expect("closes");
    assert!(stops(&session), "closing stops the browser");
    kept_browser::write(&scene.session_file, &session).expect("writes");
    let gone = refused_driver();
    assert!(gone.contains("left open is gone"), "{gone}");
}

#[test]
fn a_flow_can_run_in_a_browser_of_its_own() {
    if !e2e_enabled() {
        return;
    }
    let _scene = Scene::new("private");
    // SAFETY: `ONE_AT_A_TIME` is held by `_scene`.
    unsafe { std::env::set_var(NO_SHARED_ENV, "1") };

    let url = serve();
    assert_eq!(visit(&url), "1");
    assert_eq!(
        visit(&url),
        "1",
        "a private browser keeps nothing between runs"
    );
}
