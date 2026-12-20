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
        path: chrome,
        extra_args: fastframes_web::extra_args_from_env(),
        allow_network: false,
        timeouts: fastframes_web::Timeouts {
            load: std::time::Duration::from_millis(1500),
            ..Timeouts::scaled(1.0)
        },
    })
    .unwrap();
    let server = ProjectServer::start(&fixtures()).unwrap();
    // Under heavy load the navigation itself may already use up the load
    // timeout; either way the result is a load timeout, within the load
    // timeout (plus slack) of the navigation start.
    let started = std::time::Instant::now();
    let (err, waited) = match browser.open(&spec("ready-never.html", [100, 100]), &server) {
        // Tab setup (start timeout) may come first, then navigation.
        Err(e) => (
            e,
            started
                .elapsed()
                .saturating_sub(std::time::Duration::from_secs(20)),
        ),
        Ok(mut page) => {
            let started = std::time::Instant::now();
            (page.wait_ready().unwrap_err(), started.elapsed())
        }
    };
    assert!(
        waited < std::time::Duration::from_millis(1500 + 3000),
        "load timeout took {waited:?}"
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

/// Accepts connections on a loopback port and counts them.
struct Listener {
    port: u16,
    hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

fn listener() -> Listener {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h = hits.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(s);
        }
    });
    Listener { port, hits }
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
         fetch('http://' + base + '/w-fetch').catch(() => {});\n";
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
    now instanceof Date,
    new Date(2020, 0, 1).getFullYear() === 2020 && new Date(2020, 0, 1).getMonth() === 0,
    new Date(0).getTime() === 0,
    new Date("2020-01-01T00:00:00Z").getTime() === 1577836800000,
    Date.UTC(2020, 0, 1) === 1577836800000,
    Date.parse("2020-01-01T00:00:00Z") === 1577836800000,
    typeof Date() === "string",
    Date.prototype.constructor === Date && Object.prototype.toString.call(now) === "[object Date]",
  ];
}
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
        assert_eq!(checks_passed(&img), 11, "t={time}");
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
