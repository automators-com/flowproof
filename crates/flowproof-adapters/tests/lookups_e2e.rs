//! How the web adapter looks an element up, and what it answers when the
//! lookup has nothing to give: a scoped target, the nth match, the hint
//! readers, the actionability gate, a hover that would not land.
//!
//! One local page, a real headless browser, calls straight into the driver.
#![cfg(feature = "web")]

use std::time::{Duration, Instant};

use flowproof_adapters::WebAppDriver;
use flowproof_driver::{AppDriver, CellQuery, DriverError, FrameQuery, ScopeQuery, UiaSelector};

/// - Two list items, "Order 7" and "Order 8", each with a `.pay` button.
/// - A table with one row, "Invoice 5". A table row is a container too, so
///   it must not share its anchor with a list item.
/// - `#off` is disabled, `#under` lies under `#over`, `#moving` never stops
///   moving and `#ghost` ignores the pointer.
/// - `#stuck` is a checked box that cancels every click.
/// - The `form` frame holds a disabled field, `#locked`.
const FIXTURE: &str = r#"<!doctype html><html><head><style>
      @keyframes slide { from { transform: translateX(0); } to { transform: translateX(200px); } }
      #moving { animation: slide 0.4s linear infinite alternate; }
    </style></head><body style="margin:0">
    <ul><li>Order 7 <button class="pay">Pay</button></li>
        <li>Order 8 <button class="pay">Pay</button></li></ul>
    <table><tr><th>Order</th><th>Total</th></tr><tr><td>Invoice 5</td><td>70</td></tr></table>
    <button id="off" disabled>Off</button>
    <div style="position:relative;width:120px;height:40px">
      <button id="under" style="width:120px;height:40px">Under</button>
      <div id="over" style="position:absolute;left:0;top:0;width:120px;height:40px"></div>
    </div>
    <button id="moving">Moving</button>
    <div style="width:120px;height:40px"><div id="ghost"
         style="width:120px;height:40px;pointer-events:none">Ghost</div></div>
    <input type="checkbox" id="stuck" checked onclick="return false">
    <iframe title="form" style="width:200px;height:40px"
            srcdoc='<body><input id="locked" disabled></body>'></iframe>
    </body></html>"#;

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
                FIXTURE.len(),
                FIXTURE
            );
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn open_fixture() -> WebAppDriver {
    let mut driver = WebAppDriver::new().expect("browser launches");
    driver
        .launch(&serve(), "", Duration::from_secs(30))
        .expect("page opens");
    driver
}

fn css(selector: &str) -> UiaSelector {
    UiaSelector::css(selector)
}

fn cell(column: &str, anchor: &str) -> UiaSelector {
    UiaSelector {
        cell: Some(CellQuery {
            column: column.into(),
            anchor: anchor.into(),
            also: Vec::new(),
            column_field: None,
            row_id: None,
        }),
        ..UiaSelector::default()
    }
}

/// `inner` inside the `container` that holds `anchor`.
fn scoped(container: &str, anchor: &str, inner: Option<&str>) -> UiaSelector {
    UiaSelector {
        scope: Some(ScopeQuery {
            container: container.into(),
            anchor: anchor.into(),
            also: Vec::new(),
            inner_css: None,
            inner_id: None,
            inner_text: inner.map(str::to_string),
            container_id: None,
        }),
        ..UiaSelector::default()
    }
}

fn framed(frame: &str, inner_css: &str) -> UiaSelector {
    UiaSelector {
        frame: Some(FrameQuery {
            frame: frame.into(),
            inner_css: Some(inner_css.into()),
            ..FrameQuery::default()
        }),
        ..UiaSelector::default()
    }
}

/// A selector only a desktop driver could use: a web page has nothing to
/// search by a control type alone.
fn not_for_the_web() -> UiaSelector {
    UiaSelector {
        control_type: Some("Button".into()),
        ..UiaSelector::default()
    }
}

fn refusal<T>(result: Result<T, DriverError>) -> String {
    result.err().map(|e| e.to_string()).unwrap_or_default()
}

fn e2e_enabled() -> bool {
    std::env::var("FLOWPROOF_E2E").as_deref() == Ok("1")
}

#[test]
fn a_scoped_target_is_found_inside_its_container_or_not_at_all() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let pay = scoped("item", "Order 7", Some("Pay"));
    assert!(driver.element_exists(&pay).expect("looks"));
    let refund = scoped("item", "Order 7", Some("Refund"));
    assert!(!driver.element_exists(&refund).expect("looks"));
}

#[test]
fn a_scope_that_cannot_be_resolved_says_why() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let no_inner = refusal(driver.element_exists(&scoped("item", "Order 7", None)));
    assert!(
        no_inner.contains("a scoped target needs an inner css, id, or text"),
        "{no_inner}"
    );
    let no_such_word = refusal(driver.element_exists(&scoped("widget", "Order 7", Some("Pay"))));
    assert!(
        no_such_word.contains("'widget' is not a usable container"),
        "{no_such_word}"
    );
}

#[test]
fn hint_readers_report_nothing_when_there_is_nothing_to_report() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();
    let button = css("#off");
    let frame = framed("form", "#locked");

    // Not the kind of selector the reader is for.
    assert!(driver.cell_hints(&button).expect("reads").is_none());
    assert!(driver.scope_hints(&button).expect("reads").is_none());
    let in_a_cell = cell("Total", "Invoice 5");
    assert!(driver.a11y_hint(&in_a_cell).expect("reads").is_none());
    assert!(driver.selected_options(&frame).expect("reads").is_none());
    let desktop_only = not_for_the_web();
    assert!(driver.native_hint(&desktop_only).expect("reads").is_none());
    assert!(driver
        .selected_options(&desktop_only)
        .expect("reads")
        .is_none());

    // The right kind, but nothing on the page matches.
    let no_row = cell("Total", "Invoice 99");
    assert!(driver.cell_hints(&no_row).expect("reads").is_none());
    assert!(!driver.element_exists(&no_row).expect("looks"));
    let no_item = scoped("item", "Order 99", Some("Pay"));
    assert!(driver.scope_hints(&no_item).expect("reads").is_none());
}

#[test]
fn a_selector_a_page_cannot_be_searched_by_is_absent_not_an_error() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();
    let desktop_only = not_for_the_web();
    let frame = framed("form", "#locked");

    assert!(!driver.element_exists(&desktop_only).expect("looks"));
    assert!(driver.element_rect(&desktop_only).expect("reads").is_none());
    assert_eq!(driver.element_reachable(&frame).expect("reads"), None);
    assert!(driver.occluding_element(&frame).expect("reads").is_none());
    let nowhere = css("#nowhere");
    assert_eq!(
        driver.element_reachable(&nowhere).expect("reads"),
        Some(false)
    );
}

#[test]
fn the_nth_match_is_found_and_a_match_that_is_not_there_is_not() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();
    let nth = |n| UiaSelector {
        nth: Some(n),
        ..css(".pay")
    };

    let first = driver.element_rect(&nth(1)).expect("reads").expect("first");
    let second = driver
        .element_rect(&nth(2))
        .expect("reads")
        .expect("second");
    assert!(
        second.1 > first.1,
        "the second button is lower: {first:?} {second:?}"
    );
    assert!(driver.element_rect(&nth(3)).expect("reads").is_none());

    let no_such_text = UiaSelector {
        name: Some("Nowhere on this page".into()),
        ..UiaSelector::default()
    };
    assert!(driver.element_rect(&no_such_text).expect("reads").is_none());
    let wrong_ancestor = UiaSelector {
        role: Some("button".into()),
        name: Some("Off".into()),
        ancestor_name: Some("No such region".into()),
        ..UiaSelector::default()
    };
    assert!(driver
        .element_rect(&wrong_ancestor)
        .expect("reads")
        .is_none());
}

#[test]
fn the_actionability_gate_names_what_blocks_a_click() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    for (target, reason) in [
        ("#off", "disabled"),
        ("#under", "obscured"),
        ("#moving", "unstable"),
    ] {
        let blocked = driver.actionability_gate(&css(target)).expect("answers");
        let blocked = blocked.unwrap_or_default();
        assert!(blocked.starts_with(reason), "{target}: {blocked:?}");
    }
}

#[test]
fn a_hover_that_would_not_land_is_refused() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let covered = refusal(driver.hover(&css("#under")));
    assert!(
        covered.contains("a hover would land on the occluder"),
        "{covered}"
    );
    let ignores_pointer = refusal(driver.hover(&css("#ghost")));
    assert!(
        ignores_pointer.contains("is not hovered after the pointer move"),
        "{ignores_pointer}"
    );
}

#[test]
fn a_checkbox_that_refuses_to_change_fails_the_step() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let message = refusal(driver.set_checked(&css("#stuck"), false));

    assert!(
        message.contains("did not become unchecked: it reads checked"),
        "{message}"
    );
}

#[test]
fn a_framed_field_says_whether_it_is_enabled_or_that_it_is_not_there() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();
    let locked = framed("form", "#locked");
    // The frame loads after the page.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !driver.element_exists(&locked).expect("looks") {
        assert!(Instant::now() < deadline, "the frame never loaded");
        std::thread::sleep(Duration::from_millis(100));
    }

    assert!(!driver.element_enabled(&locked).expect("answers"));
    let missing = refusal(driver.element_enabled(&framed("form", "#nowhere")));
    assert!(
        missing.contains("was not found inside iframe 'form'"),
        "{missing}"
    );
}

#[test]
fn a_driver_with_no_page_says_to_launch_first() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = WebAppDriver::new().expect("browser launches");

    let message = refusal(driver.current_url());

    assert!(
        message.contains("no page open: call launch first"),
        "{message}"
    );
}
