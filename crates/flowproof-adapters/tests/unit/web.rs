//! Unit tests for `src/web.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use flowproof_driver::DriverError;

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
