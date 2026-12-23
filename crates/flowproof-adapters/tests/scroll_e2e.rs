//! The web adapter's `scroll`: what it does for an exact offset, and every
//! scroll it refuses because the page would not have moved the way the step
//! said. A scroll that "passes" without moving anything is the failure these
//! guard against.
//!
//! One local page, a real headless browser, calls straight into the driver.

use flowproof_driver::{AppDriver, DriverError, ScrollTo, UiaSelector};

fn serve(html: &'static str) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            use std::io::{Read, Write};
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{}",
                    html.len(),
                    html
                )
                .as_bytes(),
            );
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// - `#list`: 200px tall with 1000px of content, so it scrolls from 0 to 800.
///   Its position is copied into `#at` on every scroll.
/// - `#fits`: a scroll container whose content fits.
/// - `#spill`: content taller than the box, but the box does not scroll.
/// - `#snap`: a list that only rests on multiples of 200px.
/// - `#pinned`: fixed above the viewport, where no scroll can bring it.
const FIXTURE: &str = r#"<!doctype html><html><body style="margin:0">
    <div id="list" style="height:200px;overflow:auto"
         onscroll="document.getElementById('at').textContent = String(this.scrollTop)">
      <div style="height:1000px">rows</div>
    </div>
    <div id="at">0</div>
    <div id="fits" style="height:200px;overflow:auto">short</div>
    <div id="spill" style="height:100px"><div style="height:500px">tall</div></div>
    <div id="snap" style="height:200px;overflow:auto;scroll-snap-type:y mandatory">
      <div style="height:200px;scroll-snap-align:start">one</div>
      <div style="height:200px;scroll-snap-align:start">two</div>
      <div style="height:200px;scroll-snap-align:start">three</div>
    </div>
    <div id="pinned" style="position:fixed;top:-500px;left:0;width:50px;height:50px">pinned</div>
    </body></html>"#;

fn e2e_enabled(name: &str) -> bool {
    if std::env::var("FLOWPROOF_E2E").as_deref() == Ok("1") {
        return true;
    }
    eprintln!("skipping {name}: set FLOWPROOF_E2E=1 to run it");
    false
}

fn open_fixture() -> flowproof_adapters::WebAppDriver {
    let mut driver = flowproof_adapters::WebAppDriver::new().expect("browser launches");
    driver
        .launch(&serve(FIXTURE), "", std::time::Duration::from_secs(30))
        .expect("page opens");
    driver
}

/// The message of a scroll the driver refused.
fn refusal(result: Result<(), DriverError>) -> String {
    match result {
        Ok(()) => panic!("the scroll must be refused"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn a_list_scrolls_to_an_exact_offset() {
    if !e2e_enabled("a_list_scrolls_to_an_exact_offset") {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    driver
        .scroll(Some(&UiaSelector::css("#list")), ScrollTo::Offset(120))
        .expect("the list scrolls to 120px");

    // The page's own scroll handler reports where the list is; it runs a
    // moment after the scroll, so wait for it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let at = driver
            .read_text(&UiaSelector::css("#at"))
            .expect("the position is readable");
        if at.trim() == "120" {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the list must really be at 120px, the page reports {at:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[test]
fn a_box_whose_content_fits_is_not_scrolled() {
    if !e2e_enabled("a_box_whose_content_fits_is_not_scrolled") {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let message = refusal(driver.scroll(Some(&UiaSelector::css("#fits")), ScrollTo::Offset(50)));

    assert!(message.contains("is not a scroll container"), "{message}");
    assert!(message.contains("50px"), "{message}");
}

#[test]
fn an_offset_past_the_end_is_refused_with_where_the_list_stops() {
    if !e2e_enabled("an_offset_past_the_end_is_refused_with_where_the_list_stops") {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let message = refusal(driver.scroll(Some(&UiaSelector::css("#list")), ScrollTo::Offset(5000)));

    assert!(
        message.contains("cannot scroll to 5000px - it stops at 800px"),
        "{message}"
    );
}

/// A list with mandatory scroll snapping rests only on its snap points, so an
/// offset between two of them does not hold.
#[test]
fn a_list_that_snaps_away_from_the_offset_is_refused() {
    if !e2e_enabled("a_list_that_snaps_away_from_the_offset_is_refused") {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let message = refusal(driver.scroll(Some(&UiaSelector::css("#snap")), ScrollTo::Offset(120)));

    assert!(message.contains("did not scroll to 120px"), "{message}");
}

#[test]
fn an_element_fixed_off_screen_cannot_be_brought_into_view() {
    if !e2e_enabled("an_element_fixed_off_screen_cannot_be_brought_into_view") {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let message = refusal(driver.scroll(Some(&UiaSelector::css("#pinned")), ScrollTo::IntoView));

    assert!(
        message.contains("is not in the viewport after scrolling"),
        "{message}"
    );
}

/// `#spill` has more content than its box shows, but it is not a scroll
/// container, so it never gets to the end of that content.
#[test]
fn a_box_that_does_not_scroll_does_not_reach_its_bottom() {
    if !e2e_enabled("a_box_that_does_not_scroll_does_not_reach_its_bottom") {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let message = refusal(driver.scroll(Some(&UiaSelector::css("#spill")), ScrollTo::Bottom));

    assert!(message.contains("did not reach the bottom"), "{message}");
}

#[test]
fn scrolling_an_element_that_is_not_there_names_what_was_looked_for() {
    if !e2e_enabled("scrolling_an_element_that_is_not_there_names_what_was_looked_for") {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let message = refusal(driver.scroll(Some(&UiaSelector::css("#nowhere")), ScrollTo::Bottom));

    assert!(
        message.contains("no element for css '#nowhere'"),
        "{message}"
    );
}
