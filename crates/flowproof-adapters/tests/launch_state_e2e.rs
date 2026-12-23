//! What the web adapter sets up at launch and reports afterwards: a staged
//! session, mocked requests, the console tail, a dialog nobody declared,
//! whether the page is still loading, and downloads.
//!
//! One local server, a real headless browser, calls straight into the driver.
#![cfg(feature = "web")]

use std::time::{Duration, Instant};

use flowproof_adapters::WebAppDriver;
use flowproof_driver::{AppDriver, DriverError, UiaSelector, WebMock, WebSession};

/// - `#state` shows the cookies and the `theme` localStorage entry the page
///   found when it loaded.
/// - `#order` posts JSON to another origin (nothing listens there) and writes
///   the answer's `n`, or "failed", into `#orders`.
/// - `#throw` throws 105 uncaught errors. `#warn` opens an alert.
/// - `#slow` starts a request that takes a while.
/// - `#dl` and `#dl2` each download a file.
const PAGE: &str = r#"<!doctype html><html><body>
    <div id="state"></div>
    <script>document.getElementById('state').textContent =
        document.cookie + ' | theme=' + localStorage.getItem('theme');</script>
    <button id="order" onclick="fetch('http://127.0.0.1:9/api/orders', {
          method: 'POST', headers: {'content-type': 'application/json'}, body: '{}' })
        .then(r => r.json()).then(j => { document.getElementById('orders').textContent = j.n; })
        .catch(() => { document.getElementById('orders').textContent = 'failed'; })">Order</button>
    <div id="orders">-</div>
    <button id="throw" onclick="for (let i = 0; i < 105; i++) {
        setTimeout(() => { throw new Error('boom ' + i); }); }">Throw</button>
    <button id="warn" onclick="alert('saved')">Warn</button>
    <button id="slow" onclick="fetch('/slow')">Slow</button>
    <a id="dl" href="/file.csv">File</a> <a id="dl2" href="/other.csv">Other</a>
    </body></html>"#;

const CSV: &str = "a,b\n1,2\n";

fn serve() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            // One thread per request, so the slow answer holds nothing up.
            std::thread::spawn(move || {
                use std::io::{Read, Write};
                let mut buf = [0u8; 2048];
                let read = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..read]).into_owned();
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                let (extra, body) = match path {
                    "/file.csv" | "/other.csv" => ("Content-Disposition: attachment\r\n", CSV),
                    "/slow" => {
                        std::thread::sleep(Duration::from_millis(1500));
                        ("", "done")
                    }
                    _ => ("Content-Type: text/html\r\n", PAGE),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn launch(driver: &mut WebAppDriver) {
    driver
        .launch(&serve(), "", Duration::from_secs(30))
        .expect("page opens");
}

fn css(selector: &str) -> UiaSelector {
    UiaSelector::css(selector)
}

/// Poll `read` until it returns a value, for at most five seconds.
fn eventually<T>(what: &str, mut read: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = read() {
            return value;
        }
        assert!(Instant::now() < deadline, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn refusal<T>(result: Result<T, DriverError>) -> String {
    result.err().map(|e| e.to_string()).unwrap_or_default()
}

fn e2e_enabled() -> bool {
    std::env::var("FLOWPROOF_E2E").as_deref() == Ok("1")
}

#[test]
fn a_staged_session_is_in_place_before_the_page_runs() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = WebAppDriver::new().expect("browser launches");
    driver
        .stage_session(WebSession {
            cookies: vec![
                ("sid".into(), "abc".into(), None),
                ("pref".into(), "dark".into(), Some("127.0.0.1".into())),
            ],
            local_storage: vec![("theme".into(), "night".into())],
        })
        .expect("session is staged");
    launch(&mut driver);

    let state = driver.read_text(&css("#state")).expect("reads");
    for part in ["sid=abc", "pref=dark", "theme=night"] {
        assert!(state.contains(part), "missing {part}: {state}");
    }
}

/// A JSON POST to another origin is preceded by a preflight. The mock has to
/// answer both, because the real host may not exist; here nothing listens on
/// it at all.
#[test]
fn a_mocked_request_to_another_origin_is_answered_preflight_included() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = WebAppDriver::new().expect("browser launches");
    driver
        .stage_mocks(vec![WebMock {
            url_contains: "/api/orders".into(),
            method: None,
            status: 200,
            content_type: "application/json".into(),
            body: br#"{"n":3}"#.to_vec(),
        }])
        .expect("mock is staged");
    launch(&mut driver);

    driver.invoke(&css("#order")).expect("clicks");

    let answer = eventually("the request is answered", || {
        let text = driver.read_text(&css("#orders")).ok()?;
        (text != "-").then_some(text)
    });
    assert_eq!(answer, "3");
}

#[test]
fn the_console_tail_keeps_the_newest_hundred_lines() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = WebAppDriver::new().expect("browser launches");
    launch(&mut driver);

    driver.invoke(&css("#throw")).expect("clicks");

    let console = eventually("105 errors fill the tail", || {
        let bundle = driver.debug_bundle().ok()??;
        (bundle.console.len() >= 100).then_some(bundle.console)
    });
    // Give the last few errors time to arrive: the tail must not grow.
    std::thread::sleep(Duration::from_millis(500));
    let settled = driver
        .debug_bundle()
        .expect("reads")
        .expect("a web page has a bundle")
        .console;
    assert_eq!(settled.len(), 100, "the tail is capped");
    assert!(console.iter().all(|line| line.starts_with("[exception]")));
}

#[test]
fn an_alert_nobody_declared_is_dismissed_and_reported() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = WebAppDriver::new().expect("browser launches");
    launch(&mut driver);

    let _ = driver.invoke(&css("#warn"));

    let dialog = eventually("the alert is recorded", || driver.take_unexpected_dialog());
    assert_eq!(dialog.dialog_type, "alert");
    assert_eq!(dialog.message, "saved");
    assert!(!dialog.accepted, "an undeclared dialog is dismissed");
    assert!(driver.take_fired_dialog().is_none(), "nothing was declared");
}

#[test]
fn a_page_with_a_request_in_flight_is_still_loading() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = WebAppDriver::new().expect("browser launches");
    launch(&mut driver);
    eventually("the page finishes loading", || {
        (!driver.page_loading().ok()?).then_some(())
    });

    driver.invoke(&css("#slow")).expect("clicks");

    eventually("the request is seen", || {
        driver.page_loading().ok()?.then_some(())
    });
    eventually("the request finishes", || {
        (!driver.page_loading().ok()?).then_some(())
    });
}

#[test]
fn a_download_is_handed_over_once() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = WebAppDriver::new().expect("browser launches");
    let too_early = refusal(driver.wait_for_download(Duration::from_millis(100)));
    assert!(too_early.contains("call launch first"), "{too_early}");
    launch(&mut driver);

    driver.invoke(&css("#dl")).expect("clicks");
    let path = driver
        .wait_for_download(Duration::from_secs(10))
        .expect("the file lands");

    assert_eq!(std::fs::read_to_string(&path).expect("file"), CSV);
    let again = refusal(driver.wait_for_download(Duration::from_millis(500)));
    assert!(again.contains("no download landed"), "{again}");
}

/// A step waits for ONE download. Two files it has not seen yet give it no
/// way to say which one the step meant.
#[test]
fn two_downloads_at_once_are_refused() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = WebAppDriver::new().expect("browser launches");
    launch(&mut driver);

    driver.invoke(&css("#dl")).expect("clicks");
    driver.invoke(&css("#dl2")).expect("clicks");
    std::thread::sleep(Duration::from_secs(2));

    let message = refusal(driver.wait_for_download(Duration::from_secs(5)));
    assert!(message.contains("2 files landed at once"), "{message}");
}
