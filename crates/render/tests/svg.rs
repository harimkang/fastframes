mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use common::{assert_golden, assert_px_near, doc, doc_tracks, px, scene};
use fastframes_doc::Ticks;
use fastframes_render::{inspect_svg, Assets, FrameCache, Image, RenderError, Renderer, SvgImage};

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/svg")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn logo() -> Arc<SvgImage> {
    Arc::new(SvgImage::parse(&fixture("logo.svg")).expect("logo parses"))
}

/// Assets with SVG images by `src` (and raster images, for fallbacks).
#[derive(Default)]
struct Svgs {
    svgs: BTreeMap<String, Arc<SvgImage>>,
    images: BTreeMap<String, Arc<Image>>,
}

impl Svgs {
    fn with(mut self, src: &str, svg: Arc<SvgImage>) -> Svgs {
        self.svgs.insert(src.to_string(), svg);
        self
    }
}

impl Assets for Svgs {
    fn image(&self, src: &str) -> Option<Arc<Image>> {
        self.images.get(src).cloned()
    }

    fn video_frame(&self, _src: &str, _source_time: Ticks) -> Option<Arc<Image>> {
        None
    }

    fn svg(&self, src: &str) -> Option<Arc<SvgImage>> {
        self.svgs.get(src).cloned()
    }
}

fn logo_assets() -> Svgs {
    Svgs::default().with("logo.svg", logo())
}

fn render(json: &str, frame: u64, assets: &dyn Assets, cache: bool) -> Result<Image, RenderError> {
    let (r, _) = Renderer::new(scene(json), Vec::new()).expect("renderer builds");
    r.render_frame(frame, assets, &mut FrameCache::new(cache))
}

fn render_ok(json: &str, frame: u64) -> Image {
    render(json, frame, &logo_assets(), false).expect("frame renders")
}

fn logo_node(extra: &str) -> String {
    format!(r#"{{"type": "image", "id": "logo", "src": "logo.svg", "dur": 1, {extra}}}"#)
}

const RED: [u8; 4] = [255, 0, 0, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

#[test]
fn fill_maps_the_viewbox_onto_the_box() {
    let json = doc(&logo_node(
        r#""fit": "fill", "box": {"x": 0, "y": 0, "w": 200, "h": 100}"#,
    ));
    let img = render_ok(&json, 0);
    // The red square covers the left half of the 100x50 viewBox.
    assert_px_near(&img, 50, 50, RED, 0);
    assert_px_near(&img, 98, 2, RED, 0);
    // The circle's centre: halfway down a blue-to-green gradient.
    assert_px_near(&img, 150, 50, [0, 128, 128, 255], 3);
    // Outside the circle, inside the box: nothing drawn.
    assert_px_near(&img, 104, 2, BLACK, 0);
    // Outside the box.
    assert_px_near(&img, 150, 150, BLACK, 0);
}

#[test]
fn contain_leaves_the_bands_transparent() {
    let json = doc(&logo_node(
        r#""fit": "contain", "box": {"x": 0, "y": 0, "w": 200, "h": 200}"#,
    ))
    .replace("#000000", "#ffffff");
    let img = render_ok(&json, 0);
    // The 2:1 logo is 200x100, centred: y 50..150.
    for y in [2, 48, 152, 198] {
        assert_px_near(&img, 50, y, [255, 255, 255, 255], 0);
    }
    assert_px_near(&img, 50, 52, RED, 0);
    assert_px_near(&img, 50, 148, RED, 0);
}

#[test]
fn a_scaled_node_keeps_a_crisp_edge() {
    // A 20x10 box scaled 3x: the red square's right edge lands at x = 30.
    let json = doc(&logo_node(
        r#""fit": "fill", "box": {"x": 0, "y": 0, "w": 20, "h": 10},
           "transform": {"scale": 3, "origin": {"x": 0, "y": 0}}"#,
    ));
    let img = render_ok(&json, 0);
    // Row 1 crosses the red square and the empty corner above the circle.
    let partial = (0..60)
        .filter(|&x| {
            let r = px(&img, x, 1)[0];
            r != 0 && r != 255
        })
        .count();
    assert!(partial <= 2, "the edge spans {partial} partial pixels");
    assert_px_near(&img, 29, 1, RED, 0);
    assert_px_near(&img, 31, 1, BLACK, 0);
}

#[test]
fn radius_rounds_the_corners() {
    let json = doc(&logo_node(
        r#""fit": "fill", "radius": 30, "box": {"x": 0, "y": 0, "w": 200, "h": 100}"#,
    ));
    let img = render_ok(&json, 0);
    assert_px_near(&img, 1, 1, BLACK, 0);
    assert_px_near(&img, 30, 30, RED, 0);
}

#[test]
fn translucent_rounded_svgs_match_the_layered_reference() {
    for fit in ["cover", "contain", "fill"] {
        let leaf = |opacity: &str| {
            logo_node(&format!(
                r#""fit": "{fit}", "radius": 24, "opacity": {opacity}, "transform": {{"rotate": 7}},
                   "box": {{"x": 20.3, "y": 30.6, "w": 150, "h": 90}}"#
            ))
        };
        let direct = doc(&leaf("0.25")).replace("#000000", "#80c0a0");
        let layered = doc(&format!(
            r#"{{"type": "group", "id": "g", "dur": 1, "opacity": 0.25, "children": [{}]}}"#,
            leaf("1")
        ))
        .replace("#000000", "#80c0a0");
        let (a, b) = (render_ok(&direct, 0), render_ok(&layered, 0));
        let worst = a
            .rgba
            .iter()
            .zip(&b.rgba)
            .map(|(x, y)| x.abs_diff(*y))
            .max()
            .unwrap();
        assert!(worst <= 1, "{fit}: {worst}");
    }
}

#[test]
fn an_svg_without_a_parsed_tree_falls_back_to_image_or_is_missing() {
    let json = doc(&logo_node(r#""box": {"x": 0, "y": 0, "w": 10, "h": 10}"#));
    let e = render(&json, 0, &Svgs::default(), false).unwrap_err();
    assert_eq!(e, RenderError::MissingAsset("logo.svg".to_string()));
    let mut raster = Svgs::default();
    raster.images.insert(
        "logo.svg".to_string(),
        Arc::new(Image {
            width: 1,
            height: 1,
            rgba: RED.to_vec(),
        }),
    );
    let img = render(&json, 0, &raster, false).unwrap();
    assert_px_near(&img, 5, 5, RED, 0);
}

#[test]
fn inspect_counts_what_is_ignored() {
    let f = inspect_svg(&fixture("script.svg")).unwrap();
    assert_eq!(f.scripts, 1);
    let f = inspect_svg(&fixture("animated.svg")).unwrap();
    assert_eq!(f.animations, 2);
    assert_eq!(f.scripts, 0);
    let f = inspect_svg(&fixture("external.svg")).unwrap();
    assert_eq!(f.external_refs, ["https://example.com/x.png", "other.svg"]);
    assert_eq!(f.images, 1);
    let f = inspect_svg(&fixture("text.svg")).unwrap();
    assert_eq!(f.text, 1);
    let f = inspect_svg(&fixture("logo.svg")).unwrap();
    assert_eq!(f, Default::default());
}

#[test]
fn a_broken_svg_does_not_parse() {
    assert!(SvgImage::parse(&fixture("broken.svg")).is_err());
    assert!(inspect_svg(&fixture("broken.svg")).is_err());
    // Not an SVG at all, or no size.
    assert!(SvgImage::parse(b"\x89PNG\r\n").is_err());
    assert!(SvgImage::parse(br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#).is_ok());
    assert!(
        SvgImage::parse(br#"<svg xmlns="http://www.w3.org/2000/svg" width="0" height="10"/>"#)
            .is_err()
    );
}

#[test]
fn the_other_fixtures_parse() {
    for f in ["script.svg", "animated.svg", "external.svg", "text.svg"] {
        SvgImage::parse(&fixture(f)).unwrap_or_else(|e| panic!("{f}: {e}"));
    }
}

#[test]
fn leaf_cache_on_and_off_give_the_same_frames() {
    let json = doc(&logo_node(
        r#""fit": "contain", "box": {"x": 20, "y": 100, "w": 200, "h": 100},
           "animate": [{"prop": "transform.scale", "from": 0.5, "to": 1.6, "dur": 1},
                       {"prop": "transform.rotate", "from": 0, "to": 30, "dur": 1}]"#,
    ));
    let (r, _) = Renderer::new(scene(&json), Vec::new()).unwrap();
    let assets = logo_assets();
    let mut on = FrameCache::new(true);
    for frame in 0..20 {
        let a = r.render_frame(frame, &assets, &mut on).unwrap();
        let b = r
            .render_frame(frame, &assets, &mut FrameCache::new(false))
            .unwrap();
        assert!(a == b, "frame {frame} differs with the cache");
    }
    // A second pass is served from the cache and still identical.
    for frame in 0..20 {
        let a = r.render_frame(frame, &assets, &mut on).unwrap();
        let b = r
            .render_frame(frame, &assets, &mut FrameCache::new(false))
            .unwrap();
        assert!(a == b, "cached frame {frame} differs");
    }
}

#[test]
fn golden_svg_logo() {
    let nodes = [
        logo_node(r#""fit": "fill", "radius": 16, "box": {"x": 35, "y": 40, "w": 200, "h": 100}"#),
        r#"{"type": "image", "id": "big", "src": "logo.svg", "dur": 1, "fit": "contain",
            "box": {"x": 85, "y": 170, "w": 100, "h": 100},
            "transform": {"scale": 2, "rotate": -12}}"#
            .to_string(),
        r#"{"type": "image", "id": "crop", "src": "logo.svg", "dur": 1, "fit": "cover",
            "opacity": 0.7, "box": {"x": 85, "y": 360, "w": 100, "h": 100}}"#
            .to_string(),
    ];
    let refs: Vec<&str> = nodes.iter().map(String::as_str).collect();
    let json = doc_tracks(&refs).replace("#000000", "#202830");
    assert_golden("svg-logo", &render_ok(&json, 0));
}

#[test]
fn css_references_outside_the_file_are_external() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
        <style>@import "theme.css"; @import url('more.css');
            rect { fill: url(#g); } circle { fill: url( "pat.svg#p" ); }</style>
        <linearGradient id="g"><stop offset="0" stop-color="red"/></linearGradient>
        <rect width="5" height="5" fill="url(#g)"/>
        <rect width="5" height="5" fill="url(other.svg#x)"/>
        <rect width="5" height="5" style="stroke: url('http://example.com/s.svg#y'); fill: url(#g)"/>
        <rect width="5" height="5" clip-path="url( #g )"/>
    </svg>"##;
    let f = inspect_svg(svg).unwrap();
    assert_eq!(
        f.external_refs,
        [
            "theme.css",
            "more.css",
            "pat.svg#p",
            "other.svg#x",
            "http://example.com/s.svg#y"
        ]
    );
    // Same-document references only: nothing external.
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
        <style>rect { fill: url(#g) }</style>
        <rect width="5" height="5" fill="url(#g)" style="stroke:url('#g')"/></svg>"##;
    assert!(inspect_svg(svg).unwrap().external_refs.is_empty());
}

#[test]
fn gzip_input_is_reported_as_unsupported_svgz() {
    let e = SvgImage::parse(b"\x1f\x8b\x08\x00\x00\x00\x00\x00").unwrap_err();
    assert_eq!(e, "gzip-compressed SVG (.svgz) is not supported");
}
