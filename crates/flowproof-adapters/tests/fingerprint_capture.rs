//! `WebAppDriver::fingerprint` against a real browser (plans/014): what the
//! target is, labels never values. Opt-in via FLOWPROOF_E2E=1, like
//! `a11y_capture.rs`.

use flowproof_driver::{AppDriver, UiaSelector};

const FIXTURE: &str = r#"<!doctype html><html><head><title>Enter Vehicle Data</title></head><body>
    <label for="make">Make</label>
    <select id="make" name="make"><option>Audi</option><option>Volvo</option></select>
    <label for="user">User</label>
    <input id="user" name="username" value="typed-secret-4711">
    <button id="next">  Next
      step </button>
    </body></html>"#;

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

#[test]
fn fingerprints_describe_the_control_and_never_its_value() {
    if std::env::var("FLOWPROOF_E2E").as_deref() != Ok("1") {
        eprintln!("skipping fingerprint capture: set FLOWPROOF_E2E=1 to run it");
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = flowproof_adapters::WebAppDriver::new().expect("browser launches");
    let origin = serve(FIXTURE);
    driver
        .launch(&origin, "", std::time::Duration::from_secs(30))
        .expect("page opens");
    let mut fingerprint = |css: &str| {
        driver
            .fingerprint(&UiaSelector::css(css))
            .expect("fingerprint does not error")
            .expect("the control is described")
    };

    let make = fingerprint("#make");
    assert_eq!(
        make.kind.as_deref(),
        Some("select"),
        "a dropdown, not a text box"
    );
    assert_eq!(make.name.as_deref(), Some("make"));
    assert_eq!(
        make.label.as_deref(),
        Some("Make"),
        "its label, not its options"
    );
    assert_eq!(make.title.as_deref(), Some("Enter Vehicle Data"));
    assert_eq!(make.app.as_deref(), Some(origin.as_str()));

    let user = fingerprint("#user");
    assert_eq!(user.kind.as_deref(), Some("input[text]"));
    assert_eq!(user.label.as_deref(), Some("User"));
    assert!(
        !format!("{user:?}").contains("typed-secret-4711"),
        "an input's value is never read: {user:?}"
    );

    let next = fingerprint("#next");
    assert_eq!(next.kind.as_deref(), Some("button"));
    assert_eq!(
        next.label.as_deref(),
        Some("Next step"),
        "whitespace collapsed"
    );
}

const FRAMED: &str = r#"<!doctype html><html><head><title>Launchpad</title></head><body>
    <iframe title="Application" style="width:400px;height:200px" srcdoc='<title>Change Info Record</title><body>
      <label for="pw">Password</label><input id="pw" type="password" value="framed-secret-0815">
      <button id="go">Sign in</button></body>'></iframe>
    </body></html>"#;

/// #910: a target inside a same-origin frame (SAP WebGUI inside the Fiori
/// launchpad) is described too, by the frame's own resolver - labels, never
/// values - and `title` stays the tab's page, as for any other target.
#[test]
fn fingerprints_describe_a_control_inside_a_frame() {
    if std::env::var("FLOWPROOF_E2E").as_deref() != Ok("1") {
        eprintln!("skipping framed fingerprint capture: set FLOWPROOF_E2E=1 to run it");
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = flowproof_adapters::WebAppDriver::new().expect("browser launches");
    let origin = serve(FRAMED);
    driver
        .launch(&origin, "", std::time::Duration::from_secs(30))
        .expect("page opens");
    let framed = |css: &str| UiaSelector {
        frame: Some(flowproof_driver::FrameQuery {
            frame: "Application".into(),
            inner_css: Some(css.into()),
            inner_id: None,
            inner_text: None,
        }),
        ..Default::default()
    };
    // The frame's document loads after the page; read until it is in.
    let mut fingerprint = |css: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let seen = driver
                .fingerprint(&framed(css))
                .expect("fingerprint does not error");
            if seen.is_some() || std::time::Instant::now() > deadline {
                break seen.expect("the framed control is described");
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    };

    let pw = fingerprint("#pw");
    assert_eq!(pw.kind.as_deref(), Some("input[password]"));
    assert_eq!(pw.label.as_deref(), Some("Password"));
    assert_eq!(pw.title.as_deref(), Some("Launchpad"), "the tab's page");
    assert!(
        !format!("{pw:?}").contains("framed-secret-0815"),
        "a framed input's value is never read: {pw:?}"
    );

    let go = fingerprint("#go");
    assert_eq!(go.kind.as_deref(), Some("button"));
    assert_eq!(go.label.as_deref(), Some("Sign in"));

    assert_eq!(
        driver
            .fingerprint(&framed("#missing"))
            .expect("fingerprint does not error"),
        None,
        "a framed target that is not there describes nothing"
    );
}

/// A stand-in for SAPUI5's control registry: `sap.ui.require` hands back
/// `sap/ui/core/Element`, whose `getElementById` knows the page's controls.
const UI5: &str = r##"<!doctype html><html><head><title>Home</title></head><body>
    <a id="__tile5" data-sap-ui="__tile5" role="link" href="#tile">
      <span class="title">Procurement Overview</span></a>
    <span id="__text1" data-sap-ui="__text1">Not a root</span>
    <button id="plain">Plain</button>
    <script>
      const classes = { "__tile5": "sap.m.GenericTile", "__text1": "sap.m.Text" };
      const control = id => classes[id] && {
        // __text1's control renders elsewhere: its element is not its root.
        getDomRef: () => id === "__text1" ? document.body : document.getElementById(id),
        getMetadata: () => ({ getName: () => classes[id] }),
      };
      window.sap = { ui: { require: name =>
        name === "sap/ui/core/Element" ? { getElementById: control } : undefined } };
    </script>
    </body></html>"##;

/// #912: a UI5 control's root element names its control class, which tools
/// like Tosca type it by (a tile is `<a role="link">` but drives as a
/// Button). An element that is not the control's root, and a plain element,
/// name none.
#[test]
fn fingerprints_name_the_ui5_control_of_its_root_element() {
    if std::env::var("FLOWPROOF_E2E").as_deref() != Ok("1") {
        eprintln!("skipping UI5 fingerprint capture: set FLOWPROOF_E2E=1 to run it");
        return;
    }
    let _guard = flowproof_adapters::SharedBrowserGuard::new();
    let mut driver = flowproof_adapters::WebAppDriver::new().expect("browser launches");
    let origin = serve(UI5);
    driver
        .launch(&origin, "", std::time::Duration::from_secs(30))
        .expect("page opens");
    let mut fingerprint = |css: &str| {
        driver
            .fingerprint(&UiaSelector::css(css))
            .expect("fingerprint does not error")
            .expect("the control is described")
    };

    let tile = fingerprint("#__tile5");
    assert_eq!(tile.kind.as_deref(), Some("a[role=link]"));
    assert_eq!(tile.ui5_type.as_deref(), Some("sap.m.GenericTile"));

    let inner = fingerprint("#__tile5 .title");
    assert_eq!(inner.kind.as_deref(), Some("span"));
    assert_eq!(inner.ui5_type, None, "inside a control, not its root");

    assert_eq!(
        fingerprint("#__text1").ui5_type,
        None,
        "registered, but this element is not where the control renders"
    );
    assert_eq!(fingerprint("#plain").ui5_type, None, "no UI5 control");
}
