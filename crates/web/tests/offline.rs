//! Tests that never need Chrome or the network.

mod common;

use common::{write, TempDir};
use fastframes_web::cdp::FrameDecoder;
use fastframes_web::discover::find_chrome_in;
use fastframes_web::{
    b64, CacheKey, ChromeIdentity, HtmlCache, ProjectServer, SeekMode, Timeouts, WebError,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

// ---------------------------------------------------------------- discovery

#[cfg(unix)]
fn fake_exe(path: &Path) {
    common::write_exe(path, "#!/bin/sh\nexit 0\n");
}

#[cfg(unix)]
#[test]
fn explicit_chrome_path_wins() {
    let t = TempDir::new("disc-explicit");
    let exe = t.path().join("my-chrome");
    fake_exe(&exe);
    let env_exe = t.path().join("env-chrome");
    fake_exe(&env_exe);
    let got = find_chrome_in(
        Some(&exe),
        Some(env_exe.as_os_str()),
        Some(t.path()),
        None,
        t.path(),
    )
    .unwrap();
    assert_eq!(got, exe);
}

#[test]
fn missing_explicit_path_is_an_error_without_fallback() {
    let t = TempDir::new("disc-missing");
    let missing = t.path().join("nope/chrome");
    let err = find_chrome_in(Some(&missing), None, Some(t.path()), None, t.path()).unwrap_err();
    match err {
        WebError::ChromeNotFound { tried } => assert_eq!(tried, vec![missing]),
        other => panic!("unexpected {other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn env_chrome_comes_next_and_a_missing_env_path_is_an_error() {
    let t = TempDir::new("disc-env");
    let env_exe = t.path().join("env-chrome");
    fake_exe(&env_exe);
    let bin = t.path().join("bin");
    fake_exe(&bin.join("chromium"));
    let path_var = OsString::from(bin.as_os_str());
    let got = find_chrome_in(
        None,
        Some(env_exe.as_os_str()),
        Some(t.path()),
        Some(&path_var),
        t.path(),
    )
    .unwrap();
    assert_eq!(got, env_exe);

    let missing = t.path().join("gone");
    let err = find_chrome_in(
        None,
        Some(missing.as_os_str()),
        Some(t.path()),
        Some(&path_var),
        t.path(),
    )
    .unwrap_err();
    match err {
        WebError::ChromeNotFound { tried } => assert_eq!(tried, vec![missing]),
        other => panic!("unexpected {other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn path_names_follow_the_pinned_order() {
    let t = TempDir::new("disc-path");
    let a = t.path().join("a");
    let b = t.path().join("b");
    // `chromium` in the first PATH dir, `google-chrome` in the second: the
    // name order wins over the directory order.
    fake_exe(&a.join("chromium"));
    fake_exe(&b.join("google-chrome"));
    fake_exe(&b.join("chrome-headless-shell"));
    let path_var = std::env::join_paths([&a, &b]).unwrap();
    let got = find_chrome_in(None, None, Some(t.path()), Some(&path_var), t.path()).unwrap();
    assert_eq!(got, b.join("google-chrome"));

    fake_exe(&a.join("google-chrome-stable"));
    let got = find_chrome_in(None, None, Some(t.path()), Some(&path_var), t.path()).unwrap();
    assert_eq!(got, a.join("google-chrome-stable"));
}

#[cfg(unix)]
#[test]
fn macos_app_locations_come_before_path() {
    let t = TempDir::new("disc-apps");
    let root = t.path().join("root");
    let home = t.path().join("home");
    let bin = t.path().join("bin");
    fake_exe(&bin.join("google-chrome"));
    let home_app = home.join("Applications/Chromium.app/Contents/MacOS/Chromium");
    fake_exe(&home_app);
    let path_var = OsString::from(bin.as_os_str());
    let got = find_chrome_in(None, None, Some(&home), Some(&path_var), &root).unwrap();
    if cfg!(target_os = "macos") {
        assert_eq!(got, home_app);
        let sys_app = root.join("Applications/Google Chrome.app/Contents/MacOS/Google Chrome");
        fake_exe(&sys_app);
        let got = find_chrome_in(None, None, Some(&home), Some(&path_var), &root).unwrap();
        assert_eq!(got, sys_app);
    } else {
        assert_eq!(got, bin.join("google-chrome"));
    }
}

#[cfg(unix)]
#[test]
fn puppeteer_cache_picks_the_highest_version() {
    let t = TempDir::new("disc-pptr");
    let home = t.path().join("home");
    let cache = home.join(".cache/puppeteer/chrome-headless-shell");
    for v in ["linux-9.0.1", "linux-131.0.6778.85", "linux-99.1.2"] {
        fake_exe(
            &cache
                .join(v)
                .join("chrome-headless-shell-linux64/chrome-headless-shell"),
        );
    }
    let got = find_chrome_in(None, None, Some(&home), None, t.path()).unwrap();
    assert_eq!(
        got,
        cache.join("linux-131.0.6778.85/chrome-headless-shell-linux64/chrome-headless-shell")
    );
}

#[test]
fn not_found_lists_every_location_tried() {
    let t = TempDir::new("disc-none");
    let bin = t.path().join("bin");
    let path_var = OsString::from(bin.as_os_str());
    let err = find_chrome_in(None, None, Some(t.path()), Some(&path_var), t.path()).unwrap_err();
    match err {
        WebError::ChromeNotFound { tried } => {
            assert!(
                tried.contains(&bin.join("google-chrome-stable")),
                "{tried:?}"
            );
            assert!(tried.len() >= 5, "{tried:?}");
            let msg = WebError::ChromeNotFound { tried }.to_string();
            assert!(msg.contains("chrome-headless-shell@stable"), "{msg}");
        }
        other => panic!("unexpected {other:?}"),
    }
}

// ---------------------------------------------------------------- base64

/// Small deterministic generator for test data.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

#[test]
fn b64_round_trips_random_buffers() {
    let mut rng = Lcg(7);
    for len in 0..=1024usize {
        let data: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let enc = b64::encode(&data);
        assert_eq!(enc.len(), len.div_ceil(3) * 4);
        assert_eq!(b64::decode(&enc).unwrap(), data, "len {len}");
    }
}

#[test]
fn b64_decodes_a_png_header_and_rejects_garbage() {
    assert_eq!(
        b64::decode("iVBORw0KGgo=").unwrap(),
        b"\x89PNG\r\n\x1a\n".to_vec()
    );
    assert_eq!(b64::encode(b"\x89PNG\r\n\x1a\n"), "iVBORw0KGgo=");
    assert!(b64::decode("iVBOR*0KGgo=").is_err());
    assert!(b64::decode("abc").is_err());
}

// ---------------------------------------------------------------- CDP framing

#[test]
fn cdp_framing_splits_at_every_offset() {
    let msgs: Vec<&[u8]> = vec![
        br#"{"id":1,"result":{}}"#,
        br#"{"method":"Page.loadEventFired","params":{"timestamp":1.5},"sessionId":"S"}"#,
        r#"{"id":2,"result":{"data":"é"}}"#.as_bytes(),
    ];
    let mut stream = Vec::new();
    for m in &msgs {
        stream.extend_from_slice(m);
        stream.push(0);
    }
    for cut in 0..=stream.len() {
        let mut dec = FrameDecoder::new();
        let mut out = dec.push(&stream[..cut]).unwrap();
        out.extend(dec.push(&stream[cut..]).unwrap());
        assert_eq!(out.len(), 3, "cut {cut}");
        for (got, want) in out.iter().zip(&msgs) {
            assert_eq!(got.as_slice(), *want);
        }
    }
    // Byte by byte.
    let mut dec = FrameDecoder::new();
    let mut out = Vec::new();
    for b in &stream {
        out.extend(dec.push(std::slice::from_ref(b)).unwrap());
    }
    assert_eq!(out.len(), 3);
}

#[test]
fn cdp_framing_parses_several_messages_in_one_read_in_order() {
    let mut dec = FrameDecoder::new();
    let out = dec
        .push(b"{\"id\":1}\0{\"id\":2}\0{\"id\":3}\0{\"id\"")
        .unwrap();
    let ids: Vec<i64> = out
        .iter()
        .map(|m| {
            serde_json::from_slice::<serde_json::Value>(m).unwrap()["id"]
                .as_i64()
                .unwrap()
        })
        .collect();
    assert_eq!(ids, vec![1, 2, 3]);
    let out = dec.push(b":4}\0").unwrap();
    assert_eq!(out, vec![b"{\"id\":4}".to_vec()]);
}

// ---------------------------------------------------------------- server

fn http(server: &ProjectServer, raw_target: &str, extra: &str) -> (u16, String, Vec<u8>) {
    let addr = server
        .base_url()
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap()
        .to_string();
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(
        s,
        "GET {raw_target} HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra}\r\n"
    )
    .unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let split = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(buf[..split].to_vec()).unwrap();
    let body = buf[split + 4..].to_vec();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head, body)
}

fn token_prefix(server: &ProjectServer) -> String {
    // base_url = http://127.0.0.1:<port>/<token>/
    let url = server.base_url();
    let path_start = url.trim_start_matches("http://").find('/').unwrap() + "http://".len();
    url[path_start..].to_string()
}

fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn server_serves_files_with_mime_and_ranges() {
    let t = TempDir::new("srv-get");
    let root = t.path().join("doc");
    let body: Vec<u8> = (0u8..100).collect();
    write(&root.join("data.bin"), &body);
    write(&root.join("sub/page.html"), b"<p>hi</p>");
    write(&root.join("sub/style.css"), b"p{}");
    let server = ProjectServer::start(&root).unwrap();
    let base = server.base_url().to_string();
    assert!(base.starts_with("http://127.0.0.1:"), "{base}");
    let prefix = token_prefix(&server);
    let token = prefix.trim_matches('/');
    assert_eq!(token.len(), 32);
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));

    let (st, head, got) = http(&server, &format!("{prefix}sub/page.html"), "");
    assert_eq!(st, 200);
    assert_eq!(got, b"<p>hi</p>");
    assert!(head.contains("Content-Type: text/html"), "{head}");
    assert!(head.contains("Cache-Control: no-store"), "{head}");

    let (st, head, _) = http(&server, &format!("{prefix}sub/style.css"), "");
    assert_eq!(st, 200);
    assert!(head.contains("Content-Type: text/css"), "{head}");

    let (st, head, got) = http(
        &server,
        &format!("{prefix}data.bin"),
        "Range: bytes=10-19\r\n",
    );
    assert_eq!(st, 206);
    assert_eq!(got, (10u8..20).collect::<Vec<_>>());
    assert!(head.contains("Content-Range: bytes 10-19/100"), "{head}");

    let (st, _, got) = http(&server, &format!("{prefix}data.bin"), "Range: bytes=-5\r\n");
    assert_eq!(st, 206);
    assert_eq!(got, (95u8..100).collect::<Vec<_>>());

    let (st, _, _) = http(
        &server,
        &format!("{prefix}data.bin"),
        "Range: bytes=200-\r\n",
    );
    assert_eq!(st, 416);

    // Percent-encoded names inside the root are fine.
    write(&root.join("a b.txt"), b"space");
    let (st, _, got) = http(&server, &format!("{prefix}a%20b.txt"), "");
    assert_eq!(st, 200);
    assert_eq!(got, b"space");

    let (st, _, _) = http(&server, &format!("{prefix}missing.txt"), "");
    assert_eq!(st, 404);
    assert!(server.violations().is_empty(), "{:?}", server.violations());

    let served = server.served();
    assert_eq!(served.get("sub/page.html").unwrap(), &sha_hex(b"<p>hi</p>"));
    assert_eq!(served.get("data.bin").unwrap(), &sha_hex(&body));
    assert_eq!(served.get("a b.txt").unwrap(), &sha_hex(b"space"));
    // Missing files inside the root are recorded as absent.
    assert_eq!(served.get("missing.txt").unwrap(), fastframes_web::ABSENT);
}

#[test]
fn server_refuses_escapes() {
    let t = TempDir::new("srv-esc");
    let root = t.path().join("doc");
    write(&root.join("ok.txt"), b"ok");
    write(&t.path().join("outside.txt"), b"secret");
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/hosts", root.join("hosts-link")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(t.path().join("outside.txt"), root.join("out-link")).unwrap();
    let server = ProjectServer::start(&root).unwrap();
    let prefix = token_prefix(&server);

    let mut attempts = vec![
        format!("{prefix}../outside.txt"),
        format!("{prefix}%2e%2e/outside.txt"),
        format!("{prefix}%2E%2E%2Foutside.txt"),
        format!("{prefix}sub/../../outside.txt"),
        format!("{prefix}/etc/hosts"),
        format!("{prefix}%2Fetc%2Fhosts"),
        "/outside.txt".to_string(),
        "/0123456789abcdef0123456789abcdef/ok.txt".to_string(),
    ];
    if cfg!(unix) {
        attempts.push(format!("{prefix}hosts-link"));
        attempts.push(format!("{prefix}out-link"));
    }
    for target in &attempts {
        let (st, _, body) = http(&server, target, "");
        assert_eq!(st, 404, "{target}");
        assert!(!body.windows(6).any(|w| w == b"secret"), "{target}");
    }
    let violations = server.violations();
    assert_eq!(violations.len(), attempts.len(), "{violations:?}");
    for target in &attempts {
        assert!(
            violations.iter().any(|v| v == target),
            "{target} not in {violations:?}"
        );
    }
    // The good file still works and nothing outside was recorded as served.
    let (st, _, _) = http(&server, &format!("{prefix}ok.txt"), "");
    assert_eq!(st, 200);
    assert_eq!(server.served().keys().collect::<Vec<_>>(), vec!["ok.txt"]);
}

#[test]
fn server_rejects_other_methods_and_garbage() {
    let t = TempDir::new("srv-method");
    let root = t.path().join("doc");
    write(&root.join("ok.txt"), b"ok");
    let server = ProjectServer::start(&root).unwrap();
    let addr = server
        .base_url()
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap()
        .to_string();
    let prefix = token_prefix(&server);
    for req in [
        format!("POST {prefix}ok.txt HTTP/1.1\r\n\r\n"),
        "garbage\r\n\r\n".to_string(),
        format!("HEAD {prefix}ok.txt HTTP/1.1\r\n\r\n"),
    ] {
        let mut s = TcpStream::connect(&addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).unwrap();
        if req.starts_with("HEAD") {
            assert!(buf.starts_with("HTTP/1.1 200"), "{buf}");
            assert!(buf.contains("Content-Length: 2"), "{buf}");
            assert!(buf.ends_with("\r\n\r\n"), "{buf}");
        } else {
            assert!(buf.starts_with("HTTP/1.1 4"), "{buf}");
        }
    }
}

// ---------------------------------------------------------------- cache

fn base_key(t: &Path) -> CacheKey {
    let chrome = t.join("chrome-bin");
    if !chrome.exists() {
        write(&chrome, b"chrome");
    }
    let mut vars = serde_json::Map::new();
    vars.insert("b".into(), 2.into());
    vars.insert("a".into(), serde_json::json!({"y": 1, "x": [1, 2]}));
    CacheKey {
        src: "page.html".into(),
        entry_sha256: "e".repeat(64),
        vars: serde_json::Value::Object(vars),
        viewport: [640, 360],
        transparent: false,
        seek: SeekMode::Auto,
        chrome: ChromeIdentity::of(&chrome).unwrap(),
        allow_network: false,
        map_url: vec![("https://cdn.example/x.js".into(), "a".repeat(64))],
    }
}

#[test]
fn cache_key_covers_every_input() {
    let t = TempDir::new("cache-key");
    let k = base_key(t.path());
    let h = k.hex();
    assert_eq!(h.len(), 32);
    assert_eq!(base_key(t.path()).hex(), h, "stable for equal inputs");

    // Key order inside vars does not matter.
    let mut reordered = k.clone();
    let mut vars = serde_json::Map::new();
    vars.insert("a".into(), serde_json::json!({"x": [1, 2], "y": 1}));
    vars.insert("b".into(), 2.into());
    reordered.vars = serde_json::Value::Object(vars);
    assert_eq!(reordered.hex(), h);

    let mut variants: Vec<(&str, CacheKey)> = Vec::new();
    let mut v = k.clone();
    v.src = "other.html".into();
    variants.push(("src", v));
    let mut v = k.clone();
    v.entry_sha256 = "f".repeat(64);
    variants.push(("entry hash", v));
    let mut v = k.clone();
    v.vars = serde_json::json!({"a": {"y": 1, "x": [1, 3]}, "b": 2});
    variants.push(("vars", v));
    let mut v = k.clone();
    v.viewport = [640, 361];
    variants.push(("viewport", v));
    let mut v = k.clone();
    v.transparent = true;
    variants.push(("transparent", v));
    for mode in [
        SeekMode::Timelines,
        SeekMode::Animations,
        SeekMode::Function,
    ] {
        let mut v = k.clone();
        v.seek = mode;
        variants.push(("seek", v));
    }
    let mut v = k.clone();
    v.chrome.path = PathBuf::from("/other/chrome");
    variants.push(("chrome path", v));
    let mut v = k.clone();
    v.chrome.len += 1;
    variants.push(("chrome len", v));
    let mut v = k.clone();
    v.chrome.mtime_ns += 1;
    variants.push(("chrome mtime", v));
    let mut v = k.clone();
    v.chrome.args = vec!["--disable-gpu".into()];
    variants.push(("chrome args", v));
    let mut v = k.clone();
    v.allow_network = true;
    variants.push(("allow_network", v));
    let mut v = k.clone();
    v.map_url[0].1 = "b".repeat(64);
    variants.push(("map-url file hash", v));
    let mut v = k.clone();
    v.map_url[0].0 = "https://cdn.example/y.js".into();
    variants.push(("map-url url", v));
    let mut v = k.clone();
    v.map_url.clear();
    variants.push(("map-url entry", v));

    let mut seen = std::collections::BTreeSet::new();
    seen.insert(h.clone());
    for (what, v) in &variants {
        let vh = v.hex();
        assert_ne!(vh, h, "{what} does not change the key");
        assert!(seen.insert(vh), "{what} collides with another variant");
    }
}

#[test]
fn cache_key_map_order_is_irrelevant() {
    let t = TempDir::new("cache-map-order");
    let mut a = base_key(t.path());
    a.map_url = vec![("u1".into(), "1".into()), ("u2".into(), "2".into())];
    let mut b = a.clone();
    b.map_url.reverse();
    assert_eq!(a.hex(), b.hex());
}

#[test]
fn html_cache_round_trips_and_resets_on_changed_files() {
    let t = TempDir::new("cache-dir");
    let doc = t.path().join("doc");
    write(&doc.join("page.html"), b"<html>");
    write(&doc.join("style.css"), b"body{}");
    let key = base_key(t.path());

    let cache = HtmlCache::open(&doc, &key, Some("HeadlessChrome/1")).unwrap();
    assert!(cache.dir().starts_with(doc.join(".fastframes/cache/html")));
    assert!(cache.dir().ends_with(key.hex()));
    assert!(cache.get(0).is_none());
    cache.put(0, &frame(0)).unwrap();
    cache.put(-3, &frame(3)).unwrap();
    let mut files = BTreeMap::new();
    files.insert("style.css".to_string(), sha_hex(b"body{}"));
    cache.record_files(&files).unwrap();
    assert_eq!(cache.get(0).unwrap(), frame(0));
    assert_eq!(cache.get(-3).unwrap(), frame(3));
    assert!(cache.get(1).is_none());
    let meta: serde_json::Value =
        serde_json::from_slice(&std::fs::read(cache.dir().join("meta.json")).unwrap()).unwrap();
    assert_eq!(meta["format"], "fastframes-html-cache");
    assert_eq!(meta["version"], 2);
    assert_eq!(meta["chrome_product"], "HeadlessChrome/1");
    drop(cache);

    // Unchanged files: frames survive a reopen, with or without a product.
    let cache = HtmlCache::open(&doc, &key, None).unwrap();
    assert_eq!(cache.get(0).unwrap(), frame(0));
    // Each handle keeps its own manifest; together they list every file.
    let mut more = BTreeMap::new();
    more.insert("page.html".to_string(), sha_hex(b"<html>"));
    cache.record_files(&more).unwrap();
    let mut listed = std::collections::BTreeSet::new();
    for e in std::fs::read_dir(cache.dir()).unwrap() {
        let p = e.unwrap().path();
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        if name.starts_with("manifest") && name.ends_with(".json") {
            let m: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
            listed.extend(m["files"].as_object().unwrap().keys().cloned());
        }
    }
    assert_eq!(listed.len(), 2, "{listed:?}");
    drop(cache);

    // Edit a referenced file: the directory is deleted and rebuilt.
    write(&doc.join("style.css"), b"body{color:red}");
    let cache = HtmlCache::open(&doc, &key, None).unwrap();
    assert!(
        cache.get(0).is_none(),
        "stale frame survived a changed css file"
    );
    assert!(cache.get(-3).is_none());
    drop(cache);

    // A deleted referenced file also resets.
    let cache = HtmlCache::open(&doc, &key, None).unwrap();
    cache.put(5, &frame(5)).unwrap();
    let mut files = BTreeMap::new();
    files.insert("gone.js".to_string(), sha_hex(b"x"));
    write(&doc.join("gone.js"), b"x");
    cache.record_files(&files).unwrap();
    drop(cache);
    std::fs::remove_file(doc.join("gone.js")).unwrap();
    let cache = HtmlCache::open(&doc, &key, None).unwrap();
    assert!(cache.get(5).is_none());
    drop(cache);

    // A different Chrome product resets as well.
    let cache = HtmlCache::open(&doc, &key, Some("HeadlessChrome/1")).unwrap();
    cache.put(1, &frame(1)).unwrap();
    cache.record_files(&BTreeMap::new()).unwrap();
    drop(cache);
    let cache = HtmlCache::open(&doc, &key, Some("HeadlessChrome/2")).unwrap();
    assert!(cache.get(1).is_none());
}

#[test]
fn html_cache_without_manifest_is_reset() {
    let t = TempDir::new("cache-nomanifest");
    let doc = t.path().join("doc");
    std::fs::create_dir_all(&doc).unwrap();
    let key = base_key(t.path());
    let cache = HtmlCache::open(&doc, &key, None).unwrap();
    cache.put(2, &frame(2)).unwrap();
    drop(cache);
    // Frames written but no manifest recorded (interrupted batch): not trusted.
    let cache = HtmlCache::open(&doc, &key, None).unwrap();
    assert!(cache.get(2).is_none());
}

#[test]
fn server_scopes_record_their_own_requests() {
    let t = TempDir::new("srv-scope");
    let root = t.path().join("doc");
    write(&root.join("ok.txt"), b"ok");
    write(&root.join("b.txt"), b"b");
    write(&t.path().join("outside.txt"), b"secret");
    let server = ProjectServer::start(&root).unwrap();
    let a = server.scope();
    let b = server.scope();
    assert_ne!(a.base_url(), b.base_url());
    assert_ne!(a.base_url(), server.base_url());
    let (pa, pb) = (token_prefix(&a), token_prefix(&b));

    assert_eq!(http(&a, &format!("{pa}ok.txt"), "").0, 200);
    assert_eq!(http(&b, &format!("{pb}b.txt"), "").0, 200);
    // A refusal inside B's prefix is B's.
    assert_eq!(http(&b, &format!("{pb}%2e%2e/outside.txt"), "").0, 404);
    // One that left every prefix belongs to the page that asked (Referer).
    let referer = format!("Referer: {}page.html\r\n", a.base_url());
    assert_eq!(http(&a, "/outside.txt", &referer).0, 404);
    // Neither: only the server's totals.
    assert_eq!(http(&a, "/nobody.txt", "").0, 404);

    assert_eq!(a.served().keys().collect::<Vec<_>>(), vec!["ok.txt"]);
    assert_eq!(b.served().keys().collect::<Vec<_>>(), vec!["b.txt"]);
    assert_eq!(a.violations(), vec!["/outside.txt".to_string()]);
    assert_eq!(b.violations(), vec![format!("{pb}%2e%2e/outside.txt")]);
    assert_eq!(server.violations().len(), 3, "{:?}", server.violations());
    assert_eq!(server.served().len(), 2);

    // A dropped scope is no longer served; the server is.
    drop(a);
    assert_eq!(http(&b, &format!("{pa}ok.txt"), "").0, 404);
    assert_eq!(http(&b, &format!("{pb}ok.txt"), "").0, 200);
}

#[test]
fn html_cache_is_shared_by_concurrent_runs() {
    let t = TempDir::new("cache-concurrent");
    let doc = t.path().join("doc");
    write(&doc.join("style.css"), b"body{}");
    let key = base_key(t.path());
    let mut files = BTreeMap::new();
    files.insert("style.css".to_string(), sha_hex(b"body{}"));
    // Many runs open, record and fill the same directory at once, in every
    // interleaving; none fails and none loses another's frames.
    for round in 0..20u8 {
        let _ = std::fs::remove_dir_all(doc.join(".fastframes"));
        std::thread::scope(|scope| {
            for k in 0..6u8 {
                let (doc, key, files) = (&doc, &key, &files);
                scope.spawn(move || {
                    let cache = HtmlCache::open(doc, key, None).unwrap();
                    if (k + round) % 2 == 0 {
                        std::thread::yield_now();
                    }
                    cache.record_files(files).unwrap();
                    cache.put(i64::from(k), &frame(k)).unwrap();
                    assert_eq!(cache.get(i64::from(k)).unwrap(), frame(k));
                });
            }
        });
        let cache = HtmlCache::open(&doc, &key, None).unwrap();
        for k in 0..6u8 {
            assert_eq!(cache.get(i64::from(k)), Some(frame(k)), "round {round}");
        }
        assert_eq!(cache.get_decoded(1).unwrap(), (1, 1, vec![1, 0, 0, 255]));
    }
}

#[test]
fn html_cache_being_filled_is_left_alone() {
    let t = TempDir::new("cache-filling");
    let doc = t.path().join("doc");
    std::fs::create_dir_all(&doc).unwrap();
    let key = base_key(t.path());
    // Run A has opened the directory but stored nothing yet.
    let a = HtmlCache::open(&doc, &key, None).unwrap();
    // Run B opens it too: A's directory survives, and A can still store.
    let b = HtmlCache::open(&doc, &key, None).unwrap();
    a.record_files(&BTreeMap::new()).unwrap();
    a.put(1, &frame(1)).unwrap();
    assert_eq!(b.get(1), Some(frame(1)));
    // An abandoned one (nothing changed for longer than the grace period)
    // is deleted.
    drop((a, b));
    let t2 = TempDir::new("cache-abandoned");
    let doc = t2.path().join("doc");
    std::fs::create_dir_all(&doc).unwrap();
    let a = HtmlCache::open(&doc, &key, None).unwrap();
    a.put(2, &frame(2)).unwrap();
    let old = std::time::SystemTime::now() - fastframes_web::STALE_AFTER * 2;
    for e in std::fs::read_dir(a.dir()).unwrap() {
        std::fs::File::options()
            .write(true)
            .open(e.unwrap().path())
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    std::fs::File::open(a.dir())
        .unwrap()
        .set_modified(old)
        .unwrap();
    let dir = a.dir().to_path_buf();
    drop(a);
    let b = HtmlCache::open(&doc, &key, None).unwrap();
    assert!(!dir.join("t2.png").exists(), "abandoned directory survived");
    drop(b);
}

#[test]
fn html_cache_of_a_page_that_used_the_network_never_answers() {
    let t = TempDir::new("cache-network");
    let doc = t.path().join("doc");
    std::fs::create_dir_all(&doc).unwrap();
    let key = base_key(t.path());
    let cache = HtmlCache::open(&doc, &key, None).unwrap();
    cache.record_files(&BTreeMap::new()).unwrap();
    cache.put(0, &frame(0)).unwrap();
    assert!(cache.get(0).is_some());
    let other = HtmlCache::open(&doc, &key, None).unwrap();
    cache.mark_network_used().unwrap();
    assert!(cache.get(0).is_none());
    assert!(other.get(0).is_none(), "another handle still answered");
    other.put(1, &frame(1)).unwrap();
    assert!(other.get(1).is_none());
    assert!(!other.dir().join("t1.png").exists());
    drop((cache, other));
    let reopened = HtmlCache::open(&doc, &key, None).unwrap();
    assert!(reopened.network_used());
    assert!(reopened.get(0).is_none());
}

#[test]
fn html_cache_key_covers_the_injected_scripts() {
    let t = TempDir::new("cache-scripts");
    let key = base_key(t.path());
    let v: serde_json::Value = serde_json::from_str(&key.canonical_json()).unwrap();
    assert_eq!(v["v"], 2);
    assert_eq!(v["scripts"].as_str().unwrap().len(), 64);
}

// ---------------------------------------------------------------- timeouts

#[test]
fn timeouts_scale_from_env() {
    // The only test in this binary that touches the variable.
    std::env::set_var("FASTFRAMES_HTML_TIMEOUT_SCALE", "0.05");
    let t = Timeouts::from_env();
    std::env::remove_var("FASTFRAMES_HTML_TIMEOUT_SCALE");
    // Page limits shrink; the browser's own never go below the default.
    assert_eq!(t.start, Duration::from_secs(20));
    assert_eq!(t.load, Duration::from_millis(1500));
    assert_eq!(t.frame, Duration::from_millis(500));
    assert_eq!(t.close, Duration::from_secs(2));
    let long = Timeouts::from_scale_str(Some("3".as_ref()));
    assert_eq!(long.start, Duration::from_secs(60));
    assert_eq!(long.close, Duration::from_secs(6));

    let d = Timeouts::scaled(1.0);
    assert_eq!(d.start, Duration::from_secs(20));
    assert_eq!(d.load, Duration::from_secs(30));
    assert_eq!(d.frame, Duration::from_secs(10));
    assert_eq!(d.close, Duration::from_secs(2));
    for bad in ["0", "-1", "NaN", "inf", "abc", ""] {
        assert_eq!(Timeouts::from_scale_str(Some(bad.as_ref())), d, "{bad}");
    }
    assert_eq!(Timeouts::from_scale_str(None), d);
    assert_eq!(
        Timeouts::from_scale_str(Some("2".as_ref())).frame,
        Duration::from_secs(20)
    );
}

// ---------------------------------------------------------------- png

/// A small valid PNG that differs per `n`.
fn frame(n: u8) -> Vec<u8> {
    encode_png(1, 1, png::ColorType::Rgba, &[n, 0, 0, 255])
}

fn encode_png(w: u32, h: u32, color: png::ColorType, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(color);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(data).unwrap();
    }
    out
}

#[test]
fn png_decodes_premultiplied() {
    let png = encode_png(
        2,
        1,
        png::ColorType::Rgba,
        &[255, 0, 0, 128, 10, 20, 30, 255],
    );
    let (w, h, px) = fastframes_web::decode_png_premultiplied(&png).unwrap();
    assert_eq!((w, h), (2, 1));
    assert_eq!(px, vec![128, 0, 0, 128, 10, 20, 30, 255]);

    let png = encode_png(1, 1, png::ColorType::Rgb, &[1, 2, 3]);
    let (_, _, px) = fastframes_web::decode_png_premultiplied(&png).unwrap();
    assert_eq!(px, vec![1, 2, 3, 255]);

    let png = encode_png(1, 1, png::ColorType::GrayscaleAlpha, &[200, 0]);
    let (_, _, px) = fastframes_web::decode_png_premultiplied(&png).unwrap();
    assert_eq!(px, vec![0, 0, 0, 0]);

    assert!(fastframes_web::decode_png_premultiplied(b"not a png").is_err());
    assert!(fastframes_web::decode_png_premultiplied(&png[..png.len() - 8]).is_err());
}

// ---------------------------------------------------------------- threading

#[test]
fn browser_is_send_sync_and_page_is_send() {
    fn send_sync<T: Send + Sync>() {}
    fn send<T: Send>() {}
    send_sync::<fastframes_web::Browser>();
    send_sync::<ProjectServer>();
    send::<fastframes_web::Page>();
    send_sync::<HtmlCache>();
}

#[test]
fn html_cache_treats_undecodable_frames_as_misses() {
    let t = TempDir::new("cache-corrupt");
    let doc = t.path().join("doc");
    std::fs::create_dir_all(&doc).unwrap();
    let key = base_key(t.path());
    let cache = HtmlCache::open(&doc, &key, None).unwrap();
    cache.record_files(&BTreeMap::new()).unwrap();
    let good = frame(9);
    cache.put(0, &good[..good.len() - 10]).unwrap();
    cache.put(1, b"\x89PNG\r\n\x1a\n not really").unwrap();
    cache.put(2, &good).unwrap();
    assert!(cache.get(0).is_none(), "truncated frame must be a miss");
    assert!(cache.get(1).is_none(), "garbage frame must be a miss");
    assert_eq!(cache.get(2).unwrap(), good);
}

#[test]
fn html_cache_resets_when_a_missing_file_appears() {
    let t = TempDir::new("cache-absent");
    let doc = t.path().join("doc");
    write(&doc.join("page.html"), b"<html>");
    let key = base_key(t.path());
    // The page asked for font.woff2 and sub/x.js, which did not exist.
    let server = ProjectServer::start(&doc).unwrap();
    let prefix = token_prefix(&server);
    for f in ["page.html", "font.woff2", "sub/x.js"] {
        let _ = http(&server, &format!("{prefix}{f}"), "");
    }
    let served = server.served();
    assert_eq!(served.get("font.woff2").unwrap(), fastframes_web::ABSENT);
    assert_eq!(served.get("sub/x.js").unwrap(), fastframes_web::ABSENT);
    let cache = HtmlCache::open(&doc, &key, None).unwrap();
    cache.put(0, &frame(1)).unwrap();
    cache.record_files(&served).unwrap();
    drop(cache);

    // Still missing: frames are reused.
    let cache = HtmlCache::open(&doc, &key, None).unwrap();
    assert!(cache.get(0).is_some());
    drop(cache);

    // The font appears: the frames were made without it.
    write(&doc.join("font.woff2"), b"font");
    let cache = HtmlCache::open(&doc, &key, None).unwrap();
    assert!(
        cache.get(0).is_none(),
        "stale frame survived a file that appeared"
    );
}
