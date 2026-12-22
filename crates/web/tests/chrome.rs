//! Tests against a real Chrome. Each skips with a note when no Chrome is
//! found, and fails instead when `FASTFRAMES_REQUIRE_CHROME=1`.

mod common;

use common::{fixtures, TempDir};
use fastframes_web::{
    decode_png_premultiplied, Browser, ChromeConfig, NetworkPolicy, Page, PageEvent, PageSpec,
    ProjectServer, SeekMode, Timeouts, WebError,
};
use std::collections::BTreeMap;
use std::path::Path;

fn launch(chrome: &Path, scale: f64) -> Browser {
    Browser::launch(&ChromeConfig {
        path: chrome.to_path_buf(),
        extra_args: fastframes_web::extra_args_from_env(),
        allow_network: false,
        proxy: None,
        timeouts: Timeouts::scaled(scale),
    })
    .expect("Chrome launches")
}

fn spec(entry: &str, viewport: [u32; 2]) -> PageSpec {
    PageSpec {
        entry: entry.to_string(),
        viewport,
        transparent: true,
        vars: serde_json::json!({}),
        seek: SeekMode::Auto,
        network: NetworkPolicy {
            allow: false,
            map: BTreeMap::new(),
        },
        video: fastframes_web::VideoMode::Element,
    }
}

struct Image {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

impl Image {
    fn decode(png: &[u8]) -> Image {
        let (w, h, px) = decode_png_premultiplied(png).expect("Chrome returns a PNG");
        Image { w, h, px }
    }
    fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.w + x) * 4) as usize;
        [self.px[i], self.px[i + 1], self.px[i + 2], self.px[i + 3]]
    }
    /// First and one-past-last column of row `y` where `pred` holds.
    fn span(&self, y: u32, pred: impl Fn([u8; 4]) -> bool) -> Option<(u32, u32)> {
        let xs: Vec<u32> = (0..self.w).filter(|&x| pred(self.at(x, y))).collect();
        Some((*xs.first()?, xs.last()? + 1))
    }
}

fn red(p: [u8; 4]) -> bool {
    p[3] > 128 && p[0] > 128 && p[1] < 64
}
fn green(p: [u8; 4]) -> bool {
    p[3] > 128 && p[1] > 128 && p[0] < 64
}
fn blue(p: [u8; 4]) -> bool {
    p[3] > 128 && p[2] > 128 && p[0] < 64
}

fn assert_near(got: (u32, u32), want: (u32, u32), what: &str) {
    let ok = got.0.abs_diff(want.0) <= 2 && got.1.abs_diff(want.1) <= 2;
    assert!(ok, "{what}: got {got:?}, want {want:?} (±2)");
}

fn assert_same(got: &Image, want: &Image, what: &str) {
    if got.px != want.px {
        let diff = got
            .px
            .chunks(4)
            .zip(want.px.chunks(4))
            .filter(|(a, b)| a != b)
            .count();
        panic!(
            "{what}: {diff} pixels differ; red span at row 50 got {:?}, want {:?}",
            got.span(50, red),
            want.span(50, red)
        );
    }
}

#[cfg(unix)]
fn assert_group_gone(pgid: u32) {
    assert!(
        common::wait_group_gone(pgid, 2.0),
        "Chrome process group {pgid} still has members"
    );
}

#[test]
fn css_animation_follows_time_and_is_pure() {
    let Some(chrome) = common::chrome_or_skip("css_animation_follows_time_and_is_pure") else {
        return;
    };
    let browser = launch(&chrome, 1.0);
    let product = browser.product().to_string();
    assert!(
        product.starts_with("Chrome/") || product.starts_with("HeadlessChrome/"),
        "{product}"
    );
    let server = ProjectServer::start(&fixtures()).unwrap();
    let mut page = browser
        .open(&spec("anim.html", [400, 200]), &server)
        .unwrap();
    let probe = page.wait_ready().unwrap();
    assert_eq!(probe.animations, 1, "{probe:?}");
    assert!(!probe.has_ff_seek);
    assert_eq!(probe.timelines, 0);

    let a = page.capture(0.0).unwrap();
    let img = Image::decode(&a);
    assert_eq!((img.w, img.h), (400, 200));
    assert_near(img.span(50, red).expect("box at t=0"), (0, 100), "t=0");
    assert_eq!(img.at(399, 199)[3], 0, "corner must be transparent");

    let b = page.capture(1.0).unwrap();
    let img_b = Image::decode(&b);
    assert_near(img_b.span(50, red).expect("box at t=1"), (100, 200), "t=1");

    let a2 = page.capture(0.0).unwrap();
    let b2 = page.capture(1.0).unwrap();
    assert_same(&Image::decode(&a2), &img, "t=0 after seeking back");
    assert_same(&Image::decode(&b2), &img_b, "t=1 after seeking back");

    // The page served its entry and stylesheet.
    let served = server.served();
    assert!(served.contains_key("anim.html"), "{served:?}");
    assert!(served.contains_key("style.css"), "{served:?}");
    assert!(server.violations().is_empty(), "{:?}", server.violations());
    let events = page.take_events();
    assert!(
        !events.iter().any(|e| matches!(
            e,
            PageEvent::OutsideProject(_) | PageEvent::NetworkBlocked(_)
        )),
        "{events:?}"
    );

    drop(page);
    #[cfg(unix)]
    let pgid = browser.pid().unwrap();
    browser.close().unwrap();
    #[cfg(unix)]
    assert_group_gone(pgid);
}

#[test]
fn seek_function_and_vars() {
    let Some(chrome) = common::chrome_or_skip("seek_function_and_vars") else {
        return;
    };
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(&fixtures()).unwrap();
    let mut s = spec("seek-fn.html", [400, 200]);
    s.vars = serde_json::json!({"bar": 70, "name": "한국어"});
    s.seek = SeekMode::Function;
    let mut page = browser.open(&s, &server).unwrap();
    let probe = page.wait_ready().unwrap();
    assert!(probe.has_ff_seek, "{probe:?}");
    for (t, x0) in [(0.0, 0u32), (1.5, 150), (0.25, 25)] {
        let img = Image::decode(&page.capture(t).unwrap());
        assert_near(
            img.span(25, green).expect("square"),
            (x0, x0 + 50),
            &format!("t={t}"),
        );
        assert_near(img.span(105, blue).expect("vars bar"), (0, 70), "vars.bar");
    }
}

#[test]
fn never_ready_page_is_a_load_timeout() {
    let Some(chrome) = common::chrome_or_skip("never_ready_page_is_a_load_timeout") else {
        return;
    };
    // Start with the normal scale; only the page timeouts are short.
    let browser = Browser::launch(&ChromeConfig {
        path: chrome.to_path_buf(),
        extra_args: fastframes_web::extra_args_from_env(),
        allow_network: false,
        proxy: None,
        timeouts: fastframes_web::Timeouts {
            load: std::time::Duration::from_millis(1500),
            ..Timeouts::scaled(1.0)
        },
    })
    .unwrap();
    let server = ProjectServer::start(&fixtures()).unwrap();
    // How long a page that is ready at once takes on this machine now: the
    // part of the wait that is not the load limit.
    let baseline = {
        let started = std::time::Instant::now();
        let mut page = browser
            .open(&spec("anim.html", [100, 100]), &server)
            .unwrap();
        page.wait_ready().unwrap();
        started.elapsed()
    };
    let load = std::time::Duration::from_millis(1500);
    // Under heavy load the navigation itself may already use up the load
    // timeout; either way the result is a load timeout, not long after the
    // limit (twice the baseline plus half the limit of slack).
    let started = std::time::Instant::now();
    let err = match browser.open(&spec("ready-never.html", [100, 100]), &server) {
        Err(e) => e,
        Ok(mut page) => page.wait_ready().unwrap_err(),
    };
    let waited = started.elapsed();
    let limit = load + baseline * 2 + load / 2;
    assert!(
        waited < limit,
        "load timeout took {waited:?} (limit {limit:?}, baseline {baseline:?})"
    );
    assert!(matches!(err, WebError::LoadTimeout), "{err:?}");
}

#[test]
fn network_is_blocked_unless_mapped() {
    let Some(chrome) = common::chrome_or_skip("network_is_blocked_unless_mapped") else {
        return;
    };
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(&fixtures()).unwrap();

    let mut page = browser
        .open(&spec("net.html", [100, 100]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    let img = Image::decode(&page.capture(0.0).unwrap());
    assert_eq!(img.at(50, 50)[3], 0, "the blocked script must not run");
    let events = page.take_events();
    assert!(
        events.iter().any(
            |e| matches!(e, PageEvent::NetworkBlocked(u) if u == "https://example.invalid/x.js")
        ),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, PageEvent::NetworkUsed(_))),
        "{events:?}"
    );
    drop(page);

    let t = TempDir::new("chrome-map");
    let mapped = t.path().join("mapped.js");
    common::write(
        &mapped,
        b"document.documentElement.style.background = 'rgb(255, 0, 0)';\n",
    );
    let mut s = spec("net.html", [100, 100]);
    s.network
        .map
        .insert("https://example.invalid/x.js".to_string(), mapped);
    let mut page = browser.open(&s, &server).unwrap();
    page.wait_ready().unwrap();
    let img = Image::decode(&page.capture(0.0).unwrap());
    assert!(
        red(img.at(50, 50)),
        "the mapped script must run: {:?}",
        img.at(50, 50)
    );
    let events = page.take_events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, PageEvent::Mapped(u) if u == "https://example.invalid/x.js")),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, PageEvent::NetworkBlocked(_) | PageEvent::NetworkUsed(_))),
        "{events:?}"
    );
}

#[test]
fn escapes_are_outside_project() {
    let Some(chrome) = common::chrome_or_skip("escapes_are_outside_project") else {
        return;
    };
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(&fixtures()).unwrap();
    let mut page = browser
        .open(&spec("escape.html", [100, 100]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    let events = page.take_events();
    let outside: Vec<&String> = events
        .iter()
        .filter_map(|e| match e {
            PageEvent::OutsideProject(u) => Some(u),
            _ => None,
        })
        .collect();
    assert!(
        outside.iter().any(|u| u.ends_with("/outside.png")),
        "{events:?}"
    );
    assert!(
        outside.iter().any(|u| u.starts_with("file://")),
        "{events:?}"
    );
}

fn capture_all(page: &mut Page, times: &[f64]) -> Vec<Vec<u8>> {
    times
        .iter()
        .map(|&t| {
            decode_png_premultiplied(&page.capture(t).unwrap())
                .unwrap()
                .2
        })
        .collect()
}

#[test]
fn two_pages_capture_concurrently() {
    let Some(chrome) = common::chrome_or_skip("two_pages_capture_concurrently") else {
        return;
    };
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(&fixtures()).unwrap();
    let times = [0.0, 0.5, 1.0, 1.5, 0.25];

    let mut seq_a = browser
        .open(&spec("anim.html", [400, 200]), &server)
        .unwrap();
    seq_a.wait_ready().unwrap();
    let mut s = spec("seek-fn.html", [400, 200]);
    s.vars = serde_json::json!({"bar": 30});
    let mut seq_b = browser.open(&s, &server).unwrap();
    seq_b.wait_ready().unwrap();
    let want_a = capture_all(&mut seq_a, &times);
    let want_b = capture_all(&mut seq_b, &times);
    drop(seq_a);
    drop(seq_b);

    let mut pa = browser
        .open(&spec("anim.html", [400, 200]), &server)
        .unwrap();
    let mut pb = browser.open(&s, &server).unwrap();
    std::thread::scope(|scope| {
        let ha = scope.spawn(|| {
            pa.wait_ready().unwrap();
            capture_all(&mut pa, &times)
        });
        let hb = scope.spawn(|| {
            pb.wait_ready().unwrap();
            capture_all(&mut pb, &times)
        });
        assert!(
            ha.join().unwrap() == want_a,
            "page a differs when concurrent"
        );
        assert!(
            hb.join().unwrap() == want_b,
            "page b differs when concurrent"
        );
    });
}

#[test]
fn shim_virtualizes_clock_and_random() {
    let Some(chrome) = common::chrome_or_skip("shim_virtualizes_clock_and_random") else {
        return;
    };
    let t = TempDir::new("chrome-clock");
    // Paints three probes as bar widths: performance.now()/10, (Date.now() -
    // 946684800000)/10 and Math.random()*400 (the first Mulberry32 output for
    // seed 0x5EED, computed below).
    common::write(
        &t.path().join("clock.html"),
        br#"<!doctype html><html><head><meta charset="utf-8">
<style>html,body{margin:0;background:transparent}</style></head><body>
<canvas id="c" width="400" height="30"></canvas>
<script>
const r = Math.random();
const ctx = document.getElementById("c").getContext("2d");
window.__ff.seek = t => {
  ctx.clearRect(0, 0, 400, 30);
  ctx.fillStyle = "rgb(255,0,0)";
  ctx.fillRect(0, 0, Math.round(performance.now() / 10), 10);
  ctx.fillStyle = "rgb(0,255,0)";
  ctx.fillRect(0, 10, Math.round((Date.now() - 946684800000) / 10), 10);
  ctx.fillStyle = "rgb(0,0,255)";
  ctx.fillRect(0, 20, Math.round(r * 400), 10);
};
</script></body></html>"#,
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser
        .open(&spec("clock.html", [400, 30]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    let img = Image::decode(&page.capture(2.5).unwrap());
    assert_near(
        img.span(5, red).expect("now bar"),
        (0, 250),
        "performance.now",
    );
    assert_near(img.span(15, green).expect("date bar"), (0, 250), "Date.now");
    let want = (mulberry32_first(0x5EED) * 400.0).round() as u32;
    assert_near(
        img.span(25, blue).expect("random bar"),
        (0, want),
        "Math.random",
    );
}

fn mulberry32_first(seed: u32) -> f64 {
    let s = seed.wrapping_add(0x6D2B_79F5);
    let mut t = s;
    t = (t ^ (t >> 15)).wrapping_mul(t | 1);
    t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
    ((t ^ (t >> 14)) as f64) / 4294967296.0
}

#[cfg(unix)]
#[test]
fn drop_leaves_no_chrome() {
    let Some(chrome) = common::chrome_or_skip("drop_leaves_no_chrome") else {
        return;
    };
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(&fixtures()).unwrap();
    let mut page = browser
        .open(&spec("anim.html", [100, 100]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    let pgid = browser.pid().unwrap();
    // Dropping the browser with a page still open shuts everything down; the
    // page then fails cleanly instead of hanging.
    drop(browser);
    assert_group_gone(pgid);
    let err = page.capture(0.0).unwrap_err();
    assert!(
        matches!(err, WebError::BrowserExited(_) | WebError::PageCrashed),
        "{err:?}"
    );
}

/// A 2 s, 8 kHz, 8-bit mono WAV of silence.
fn wav() -> Vec<u8> {
    let data_len: u32 = 16000;
    let mut v = Vec::new();
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes()); // PCM
    v.extend_from_slice(&1u16.to_le_bytes()); // mono
    v.extend_from_slice(&8000u32.to_le_bytes());
    v.extend_from_slice(&8000u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&8u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    v.resize(v.len() + data_len as usize, 128);
    v
}

fn launch_with(chrome: &Path, timeouts: Timeouts, allow_network: bool) -> Browser {
    Browser::launch(&ChromeConfig {
        path: chrome.to_path_buf(),
        extra_args: fastframes_web::extra_args_from_env(),
        allow_network,
        proxy: None,
        timeouts,
    })
    .expect("Chrome launches")
}

#[test]
fn media_without_metadata_never_stalls_frames() {
    let Some(chrome) = common::chrome_or_skip("media_without_metadata_never_stalls_frames") else {
        return;
    };
    let t = TempDir::new("chrome-media");
    common::write(&t.path().join("a.wav"), &wav());
    // A preload="none" local file (its seeks draw a bar as wide as
    // currentTime * 100), a video whose source is blocked and one whose
    // file is missing.
    common::write(
        &t.path().join("media.html"),
        br#"<!doctype html><html><head><meta charset="utf-8">
<style>html,body{margin:0;background:transparent}</style></head><body>
<canvas id="c" width="300" height="20"></canvas>
<audio id="a" data-start="0" preload="none" src="a.wav"></audio>
<video data-start="0" src="https://example.invalid/v.mp4"></video>
<video data-start="0.5"><source src="missing.mp4" type="video/mp4"></video>
<script>
const a = document.getElementById("a");
const ctx = document.getElementById("c").getContext("2d");
a.addEventListener("seeked", () => {
  ctx.clearRect(0, 0, 300, 20);
  ctx.fillStyle = "rgb(255,0,0)";
  ctx.fillRect(0, 0, Math.round(a.currentTime * 100), 20);
});
</script></body></html>"#,
    );
    // Default timeouts: before the fix, these captures never finished.
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser
        .open(&spec("media.html", [300, 20]), &server)
        .unwrap();
    let probe = page.wait_ready().unwrap();
    assert_eq!(probe.media, 3, "{probe:?}");
    // Seek to 0 first (the element is already at 0), then forward and back.
    for (time, width) in [(0.0, 0u32), (1.5, 150), (0.25, 25), (0.0, 0)] {
        let shot = page.capture(time);
        let img = Image::decode(&shot.unwrap_or_else(|e| panic!("t={time}: {e:?}")));
        match img.span(10, red) {
            Some(span) => assert_near(span, (0, width), &format!("t={time}")),
            None => assert!(width <= 2, "t={time}: no bar, want width {width}"),
        }
    }
    let events = page.take_events();
    assert!(
        events.iter().any(
            |e| matches!(e, PageEvent::NetworkBlocked(u) if u == "https://example.invalid/v.mp4")
        ),
        "{events:?}"
    );
    assert_eq!(
        server.served().get("missing.mp4").map(String::as_str),
        Some(fastframes_web::ABSENT)
    );
}

/// Accepts connections on a loopback port, counts them and keeps the first
/// line each sent (empty for a connection that sent nothing).
struct Listener {
    port: u16,
    hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    lines: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

fn listener() -> Listener {
    use std::io::Read;
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (h, ls) = (hits.clone(), lines.clone());
    std::thread::spawn(move || {
        for s in l.incoming() {
            h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let ls = ls.clone();
            std::thread::spawn(move || {
                let Ok(mut s) = s else { return };
                let _ = s.set_read_timeout(Some(std::time::Duration::from_millis(300)));
                let mut buf = [0u8; 256];
                let n = s.read(&mut buf).unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                ls.lock()
                    .unwrap()
                    .push(text.lines().next().unwrap_or("").to_string());
            });
        }
    });
    Listener { port, hits, lines }
}

const NET_APIS_PAGE: &[u8] = br#"<!doctype html><html><head><meta charset="utf-8"></head><body>
<script>
const base = "127.0.0.1:" + window.__ff.vars.port;
try { new WebSocket("ws://" + base + "/ws"); } catch (e) {}
try { new EventSource("http://" + base + "/es"); } catch (e) {}
try { navigator.sendBeacon("http://" + base + "/beacon", "x"); } catch (e) {}
try { new RTCPeerConnection(); } catch (e) {}
fetch("http://" + base + "/fetch").catch(() => {});
const frame = document.createElement("iframe");
document.body.appendChild(frame);
try { new frame.contentWindow.WebSocket("ws://" + base + "/iframe-ws"); } catch (e) {}
</script></body></html>"#;

#[test]
fn websockets_and_other_network_apis_are_blocked() {
    let Some(chrome) = common::chrome_or_skip("websockets_and_other_network_apis_are_blocked")
    else {
        return;
    };
    let t = TempDir::new("chrome-ws");
    common::write(&t.path().join("net.html"), NET_APIS_PAGE);
    let local = listener();
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut s = spec("net.html", [50, 50]);
    s.vars = serde_json::json!({"port": local.port});
    let mut page = browser.open(&s, &server).unwrap();
    page.wait_ready().unwrap();
    page.capture(0.0).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        local.hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a request left the page"
    );
    let events = page.take_events();
    let base = format!("127.0.0.1:{}", local.port);
    for url in [
        format!("ws://{base}/ws"),
        format!("http://{base}/es"),
        format!("http://{base}/beacon"),
        "webrtc:RTCPeerConnection".to_string(),
        format!("http://{base}/fetch"),
        format!("ws://{base}/iframe-ws"),
    ] {
        assert!(
            events.contains(&PageEvent::NetworkBlocked(url.clone())),
            "{url} not reported in {events:?}"
        );
    }
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, PageEvent::NetworkUsed(_))),
        "{events:?}"
    );
}

#[test]
fn websocket_use_is_reported_when_network_is_allowed() {
    let Some(chrome) = common::chrome_or_skip("websocket_use_is_reported_when_network_is_allowed")
    else {
        return;
    };
    let t = TempDir::new("chrome-ws-allow");
    common::write(&t.path().join("net.html"), NET_APIS_PAGE);
    let local = listener();
    let browser = launch_with(&chrome, Timeouts::scaled(1.0), true);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut s = spec("net.html", [50, 50]);
    s.vars = serde_json::json!({"port": local.port});
    s.network.allow = true;
    let mut page = browser.open(&s, &server).unwrap();
    page.wait_ready().unwrap();
    let events = page.take_events();
    let ws = format!("ws://127.0.0.1:{}/ws", local.port);
    assert!(
        events.contains(&PageEvent::NetworkUsed(ws.clone())),
        "{ws} not reported in {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, PageEvent::NetworkBlocked(_))),
        "{events:?}"
    );
}

#[test]
fn random_numbers_do_not_depend_on_capture_order() {
    let Some(chrome) = common::chrome_or_skip("random_numbers_do_not_depend_on_capture_order")
    else {
        return;
    };
    let t = TempDir::new("chrome-rand");
    common::write(
        &t.path().join("rand.html"),
        br#"<!doctype html><html><head><meta charset="utf-8">
<style>html,body{margin:0;background:transparent}</style></head><body>
<canvas id="c" width="400" height="20"></canvas>
<script>
const ctx = document.getElementById("c").getContext("2d");
window.__ff.seek = t => {
  ctx.clearRect(0, 0, 400, 20);
  ctx.fillStyle = "rgb(255,0,0)";
  ctx.fillRect(0, 0, Math.round(Math.random() * 400), 10);
  ctx.fillRect(0, 10, Math.round(Math.random() * 400), 10);
};
</script></body></html>"#,
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut a = browser
        .open(&spec("rand.html", [400, 20]), &server)
        .unwrap();
    a.wait_ready().unwrap();
    let mut b = browser
        .open(&spec("rand.html", [400, 20]), &server)
        .unwrap();
    b.wait_ready().unwrap();
    let a_frames = capture_all(&mut a, &[0.5, 1.0, 0.25]);
    let b_frames = capture_all(&mut b, &[0.25, 1.0, 0.5, 0.5]);
    assert!(
        a_frames[0] == b_frames[2],
        "t=0.5 depends on earlier frames"
    );
    assert!(a_frames[0] == b_frames[3], "t=0.5 differs when repeated");
    assert!(a_frames[1] == b_frames[1], "t=1 depends on earlier frames");
    assert!(
        a_frames[2] == b_frames[0],
        "t=0.25 depends on earlier frames"
    );
    assert!(
        a_frames[0] != a_frames[1],
        "different times should draw differently"
    );
}

#[test]
fn a_frame_timeout_makes_the_page_unusable() {
    let Some(chrome) = common::chrome_or_skip("a_frame_timeout_makes_the_page_unusable") else {
        return;
    };
    let t = TempDir::new("chrome-poison");
    common::write(
        &t.path().join("stuck.html"),
        br#"<!doctype html><html><body><script>
window.__ff.seek = t => t > 0.5 ? new Promise(() => {}) : undefined;
</script></body></html>"#,
    );
    let timeouts = Timeouts {
        frame: std::time::Duration::from_secs(1),
        ..Timeouts::scaled(1.0)
    };
    let browser = launch_with(&chrome, timeouts, false);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser
        .open(&spec("stuck.html", [50, 50]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    let err = page.capture(1.0).unwrap_err();
    assert!(
        matches!(err, WebError::Timeout { what: "frame", .. }),
        "{err:?}"
    );
    let err = page.capture(0.0).unwrap_err();
    assert!(err.to_string().contains("open a new page"), "{err}");
}

/// Width of the red bar in row 5 (pages draw one 10 px step per passed check).
fn checks_passed(img: &Image) -> u32 {
    img.span(5, red).map(|(a, b)| (b - a + 5) / 10).unwrap_or(0)
}

/// Draws `ok` passed checks as a red bar in `<canvas id=c>`; the page defines
/// `checks()` returning an array of booleans (or a promise of one).
const CHECKS_SCRIPT: &str = r#"
<canvas id="c" width="400" height="10"></canvas>
<script>
async function drawChecks() {
  let results;
  try { results = await checks(); } catch (e) { results = []; }
  window.__results = results;
  const ok = results.filter(x => x === true).length;
  const ctx = document.getElementById("c").getContext("2d");
  ctx.clearRect(0, 0, 400, 10);
  ctx.fillStyle = "rgb(255,0,0)";
  ctx.fillRect(0, 0, ok * 10, 10);
}
</script>"#;

fn checks_page(body: &str) -> Vec<u8> {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <style>html,body{{margin:0;background:transparent}}</style></head><body>{CHECKS_SCRIPT}{body}</body></html>"
    )
    .into_bytes()
}

#[test]
fn worker_network_is_blocked() {
    let Some(chrome) = common::chrome_or_skip("worker_network_is_blocked") else {
        return;
    };
    let t = TempDir::new("chrome-worker");
    let worker_src = "const base = '127.0.0.1:' + self.location.hash.slice(1);\n\
         try { new WebSocket('ws://' + base + '/w-ws'); } catch (e) {}\n\
         try { new EventSource('http://' + base + '/w-es'); } catch (e) {}\n\
         fetch('http://' + base + '/w-fetch').catch(() => {});\n\
         try { importScripts('http://' + base + '/w-import.js'); } catch (e) {}\n";
    common::write(&t.path().join("w.js"), worker_src.as_bytes());
    common::write(
        &t.path().join("worker.html"),
        br#"<!doctype html><html><body><script>
const port = String(window.__ff.vars.port);
const src = "const base = '127.0.0.1:" + port + "';" +
  "try { new WebSocket('ws://' + base + '/b-ws'); } catch (e) {}" +
  "try { new EventSource('http://' + base + '/b-es'); } catch (e) {}" +
  "fetch('http://' + base + '/b-fetch').catch(() => {});";
new Worker(URL.createObjectURL(new Blob([src])));
new Worker("w.js#" + port);
window.__ff.ready = new Promise(r => setTimeout(r, 500));
</script></body></html>"#,
    );
    let local = listener();
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut s = spec("worker.html", [50, 50]);
    s.vars = serde_json::json!({"port": local.port});
    let mut page = browser.open(&s, &server).unwrap();
    page.wait_ready().unwrap();
    page.capture(0.0).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        local.hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a worker request left the page"
    );
    let events = page.take_events();
    let port = format!("127.0.0.1:{}", local.port);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, PageEvent::NetworkBlocked(u) if u.contains(&port))),
        "no blocked worker request reported: {events:?}"
    );
    assert!(server.served().contains_key("w.js"));
}

#[test]
fn guarded_constructors_cannot_be_bypassed() {
    let Some(chrome) = common::chrome_or_skip("guarded_constructors_cannot_be_bypassed") else {
        return;
    };
    let t = TempDir::new("chrome-bypass");
    common::write(
        &t.path().join("bypass.html"),
        br#"<!doctype html><html><body><script>
const base = "127.0.0.1:" + window.__ff.vars.port;
try { new WebSocket.prototype.constructor("ws://" + base + "/proto"); } catch (e) {}
try { new (Object.getPrototypeOf(new EventSource.prototype.constructor("data:,")).constructor)("http://" + base + "/es-proto"); } catch (e) {}
</script></body></html>"#,
    );
    let local = listener();
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut s = spec("bypass.html", [50, 50]);
    s.vars = serde_json::json!({"port": local.port});
    let mut page = browser.open(&s, &server).unwrap();
    page.wait_ready().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(local.hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    let events = page.take_events();
    let ws = format!("ws://127.0.0.1:{}/proto", local.port);
    assert!(
        events.contains(&PageEvent::NetworkBlocked(ws.clone())),
        "{ws} not reported in {events:?}"
    );
}

#[test]
fn guards_keep_constructor_behaviour_when_network_is_allowed() {
    let Some(chrome) =
        common::chrome_or_skip("guards_keep_constructor_behaviour_when_network_is_allowed")
    else {
        return;
    };
    let t = TempDir::new("chrome-statics");
    let local = listener();
    common::write(
        &t.path().join("statics.html"),
        &checks_page(
            r#"<script>
async function checks() {
  const url = "ws://127.0.0.1:" + window.__ff.vars.port + "/s";
  let noNew = false;
  try { WebSocket(url); } catch (e) { noNew = e instanceof TypeError; }
  const ws = new WebSocket(url);
  return [
    WebSocket.OPEN === 1, WebSocket.CLOSED === 3, EventSource.CONNECTING === 0,
    noNew, ws instanceof WebSocket, ws.constructor === WebSocket,
    WebSocket.name === "WebSocket", typeof RTCPeerConnection.generateCertificate === "function",
  ];
}
window.__ff.seek = () => drawChecks();
</script>"#,
        ),
    );
    let browser = launch_with(&chrome, Timeouts::scaled(1.0), true);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut s = spec("statics.html", [400, 10]);
    s.vars = serde_json::json!({"port": local.port});
    s.network.allow = true;
    let mut page = browser.open(&s, &server).unwrap();
    page.wait_ready().unwrap();
    let img = Image::decode(&page.capture(0.0).unwrap());
    assert_eq!(checks_passed(&img), 8);
}

#[test]
fn page_clock_is_consistent() {
    let Some(chrome) = common::chrome_or_skip("page_clock_is_consistent") else {
        return;
    };
    let t = TempDir::new("chrome-date");
    common::write(
        &t.path().join("date.html"),
        &checks_page(
            r#"<script>
let t = 0;
function checks() {
  const now = new Date();
  return [
    now.getTime() === Date.now(),
    Date.now() === 946684800000 + t * 1000,
    performance.now() === t * 1000,
    performance.timeOrigin + performance.now() === Date.now(),
    now instanceof Date,
    new Date(2020, 0, 1).getFullYear() === 2020 && new Date(2020, 0, 1).getMonth() === 0,
    new Date(0).getTime() === 0,
    new Date("2020-01-01T00:00:00Z").getTime() === 1577836800000,
    Date.UTC(2020, 0, 1) === 1577836800000,
    Date.parse("2020-01-01T00:00:00Z") === 1577836800000,
    typeof Date() === "string",
    Date.prototype.constructor === Date && Object.prototype.toString.call(now) === "[object Date]",
    fmt.format() === fmt.format(Date.now()),
    JSON.stringify(fmt.formatToParts()) === JSON.stringify(fmt.formatToParts(Date.now())),
    fmt.format(new Date(0)) === "1/1/70, 12:00:00 AM",
    typeof Temporal === "undefined" ||
      Temporal.Now.instant().epochMilliseconds === Date.now() &&
      Temporal.Now.zonedDateTimeISO("UTC").epochMilliseconds === Date.now() &&
      Temporal.Now.plainDateISO("UTC").year === 2000,
  ];
}
const fmt = new Intl.DateTimeFormat("en", {timeZone: "UTC", dateStyle: "short", timeStyle: "medium"});
window.__ff.seek = s => { t = s; return drawChecks(); };
</script>"#,
        ),
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser
        .open(&spec("date.html", [400, 10]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    for time in [2.5, 0.0, 1.25] {
        let img = Image::decode(&page.capture(time).unwrap());
        assert_eq!(checks_passed(&img), 16, "t={time}");
    }
}

#[test]
fn connection_policy_keeps_project_access() {
    let Some(chrome) = common::chrome_or_skip("connection_policy_keeps_project_access") else {
        return;
    };
    let t = TempDir::new("chrome-csp");
    common::write(&t.path().join("data.txt"), b"hello");
    common::write(&t.path().join("sub/more.txt"), b"more");
    common::write(&t.path().join("a.wav"), &wav());
    let font = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../text/tests/fonts/FFTestLatin-Regular.otf"),
    )
    .unwrap();
    common::write(&t.path().join("font.otf"), &font);
    common::write(
        &t.path().join("w.js"),
        b"fetch('data.txt').then(r => r.text()).then(x => postMessage(x));",
    );
    let mapped = t.path().join("..").join("mapped-data.json");
    common::write(&mapped, b"{\"ok\":true}");
    common::write(
        &t.path().join("csp.html"),
        &checks_page(
            r#"<audio id="a" data-start="0" src="a.wav"></audio>
<script>
async function text(p) { try { return await (await fetch(p)).text(); } catch (e) { return "ERR"; } }
async function checks() {
  const xhr = await new Promise(r => {
    const x = new XMLHttpRequest();
    x.open("GET", "sub/more.txt");
    x.onload = () => r(x.responseText);
    x.onerror = () => r("ERR");
    x.send();
  });
  const blob = URL.createObjectURL(new Blob(["blobby"]));
  const worker = await new Promise(r => {
    const w = new Worker("w.js");
    w.onmessage = e => r(e.data);
    setTimeout(() => r("ERR"), 3000);
  });
  let font = false;
  try { await new FontFace("T", "url(font.otf)").load(); font = true; } catch (e) {}
  const mapped = await text("https://cdn.example.test/data.json?v=3");
  return [
    await text("data.txt") === "hello",
    xhr === "more",
    await text("data:text/plain,inline") === "inline",
    await text(blob) === "blobby",
    worker === "hello",
    font,
    mapped === '{"ok":true}',
    document.getElementById("a").readyState >= 1,
  ];
}
window.__ff.seek = () => drawChecks();
</script>"#,
        ),
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut s = spec("csp.html", [400, 10]);
    // Mapped by its exact URL, query included.
    s.network.map.insert(
        "https://cdn.example.test/data.json?v=3".to_string(),
        mapped.clone(),
    );
    let mut page = browser.open(&s, &server).unwrap();
    page.wait_ready().unwrap();
    let img = Image::decode(&page.capture(0.0).unwrap());
    let events = page.take_events();
    assert_eq!(checks_passed(&img), 8, "{events:?}");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, PageEvent::NetworkBlocked(_))),
        "{events:?}"
    );
    std::fs::remove_file(mapped).unwrap();
}

#[test]
fn worker_requests_are_seen_when_network_is_allowed() {
    let Some(chrome) = common::chrome_or_skip("worker_requests_are_seen_when_network_is_allowed")
    else {
        return;
    };
    let t = TempDir::new("chrome-worker-allow");
    common::write(
        &t.path().join("worker.html"),
        br#"<!doctype html><html><body><script>
const port = String(window.__ff.vars.port);
const src = "fetch('http://127.0.0.1:" + port + "/w-fetch').catch(() => {});" +
  "new WebSocket('ws://127.0.0.1:" + port + "/w-ws');";
new Worker(URL.createObjectURL(new Blob([src])));
window.__ff.ready = new Promise(r => setTimeout(r, 500));
</script></body></html>"#,
    );
    let local = listener();
    let browser = launch_with(&chrome, Timeouts::scaled(1.0), true);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut s = spec("worker.html", [50, 50]);
    s.vars = serde_json::json!({"port": local.port});
    s.network.allow = true;
    let mut page = browser.open(&s, &server).unwrap();
    page.wait_ready().unwrap();
    let events = page.take_events();
    let url = format!("http://127.0.0.1:{}/w-fetch", local.port);
    assert!(
        events.contains(&PageEvent::NetworkUsed(url.clone())),
        "worker request {url} not seen: {events:?}"
    );
    let ws = format!("ws://127.0.0.1:{}/w-ws", local.port);
    assert!(
        events.contains(&PageEvent::NetworkUsed(ws.clone())),
        "worker socket {ws} not seen: {events:?}"
    );
}

#[test]
fn pages_cannot_silence_or_forge_reports() {
    let Some(chrome) = common::chrome_or_skip("pages_cannot_silence_or_forge_reports") else {
        return;
    };
    let t = TempDir::new("chrome-forge");
    common::write(
        &t.path().join("forge.html"),
        br#"<!doctype html><html><body><script>
const had = typeof window.__ffReport;
try { window.__ffReport('{"kind":"used","url":"forged:" + had}'); } catch (e) {}
window.__ffReport = () => {};
try { new WebSocket("ws://127.0.0.1:" + window.__ff.vars.port + "/silenced"); } catch (e) {}
</script></body></html>"#,
    );
    let local = listener();
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut s = spec("forge.html", [50, 50]);
    s.vars = serde_json::json!({"port": local.port});
    let mut page = browser.open(&s, &server).unwrap();
    page.wait_ready().unwrap();
    let events = page.take_events();
    let ws = format!("ws://127.0.0.1:{}/silenced", local.port);
    assert!(
        events.contains(&PageEvent::NetworkBlocked(ws.clone())),
        "{ws} not reported in {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, PageEvent::NetworkUsed(_))),
        "a forged report got through: {events:?}"
    );
}

/// Each worker's clock: virtual at the page's seek time when it started,
/// with `Math.random` seeded from that time, nested workers included.
#[test]
fn worker_clock_is_virtual() {
    let Some(chrome) = common::chrome_or_skip("worker_clock_is_virtual") else {
        return;
    };
    let t = TempDir::new("chrome-worker-clock");
    common::write(
        &t.path().join("clock.html"),
        &checks_page(
            r#"<script>
const EPOCH = 946684800000;
const probe = `
  const fmt = new Intl.DateTimeFormat("en", {timeZone: "UTC", dateStyle: "short", timeStyle: "medium"});
  const report = (nested) => ({
    now: Date.now(), date: new Date().getTime(), perf: performance.now(), r: Math.random(),
    fmt: fmt.format() === fmt.format(Date.now()), str: typeof Date() === "string", nested,
  });
  const inner = new Worker(URL.createObjectURL(new Blob(["postMessage(Date.now())"])));
  inner.onmessage = e => postMessage(report(e.data));`;
const url = URL.createObjectURL(new Blob([probe]));
function run() {
  return new Promise(r => {
    const w = new Worker(url);
    w.onmessage = e => { w.terminate(); r(e.data); };
    setTimeout(() => r({}), 5000);
  });
}
const pageFirst = Math.random();
const atLoad = run();
let t = 0, now = null, firstAtT = 0;
function checks() {
  const a = window.__atLoad, b = now;
  return [
    a.now === EPOCH, a.date === EPOCH, a.perf === 0, a.r === pageFirst, a.fmt === true,
    a.str === true, a.nested === EPOCH,
    b.now === EPOCH + t * 1000, b.date === EPOCH + t * 1000, b.perf === t * 1000,
    b.r === firstAtT, b.fmt === true, b.nested === EPOCH + t * 1000,
  ];
}
window.__ff.ready = atLoad.then(a => { window.__atLoad = a; });
window.__ff.seek = async s => {
  firstAtT = Math.random();
  t = s;
  now = await run();
  await drawChecks();
};
</script>"#,
        ),
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser
        .open(&spec("clock.html", [400, 10]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    for time in [2.5, 1.0] {
        let img = Image::decode(&page.capture(time).unwrap());
        assert_eq!(
            checks_passed(&img),
            13,
            "t={time}: {:?}",
            page.take_events()
        );
    }
}

/// A worker is paused until it is instrumented; one that exits or fails at
/// once, or many that are terminated straight away, must leave no worker
/// paused and the page able to capture.
#[test]
fn workers_never_stay_paused() {
    let Some(chrome) = common::chrome_or_skip("workers_never_stay_paused") else {
        return;
    };
    let t = TempDir::new("chrome-worker-pause");
    common::write(
        &t.path().join("pause.html"),
        &checks_page(
            r#"<script>
const mk = s => URL.createObjectURL(new Blob([s]));
const ask = (w) => new Promise(r => { w.onmessage = e => r(e.data); setTimeout(() => r("timeout"), 5000); });
new Worker(mk("close()"));
new Worker(mk("throw new Error('boom')"));
new Worker("data:text/javascript,close()");
for (let i = 0; i < 20; i++) new Worker(mk("postMessage(1)")).terminate();
const nested = mk("new Worker(URL.createObjectURL(new Blob(['close()']))); postMessage('outer')");
const alive = ask(new Worker(mk("postMessage('alive')")));
window.__ff.ready = alive;
async function checks() {
  const later = await ask(new Worker(mk("postMessage('later')")));
  return [await alive === "alive", later === "later", await ask(new Worker(nested)) === "outer"];
}
window.__ff.seek = () => drawChecks();
</script>"#,
        ),
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser
        .open(&spec("pause.html", [400, 10]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    for time in [0.0, 0.5] {
        let img = Image::decode(&page.capture(time).unwrap());
        assert_eq!(checks_passed(&img), 3, "t={time}");
    }
}

const SHARED_PAGE: &[u8] = br#"<!doctype html><html><head><meta charset="utf-8"></head><body>
<script>
const P = window.__ff.vars.port;
const mk = s => URL.createObjectURL(new Blob([s]));
const imp = name => `try { importScripts("http://127.0.0.1:${P}/${name}"); } catch (e) {}
  fetch("http://127.0.0.1:${P}/${name}-fetch").catch(() => {});`;
window.__r = {};
try { new SharedWorker(mk(imp("blob-import.js"))); window.__r.blob = "made"; } catch (e) { window.__r.blob = e.name; }
try { new SharedWorker("shared.js?p=" + P); window.__r.file = "made"; } catch (e) { window.__r.file = e.name; }
if (window.__ff.vars.iframe) {
  // A fresh about:blank realm: the shim runs there too, and with the network
  // off the content security policy holds as well (both layers at once).
  const fr = document.createElement("iframe");
  document.body.appendChild(fr);
  try { new fr.contentWindow.SharedWorker(mk(imp("iframe-import.js"))); } catch (e) {}
}
window.__ff.ready = (async () => {
  try { await navigator.serviceWorker.register("sw.js?p=" + P); window.__r.sw = "registered"; }
  catch (e) { window.__r.sw = e.name; }
  await new Promise(r => setTimeout(r, 1000));
})();
</script></body></html>"#;

fn shared_fixture(t: &TempDir) {
    common::write(&t.path().join("shared.html"), SHARED_PAGE);
    common::write(
        &t.path().join("shared.js"),
        b"const P = new URL(self.location.href).searchParams.get('p');\n\
          try { importScripts('http://127.0.0.1:' + P + '/file-import.js'); } catch (e) {}\n",
    );
    common::write(
        &t.path().join("sw.js"),
        b"const P = new URL(self.location.href).searchParams.get('p');\n\
          try { importScripts('http://127.0.0.1:' + P + '/sw-import.js'); } catch (e) {}\n",
    );
}

fn check_shared_refused(chrome: &Path, allow: bool) {
    let t = TempDir::new("chrome-shared");
    shared_fixture(&t);
    let local = listener();
    let browser = launch_with(chrome, Timeouts::scaled(1.0), allow);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut s = spec("shared.html", [50, 50]);
    // This exercises both layers together: the shim refuses the workers, and
    // with the network off the content security policy would refuse what
    // they load. With the network allowed only the shim stands in the way.
    s.vars = serde_json::json!({"port": local.port, "iframe": true});
    s.network.allow = allow;
    let mut page = browser.open(&s, &server).unwrap();
    page.wait_ready().unwrap();
    page.capture(0.0).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(
        local.hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a shared or service worker reached the network (allow={allow})"
    );
    let events = page.take_events();
    for api in ["SharedWorker", "ServiceWorker"] {
        assert!(
            events.contains(&PageEvent::Unsupported(api.to_string())),
            "{api} not reported (allow={allow}): {events:?}"
        );
    }
    assert!(
        !server.served().contains_key("sw.js") && !server.served().contains_key("shared.js"),
        "{:?}",
        server.served()
    );
}

#[test]
fn shared_and_service_workers_are_refused() {
    let Some(chrome) = common::chrome_or_skip("shared_and_service_workers_are_refused") else {
        return;
    };
    check_shared_refused(&chrome, false);
    check_shared_refused(&chrome, true);
}

/// The stricter policy (scripts and workers only from the project, mapped
/// URLs, blob: and data:) keeps what ordinary pages do working.
#[test]
fn script_policy_keeps_ordinary_pages_working() {
    let Some(chrome) = common::chrome_or_skip("script_policy_keeps_ordinary_pages_working") else {
        return;
    };
    let t = TempDir::new("chrome-script-csp");
    common::write(&t.path().join("classic.js"), b"window.classic = 1;");
    common::write(&t.path().join("mod.js"), b"export const v = 7;");
    common::write(&t.path().join("dyn.js"), b"export default 'dyn';");
    common::write(&t.path().join("wlib.js"), b"self.lib = 'lib';");
    let mapped_lib = t.path().join("..").join("script-csp-lib.js");
    common::write(&mapped_lib, b"window.mappedLib = 1;");
    let mapped_mod = t.path().join("..").join("script-csp-mod.js");
    common::write(&mapped_mod, b"export const m = 'mapped';");
    common::write(
        &t.path().join("scripts.html"),
        &checks_page(
            r#"<script src="classic.js"></script>
<script src="https://cdn.example.test/lib.js"></script>
<script type="module">import { v } from "./mod.js"; window.modV = v;</script>
<script>
window.inline = 1;
const ask = (w) => new Promise(r => { w.onmessage = e => r(e.data); w.onerror = () => r("ERR"); setTimeout(() => r("timeout"), 5000); });
const abs = p => new URL(p, location.href).href;
async function checks() {
  const dyn = (await import("./dyn.js")).default;
  let mapped = "ERR";
  try { mapped = (await import("https://cdn.example.test/mod.js")).m; } catch (e) {}
  const blobW = await ask(new Worker(URL.createObjectURL(new Blob(
    [`importScripts("${abs("wlib.js")}"); postMessage(self.lib + eval("1+1"));`]))));
  const dataW = await ask(new Worker("data:text/javascript,postMessage('data')"));
  const modW = await ask(new Worker(URL.createObjectURL(new Blob(
    [`import("${abs("dyn.js")}").then(m => postMessage(m.default), () => postMessage("ERR"));`],
    { type: "text/javascript" })), { type: "module" }));
  const b = document.createElement("button");
  b.setAttribute("onclick", "window.clicked = true");
  b.click();
  const wasm = await WebAssembly.compile(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]))
    .then(() => true, () => false);
  return [
    window.inline === 1, window.classic === 1, window.mappedLib === 1, window.modV === 7,
    dyn === "dyn", mapped === "mapped", eval("2 + 2") === 4, new Function("return 5")() === 5,
    blobW === "lib2", dataW === "data", modW === "dyn", window.clicked === true, wasm,
  ];
}
window.__ff.seek = () => drawChecks();
</script>"#,
        ),
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut s = spec("scripts.html", [400, 10]);
    s.network
        .map
        .insert("https://cdn.example.test/lib.js".into(), mapped_lib.clone());
    s.network
        .map
        .insert("https://cdn.example.test/mod.js".into(), mapped_mod.clone());
    let mut page = browser.open(&s, &server).unwrap();
    page.wait_ready().unwrap();
    let img = Image::decode(&page.capture(0.0).unwrap());
    let events = page.take_events();
    assert_eq!(checks_passed(&img), 13, "{events:?}");
    assert!(
        !events.iter().any(|e| matches!(
            e,
            PageEvent::NetworkBlocked(_) | PageEvent::OutsideProject(_)
        )),
        "{events:?}"
    );
    std::fs::remove_file(mapped_lib).unwrap();
    std::fs::remove_file(mapped_mod).unwrap();
}

/// A page's own content security policy is its business when the network is
/// allowed: its refusals are not network refusals of ours.
#[test]
fn own_page_policy_is_not_reported_when_network_is_allowed() {
    let Some(chrome) =
        common::chrome_or_skip("own_page_policy_is_not_reported_when_network_is_allowed")
    else {
        return;
    };
    let t = TempDir::new("chrome-own-csp");
    common::write(
        &t.path().join("own.html"),
        br#"<!doctype html><html><head>
<meta http-equiv="Content-Security-Policy" content="connect-src 'self'"></head><body><script>
fetch("http://127.0.0.1:" + window.__ff.vars.port + "/own-fetch").catch(() => {});
window.__ff.ready = new Promise(r => setTimeout(r, 300));
</script></body></html>"#,
    );
    let local = listener();
    let browser = launch_with(&chrome, Timeouts::scaled(1.0), true);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut s = spec("own.html", [50, 50]);
    s.vars = serde_json::json!({"port": local.port});
    s.network.allow = true;
    let mut page = browser.open(&s, &server).unwrap();
    page.wait_ready().unwrap();
    page.capture(0.0).unwrap();
    let events = page.take_events();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, PageEvent::NetworkBlocked(_))),
        "{events:?}"
    );
}

/// With the network off, a page's own policy refusing `eval` or inline
/// script is no network refusal: only refused URLs are reported.
#[test]
fn own_page_policy_refusals_of_eval_and_inline_are_not_network() {
    let Some(chrome) =
        common::chrome_or_skip("own_page_policy_refusals_of_eval_and_inline_are_not_network")
    else {
        return;
    };
    let t = TempDir::new("chrome-own-eval");
    common::write(
        &t.path().join("own.html"),
        br#"<!doctype html><html><head>
<meta http-equiv="Content-Security-Policy" content="script-src 'self'"></head><body>
<script>window.inlineRan = true;</script>
<script src="own.js"></script></body></html>"#,
    );
    common::write(
        &t.path().join("own.js"),
        b"try { eval('1'); } catch (e) {}\n\
          try { new Function('return 1')(); } catch (e) {}\n\
          const b = document.createElement('button');\n\
          b.setAttribute('onclick', 'window.clicked = true');\n\
          document.body.appendChild(b); b.click();\n\
          window.__ff.ready = new Promise(r => setTimeout(r, 300));\n",
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser.open(&spec("own.html", [50, 50]), &server).unwrap();
    page.wait_ready().unwrap();
    page.capture(0.0).unwrap();
    let events = page.take_events();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, PageEvent::NetworkBlocked(_))),
        "{events:?}"
    );
}

/// Counts UDP datagrams that reach a loopback port.
struct UdpListener {
    port: u16,
    hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

fn udp_listener() -> UdpListener {
    let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = s.local_addr().unwrap().port();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h = hits.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 2048];
        while s.recv_from(&mut buf).is_ok() {
            h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });
    UdpListener { port, hits }
}

/// A sandboxed iframe (its own origin, and in current Chrome its own
/// process) draws two bars from its clock on every animation frame, and
/// tries the network in every way it can.
fn sandboxed_frame_page(tcp: u16, udp: u16) -> Vec<u8> {
    let inner = format!(
        "<style>html,body{{margin:0;background:transparent}}</style>\
         <canvas id=c width=400 height=40></canvas><script>\
         const EPOCH = 946684800000;\
         const ctx = document.getElementById('c').getContext('2d');\
         fetch('http://127.0.0.1:{tcp}/oop-fetch').catch(() => {{}});\
         try {{ new WebSocket('ws://127.0.0.1:{tcp}/oop-ws'); }} catch (e) {{}}\
         try {{ const p = new RTCPeerConnection({{iceServers: [{{urls: 'stun:127.0.0.1:{udp}'}}]}});\
           p.createDataChannel('x'); p.createOffer().then(o => p.setLocalDescription(o)); }} catch (e) {{}}\
         const img = new Image(); img.src = 'http://127.0.0.1:{tcp}/oop-img';\
         function draw() {{\
           ctx.clearRect(0, 0, 400, 40); ctx.fillStyle = 'rgb(255,0,0)';\
           ctx.fillRect(0, 0, Math.round((Date.now() - EPOCH) / 10), 20);\
           ctx.fillRect(0, 20, Math.round(performance.now() / 10), 20);\
           requestAnimationFrame(draw);\
         }}\
         draw();</script>"
    );
    let inner = inner.replace('&', "&amp;").replace('"', "&quot;");
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <style>html,body{{margin:0;background:transparent}} iframe{{border:0;display:block}}</style>\
         </head><body><iframe sandbox=\"allow-scripts\" width=400 height=40 srcdoc=\"{inner}\"></iframe>\
         <script>window.__ff.ready = new Promise(r => setTimeout(r, 500));</script></body></html>"
    )
    .into_bytes()
}

#[test]
fn sandboxed_frames_are_driven_and_confined() {
    let Some(chrome) = common::chrome_or_skip("sandboxed_frames_are_driven_and_confined") else {
        return;
    };
    let t = TempDir::new("chrome-oop");
    let tcp = listener();
    let udp = udp_listener();
    common::write(
        &t.path().join("oop.html"),
        &sandboxed_frame_page(tcp.port, udp.port),
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser.open(&spec("oop.html", [400, 40]), &server).unwrap();
    page.wait_ready().unwrap();
    let one = Image::decode(&page.capture(1.0).unwrap());
    let half = Image::decode(&page.capture(0.5).unwrap());
    let one_again = Image::decode(&page.capture(1.0).unwrap());
    assert_near(
        one.span(5, red).unwrap_or((0, 0)),
        (0, 100),
        "Date.now at t=1",
    );
    assert_near(
        one.span(25, red).unwrap_or((0, 0)),
        (0, 100),
        "performance.now at t=1",
    );
    assert_near(
        half.span(5, red).unwrap_or((0, 0)),
        (0, 50),
        "Date.now at t=0.5",
    );
    assert_same(&one_again, &one, "t=1 after seeking back");
    std::thread::sleep(std::time::Duration::from_millis(500));
    let events = page.take_events();
    assert_eq!(
        tcp.hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a request left the frame: {events:?}"
    );
    assert_eq!(
        udp.hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a STUN packet left the frame: {events:?}"
    );
    for url in [
        format!("http://127.0.0.1:{}/oop-fetch", tcp.port),
        format!("ws://127.0.0.1:{}/oop-ws", tcp.port),
        "webrtc:RTCPeerConnection".to_string(),
    ] {
        assert!(
            events.contains(&PageEvent::NetworkBlocked(url.clone())),
            "{url} not reported in {events:?}"
        );
    }
}

/// Every way a page has found to reach a real `RTCPeerConnection`, each
/// sending STUN to its own UDP port.
fn webrtc_page(ports: &[u16]) -> String {
    let go = "function go(C,port){try{var p=new C({iceServers:[{urls:'stun:127.0.0.1:'+port}]});\
              p.createDataChannel('x');p.createOffer().then(function(o){return p.setLocalDescription(o)});\
              return 'made'}catch(e){return 'ERR '+e.name}}";
    let inner = |a: u16, b: u16| {
        format!(
            "<script>{go}go(RTCPeerConnection,{a});go(Object.getPrototypeOf(RTCPeerConnection),{b});</script>"
        )
        .replace('"', "&quot;")
    };
    let data = format!(
        "data:text/html,<script>{go}go(RTCPeerConnection,{});go(Object.getPrototypeOf(RTCPeerConnection),{});</script>",
        ports[5], ports[6]
    )
    .replace('"', "&quot;")
    .replace('%', "%25")
    .replace('#', "%23");
    format!(
        r#"<!doctype html><html><body>
<iframe sandbox="allow-scripts" srcdoc="{sb}"></iframe>
<iframe src="{data}"></iframe>
<script>{go}
go(RTCPeerConnection,{p0});
go(Object.getPrototypeOf(RTCPeerConnection),{p1});
if (window.webkitRTCPeerConnection) go(Object.getPrototypeOf(webkitRTCPeerConnection),{p2});
var f=document.createElement('iframe');document.body.appendChild(f);
go(f.contentWindow.RTCPeerConnection,{p3});
go(Object.getPrototypeOf(f.contentWindow.RTCPeerConnection),{p4});
window.__ff.ready=new Promise(function(r){{setTimeout(r,2000)}});
</script></body></html>"#,
        sb = inner(ports[7], ports[8]),
        p0 = ports[0],
        p1 = ports[1],
        p2 = ports[2],
        p3 = ports[3],
        p4 = ports[4],
    )
}

#[test]
fn webrtc_cannot_send_without_the_network() {
    let Some(chrome) = common::chrome_or_skip("webrtc_cannot_send_without_the_network") else {
        return;
    };
    let t = TempDir::new("chrome-rtc");
    let udp: Vec<UdpListener> = (0..9).map(|_| udp_listener()).collect();
    let ports: Vec<u16> = udp.iter().map(|u| u.port).collect();
    common::write(&t.path().join("rtc.html"), webrtc_page(&ports).as_bytes());
    let server = ProjectServer::start(t.path()).unwrap();
    // As the CLI runs it: the project server is the proxy.
    let browser = Browser::launch(&ChromeConfig {
        path: chrome.to_path_buf(),
        extra_args: fastframes_web::extra_args_from_env(),
        allow_network: false,
        proxy: Some(server.address()),
        timeouts: Timeouts::scaled(1.0),
    })
    .expect("Chrome launches");
    let mut page = browser
        .open(&spec("rtc.html", [100, 100]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    page.capture(0.0).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let events = page.take_events();
    let names = [
        "main frame",
        "prototype trick",
        "webkit alias",
        "fresh iframe",
        "fresh iframe prototype",
        "data: iframe",
        "data: iframe prototype",
        "sandboxed srcdoc",
        "sandboxed srcdoc prototype",
    ];
    let leaked: Vec<&str> = names
        .iter()
        .zip(&udp)
        .filter(|(_, u)| u.hits.load(std::sync::atomic::Ordering::SeqCst) > 0)
        .map(|(n, _)| *n)
        .collect();
    assert!(
        leaked.is_empty(),
        "STUN left from {leaked:?}; events {events:?}"
    );
    assert!(
        events.contains(&PageEvent::NetworkBlocked(
            "webrtc:RTCPeerConnection".into()
        )),
        "not reported: {events:?}"
    );
}

/// A same-origin iframe and a long-lived worker answer every seek with
/// their clock and a random number.
const FRAMES_AND_WORKERS_PAGE: &[u8] = br#"<!doctype html><html><head><meta charset="utf-8">
<style>html,body{margin:0;background:transparent}</style></head><body>
<canvas id="c" width="400" height="30"></canvas>
<iframe id="f" width="10" height="10" srcdoc="<script>function vals() { return [Date.now(), performance.now(), Math.random()]; }</script>"></iframe>
<script>
const EPOCH = 946684800000;
const ctx = document.getElementById("c").getContext("2d");
const w = new Worker(URL.createObjectURL(new Blob(
  ["onmessage = () => postMessage([Date.now(), performance.now(), Math.random()]);"])));
const ask = () => new Promise(r => { w.onmessage = e => r(e.data); w.postMessage(0); });
window.__ff.seek = async t => {
  const f = document.getElementById("f").contentWindow.vals();
  const k = await ask();
  const ok = [f[0] === EPOCH + t * 1000, f[1] === t * 1000,
              k[0] === EPOCH + t * 1000, k[1] === t * 1000].filter(x => x).length;
  ctx.clearRect(0, 0, 400, 30);
  ctx.fillStyle = "rgb(255,0,0)";
  ctx.fillRect(0, 0, Math.round(f[2] * 400), 10);
  ctx.fillRect(0, 10, Math.round(k[2] * 400), 10);
  ctx.fillRect(0, 20, ok * 10, 10);
};
</script></body></html>"#;

#[test]
fn frames_and_workers_follow_every_seek() {
    let Some(chrome) = common::chrome_or_skip("frames_and_workers_follow_every_seek") else {
        return;
    };
    let t = TempDir::new("chrome-frames-workers");
    common::write(&t.path().join("fw.html"), FRAMES_AND_WORKERS_PAGE);
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut a = browser.open(&spec("fw.html", [400, 30]), &server).unwrap();
    a.wait_ready().unwrap();
    let mut b = browser.open(&spec("fw.html", [400, 30]), &server).unwrap();
    b.wait_ready().unwrap();
    let a_frames = capture_all(&mut a, &[0.5, 1.0, 0.25]);
    let b_frames = capture_all(&mut b, &[0.25, 1.0, 0.5, 0.5]);
    for (img, time) in a_frames.iter().zip([0.5, 1.0, 0.25]) {
        let img = Image {
            w: 400,
            h: 30,
            px: img.clone(),
        };
        assert_near(
            img.span(25, red).unwrap_or((0, 0)),
            (0, 40),
            &format!("clocks at t={time}"),
        );
    }
    assert!(
        a_frames[0] == b_frames[2],
        "t=0.5 depends on earlier frames"
    );
    assert!(a_frames[0] == b_frames[3], "t=0.5 differs when repeated");
    assert!(a_frames[1] == b_frames[1], "t=1 depends on earlier frames");
    assert!(
        a_frames[2] == b_frames[0],
        "t=0.25 depends on earlier frames"
    );
    assert!(
        a_frames[0] != a_frames[1],
        "different times should draw differently"
    );
}

#[test]
fn hints_and_speculation_open_no_connection() {
    let Some(chrome) = common::chrome_or_skip("hints_and_speculation_open_no_connection") else {
        return;
    };
    let t = TempDir::new("chrome-hints");
    let local = listener();
    let u = format!("http://127.0.0.1:{}", local.port);
    common::write(
        &t.path().join("hints.html"),
        format!(
            "<!doctype html><html><head>\
             <link rel=preconnect href=\"{u}/\">\
             <link rel=dns-prefetch href=\"{u}/\">\
             <link rel=prefetch href=\"{u}/prefetch\">\
             <link rel=prerender href=\"{u}/prerender\">\
             <script type=speculationrules>{{\"prerender\":[{{\"urls\":[\"{u}/spec-prerender\"]}}],\
             \"prefetch\":[{{\"urls\":[\"{u}/spec-prefetch\"]}}]}}</script>\
             </head><body>x<script>\
             const l = document.createElement('link'); l.rel = 'prerender'; l.href = '{u}/dyn';\
             document.head.appendChild(l);\
             window.__ff.ready = new Promise(r => setTimeout(r, 1500));\
             </script></body></html>"
        )
        .as_bytes(),
    );
    let server = ProjectServer::start(t.path()).unwrap();
    let browser = Browser::launch(&ChromeConfig {
        path: chrome.to_path_buf(),
        extra_args: fastframes_web::extra_args_from_env(),
        allow_network: false,
        proxy: Some(server.address()),
        timeouts: Timeouts::scaled(1.0),
    })
    .expect("Chrome launches");
    let mut page = browser
        .open(&spec("hints.html", [50, 50]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    page.capture(0.0).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(
        local.hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a hint or speculation rule connected: {:?} {:?}",
        local.lines.lock().unwrap(),
        page.take_events()
    );
    // What the browser tried itself went to the server and is listed.
    let proxied = server.proxied();
    assert!(
        proxied.contains(&format!("{u}/spec-prefetch")),
        "{proxied:?}"
    );
    assert!(server.violations().is_empty(), "{:?}", server.violations());
}

/// Pages see one environment whatever the machine's time zone, language and
/// colour scheme: the wrapper starts Chrome with others.
#[cfg(unix)]
#[test]
fn pages_see_a_fixed_environment() {
    let Some(chrome) = common::chrome_or_skip("pages_see_a_fixed_environment") else {
        return;
    };
    let t = TempDir::new("chrome-env");
    let wrapper = t.path().join("seoul-chrome.sh");
    common::write(
        &wrapper,
        format!(
            "#!/bin/sh\nTZ=Asia/Seoul LANG=ko_KR.UTF-8 LC_ALL=ko_KR.UTF-8 exec '{}' \"$@\" --lang=ko --force-dark-mode --force-prefers-reduced-motion\n",
            chrome.display()
        )
        .as_bytes(),
    );
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    common::write(
        &t.path().join("env.html"),
        &checks_page(
            r#"<script>
const probe = `postMessage([Intl.DateTimeFormat().resolvedOptions().timeZone,
  new Date(0).getTimezoneOffset(), navigator.language, navigator.hardwareConcurrency,
  Intl.NumberFormat().resolvedOptions().locale])`;
let w = null;
window.__ff.ready = new Promise(r => {
  const k = new Worker(URL.createObjectURL(new Blob([probe])));
  k.onmessage = e => { w = e.data; r(); };
});
function checks() {
  return [
    Intl.DateTimeFormat().resolvedOptions().timeZone === "UTC",
    new Date(0).getTimezoneOffset() === 0,
    new Date(0).toString().includes("GMT+0000"),
    navigator.language === "en-US",
    navigator.languages.join(",") === "en-US",
    Intl.NumberFormat().resolvedOptions().locale === "en-US",
    (1234.5).toLocaleString() === "1,234.5",
    matchMedia("(prefers-color-scheme: light)").matches,
    !matchMedia("(prefers-color-scheme: dark)").matches,
    matchMedia("(prefers-reduced-motion: no-preference)").matches,
    navigator.hardwareConcurrency === 4,
    navigator.deviceMemory === 8,
    w[0] === "UTC", w[1] === 0, w[2] === "en-US", w[3] === 4, w[4] === "en-US",
  ];
}
window.__ff.seek = () => drawChecks();
</script>"#,
        ),
    );
    let browser = Browser::launch(&ChromeConfig {
        path: wrapper.clone(),
        extra_args: fastframes_web::extra_args_from_env(),
        allow_network: false,
        proxy: None,
        timeouts: Timeouts::scaled(1.0),
    })
    .expect("Chrome launches");
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser.open(&spec("env.html", [400, 10]), &server).unwrap();
    page.wait_ready().unwrap();
    let img = Image::decode(&page.capture(0.0).unwrap());
    let results = page.take_events();
    assert_eq!(checks_passed(&img), 17, "{results:?}");
}

/// A scroll-driven animation follows the page's scrolling, which its seek
/// sets; only time-driven animations are set to the frame time.
#[test]
fn scroll_driven_animations_are_left_to_the_page() {
    let Some(chrome) = common::chrome_or_skip("scroll_driven_animations_are_left_to_the_page")
    else {
        return;
    };
    let t = TempDir::new("chrome-scroll-tl");
    common::write(
        &t.path().join("scroll.html"),
        br#"<!doctype html><html><head><meta charset="utf-8"><style>
html,body{margin:0;background:transparent}
@keyframes grow { from { width: 0 } to { width: 200px } }
@keyframes slide { from { transform: translateX(0) } to { transform: translateX(200px) } }
#bar { position: fixed; top: 0; left: 0; height: 10px; background: rgb(255,0,0);
       animation: grow linear both; animation-timeline: scroll(); }
#box { position: fixed; top: 20px; left: 0; width: 100px; height: 10px; background: rgb(255,0,0);
       animation: slide 2s linear both; }
</style></head><body><div id="bar"></div><div id="box"></div><div style="height:2000px"></div>
<script>window.__ff.seek = t => { window.scrollTo(0, t * 950); };</script></body></html>"#,
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser
        .open(&spec("scroll.html", [400, 100]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    let img = Image::decode(&page.capture(1.0).unwrap());
    // Scrolled halfway (950 of 1900 px): the bar is half grown.
    assert_near(
        img.span(5, red).unwrap_or((0, 0)),
        (0, 100),
        "scroll-driven bar",
    );
    assert_near(
        img.span(25, red).unwrap_or((0, 0)),
        (100, 200),
        "time-driven box",
    );
}

/// A web font first used by a seek is loaded before the frame is captured.
#[test]
fn a_font_first_used_by_a_seek_is_loaded_before_the_capture() {
    let Some(chrome) =
        common::chrome_or_skip("a_font_first_used_by_a_seek_is_loaded_before_the_capture")
    else {
        return;
    };
    let t = TempDir::new("chrome-late-font");
    let font = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/short-9x16/fonts/Pretendard-Bold.otf");
    common::write(&t.path().join("late.otf"), &std::fs::read(font).unwrap());
    common::write(
        &t.path().join("late.html"),
        br#"<!doctype html><html><head><meta charset="utf-8"><style>
html,body{margin:0;background:#fff}
@font-face { font-family: Late; src: url(late.otf); }
#l { display: none; font: 40px Late, monospace; }
</style></head><body><div id="l">Late WWW iii</div>
<script>window.__ff.seek = t => { document.getElementById("l").style.display = t >= 0.5 ? "block" : "none"; };</script>
</body></html>"#,
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let first = |times: &[f64]| {
        let mut page = browser
            .open(&spec("late.html", [300, 60]), &server)
            .unwrap();
        page.wait_ready().unwrap();
        capture_all(&mut page, times).pop().unwrap()
    };
    // The first frame that shows the text, and the same frame once the font
    // has surely loaded.
    let fresh = first(&[1.0]);
    let settled = first(&[1.0, 0.0, 1.0]);
    assert!(fresh == settled, "the first frame with the font differs");
}

/// What intersection observers do after a seek's scrolling is in the frame.
#[test]
fn observer_changes_are_in_the_frame() {
    let Some(chrome) = common::chrome_or_skip("observer_changes_are_in_the_frame") else {
        return;
    };
    let t = TempDir::new("chrome-observers");
    common::write(
        &t.path().join("obs.html"),
        br#"<!doctype html><html><head><meta charset="utf-8"><style>
html,body{margin:0;background:transparent}
#box { height: 10px; width: 50px; background: rgb(0,0,255); }
#bar { height: 10px; width: 0; background: rgb(255,0,0); }
#far { height: 20px; width: 100px; background: rgb(0,0,255); }
</style></head><body><div id="box"></div><div id="bar"></div><div style="height:300px"></div><div id="far"></div>
<div style="height:600px"></div><script>
const bar = document.getElementById("bar"), far = document.getElementById("far");
new ResizeObserver(es => { bar.style.width = Math.round(es[0].contentRect.width) + "px"; })
  .observe(document.getElementById("box"));
new IntersectionObserver(es => { far.style.background = es[0].isIntersecting ? "rgb(255,0,0)" : "rgb(0,0,255)"; })
  .observe(far);
window.__ff.seek = t => {
  document.getElementById("box").style.width = (50 + t * 100) + "px";
  window.scrollTo(0, t * 300);
};
</script></body></html>"#,
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser.open(&spec("obs.html", [300, 60]), &server).unwrap();
    page.wait_ready().unwrap();
    for _ in 0..3 {
        let img = Image::decode(&page.capture(1.0).unwrap());
        // Scrolled by 300 px: #far is at y 20..40, observed visible.
        assert!(red(img.at(50, 30)), "intersection observer change missing");
        let img = Image::decode(&page.capture(0.0).unwrap());
        assert_near(
            img.span(15, red).unwrap_or((0, 0)),
            (0, 50),
            "resize observer at t=0",
        );
    }
}

/// Media without `data-start` is paused at the frame time (a looping one
/// wraps), not captured wherever playback happens to be.
#[test]
fn media_without_data_start_follows_the_frame_time() {
    let Some(chrome) = common::chrome_or_skip("media_without_data_start_follows_the_frame_time")
    else {
        return;
    };
    let t = TempDir::new("chrome-autoplay");
    common::write(&t.path().join("a.wav"), &wav());
    common::write(
        &t.path().join("auto.html"),
        &checks_page(
            r#"<audio id="a" src="a.wav" autoplay muted></audio>
<audio id="b" src="a.wav" autoplay muted loop></audio>
<script>
let t = 0;
const near = (x, y) => Math.abs(x - y) < 0.01;
function checks() {
  const a = document.getElementById("a"), b = document.getElementById("b");
  return [a.paused, b.paused, near(a.currentTime, Math.min(t, 2)), near(b.currentTime, t % 2)];
}
// Checks the state the previous capture left, then moves on.
window.__ff.seek = async s => { await drawChecks(); t = s; };
window.__ff.ready = new Promise(r => setTimeout(r, 300));
</script>"#,
        ),
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser
        .open(&spec("auto.html", [400, 10]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    for time in [0.5, 2.5, 1.25] {
        // The checks run in the next frame's seek; capture twice.
        page.capture(time).unwrap();
        let img = Image::decode(&page.capture(time).unwrap());
        assert_eq!(checks_passed(&img), 4, "t={time}");
    }
}

/// CSS animations and media inside an iframe follow the frame time like
/// those of the page itself: the page's seek, which runs after every frame
/// has been set, reads them.
#[test]
fn animations_and_media_in_frames_follow_the_frame_time() {
    let Some(chrome) =
        common::chrome_or_skip("animations_and_media_in_frames_follow_the_frame_time")
    else {
        return;
    };
    let t = TempDir::new("chrome-frame-anim");
    common::write(&t.path().join("a.wav"), &wav());
    common::write(
        &t.path().join("leaf.html"),
        b"<!doctype html><style>@keyframes m{from{margin-left:0}to{margin-left:120px}}\
          #b{width:10px;height:10px;background:#00f;animation:m 4s linear}</style>\
          <div id=b></div><audio id=a src=a.wav autoplay muted loop></audio>",
    );
    common::write(
        &t.path().join("host.html"),
        &checks_page(
            r#"<iframe id="f" src="leaf.html" width="150" height="20"></iframe>
<script>
let t = 0;
const near = (x, y) => Math.abs(x - y) < 0.01;
function checks() {
  const d = document.getElementById("f").contentDocument;
  const anim = d.getAnimations()[0], a = d.getElementById("a");
  return [anim.playState === "paused", near(anim.currentTime, t * 1000),
          a.paused, near(a.currentTime, t % 2)];
}
window.__ff.seek = async s => { t = s; await drawChecks(); };
window.__ff.ready = new Promise(r => setTimeout(r, 300));
</script>"#,
        ),
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser
        .open(&spec("host.html", [400, 40]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    for time in [0.5, 2.5, 1.25] {
        let img = Image::decode(&page.capture(time).unwrap());
        assert_eq!(checks_passed(&img), 4, "t={time}");
    }
}

/// An iframe that the page's seek creates starts at the frame time, and is
/// settled like the others before the capture.
#[test]
fn frames_created_by_a_seek_start_at_the_frame_time() {
    let Some(chrome) = common::chrome_or_skip("frames_created_by_a_seek_start_at_the_frame_time")
    else {
        return;
    };
    let t = TempDir::new("chrome-late-frame");
    // Draws its clock once, as it loads, then a CSS animation moves a box.
    common::write(
        &t.path().join("leaf.html"),
        b"<!doctype html><style>html,body{margin:0;background:transparent}\
          @keyframes m{from{margin-left:0}to{margin-left:200px}}\
          #b{width:10px;height:10px;background:rgb(255,0,0);animation:m 2s linear}</style>\
          <canvas id=c width=400 height=10></canvas><div id=b></div><script>\
          const x = document.getElementById('c').getContext('2d');\
          x.fillStyle = 'rgb(255,0,0)'; x.fillRect(0, 0, Math.round(performance.now() / 10), 10);\
          </script>",
    );
    common::write(
        &t.path().join("late.html"),
        br#"<!doctype html><html><head><style>html,body{margin:0;background:transparent}
iframe{border:0;display:block}</style></head><body><div id="host"></div><script>
let f = null;
window.__ff.seek = t => {
  if (t >= 0.5) {
    if (!f) {
      f = document.createElement("iframe");
      f.width = 400; f.height = 30; f.src = "leaf.html";
      const p = new Promise(r => { f.onload = r; });
      document.getElementById("host").appendChild(f);
      return p;
    }
  } else if (f) { f.remove(); f = null; }
};
</script></body></html>"#,
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let shot = |times: &[f64]| {
        let mut page = browser
            .open(&spec("late.html", [400, 30]), &server)
            .unwrap();
        page.wait_ready().unwrap();
        let mut last = None;
        for &time in times {
            last = Some(Image::decode(&page.capture(time).unwrap()));
        }
        last.unwrap()
    };
    let fresh = shot(&[1.0]);
    assert_near(
        fresh.span(8, red).unwrap_or((0, 0)),
        (0, 100),
        "clock at load",
    );
    assert_near(
        fresh.span(24, red).unwrap_or((0, 0)),
        (100, 110),
        "animation",
    );
    let after = shot(&[0.2, 1.0]);
    assert_same(&after, &fresh, "the same frame after another");
}

/// Whether a page gets the second settling round (`__ffShim.observed()`),
/// for each way it can come by an observer: none (no round), one made
/// before the page is ready, one made by an iframe's own script, one made
/// with an iframe's constructor, a frame of another origin (cannot be
/// checked), one made with a just-added iframe's constructor, lazily loaded
/// content.
#[test]
fn the_second_settling_round_is_kept_whenever_an_observer_may_exist() {
    let Some(chrome) =
        common::chrome_or_skip("the_second_settling_round_is_kept_whenever_an_observer_may_exist")
    else {
        return;
    };
    let t = TempDir::new("chrome-observed");
    let cases: [(&str, &str, bool); 7] = [
        ("none", "<div id=x></div>", false),
        (
            "before-ready",
            "<div id=x></div><script>new ResizeObserver(() => {}).observe(document.getElementById('x'));</script>",
            true,
        ),
        (
            "in-iframe",
            "<iframe src=\"observer-child.html\"></iframe>",
            true,
        ),
        (
            "iframe-constructor",
            "<iframe id=f src=\"plain-child.html\"></iframe><script>\
             window.__ff.ready = new Promise(r => document.getElementById('f').onload = () => {\
               new (document.getElementById('f').contentWindow.IntersectionObserver)(() => {})\
                 .observe(document.body); r(); });</script>",
            true,
        ),
        (
            "other-origin",
            "<iframe sandbox=\"allow-scripts\" srcdoc=\"<p>x</p>\"></iframe>",
            true,
        ),
        (
            "fresh-iframe",
            "<script>const f = document.body.appendChild(document.createElement('iframe'));\
             new f.contentWindow.ResizeObserver(() => {}).observe(document.body);</script>",
            true,
        ),
        ("lazy", "<img loading=\"lazy\" src=\"none.png\" width=1 height=1>", true),
    ];
    common::write(
        &t.path().join("observer-child.html"),
        b"<!doctype html><p id=p>child</p><script>\
          new MutationObserver(() => {}).observe(document.body, {childList: true});</script>",
    );
    common::write(
        &t.path().join("plain-child.html"),
        b"<!doctype html><p>plain</p>",
    );
    for (name, body, _) in &cases {
        common::write(
            &t.path().join(format!("{name}.html")),
            &checks_page(&format!(
                r#"<body>{body}<script>
function checks() {{ return [window.__ffShim.observed()]; }}
window.__ff.seek = () => drawChecks();
</script></body>"#
            )),
        );
    }
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    for (name, _, want) in cases {
        let mut page = browser
            .open(&spec(&format!("{name}.html"), [400, 10]), &server)
            .unwrap();
        page.wait_ready().unwrap();
        let img = Image::decode(&page.capture(0.5).unwrap());
        assert_eq!(checks_passed(&img) == 1, want, "{name}");
    }
}

/// A page that keeps changing its document after the seek returns (here a
/// chain of animation frames that marks progress, then sets the colour three
/// frames later) gets the second settling round, so the capture shows the
/// end of the chain.
#[test]
fn a_page_that_changes_itself_after_the_seek_is_settled_twice() {
    let Some(chrome) =
        common::chrome_or_skip("a_page_that_changes_itself_after_the_seek_is_settled_twice")
    else {
        return;
    };
    let t = TempDir::new("chrome-selfchange");
    common::write(
        &t.path().join("index.html"),
        br#"<!doctype html><html><head><style>html,body{margin:0}
#b{width:100px;height:10px;background:blue}</style></head><body><div id=b></div><script>
window.__ff.seek = () => {
  const b = document.getElementById('b');
  b.style.background = 'blue';
  requestAnimationFrame(() => requestAnimationFrame(() => {
    b.dataset.step = '1';
    requestAnimationFrame(() => requestAnimationFrame(() => requestAnimationFrame(() => {
      b.style.background = 'rgb(255, 0, 0)';
    })));
  }));
};
</script></body></html>"#,
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser
        .open(&spec("index.html", [100, 10]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    for t in [0.5, 1.0] {
        let img = Image::decode(&page.capture(t).unwrap());
        assert!(red(img.at(50, 5)), "t {t}: {:?}", img.at(50, 5));
    }
}

/// Work a seek queues for a few animation frames (here a chain of one to
/// four frames that ends by setting the colour, with no change to the
/// document before) is in the capture of that frame.
#[test]
fn work_queued_for_a_few_animation_frames_is_in_the_frame() {
    let Some(chrome) =
        common::chrome_or_skip("work_queued_for_a_few_animation_frames_is_in_the_frame")
    else {
        return;
    };
    let t = TempDir::new("chrome-chain");
    for n in 1..=4 {
        let mut chain = String::from("b.style.background = 'rgb(255, 0, 0)';");
        for _ in 0..n {
            chain = format!("requestAnimationFrame(() => {{ {chain} }});");
        }
        common::write(
            &t.path().join(format!("chain{n}.html")),
            format!(
                r#"<!doctype html><html><head><style>html,body{{margin:0}}
#b{{width:100px;height:10px;background:blue}}</style></head><body><div id=b></div><script>
window.__ff.seek = () => {{
  const b = document.getElementById('b');
  b.style.background = 'blue';
  {chain}
}};
</script></body></html>"#
            )
            .as_bytes(),
        );
    }
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    for n in 1..=4 {
        let mut page = browser
            .open(&spec(&format!("chain{n}.html"), [100, 10]), &server)
            .unwrap();
        page.wait_ready().unwrap();
        for t in [0.5, 1.0, 0.5] {
            let img = Image::decode(&page.capture(t).unwrap());
            assert!(red(img.at(50, 5)), "{n} frames, t {t}: {:?}", img.at(50, 5));
        }
    }
}

/// A CSS animation that would have ended before the first seek (the page
/// waited longer than its duration, as tabs do on a busy machine) still
/// follows the frame time: animations do not run on their own.
#[test]
fn an_animation_shorter_than_the_wait_before_the_first_seek_is_sought() {
    let Some(chrome) = common::chrome_or_skip(
        "an_animation_shorter_than_the_wait_before_the_first_seek_is_sought",
    ) else {
        return;
    };
    let t = TempDir::new("chrome-short-anim");
    common::write(
        &t.path().join("short.html"),
        br#"<!doctype html><html><head><style>html,body{margin:0;background:transparent}
@keyframes col { from { background: rgb(255,0,0); } to { background: rgb(0,0,255); } }
#b { width: 20px; height: 10px; animation: col 0.4s linear; }
</style></head><body><div id=b></div></body></html>"#,
    );
    let browser = launch(&chrome, 1.0);
    let server = ProjectServer::start(t.path()).unwrap();
    let mut page = browser
        .open(&spec("short.html", [20, 10]), &server)
        .unwrap();
    page.wait_ready().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1000));
    for (t, want) in [
        (0.0, [255, 0, 0, 255]),
        (0.2, [128, 0, 128, 255]),
        (0.0, [255, 0, 0, 255]),
    ] {
        let img = Image::decode(&page.capture(t).unwrap());
        let got = img.at(10, 5);
        let close = got
            .iter()
            .zip(want)
            .all(|(a, b): (&u8, u8)| (i32::from(*a) - i32::from(b)).abs() <= 2);
        assert!(close, "t {t}: {got:?}, want {want:?}");
    }
}
