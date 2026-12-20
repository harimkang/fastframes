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
    let mut page = browser
        .open(&spec("ready-never.html", [100, 100]), &server)
        .unwrap();
    let started = std::time::Instant::now();
    let err = page.wait_ready().unwrap_err();
    assert!(matches!(err, WebError::LoadTimeout), "{err:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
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
