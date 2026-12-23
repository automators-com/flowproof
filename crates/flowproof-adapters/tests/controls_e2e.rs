//! Form controls and pointer targets in the web adapter: checking a box,
//! selecting several options, clicking at a point inside an element, holding
//! a modifier key, and asking whether a table cell is visible. Each one reads
//! the control back afterwards, so these also cover what the adapter says
//! when a control did not end up the way the step asked.
//!
//! One local page, a real headless browser, calls straight into the driver.
#![cfg(feature = "web")]

use std::time::Duration;

use flowproof_adapters::WebAppDriver;
use flowproof_driver::{AppDriver, CellQuery, DriverError, KeyMod, UiaSelector};

fn serve(html: &'static str) -> String {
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

/// - `#agree` is an ordinary checkbox, `#locked` a disabled one, `#plain` not
///   a checkbox at all.
/// - `#tags` takes several options, `#one` takes one, and `#stubborn` drops
///   whatever was selected as soon as it changes.
/// - `#pad` writes "hit" into `#out` when clicked; `#cover` lies over its
///   left half. `#nobox` is an empty span, so it has no box.
/// - `#keys` writes the modifiers held on each key press into `#held`.
/// - The table has a "Total" column, a duplicated "Qty" column, an "Order 8"
///   row whose total is transparent, and two "Order 9" rows.
const FIXTURE: &str = r#"<!doctype html><html><body style="margin:0">
    <input type="checkbox" id="agree"><input type="checkbox" id="locked" disabled>
    <div id="plain">text</div>
    <select id="tags" multiple><option>Red</option><option>Green</option><option>Blue</option></select>
    <select id="one"><option>Red</option><option>Green</option></select>
    <select id="stubborn" multiple
            onchange="for (const o of this.options) { o.selected = false; }">
      <option>Red</option><option>Green</option></select>
    <div style="position:relative;width:200px;height:100px">
      <div id="pad" style="width:200px;height:100px;background:#ddd"
           onclick="document.getElementById('out').textContent = 'hit'"></div>
      <div id="cover" style="position:absolute;left:0;top:0;width:100px;height:100px"></div>
    </div>
    <div id="out">-</div><span id="nobox"></span>
    <input id="keys" onkeydown="document.getElementById('held').textContent +=
        (event.altKey ? 'alt ' : '') + (event.shiftKey ? 'shift ' : '') + (event.metaKey ? 'meta ' : '')">
    <div id="held"></div>
    <table>
      <tr><th>Order</th><th>Total</th><th>Qty</th><th>Qty</th></tr>
      <tr><td>Order 7</td><td>70</td><td>1</td><td>1</td></tr>
      <tr><td>Order 8</td><td style="opacity:0">80</td><td>1</td><td>1</td></tr>
      <tr><td>Order 9</td><td>90</td><td>1</td><td>1</td></tr>
      <tr><td>Order 9</td><td>91</td><td>1</td><td>1</td></tr>
    </table>
    </body></html>"#;

fn open_fixture() -> WebAppDriver {
    let mut driver = WebAppDriver::new().expect("browser launches");
    driver
        .launch(&serve(FIXTURE), "", Duration::from_secs(30))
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

fn options(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// The message of an action the driver refused, or empty if it went through.
fn refusal<T>(result: Result<T, DriverError>) -> String {
    result.err().map(|e| e.to_string()).unwrap_or_default()
}

fn e2e_enabled() -> bool {
    std::env::var("FLOWPROOF_E2E").as_deref() == Ok("1")
}

#[test]
fn a_checkbox_is_set_to_the_state_asked_for() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    driver.set_checked(&css("#agree"), true).expect("checks");
    assert_eq!(
        driver.element_checked(&css("#agree")).expect("reads"),
        Some(true)
    );
    driver.set_checked(&css("#agree"), false).expect("unchecks");
    assert_eq!(
        driver.element_checked(&css("#agree")).expect("reads"),
        Some(false)
    );
}

#[test]
fn a_box_that_cannot_be_checked_fails_the_step() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let not_a_box = refusal(driver.set_checked(&css("#plain"), true));
    assert!(
        not_a_box.contains("is not a checkbox, radio, or switch"),
        "{not_a_box}"
    );

    let disabled = refusal(driver.set_checked(&css("#locked"), true));
    assert!(
        disabled.contains("did not become checked: it reads unchecked"),
        "{disabled}"
    );
}

#[test]
fn several_options_are_selected_together() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    driver
        .select_options(&css("#tags"), &options(&["Red", "Blue"]))
        .expect("both options are selected");

    let selected = driver.selected_options(&css("#tags")).expect("reads");
    assert_eq!(selected, Some(options(&["Red", "Blue"])));
}

#[test]
fn a_selection_that_cannot_be_made_is_refused_by_name() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    for (target, names, reason) in [
        ("#plain", &["Red"][..], "is not a <select>"),
        (
            "#one",
            &["Red", "Green"][..],
            "does not allow multiple options",
        ),
        ("#tags", &["Red", "Pink"][..], "no option matching 'Pink'"),
        (
            "#stubborn",
            &["Red", "Green"][..],
            "did not take: asked for 2 option(s), the control now has 0",
        ),
    ] {
        let message = refusal(driver.select_options(&css(target), &options(names)));
        assert!(message.contains(reason), "expected {reason:?}: {message}");
    }
    let untouched = driver.selected_options(&css("#tags")).expect("reads");
    assert_eq!(untouched, Some(Vec::new()), "a typo selects nothing");
}

#[test]
fn a_click_at_a_point_lands_on_the_element_or_is_refused() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let covered = refusal(driver.click_at(&css("#pad"), 10.0, 50.0));
    assert!(covered.contains("is not on the element"), "{covered}");
    assert_eq!(driver.read_text(&css("#out")).expect("reads"), "-");

    let no_box = refusal(driver.click_at(&css("#nobox"), 50.0, 50.0));
    assert!(no_box.contains("has no box to click inside"), "{no_box}");

    driver
        .click_at(&css("#pad"), 75.0, 50.0)
        .expect("the uncovered half takes the click");
    assert_eq!(driver.read_text(&css("#out")).expect("reads"), "hit");
}

#[test]
fn a_key_press_carries_the_modifiers_held() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();
    driver.invoke(&css("#keys")).expect("the field takes focus");

    driver
        .press_key("A", &[KeyMod::Alt, KeyMod::Shift, KeyMod::Meta])
        .expect("the key is pressed");

    let held = driver.read_text(&css("#held")).expect("reads");
    assert!(held.contains("alt shift meta"), "the page saw: {held:?}");
}

#[test]
fn a_table_cell_reports_whether_it_can_be_seen() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let shown = driver.element_visible(&cell("Total", "Order 7"));
    assert_eq!(shown.expect("reads"), Some(true));
    let transparent = driver.element_visible(&cell("Total", "Order 8"));
    assert_eq!(transparent.expect("reads"), Some(false));
}

#[test]
fn a_cell_that_is_not_one_cell_is_an_error_not_a_miss() {
    if !e2e_enabled() {
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = open_fixture();

    let two_rows = refusal(driver.element_visible(&cell("Total", "Order 9")));
    assert!(
        two_rows.contains("row anchor 'Order 9' matches 2 rows"),
        "{two_rows}"
    );
    let two_columns = refusal(driver.element_visible(&cell("Qty", "Order 7")));
    assert!(
        two_columns.contains("column header 'Qty' is not unique"),
        "{two_columns}"
    );
}
