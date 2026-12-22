//! Unit tests for `src/web.rs`. Compiled as that file's `startup_tab_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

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
