//! Acting inside a same-origin iframe: typing, clearing, reading and
//! scrolling, and every framed action the web adapter refuses by name. A
//! failure inside a frame is the hardest one to diagnose from outside it, so
//! each refusal has to say which frame and why.
//!
//! One local page with four iframes, a real headless browser, calls straight
//! into the driver.
#![cfg(feature = "web")]

use std::time::{Duration, Instant};

use flowproof_adapters::WebAppDriver;
use flowproof_driver::{AppDriver, FrameQuery, ScrollTo, UiaSelector};

fn serve(html: String) -> String {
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
                html.len(),
                html
            );
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// - `form`: ordinary fields. `#sticky` puts its value back when cleared,
///   `#flat` is not rendered, `#pane` scrolls from 0 to 400, `#fits` has
///   nothing to scroll and `#snap` only rests on multiples of 100px.
/// - `sap`: carries the `#webguiPage0` marker of an SAP WebGUI screen, where
///   a field is committed with Tab. `#revert` restores its old value on
///   commit, the way a field that fails SAP's validation does.
/// - `hidden`: not rendered.
/// - `remote`: served from another port, so it is cross-origin.
///
/// The frame documents travel in a single-quoted `srcdoc`, so a quote inside
/// a script is written `&#39;`.
const FORM: &str = r#"<body style="margin:0">
    <input id="name" value="old"><input id="off" disabled><input id="ro" readonly>
    <input id="sticky" value="x" oninput="this.value = &#39;kept&#39;">
    <input id="flat" style="display:none">
    <div id="pane" style="height:100px;overflow:auto"><div style="height:500px">rows</div></div>
    <div id="fits" style="height:50px;overflow:auto">short</div>
    <div id="snap" style="height:100px;overflow:auto;scroll-snap-type:y mandatory">
      <div style="height:100px;scroll-snap-align:start">one</div>
      <div style="height:100px;scroll-snap-align:start">two</div>
      <div style="height:100px;scroll-snap-align:start">three</div>
    </div></body>"#;

const SAP: &str = r#"<body style="margin:0"><div id="webguiPage0">
    <input id="matnr" value="old">
    <input id="revert" value="OLD" onchange="this.value = &#39;OLD&#39;">
    </div></body>"#;

fn open_fixture() -> WebAppDriver {
    let remote = serve("<body><input id=\"far\"></body>".into());
    let page = format!(
        r#"<!doctype html><html><body style="margin:0">
        <iframe title="form" style="width:380px;height:320px" srcdoc='{FORM}'></iframe>
        <iframe title="sap" style="width:380px;height:100px" srcdoc='{SAP}'></iframe>
        <iframe title="hidden" style="display:none" srcdoc='<body><input id="in"></body>'></iframe>
        <iframe title="remote" style="width:100px;height:50px" src="{remote}"></iframe>
        </body></html>"#
    );
    let mut driver = WebAppDriver::new().expect("browser launches");
    driver
        .launch(&serve(page), "", Duration::from_secs(30))
        .expect("page opens");
    // The frames load after the page: wait until each one answers as itself.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let form = driver.read_text(&framed("form", "#name")).is_ok();
        let sap = driver.read_text(&framed("sap", "#matnr")).is_ok();
        let remote = refusal(driver.read_text(&framed("remote", "#far")).map(|_| ()));
        if form && sap && remote.contains("is cross-origin") {
            return driver;
        }
        assert!(Instant::now() < deadline, "the frames never loaded");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn framed(frame: &str, css: &str) -> UiaSelector {
    UiaSelector {
        frame: Some(FrameQuery {
            frame: frame.into(),
            inner_css: Some(css.into()),
            ..FrameQuery::default()
        }),
        ..UiaSelector::default()
    }
}

/// The message of an action the driver refused, or empty if it went through.
fn refusal(result: Result<(), flowproof_driver::DriverError>) -> String {
    result.err().map(|e| e.to_string()).unwrap_or_default()
}

fn e2e_enabled() -> bool {
    std::env::var("FLOWPROOF_E2E").as_deref() == Ok("1")
}

#[test]
fn typing_into_a_framed_field_replaces_what_it_held() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    driver
        .type_text(&framed("form", "#name"), "new")
        .expect("the field takes the text");

    let value = driver.read_text(&framed("form", "#name")).expect("reads");
    assert_eq!(value, "new");
}

#[test]
fn a_framed_sap_field_is_committed_with_tab_and_read_back() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    driver
        .type_text(&framed("sap", "#matnr"), "M-01")
        .expect("the field accepts the value");

    let value = driver.read_text(&framed("sap", "#matnr")).expect("reads");
    assert_eq!(value, "M-01");
}

#[test]
fn a_framed_sap_field_that_restores_its_old_value_fails_the_step() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let message = refusal(driver.type_text(&framed("sap", "#revert"), "NEW"));

    assert!(
        message.contains("accepted a different value after commit"),
        "{message}"
    );
    assert!(message.contains("\"OLD\""), "{message}");
}

#[test]
fn framed_fields_that_cannot_be_typed_into_are_refused_by_name() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    for (target, reason) in [
        (framed("form", "#off"), "inside iframe 'form' is disabled"),
        (framed("form", "#ro"), "inside iframe 'form' is read-only"),
        (framed("form", "#flat"), "has no box to click inside"),
        (framed("hidden", "#in"), "iframe 'hidden' is not rendered"),
        (framed("remote", "#far"), "iframe 'remote' is cross-origin"),
    ] {
        let message = refusal(driver.type_text(&target, "x"));
        assert!(message.contains(reason), "expected {reason:?}: {message}");
    }
}

#[test]
fn clearing_a_framed_field_empties_it_or_says_what_it_kept() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    driver
        .clear_text(&framed("form", "#name"))
        .expect("the field clears");
    let value = driver.read_text(&framed("form", "#name")).expect("reads");
    assert_eq!(value, "");

    let message = refusal(driver.clear_text(&framed("form", "#sticky")));
    assert!(
        message.contains("the value did not take inside iframe 'form': it now reads 'kept'"),
        "{message}"
    );
}

#[test]
fn reading_inside_a_frame_names_what_is_missing() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let no_target = refusal(driver.read_text(&framed("form", "#nowhere")).map(|_| ()));
    assert!(
        no_target.contains("the target was not found inside iframe 'form'"),
        "{no_target}"
    );

    let no_frame = refusal(driver.read_text(&framed("billing", "#name")).map(|_| ()));
    assert!(
        no_frame.contains("iframe 'billing' was never found"),
        "{no_frame}"
    );
    assert!(
        no_frame.contains("iframes present: form, sap"),
        "{no_frame}"
    );
}

#[test]
fn framed_scrolls_that_would_not_move_as_asked_are_refused() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    driver
        .scroll(Some(&framed("form", "#pane")), ScrollTo::Offset(120))
        .expect("the pane scrolls to 120px");

    for (target, px, reason) in [
        (
            "#fits",
            20,
            "inside iframe 'form' is not a scroll container",
        ),
        ("#pane", 5000, "inside iframe 'form' stops at 400px"),
        ("#snap", 30, "inside iframe 'form' did not scroll to 30px"),
    ] {
        let message = refusal(driver.scroll(Some(&framed("form", target)), ScrollTo::Offset(px)));
        assert!(message.contains(reason), "expected {reason:?}: {message}");
    }
}
