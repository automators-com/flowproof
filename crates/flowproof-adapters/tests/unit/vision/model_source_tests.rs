//! Unit tests for `src/vision/ocrs_engine.rs`. Compiled as that file's `model_source_tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::*;

#[test]
fn models_come_from_our_own_release() {
    let url = model_url(DETECTION_MODEL.1);
    assert_eq!(
        url,
        "https://github.com/automators-com/flowproof/releases/download/\
             ocrs-models-2026-09-13/text-detection.onnx"
    );
    for url in [model_url(DETECTION_MODEL.1), model_url(RECOGNITION_MODEL.1)] {
        assert!(!url.contains("s3") && !url.contains("huggingface"), "{url}");
    }
}

/// Serves `body` to every request on a local port; counts requests.
fn serve(body: Vec<u8>) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/model.rten", listener.local_addr().expect("addr"));
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let body = body.clone();
            std::thread::spawn(move || {
                let mut request = [0u8; 4096];
                let _ = stream.read(&mut request);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            });
        }
    });
    (url, hits)
}

fn fresh_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "flowproof-ocrs-{tag}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// A model of `bytes`, pinned to their own checksum.
fn pinned(bytes: &[u8]) -> Model {
    let sha = Box::leak(sha256_hex(bytes).into_boxed_str());
    ("model.rten", "model-published.rten", sha)
}

#[test]
fn the_pinned_checksums_are_sha256_hex() {
    for (_, _, sha) in [DETECTION_MODEL, RECOGNITION_MODEL] {
        assert_eq!(sha.len(), 64, "{sha}");
        assert!(sha
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }
}

/// The race behind CI's failing vision tests: two installs of one
/// model at once wrote the same `.part` file, so one rename found it
/// gone or a half-written model was installed.
#[test]
fn many_installs_of_one_model_at_once_all_get_the_whole_model() {
    let body: Vec<u8> = (0..2_000_000u32).map(|i| (i % 251) as u8).collect();
    let (url, _) = serve(body.clone());
    let dir = fresh_dir("race");
    let model = pinned(&body);
    let installs: Vec<_> = (0..8)
        .map(|_| {
            let (dir, url) = (dir.clone(), url.clone());
            std::thread::spawn(move || OcrsEngine::ensure_model_from(&dir, model, &url))
        })
        .collect();
    for install in installs {
        let path = install
            .join()
            .expect("no panic")
            .expect("every install succeeds");
        assert_eq!(path, dir.join("model.rten"));
    }
    assert!(std::fs::read(dir.join("model.rten")).expect("installed") == body);
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .expect("dir")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".part"))
        .collect();
    assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_download_that_is_not_the_pinned_model_is_never_installed() {
    let (url, hits) = serve(b"half a model".to_vec());
    let dir = fresh_dir("wrong");
    let err = OcrsEngine::ensure_model_from(&dir, pinned(b"the whole model"), &url)
        .expect_err("wrong bytes are refused");
    assert!(err.to_string().contains("not the pinned"), "{err}");
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "retried once"
    );
    assert!(!dir.join("model.rten").exists(), "nothing installed");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_damaged_cached_model_is_replaced_and_a_good_one_is_kept() {
    let body = b"the whole model".to_vec();
    let (url, hits) = serve(body.clone());
    let dir = fresh_dir("damaged");
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(dir.join("model.rten"), b"the whole mo").expect("torn model");
    OcrsEngine::ensure_model_from(&dir, pinned(&body), &url).expect("re-downloaded");
    assert_eq!(std::fs::read(dir.join("model.rten")).expect("model"), body);
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    OcrsEngine::ensure_model_from(&dir, pinned(&body), &url).expect("cached");
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "a model that is the pinned bytes is not downloaded again"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A cached model that is not the pinned bytes is never used, even
/// when it cannot be replaced right now (offline): it is a damaged or a
/// different model, and OCR on it reads garbage.
#[test]
fn a_wrong_cached_model_is_refused_when_it_cannot_be_replaced() {
    let dir = fresh_dir("offline");
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(dir.join("text-detection.onnx"), b"cached").expect("cached model");
    let unreachable = "http://127.0.0.1:9/text-detection.onnx";
    let err = OcrsEngine::ensure_model_from(&dir, DETECTION_MODEL, unreachable)
        .expect_err("a wrong model is not used");
    assert!(
        err.to_string().contains("download that file yourself"),
        "{err}"
    );
    assert_eq!(
        std::fs::read(dir.join("text-detection.onnx")).expect("model"),
        b"cached",
        "left for the person to replace"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
