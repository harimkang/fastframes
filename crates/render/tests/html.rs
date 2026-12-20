//! `html` nodes: what the renderer asks for and how captured pages are drawn.
//! The pages themselves come from the assets, so nothing here needs Chrome.

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use common::{assert_px_near, doc, doc_tracks, px, scene, test_fonts};
use fastframes_doc::{HtmlSeek, Ticks};
use fastframes_render::{
    lint, Assets, FrameCache, Image, LintOptions, NoAssets, RenderError, Renderer,
};
use serde_json::json;

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

fn image(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Arc<Image> {
    let mut rgba = Vec::new();
    for y in 0..h {
        for x in 0..w {
            rgba.extend_from_slice(&f(x, y));
        }
    }
    Arc::new(Image {
        width: w,
        height: h,
        rgba,
    })
}

/// 4x2: left half red, right half blue.
fn red_blue() -> Arc<Image> {
    image(4, 2, |x, _| if x < 2 { RED } else { BLUE })
}

/// Captured pages by node id, the same picture at every time; every request
/// is logged.
#[derive(Default)]
struct Pages {
    pages: BTreeMap<String, Arc<Image>>,
    log: Mutex<Vec<(String, Ticks)>>,
}

impl Pages {
    fn with(mut self, id: &str, img: Arc<Image>) -> Pages {
        self.pages.insert(id.to_string(), img);
        self
    }

    fn requests(&self) -> Vec<(String, Ticks)> {
        self.log.lock().unwrap().clone()
    }
}

impl Assets for Pages {
    fn image(&self, _src: &str) -> Option<Arc<Image>> {
        None
    }

    fn video_frame(&self, _src: &str, _t: Ticks) -> Option<Arc<Image>> {
        None
    }

    fn html_frame(&self, id: &str, local: Ticks) -> Option<Arc<Image>> {
        self.log.lock().unwrap().push((id.to_string(), local));
        self.pages.get(id).cloned()
    }
}

fn renderer(json: &str) -> Renderer {
    Renderer::new(scene(json), Vec::new())
        .expect("renderer builds")
        .0
}

fn render(json: &str, frame: u64, assets: &dyn Assets) -> Result<Image, RenderError> {
    renderer(json).render_frame(frame, assets, &mut FrameCache::new(false))
}

fn html_node(extra: &str) -> String {
    format!(r#"{{"type": "html", "id": "page", "src": "page.html", "dur": 1, {extra}}}"#)
}

fn secs(s: f64) -> Ticks {
    Ticks::from_seconds(s)
}

/// A 30 fps 1080x1920 document with the given `tracks` and `assets`.
fn big_doc(assets: &str, tracks: &str) -> String {
    format!(
        r##"{{"format": "fastframes", "version": 1,
            "canvas": {{"width": 1080, "height": 1920, "fps": 30, "background": "#000000"}},
            "assets": {{{assets}}},
            "tracks": [{tracks}]}}"##
    )
}

// --- html_nodes ---------------------------------------------------------------------

#[test]
fn default_viewport_is_the_rounded_box_size() {
    let full = big_doc(
        r#""fonts": {}"#,
        r#"{"id": "t", "clips": [{"type": "html", "id": "page", "src": "page.html", "dur": 2}]}"#,
    );
    let nodes = renderer(&full).html_nodes();
    assert_eq!(nodes.len(), 1);
    let n = &nodes[0];
    assert_eq!(n.id, "page");
    assert_eq!(n.src, "page.html");
    assert_eq!(n.viewport, [1080, 1920]);
    assert!(n.transparent);
    assert_eq!(n.seek, HtmlSeek::Auto);
    assert_eq!(n.vars, json!({}));
    assert_eq!((n.start, n.end), (Ticks(0), secs(2.0)));
    assert_eq!(n.pointer, "/tracks/0/clips/0");

    // Rounded, at the node's start (not where an animation takes it later).
    let json = doc(&html_node(
        r#""at": 0.5, "box": {"x": 0, "y": 0, "w": 100.4, "h": 200.6},
           "animate": [{"prop": "box.w", "to": 300, "dur": 1}]"#,
    ));
    assert_eq!(renderer(&json).html_nodes()[0].viewport, [100, 201]);
    // Clamped to 1..=4096.
    let json = doc(&html_node(
        r#""box": {"x": 0, "y": 0, "w": 0.2, "h": 9000}"#,
    ));
    assert_eq!(renderer(&json).html_nodes()[0].viewport, [1, 4096]);
    // An explicit viewport wins; vars, transparent and seek come through.
    let json = doc(&html_node(
        r#""src": "pages/", "viewport": {"w": 640, "h": 360}, "transparent": false,
           "seek": "animations", "vars": {"k": 1}"#,
    ));
    let n = &renderer(&json).html_nodes()[0];
    assert_eq!(n.viewport, [640, 360]);
    assert_eq!(n.src, "pages/index.html");
    assert!(!n.transparent);
    assert_eq!(n.seek, HtmlSeek::Animations);
    assert_eq!(n.vars, json!({"k": 1}));
}

#[test]
fn html_nodes_inside_groups_and_repeats_are_listed_once() {
    let json = doc_tracks(&[
        r#"{"type": "group", "id": "g", "dur": 2, "box": {"x": 0, "y": 0, "w": 50, "h": 60},
            "children": [{"type": "html", "id": "inner", "src": "a.html", "dur": 1}]}"#,
        r#"{"type": "repeat", "id": "r", "dur": 2, "count": 3, "delay": 0.1,
            "children": [{"type": "html", "id": "copy", "src": "b.html", "dur": 1}]}"#,
    ]);
    let nodes = renderer(&json).html_nodes();
    let ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, ["inner", "copy"]);
    // A child without a box fills its parent.
    assert_eq!(nodes[0].viewport, [50, 60]);
    assert_eq!(nodes[1].viewport, [270, 480]);
}

// --- required_html_frames ---------------------------------------------------------

#[test]
fn required_frames_list_active_visible_on_canvas_nodes_only() {
    let json = doc_tracks(&[
        &html_node(r#""at": 0.5, "box": {"x": 0, "y": 0, "w": 100, "h": 100}"#)
            .replace("\"page\"", "\"later\""),
        &html_node(r#""opacity": 0"#).replace("\"page\"", "\"hidden\""),
        &html_node(r#""box": {"x": 5000, "y": 0, "w": 100, "h": 100}"#)
            .replace("\"page\"", "\"off\""),
        &html_node(r#""box": {"x": 0, "y": 0, "w": 100, "h": 100}"#),
    ]);
    let r = renderer(&json);
    assert_eq!(
        r.required_html_frames(0),
        vec![("page".to_string(), Ticks(0))]
    );
    // Frame 15 is 0.5 s: "later" starts there, at local time 0.
    assert_eq!(
        r.required_html_frames(15),
        vec![
            ("later".to_string(), Ticks(0)),
            ("page".to_string(), secs(0.5)),
        ]
    );
    // After every end nothing is needed.
    assert!(r.required_html_frames(50).is_empty());
    // Video requests are unaffected.
    assert!(r.required_video_frames(15).is_empty());
}

#[test]
fn repeat_copies_need_frames_at_shifted_local_times() {
    let json = doc(
        r#"{"type": "repeat", "id": "r", "dur": 2, "count": 3, "delay": 0.5,
            "offset": {"x": 60},
            "children": [{"type": "html", "id": "p", "src": "p.html", "dur": 1,
                          "box": {"x": 0, "y": 0, "w": 50, "h": 50}}]}"#,
    );
    let r = renderer(&json);
    // At 0.6 s copy 0 is 0.6 s in, copy 1 is 0.1 s in, copy 2 has not started.
    let want = vec![("p".to_string(), secs(0.6)), ("p".to_string(), secs(0.1))];
    let frame = 18;
    assert_eq!(r.required_html_frames(frame), want);
    // Drawing asks for exactly those.
    let pages = Pages::default().with("p", red_blue());
    r.render_frame(frame, &pages, &mut FrameCache::new(false))
        .unwrap();
    let mut asked = pages.requests();
    asked.sort();
    let mut listed = want;
    listed.sort();
    assert_eq!(asked, listed);
}

#[test]
fn draws_request_what_is_listed() {
    let json = doc_tracks(&[
        &html_node(
            r#""box": {"x": 0, "y": 0, "w": 100, "h": 100}, "clip": {"type": "rect", "w": 0, "h": 0}"#,
        )
        .replace("\"page\"", "\"clipped\""),
        &html_node(r#""at": 0.2, "box": {"x": 0, "y": 0, "w": 100, "h": 100}"#),
    ]);
    let r = renderer(&json);
    for frame in [0, 6, 20, 29] {
        let pages = Pages::default()
            .with("page", red_blue())
            .with("clipped", red_blue());
        r.render_frame(frame, &pages, &mut FrameCache::new(false))
            .unwrap();
        let asked: std::collections::BTreeSet<_> = pages.requests().into_iter().collect();
        let listed: std::collections::BTreeSet<_> =
            r.required_html_frames(frame).into_iter().collect();
        assert_eq!(asked, listed, "frame {frame}");
    }
}

// --- drawing ------------------------------------------------------------------------

#[test]
fn fill_is_the_default_fit() {
    let pages = Pages::default().with("page", red_blue());
    let json = doc(&html_node(
        r#""box": {"x": 10, "y": 10, "w": 100, "h": 100}"#,
    ));
    let img = render(&json, 0, &pages).unwrap();
    // 4x2 stretched to 100x100: red on the left half, blue on the right,
    // top to bottom.
    assert_px_near(&img, 20, 12, RED, 2);
    assert_px_near(&img, 20, 108, RED, 2);
    assert_px_near(&img, 100, 60, BLUE, 2);
    assert_eq!(px(&img, 5, 60), BLACK);
    assert_eq!(px(&img, 60, 115), BLACK);
}

#[test]
fn html_in_a_stack_is_drawn_where_it_is_laid_out() {
    // A row: a 40x30 rect, gap 10, then the page; padding 20, align center,
    // and the page's height stretched by nothing (it has its own box size).
    let pages = Pages::default().with("page", image(4, 4, |_, _| RED));
    let json = doc(
        r##"{"type": "stack", "id": "s", "dur": 1, "box": {"x": 30, "y": 40},
            "direction": "row", "gap": 10, "padding": 20, "align": "center",
            "children": [
              {"type": "rect", "id": "r", "dur": 1, "box": {"w": 40, "h": 30}, "fill": "#0000ff"},
              {"type": "html", "id": "page", "src": "page.html", "dur": 1,
               "box": {"w": 60, "h": 80}}
            ]}"##,
    );
    let r = renderer(&json);
    let b = r
        .layout_at(0)
        .into_iter()
        .find(|b| b.id == "page")
        .expect("the page is laid out");
    // After the padding, the rect and the gap.
    assert_eq!(b.bounds, [100.0, 60.0, 160.0, 140.0]);
    // The page is captured at its laid-out size.
    assert_eq!(r.html_nodes()[0].viewport, [60, 80]);
    let img = r
        .render_frame(0, &pages, &mut FrameCache::new(false))
        .unwrap();
    let [x0, y0, x1, y1] = b.bounds.map(|v| v as u32);
    for (x, y) in [
        (x0 + 1, y0 + 1),
        (x1 - 2, y1 - 2),
        ((x0 + x1) / 2, (y0 + y1) / 2),
    ] {
        assert_eq!(px(&img, x, y), RED, "inside at {x},{y}");
    }
    for (x, y) in [
        (x0 - 2, y0 + 5),
        (x1 + 1, y0 + 5),
        (x0 + 5, y0 - 2),
        (x0 + 5, y1 + 1),
    ] {
        assert_ne!(px(&img, x, y), RED, "outside at {x},{y}");
    }
    // The rect is beside it, centred on the row.
    assert_eq!(px(&img, 70, 100), BLUE);
}

#[test]
fn html_in_a_stretching_stack_takes_the_stack_size() {
    // A column that stretches its children across: the page has no width
    // of its own and is captured at the stack's inner width.
    let json = doc(
        r##"{"type": "stack", "id": "s", "dur": 1, "box": {"x": 0, "y": 0, "w": 200},
            "padding": 10, "align": "stretch",
            "children": [
              {"type": "html", "id": "page", "src": "page.html", "dur": 1, "box": {"h": 50}}
            ]}"##,
    );
    let r = renderer(&json);
    let b = r.layout_at(0).into_iter().find(|b| b.id == "page").unwrap();
    assert_eq!(b.bounds, [10.0, 10.0, 190.0, 60.0]);
    assert_eq!(r.html_nodes()[0].viewport, [180, 50]);
    let pages = Pages::default().with("page", image(4, 4, |_, _| RED));
    let img = r
        .render_frame(0, &pages, &mut FrameCache::new(false))
        .unwrap();
    assert_eq!(px(&img, 12, 12), RED);
    assert_eq!(px(&img, 187, 57), RED);
    assert_ne!(px(&img, 192, 30), RED);
}

#[test]
fn cover_and_contain_fit_like_media() {
    let pages = Pages::default().with("page", red_blue());
    let json = doc(&html_node(
        r#""fit": "cover", "box": {"x": 10, "y": 10, "w": 100, "h": 100}"#,
    ));
    let img = render(&json, 0, &pages).unwrap();
    assert_px_near(&img, 11, 60, RED, 2);
    assert_px_near(&img, 108, 60, BLUE, 2);
    assert_ne!(px(&img, 60, 11), BLACK);
    assert_eq!(px(&img, 115, 60), BLACK);

    let json = doc(&html_node(
        r#""fit": "contain", "box": {"x": 10, "y": 10, "w": 100, "h": 100}"#,
    ));
    let img = render(&json, 0, &pages).unwrap();
    // 4x2 into 100x100: 100x50, centred vertically (y 35..85).
    assert_px_near(&img, 20, 60, RED, 2);
    assert_px_near(&img, 100, 60, BLUE, 2);
    assert_eq!(px(&img, 60, 20), BLACK);
    assert_eq!(px(&img, 60, 100), BLACK);
}

#[test]
fn a_missing_page_frame_is_a_missing_asset_named_by_id() {
    let json = doc(&html_node(r#""box": {"x": 0, "y": 0, "w": 100, "h": 100}"#));
    assert_eq!(
        render(&json, 0, &NoAssets).unwrap_err(),
        RenderError::MissingAsset("page".to_string())
    );
    // A node that is not drawn needs nothing.
    let json = doc(&html_node(r#""opacity": 0"#));
    assert!(render(&json, 0, &NoAssets).is_ok());
}

// --- lint -----------------------------------------------------------------------

#[test]
fn contrast_over_an_html_layer_is_skipped() {
    let json = big_doc(
        r#""fonts": {"bold": {"src": "fonts/Pretendard-Bold.otf"}}"#,
        r#"{"id": "t0", "clips": [{"type": "html", "id": "page", "src": "page.html", "dur": 3}]},
           {"id": "t1", "clips": [{"type": "text", "id": "title", "dur": 3, "text": "Summer sale",
             "font": "bold", "size": 72, "align": "center", "box": {"x": 90, "y": 800, "w": 900}}]}"#,
    );
    let fonts: Vec<_> = test_fonts()
        .into_iter()
        .filter(|(n, _)| n == "bold")
        .collect();
    let (r, _) = Renderer::new(scene(&json), fonts).expect("renderer builds");
    let report = lint(&r, &LintOptions::default());
    assert!(!report.diagnostics.iter().any(|d| d.code == "low_contrast"));
    let s: Vec<_> = report
        .skipped
        .iter()
        .filter(|s| s.check == "low_contrast")
        .collect();
    assert_eq!(s.len(), 1, "{:#?}", report.skipped);
    assert_eq!(s[0].reason, "backdrop is an html layer");
}

#[test]
fn a_page_whose_box_changes_size_is_a_lint_warning() {
    let sizes = |json: &str| -> Vec<fastframes_doc::Diagnostic> {
        lint(&renderer(json), &LintOptions::default())
            .diagnostics
            .into_iter()
            .filter(|d| d.code == "html_size_changes")
            .collect()
    };
    // An animated box: captured at 100x200, drawn up to almost 300x200.
    let grows = doc(&html_node(
        r#""box": {"x": 0, "y": 0, "w": 100, "h": 200},
           "animate": [{"prop": "box.w", "to": 300, "dur": 1}]"#,
    ));
    let d = sizes(&grows);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].category, fastframes_doc::Category::Layout);
    assert!(d[0].message.contains("100x200"), "{}", d[0].message);
    // The largest size, at the last frame (the animation ends with it).
    assert!(
        d[0].message.contains("but 293x200 at 0.97s"),
        "{}",
        d[0].message
    );
    assert!(d[0].next[0].contains("viewport"), "{:?}", d[0].next);
    // A fixed box, or an explicit viewport: nothing to say.
    let fixed = doc(&html_node(r#""box": {"x": 0, "y": 0, "w": 100, "h": 200}"#));
    assert!(sizes(&fixed).is_empty());
    let set = doc(&html_node(
        r#""viewport": {"w": 300, "h": 200}, "box": {"x": 0, "y": 0, "w": 100, "h": 200},
           "animate": [{"prop": "box.w", "to": 300, "dur": 1}]"#,
    ));
    assert!(sizes(&set).is_empty());
    // Stretched by a stack whose width grows.
    let stretched = doc(
        r##"{"type": "stack", "id": "s", "dur": 1, "box": {"x": 0, "y": 0, "w": 100},
            "align": "stretch",
            "animate": [{"prop": "box.w", "to": 200, "dur": 1}],
            "children": [
              {"type": "html", "id": "page", "src": "page.html", "dur": 1, "box": {"h": 50}}
            ]}"##,
    );
    assert_eq!(sizes(&stretched).len(), 1);
}
