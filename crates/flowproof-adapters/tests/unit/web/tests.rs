//! Unit tests for `src/web.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use std::cell::RefCell;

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

fn sample(ready: bool, targets: &[&str]) -> super::SceneSample {
    super::SceneSample {
        ready,
        entries: targets
            .iter()
            .map(|target| serde_json::json!({ "target": target, "actionable": true }))
            .collect(),
    }
}

fn targets_of(entries: &[serde_json::Value]) -> Vec<String> {
    super::scene_shape(entries)
        .into_iter()
        .map(str::to_string)
        .collect()
}

/// The Tricentis failure this exists to prevent. `#get_truck` navigates to
/// a page that renders every vehicle form and hides the irrelevant ones in
/// script. Read too early, the inventory is the union — a motorcycle
/// `#model` beside the truck's `#payload` — and a model that grounds on
/// `#model` is then blamed for choosing a control that was genuinely
/// listed. The scene must be the settled form, not the union.
#[test]
fn union_of_forms_mid_transition_is_never_returned() {
    let readings = RefCell::new(vec![
        sample(false, &["css:#make", "css:#model", "css:#payload"]),
        sample(true, &["css:#make", "css:#model", "css:#payload"]),
        sample(true, &["css:#make", "css:#payload"]),
        sample(true, &["css:#make", "css:#payload"]),
    ]);
    let mut pauses = 0;
    let entries = super::settled_scene(
        || Ok(readings.borrow_mut().remove(0)),
        || pauses += 1,
        || true,
        20,
        20,
    )
    .expect("settles");
    assert_eq!(targets_of(&entries), vec!["css:#make", "css:#payload"]);
}

/// Two readings that agree while the document is still loading prove
/// nothing — that is exactly the window in which the pre-script union
/// looks stable.
#[test]
fn agreement_before_load_completes_does_not_count_as_settled() {
    let readings = RefCell::new(vec![
        sample(false, &["css:#model"]),
        sample(false, &["css:#model"]),
        sample(true, &["css:#payload"]),
        sample(true, &["css:#payload"]),
    ]);
    let entries = super::settled_scene(
        || Ok(readings.borrow_mut().remove(0)),
        || {},
        || true,
        20,
        20,
    )
    .expect("settles");
    assert_eq!(targets_of(&entries), vec!["css:#payload"]);
}

/// H2's actual fix: a page whose SHAPE already agrees (a static tile
/// grid, say) must NOT be treated as settled while a request is still in
/// flight - the request is what a growing table's rows, or a launchpad's
/// tiles, are waiting on. Before `network_idle` existed, this returned
/// after the first two readings (identical shape, both `ready`); now it
/// must keep polling through every busy round and only return once
/// `network_idle` reports true.
#[test]
fn a_pending_request_is_not_settled_even_when_the_shape_already_agrees() {
    let round = std::cell::Cell::new(0usize);
    let mut pauses = 0;
    // Busy for the first 4 readings (rounds 0-3 inclusive of the initial
    // sample), idle from the 5th on - same shape throughout, so shape
    // agreement was never the obstacle.
    let entries = super::settled_scene(
        || {
            let n = round.get();
            round.set(n + 1);
            Ok(super::SceneSample {
                ready: true,
                entries: vec![serde_json::json!({"target": "css:#row"})],
            })
        },
        || pauses += 1,
        || round.get() > 4,
        2,
        20,
    )
    .expect("settles once idle");
    assert_eq!(targets_of(&entries), vec!["css:#row"]);
    assert!(
        pauses > 2,
        "must keep polling past the quiet-page bound while a request is in flight, \
             got only {pauses} pauses"
    );
}

/// The other half of the same fix: busy forever still gives up, bounded
/// by `busy_rounds` rather than hanging indefinitely on a page whose
/// network truly never quiets (a live websocket, a polling widget).
#[test]
fn a_request_that_never_finishes_is_still_bounded() {
    let mut pauses = 0;
    let entries = super::settled_scene(
        || {
            Ok(super::SceneSample {
                ready: true,
                entries: vec![serde_json::json!({"target": "css:#row"})],
            })
        },
        || pauses += 1,
        || false,
        2,
        5,
    )
    .expect("gives up cleanly");
    assert_eq!(
        pauses, 5,
        "bounded by busy_rounds, not left to hang forever"
    );
    assert_eq!(targets_of(&entries), vec!["css:#row"]);
}

/// A long-poll or a request whose finish never arrives is background
/// traffic once it outlives the loading window. Counting it forever made
/// every text check and authored step wait out the busy bound.
#[test]
fn a_request_open_past_the_loading_window_no_longer_counts_as_busy() {
    let activity = super::NetworkActivity::default();
    let t0 = std::time::Instant::now();
    activity.started_at("long-poll", t0);
    assert!(!activity.idle_at(t0 + std::time::Duration::from_secs(1)));
    assert!(activity.idle_at(t0 + super::LOADING_REQUEST_WINDOW));
    // A new request still counts, from its own start.
    let t1 = t0 + std::time::Duration::from_secs(6);
    activity.started_at("odata-batch", t1);
    assert!(!activity.idle_at(t1));
    activity.finished("odata-batch");
    assert!(activity.idle_at(t1));
}

#[test]
fn streams_and_sockets_never_count_as_loading() {
    use headless_chrome::protocol::cdp::Network::ResourceType;
    for kind in [
        ResourceType::EventSource,
        ResourceType::WebSocket,
        ResourceType::Media,
    ] {
        assert!(
            super::NetworkActivity::is_long_lived(Some(&kind)),
            "{kind:?}"
        );
    }
    for kind in [Some(ResourceType::Xhr), Some(ResourceType::Fetch), None] {
        assert!(
            !super::NetworkActivity::is_long_lived(kind.as_ref()),
            "{kind:?}"
        );
    }
}

/// A page that never goes quiet must still yield a scene. Recording it is
/// better than hanging on a carousel that will rotate forever.
#[test]
fn a_page_that_never_settles_returns_its_newest_reading_within_the_bound() {
    let round = std::cell::Cell::new(0usize);
    let mut pauses = 0;
    let entries = super::settled_scene(
        || {
            let n = round.get();
            round.set(n + 1);
            // A carousel: one slide's target replaced on every reading, so
            // no two consecutive shapes ever agree.
            Ok(super::SceneSample {
                ready: true,
                entries: vec![
                    serde_json::json!({"target": "css:#make"}),
                    serde_json::json!({"target": format!("css:#slide{n}")}),
                ],
            })
        },
        || pauses += 1,
        || true,
        3,
        3,
    )
    .expect("gives up cleanly");
    assert_eq!(pauses, 3, "bounded by the round count, not by the page");
    assert_eq!(targets_of(&entries), vec!["css:#make", "css:#slide3"]);
}

/// Text and values churn on a live page without changing which elements
/// exist. Waiting for those to hold still would wait forever, so the
/// shape deliberately ignores them.
#[test]
fn churning_text_does_not_prevent_settling() {
    let readings = RefCell::new(vec![
        super::SceneSample {
            ready: true,
            entries: vec![serde_json::json!({"target": "css:#clock", "text": "12:00:01"})],
        },
        super::SceneSample {
            ready: true,
            entries: vec![serde_json::json!({"target": "css:#clock", "text": "12:00:02"})],
        },
    ]);
    let mut pauses = 0;
    let entries = super::settled_scene(
        || Ok(readings.borrow_mut().remove(0)),
        || pauses += 1,
        || true,
        20,
        20,
    )
    .expect("settles");
    assert_eq!(pauses, 1, "settles on the first comparison");
    assert_eq!(entries[0]["text"], "12:00:02");
}

/// The single-round-trip probes exist because the CDP transport pays a
/// fixed latency per call; this pins WHICH locator shapes they cover.
/// A cell or scoped locator must return `None` — their resolution
/// (tag-then-find, ambiguity as a hard error) lives on the
/// element-handle path, and a JS mirror that silently diverged would
/// resolve a different element than the action then operates on.
#[test]
fn js_resolver_covers_css_and_text_and_declines_cell_and_scope() {
    let css = super::WebLocator {
        css: Some("#order".into()),
        text: None,
        nth: Some(2),
        cell: None,
        scope: None,
        role: None,
    };
    let resolver = super::WebAppDriver::js_resolver(&css).expect("css is fast-path");
    assert!(resolver.contains("\"#order\""));
    assert!(resolver.contains("querySelectorAll"), "nth needs the list");

    let text = super::WebLocator {
        css: None,
        text: Some("Greet".into()),
        nth: None,
        cell: None,
        scope: None,
        role: None,
    };
    let resolver = super::WebAppDriver::js_resolver(&text).expect("text is fast-path");
    // The SAME xpath ladder the element-handle path walks.
    for xpath in super::text_xpaths("Greet") {
        assert!(
            resolver.contains(&serde_json::Value::from(xpath.as_str()).to_string()),
            "every rung travels into the page"
        );
    }

    let cell = super::WebLocator {
        css: None,
        text: None,
        nth: None,
        cell: Some(flowproof_driver::CellQuery {
            column: "Total".into(),
            anchor: "Order 7".into(),
            also: Vec::new(),
            column_field: None,
            row_id: None,
        }),
        scope: None,
        role: None,
    };
    assert!(
        super::WebAppDriver::js_resolver(&cell).is_none(),
        "cells stay on the element-handle path"
    );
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

#[test]
fn text_xpath_ladder_orders_exact_label_prefix_then_case_insensitive() {
    let rungs = super::text_xpaths("Close Account");
    assert_eq!(rungs.len(), 8);
    let soft = "\u{00ad}";
    // Rung 1: exact own-text after dropping layout-only soft hyphens.
    assert!(rungs[0].contains(&format!(
        "text()[normalize-space(translate(., '{soft}', ''))='Close Account']"
    )));
    // Rung 3: label association — wrapping form and for/id pairing.
    assert!(rungs[2].contains(&format!(
        "//label[normalize-space(translate(., '{soft}', ''))='Close Account']//input"
    )));
    assert!(rungs[2].contains(&format!(
        "//input[@id = //label[normalize-space(translate(., '{soft}', ''))='Close Account']/@for]"
    )));
    assert!(rungs[2].contains("//select"));
    // Rung 6: label prefix — `Name` finds the field labelled `Name:`.
    assert!(rungs[5].contains(&format!(
        "starts-with(normalize-space(translate(., '{soft}', '')), 'Close Account')"
    )));
    // Rungs 7-8: case-insensitive fallbacks compare lowercased text.
    assert!(rungs[6].contains(&format!(
            "translate(normalize-space(translate(., '{soft}', '')), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz')='close account'"
        )));
    assert!(rungs[6].contains("translate(translate(@aria-label"));
    assert!(rungs[7].contains("starts-with(translate(normalize-space(translate(."));
    // No case-sensitive rung performs case folding: exact still wins
    // before the lowercased fallback rungs.
    for rung in &rungs[..6] {
        assert!(
            !rung.contains("ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
            "case-sensitive rung performs case folding: {rung}"
        );
    }
}

#[test]
fn text_xpath_ladder_matches_button_type_inputs_by_value() {
    let rungs = super::text_xpaths("Login");
    let soft = "\u{00ad}";
    const TYPES: &str = "(@type='submit' or @type='button' or @type='reset')";
    // Exact rungs (1-2): @value equality, gated to button-type inputs.
    for rung in [&rungs[0], &rungs[1]] {
        assert!(
            rung.contains(&format!(
                "//input[{TYPES} and translate(@value, '{soft}', '')='Login']"
            )),
            "exact rung missing value branch: {rung}"
        );
    }
    // Prefix rungs (4-5): starts-with on @value.
    for rung in [&rungs[3], &rungs[4]] {
        assert!(
            rung.contains(&format!(
                "//input[{TYPES} and starts-with(translate(@value, '{soft}', ''), 'Login')]"
            )),
            "prefix rung missing value branch: {rung}"
        );
    }
    // CI rungs (7-8): soft-hyphen-stripped, translate()-lowered @value comparison.
    assert!(rungs[6].contains(&format!(
            "//input[{TYPES} and translate(translate(@value, '{soft}', ''), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz')='login']"
        )));
    assert!(rungs[7].contains(&format!(
            "//input[{TYPES} and starts-with(translate(translate(@value, '{soft}', ''), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz'), 'login')]"
        )));
    // Label-association rungs (3, 6) never consult @value.
    assert!(!rungs[2].contains("@value"));
    assert!(!rungs[5].contains("@value"));
    // The gate is exactly the three button-ish types: no text inputs by
    // value, no input[type=image]/@alt.
    for rung in &rungs {
        assert!(
            !rung.contains("@type='image'"),
            "image input leaked: {rung}"
        );
        assert!(!rung.contains("@alt"), "alt matching leaked: {rung}");
    }
}

#[test]
fn base64_matches_the_standard_alphabet_and_padding() {
    // RFC 4648 vectors.
    for (input, want) in [
        (&b""[..], ""),
        (b"f", "Zg=="),
        (b"fo", "Zm8="),
        (b"foo", "Zm9v"),
        (b"foob", "Zm9vYg=="),
        (b"fooba", "Zm9vYmE="),
        (b"foobar", "Zm9vYmFy"),
    ] {
        assert_eq!(super::base64_encode(input), want);
    }
    // Binary-safe (high bytes map into +/ territory).
    assert_eq!(super::base64_encode(&[0xfb, 0xff, 0xfe]), "+//+");
}

/// The #489 bug: a file that finished (and lost its `.crdownload`
/// suffix) before anything was ever claimed must show up as new. This
/// is the fast-download race — the file is on disk by the time
/// `current` is sampled, but the claimed set is still empty because
/// nothing has matched yet.
#[test]
fn file_present_but_never_claimed_is_new() {
    let current = vec![std::path::PathBuf::from("/downloads/report.xlsx")];
    let claimed = std::collections::HashSet::new();
    assert_eq!(
        super::unclaimed_downloads(&current, &claimed),
        vec![&std::path::PathBuf::from("/downloads/report.xlsx")]
    );
}

/// A file already matched by an earlier `wait_for_download` call must
/// not be re-offered — this is what keeps a single download from being
/// reported twice once it has been claimed.
#[test]
fn already_claimed_file_is_excluded() {
    let path = std::path::PathBuf::from("/downloads/report.xlsx");
    let current = vec![path.clone()];
    let claimed = std::collections::HashSet::from([path]);
    assert_eq!(
        super::unclaimed_downloads(&current, &claimed),
        Vec::<&std::path::PathBuf>::new()
    );
}

/// The #483 sequential-download contract, re-proven under the new
/// persistent-state model: once A has been claimed, a directory
/// containing both A and B yields only B as new — the second call
/// gets the second file, not the first file again.
#[test]
fn sequential_downloads_yield_only_the_second_file_after_the_first_is_claimed() {
    let a = std::path::PathBuf::from("/downloads/a.xlsx");
    let b = std::path::PathBuf::from("/downloads/b.xlsx");
    let current = vec![a.clone(), b.clone()];
    let claimed = std::collections::HashSet::from([a]);
    assert_eq!(super::unclaimed_downloads(&current, &claimed), vec![&b]);
}

/// No files in the directory yet: nothing to report, and no error.
#[test]
fn empty_current_yields_empty_result() {
    let current: Vec<std::path::PathBuf> = Vec::new();
    let claimed = std::collections::HashSet::new();
    assert_eq!(
        super::unclaimed_downloads(&current, &claimed),
        Vec::<&std::path::PathBuf>::new()
    );
}

/// Two unclaimed files landing at once is not this function's problem
/// to reject — `wait_for_download` treats more than one result as an
/// error, but the comparison function itself must report both so that
/// caller can see the ambiguity.
#[test]
fn multiple_unclaimed_files_are_all_returned() {
    let a = std::path::PathBuf::from("/downloads/a.xlsx");
    let b = std::path::PathBuf::from("/downloads/b.xlsx");
    let current = vec![a.clone(), b.clone()];
    let claimed = std::collections::HashSet::new();
    let mut got = super::unclaimed_downloads(&current, &claimed);
    got.sort();
    assert_eq!(got, vec![&a, &b]);
}

fn bare_locator() -> super::WebLocator {
    super::WebLocator {
        css: None,
        text: None,
        nth: None,
        cell: None,
        scope: None,
        role: None,
    }
}

/// A locator's text is what a "no element for ..." failure shows, so each
/// shape has to name what was looked for in the words the flow used.
#[test]
fn a_locator_names_what_it_looks_for() {
    let css = super::WebLocator {
        css: Some("#order".into()),
        nth: Some(2),
        ..bare_locator()
    };
    assert_eq!(css.to_string(), "css '#order' (match #2)");

    let text = super::WebLocator {
        text: Some("Greet".into()),
        ..bare_locator()
    };
    assert_eq!(text.to_string(), "text 'Greet'");

    assert_eq!(bare_locator().to_string(), "empty locator");
}

#[test]
fn a_cell_locator_names_its_column_and_row() {
    let cell = super::WebLocator {
        cell: Some(flowproof_driver::CellQuery {
            column: "Total".into(),
            anchor: "Order 7".into(),
            also: Vec::new(),
            column_field: None,
            row_id: None,
        }),
        ..bare_locator()
    };
    assert_eq!(
        cell.to_string(),
        "the \"Total\" column of the row containing \"Order 7\""
    );
}

/// The inner target of a scoped locator is named by its css, then its id,
/// then its text, the same order the driver resolves it in.
#[test]
fn a_scoped_locator_names_its_inner_target_and_container() {
    let scope = |inner_id: Option<&str>, inner_text: Option<&str>| super::WebLocator {
        scope: Some(flowproof_driver::ScopeQuery {
            container: "card".into(),
            anchor: "Order 7".into(),
            also: Vec::new(),
            inner_css: None,
            inner_id: inner_id.map(str::to_string),
            inner_text: inner_text.map(str::to_string),
            container_id: None,
        }),
        ..bare_locator()
    };
    assert_eq!(
        scope(Some("pay"), Some("Pay now")).to_string(),
        "the \"#pay\" in the card containing \"Order 7\""
    );
    assert_eq!(
        scope(None, Some("Pay now")).to_string(),
        "the \"Pay now\" in the card containing \"Order 7\""
    );
}

#[test]
fn an_a11y_locator_names_its_role_name_and_ancestor() {
    let role = |ancestor: Option<&str>| super::WebLocator {
        role: Some(super::A11yLocator {
            role: "button".into(),
            name: "Save".into(),
            ancestor_name: ancestor.map(str::to_string),
            ancestor_role: None,
        }),
        ..bare_locator()
    };
    assert_eq!(role(None).to_string(), "a11y role 'button' name 'Save'");
    assert_eq!(
        role(Some("Billing")).to_string(),
        "a11y role 'button' name 'Save' inside 'Billing'"
    );
}

/// A selector with nothing a page can be searched by is refused with the
/// reason, not treated as "not found".
#[test]
fn a_selector_with_nothing_to_search_by_is_refused() {
    let selector = flowproof_driver::UiaSelector {
        control_type: Some("Button".into()),
        ..Default::default()
    };
    let Err(DriverError::Browser(message)) = super::WebAppDriver::locator(&selector) else {
        panic!("a selector with only a control type has no web locator");
    };
    assert!(
        message.contains("has no css, automation_id, or text"),
        "{message}"
    );
    assert!(message.contains("control_type=Button"), "{message}");
}

/// XPath 1.0 has no escape for a quote inside a string literal: text with
/// one kind of quote is wrapped in the other, and text with both is joined
/// from pieces.
#[test]
fn xpath_literals_survive_both_kinds_of_quote() {
    assert_eq!(super::xpath_literal("Save"), "'Save'");
    assert_eq!(super::xpath_literal("Don't save"), "\"Don't save\"");
    assert_eq!(
        super::xpath_literal("Don't \"save\""),
        "concat('Don', \"'\", 't \"save\"')"
    );
}

#[test]
fn a_scroll_failure_names_the_edge_it_was_heading_for() {
    assert_eq!(super::edge_word(true), "bottom");
    assert_eq!(super::edge_word(false), "top");
}

fn downloads_dir(name: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("flowproof-web-unit-{name}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

/// Chrome names a download `<name>.crdownload` until it completes, so a
/// file still carrying that suffix is not a finished download.
#[test]
fn a_file_still_downloading_is_not_listed_as_finished() {
    let dir = downloads_dir("finished");
    std::fs::write(dir.join("report.xlsx"), b"done").expect("finished file");
    std::fs::write(dir.join("big.zip.crdownload"), b"part").expect("partial file");

    let finished = super::list_finished_downloads(&dir).expect("the directory is readable");

    assert_eq!(finished, vec![dir.join("report.xlsx")]);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_missing_downloads_directory_is_an_error() {
    let dir = downloads_dir("missing");
    std::fs::remove_dir_all(&dir).expect("remove");

    let Err(DriverError::Browser(message)) = super::list_finished_downloads(&dir) else {
        panic!("a directory that is not there cannot be listed");
    };
    assert!(
        message.contains("reading the downloads directory"),
        "{message}"
    );
}

/// A file nobody is writing to reads the same size twice; a file that is
/// not there has no size to compare.
#[test]
fn a_file_that_is_not_being_written_has_a_stable_size() {
    let dir = downloads_dir("stable");
    let file = dir.join("report.xlsx");
    std::fs::write(&file, b"done").expect("file");

    assert!(super::is_size_stable(&file));
    assert!(!super::is_size_stable(&dir.join("never-written.xlsx")));
    std::fs::remove_dir_all(&dir).ok();
}
