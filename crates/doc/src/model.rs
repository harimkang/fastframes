//! Serde and JSON Schema types for the fastframes document format v1.
//!
//! These types describe the *raw* document as authored: times are still
//! numbers or expression strings, `$input` bindings and styles are already
//! applied (they operate on `serde_json::Value` before deserialization), and
//! nothing is resolved. All field names are snake_case and every struct rejects
//! unknown fields, with one exception: `Common` and `TextProps` are flattened
//! into the node structs (serde cannot combine `deny_unknown_fields` with
//! `flatten` on the inner type), so the enclosing node struct enforces the
//! check for their fields.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `#rgb`, `#rrggbb` or `#rrggbbaa`. Syntax is checked when the scene is resolved.
pub type Color = String;

/// A time in seconds, or a time expression such as `"v1.end - 0.5"`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Time {
    Seconds(f64),
    Expr(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Xy {
    pub x: f64,
    pub y: f64,
}

// ---------------------------------------------------------------------------
// Document
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Document {
    /// Always `"fastframes"`.
    pub format: String,
    /// Always `1`.
    pub version: u32,
    pub canvas: Canvas,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets: Option<Assets>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<BTreeMap<String, InputDecl>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<BTreeMap<String, Value>>,
    /// Named property bundles applied to nodes via `style`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub styles: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markers: Option<BTreeMap<String, Time>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub components: Option<BTreeMap<String, ComponentRef>>,
    pub tracks: Vec<Track>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub fps: FpsSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Color>,
}

/// Frames per second as a number (`30`) or an exact ratio (`{num: 30000, den: 1001}`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum FpsSpec {
    Number(f64),
    Rational { num: u32, den: u32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Assets {
    pub fonts: BTreeMap<String, FontAsset>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FontAsset {
    pub src: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentRef {
    /// `<name>@<revision>`
    #[serde(rename = "ref")]
    pub reference: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InputType {
    Text,
    Number,
    Color,
    Enum,
    Bool,
    Image,
    Video,
    Audio,
    Duration,
    Cues,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InputDecl {
    #[serde(rename = "type")]
    pub kind: InputType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// Allowed values; `enum` inputs only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub id: String,
    pub clips: Vec<Node>,
}

// ---------------------------------------------------------------------------
// Nodes
// ---------------------------------------------------------------------------

/// A node on a track, in a group or in a component. The `type` field selects
/// the variant.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Node {
    Rect(RectNode),
    Ellipse(EllipseNode),
    Path(PathNode),
    Text(TextNode),
    Captions(CaptionsNode),
    Image(ImageNode),
    Video(VideoNode),
    Audio(AudioNode),
    Html(HtmlNode),
    Group(GroupNode),
    Repeat(RepeatNode),
    Stack(StackNode),
    Component(ComponentNode),
    External(ExternalNode),
}

impl Node {
    pub fn common(&self) -> &Common {
        match self {
            Node::Rect(n) => &n.common,
            Node::Ellipse(n) => &n.common,
            Node::Path(n) => &n.common,
            Node::Text(n) => &n.common,
            Node::Captions(n) => &n.common,
            Node::Image(n) => &n.common,
            Node::Video(n) => &n.common,
            Node::Audio(n) => &n.common,
            Node::Html(n) => &n.common,
            Node::Group(n) => &n.common,
            Node::Repeat(n) => &n.common,
            Node::Stack(n) => &n.common,
            Node::Component(n) => &n.common,
            Node::External(n) => &n.common,
        }
    }

    pub fn id(&self) -> &str {
        &self.common().id
    }
}

/// Fields shared by every node. Flattened into each node struct.
///
/// Unknown-field rejection is enforced by the enclosing node struct, because
/// serde cannot combine `deny_unknown_fields` with `flatten` on the inner type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Common {
    pub id: String,
    /// Start time; defaults to 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Time>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dur: Option<Time>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<Time>,
    #[serde(rename = "box", default, skip_serializing_if = "Option::is_none")]
    pub box_: Option<BoxSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform: Option<Transform>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip: Option<Clip>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animate: Option<Vec<Anim>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<Transition>,
    /// Filter effects applied in order to everything the node draws.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 8))]
    pub effects: Option<Vec<Effect>>,
    /// How the node is composited onto what is below it; default `normal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend: Option<Blend>,
    /// Blurs what is already drawn under the node's outline; shapes only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backdrop: Option<Backdrop>,
    /// Nodes whose coverage masks what the node draws.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<MaskSpec>,
    /// Places the node along a path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<Motion>,
}

/// How mask nodes turn into coverage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MaskKind {
    /// The mask content's alpha.
    Alpha,
    /// The mask content's luminance times its alpha.
    Luminance,
}

/// A mask: nodes drawn in the masked node's box space whose alpha or
/// luminance is the node's coverage. Times of the nodes are relative to the
/// masked node's start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MaskSpec {
    #[serde(rename = "type")]
    pub kind: MaskKind,
    /// Default false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invert: Option<bool>,
    pub nodes: Vec<Node>,
}

/// Places the node's transform origin on a path in parent space.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Motion {
    /// SVG path data in parent space.
    pub path: String,
    /// Turn the node with the path's direction; default false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotate: Option<bool>,
    /// Fraction of the path's length, 0..=1; default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
}

/// A filter effect. Lengths are node-local pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Effect {
    /// Gaussian blur with a standard deviation of `radius` (0..=250).
    Blur { radius: f64 },
    /// 1 is unchanged; 0..=10.
    Brightness { amount: f64 },
    /// 1 is unchanged; 0..=10.
    Contrast { amount: f64 },
    /// 1 is unchanged; 0..=10.
    Saturate { amount: f64 },
    /// 0 is unchanged, 1 is full; 0..=1.
    Grayscale { amount: f64 },
    /// 0 is unchanged, 1 is full; 0..=1.
    Invert { amount: f64 },
    /// 0 is unchanged, 1 is full; 0..=1.
    Sepia { amount: f64 },
    /// Degrees.
    HueRotate { deg: f64 },
    /// A shadow of what the node draws; `blur` is 0..=250 (sigma is half of it).
    DropShadow {
        dx: f64,
        dy: f64,
        blur: f64,
        color: Color,
    },
}

/// Blend mode of a node over what is below it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Blend {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    Plus,
}

/// A blur of the backdrop under a shape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Backdrop {
    /// Standard deviation in pixels, 0..=250.
    pub blur: f64,
    /// 1 is unchanged; 0..=10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brightness: Option<f64>,
    /// 1 is unchanged; 0..=10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saturate: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BoxSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub w: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Transform {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translate: Option<Xy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<ScaleSpec>,
    /// Degrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotate: Option<f64>,
    /// Fraction of the box; defaults to the center.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Xy>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ScaleSpec {
    Uniform(f64),
    Axes(Xy),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClipKind {
    Rect,
    Ellipse,
    Path,
}

/// A clip shape in box-relative pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Clip {
    #[serde(rename = "type")]
    pub kind: ClipKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub w: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    /// SVG path data; `path` clips only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    Crossfade,
    Slide,
    Wipe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Transition {
    #[serde(rename = "type")]
    pub kind: TransitionKind,
    /// Seconds.
    pub dur: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
}

// --- Paint ------------------------------------------------------------------

/// A solid color or a gradient. Gradient coordinates are fractions of the box.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Fill {
    Color(Color),
    Gradient(Gradient),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Gradient {
    Linear {
        from: [f64; 2],
        to: [f64; 2],
        stops: Vec<GradientStop>,
    },
    Radial {
        center: [f64; 2],
        radius: f64,
        stops: Vec<GradientStop>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GradientStop {
    pub offset: f64,
    pub color: Color,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Stroke {
    pub color: Color,
    pub width: f64,
    /// Default `butt` on shapes, `round` on text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap: Option<StrokeCap>,
    /// Default `miter` on shapes, `round` on text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<StrokeJoin>,
    /// Dash and gap lengths in pixels; shapes only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dash: Option<Vec<f64>>,
    /// Shifts the dash pattern along the stroke; shapes only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dash_offset: Option<f64>,
    /// Draws only part of the stroke; shapes only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim: Option<Trim01>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StrokeCap {
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StrokeJoin {
    Miter,
    Round,
    Bevel,
}

/// The part of a stroke to draw, as fractions of its length.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Trim01 {
    /// Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<f64>,
    /// Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<f64>,
    /// Shifts start and end, wrapping around; default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Shadow {
    pub dx: f64,
    pub dy: f64,
    pub blur: f64,
    pub color: Color,
}

// --- Animation --------------------------------------------------------------

pub use crate::prop::{EffectField, Prop};

/// An animation: a from/to tween, a keyframe list, or a wiggle that shakes
/// the property around its value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Anim {
    Tween(Tween),
    Keyframes(KeyframeAnim),
    Wiggle(WiggleAnim),
}

/// A smooth random shake added to a numeric property's value (from its
/// static value and its other animations). It starts and ends at that value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WiggleAnim {
    pub prop: Prop,
    pub wiggle: Wiggle,
    /// Seconds, `"start + n"` or `"end - n"`, relative to the node; default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<AnimAt>,
    /// Seconds above 0; default: until the node ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dur: Option<f64>,
    /// Seconds over which the shake grows at its start and dies down at its
    /// end, at most half of `dur`; default the shorter of `1 / freq` and
    /// half of `dur`. 0 starts and stops at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade: Option<f64>,
}

/// How a wiggle shakes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Wiggle {
    /// The largest distance from the value, in the property's own units
    /// (pixels, degrees, ...); above 0 and at most 1e6.
    pub amp: f64,
    /// Wiggles per second, above 0 and at most 60.
    pub freq: f64,
    /// Picks the random shape; the same seed always shakes the same way.
    /// A whole number from 0 to 4294967295; default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(max = u32::MAX))]
    pub seed: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Tween {
    pub prop: Prop,
    /// Number or color; defaults to the property's value before the animation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Value>,
    pub to: Value,
    /// Seconds, `"start + n"` or `"end - n"`, relative to the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<AnimAt>,
    pub dur: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease: Option<Ease>,
    /// Extra plays after the first (0..=10000), or `"forever"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<AnimRepeat>,
    /// Every other play runs backwards; default false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yoyo: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeyframeAnim {
    pub prop: Prop,
    pub keyframes: Vec<Keyframe>,
    /// Extra plays after the first (0..=10000), or `"forever"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<AnimRepeat>,
    /// Every other play runs backwards; default false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yoyo: Option<bool>,
}

/// The most copies a repeat draws.
pub(crate) const MAX_REPEAT_COUNT: u32 = 1000;

/// The most extra plays a counted animation `repeat` asks for.
pub(crate) const MAX_ANIM_REPEAT: u32 = 10_000;

/// How often an animation plays again after its first play.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum AnimRepeat {
    /// That many extra plays: `2` plays three times.
    Times(#[schemars(range(max = MAX_ANIM_REPEAT))] u32),
    /// Plays until the node ends.
    Forever(ForeverTag),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ForeverTag {
    Forever,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Keyframe {
    /// Seconds from the node start.
    pub t: f64,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease: Option<Ease>,
}

/// `Anim.at`: a number of seconds or a string parsed by `parse_local_at`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum AnimAt {
    Seconds(f64),
    Expr(String),
}

/// An easing: a name (`linear`, `out-cubic`, `cubic-bezier(a,b,c,d)`,
/// `steps(n)`, `spring`) or a spring object. Names are validated when the
/// scene is resolved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Ease {
    Name(String),
    Spring(Spring),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpringTag {
    Spring,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Spring {
    #[serde(rename = "type")]
    pub kind: SpringTag,
    /// Default 170.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stiffness: Option<f64>,
    /// Default 26.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damping: Option<f64>,
    /// Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mass: Option<f64>,
}

// --- Shape nodes ------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RectNode {
    #[serde(flatten)]
    pub common: Common,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Fill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Stroke>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Shadow>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EllipseNode {
    #[serde(flatten)]
    pub common: Common,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Fill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Stroke>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Shadow>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PathNode {
    #[serde(flatten)]
    pub common: Common,
    /// SVG path data, box-relative.
    pub d: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Fill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Stroke>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Shadow>,
}

// --- Text -------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VAlign {
    Top,
    Middle,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BreakMode {
    Word,
    Char,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Overflow {
    Error,
    Shrink,
    Visible,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundMode {
    Block,
    Line,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Background {
    pub fill: Fill,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub padding: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<BackgroundMode>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StaggerUnit {
    Char,
    Word,
    Line,
}

/// Per-unit entrance animation of a text node. Only `opacity` and
/// `transform.*` may be animated; that is checked when the scene is resolved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Stagger {
    pub unit: StaggerUnit,
    /// Seconds between consecutive units.
    pub each: f64,
    pub animate: Vec<Anim>,
}

/// A font name declared in `assets.fonts`, or a list of names: the font followed by
/// its fallbacks in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum FontSpec {
    One(String),
    List(Vec<String>),
}

/// The size of a span: pixels, or a multiple of the node's size written `"<k>x"`
/// (for example `"1.5x"`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum SpanSize {
    Px(f64),
    Scale(String),
}

/// A piece of text with its own style. Unset fields inherit from the node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Span {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Color>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<FontSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<SpanSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strike: Option<bool>,
    /// A rectangle behind the span's glyphs on each line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<Color>,
    /// Pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letter_spacing: Option<f64>,
    /// Whether the font's standard and contextual ligatures may form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ligatures: Option<bool>,
}

/// Case mapping applied to the text before layout (locale-independent).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextTransform {
    None,
    Uppercase,
    Lowercase,
    /// Uppercases the first character of the text and every character after whitespace.
    Capitalize,
}

/// Paragraph direction of bidirectional text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextDirection {
    /// From the first strong character; left-to-right when there is none.
    Auto,
    Ltr,
    Rtl,
}

/// Text styling shared by `text` and `captions`. Flattened into both.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TextProps {
    /// Name of a font declared in `assets.fonts`, or a list of names: the font and
    /// its fallbacks (then `fallback` may not be given).
    pub font: FontSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Vec<String>>,
    pub size: f64,
    /// Default `#ffffff`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Color>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valign: Option<VAlign>,
    /// Multiplier; default 1.2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_height: Option<f64>,
    /// Pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letter_spacing: Option<f64>,
    /// Whether the font's standard and contextual ligatures may form. Default true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ligatures: Option<bool>,
    /// Default `word`.
    #[serde(rename = "break", default, skip_serializing_if = "Option::is_none")]
    pub break_: Option<BreakMode>,
    /// Default `error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overflow: Option<Overflow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_size: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Stroke>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Shadow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    /// Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    /// Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strike: Option<bool>,
    /// A rectangle behind the glyphs of each line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<Color>,
    /// Default `none`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_transform: Option<TextTransform>,
    /// Default `auto`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<TextDirection>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextNode {
    #[serde(flatten)]
    pub common: Common,
    /// Exactly one of `text` and `spans` is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spans: Option<Vec<Span>>,
    #[serde(flatten)]
    pub props: TextProps,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stagger: Option<Stagger>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptionsNode {
    #[serde(flatten)]
    pub common: Common,
    pub cues: Cues,
    #[serde(flatten)]
    pub props: TextProps,
    /// Style of the word being spoken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<ActiveStyle>,
}

/// Cues inline or loaded from a file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Cues {
    Inline(Vec<Cue>),
    File(CuesFile),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CuesFile {
    pub src: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Cue {
    pub text: String,
    /// Seconds.
    pub start: f64,
    /// Seconds.
    pub end: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<Vec<CueWord>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CueWord {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ActiveStyle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Color>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
}

// --- Media, group, component, external ---------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    Cover,
    Contain,
    Fill,
}

/// A source range in seconds of the source media.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Trim {
    #[serde(rename = "in", default, skip_serializing_if = "Option::is_none")]
    pub in_: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImageNode {
    #[serde(flatten)]
    pub common: Common,
    pub src: String,
    /// Default `cover`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<Fit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VideoNode {
    #[serde(flatten)]
    pub common: Common,
    pub src: String,
    /// Default `cover`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<Fit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim: Option<Trim>,
    /// Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    /// Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AudioNode {
    #[serde(flatten)]
    pub common: Common,
    pub src: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim: Option<Trim>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    /// Seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in: Option<f64>,
    /// Seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<f64>,
}

/// A web page rendered by headless Chrome and drawn like a video: every frame
/// is captured after seeking the page to the node's local time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HtmlNode {
    #[serde(flatten)]
    pub common: Common,
    /// The entry page, ending in `.html` or `.htm`, or a directory ending in
    /// `/` (its `index.html`), relative to the document.
    pub src: String,
    /// Values handed to the page as `window.__ff.vars`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<serde_json::Map<String, Value>>")]
    pub vars: Option<Value>,
    /// The page's size in CSS pixels; default the node's box size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<Viewport>,
    /// Keep the page background transparent; default `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transparent: Option<bool>,
    /// What is moved to the frame time; default `auto`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seek: Option<HtmlSeek>,
    /// How the captured page fills the box; default `fill`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<Fit>,
}

/// A page size in CSS pixels, each side 1..=4096.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Viewport {
    #[schemars(range(min = 1, max = 4096))]
    pub w: u32,
    #[schemars(range(min = 1, max = 4096))]
    pub h: u32,
}

/// Which of the page's animation sources follow the frame time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HtmlSeek {
    /// The page's `window.__ff.seek`, `window.__timelines` and its CSS and
    /// Web Animations.
    #[default]
    Auto,
    /// Only the timelines registered in `window.__timelines`.
    Timelines,
    /// Only `document.getAnimations()`.
    Animations,
    /// Only `window.__ff.seek`.
    Function,
}

/// Child time and coordinates are relative to the group.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupNode {
    #[serde(flatten)]
    pub common: Common,
    pub children: Vec<Node>,
}

/// Draws its children `count` times, each copy moved by `offset` from the
/// one before and started `delay` seconds later.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RepeatNode {
    #[serde(flatten)]
    pub common: Common,
    /// Number of copies, 1..=1000.
    #[schemars(range(min = 1, max = MAX_REPEAT_COUNT))]
    pub count: u32,
    /// The step from one copy to the next.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<RepeatOffset>,
    /// Seconds each copy starts after the one before; default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<f64>,
    pub children: Vec<Node>,
}

/// Lays its children out in a row or a column, sizing itself to them unless
/// its box gives a size, and can draw a rounded background behind them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StackNode {
    #[serde(flatten)]
    pub common: Common,
    /// The main axis; default `column`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<StackDirection>,
    /// Pixels between neighbouring children (and between wrapped lines);
    /// default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<f64>,
    /// Space between the stack's edges and its children; default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub padding: Option<Padding>,
    /// Placement of the children on the cross axis; default `start`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<StackAlign>,
    /// Distribution of the children on the main axis; default `start`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justify: Option<StackJustify>,
    /// Start a new line when the next child does not fit; default false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrap: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Fill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Stroke>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Shadow>,
    pub children: Vec<Node>,
}

/// The main axis of a stack.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StackDirection {
    Row,
    #[default]
    Column,
}

/// Where a stack places its children across its main axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StackAlign {
    #[default]
    Start,
    Center,
    End,
    /// Children without a size on the cross axis take the stack's inner
    /// cross size.
    Stretch,
}

/// How a stack distributes free space along its main axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum StackJustify {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
}

/// The padding of a stack: one number for every side, or each side.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Padding {
    All(f64),
    Sides(PaddingSides),
}

/// Padding per side, in pixels; a missing side is 0.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PaddingSides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<f64>,
}

/// The step between consecutive copies of a repeat, applied about the
/// repeat's transform origin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RepeatOffset {
    /// Pixels; default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    /// Pixels; default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    /// Degrees; default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotate: Option<f64>,
    /// Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    /// Multiplies the opacity once per copy; 0..=1, default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentNode {
    #[serde(flatten)]
    pub common: Common,
    /// Alias declared in the document's `components`.
    #[serde(rename = "use")]
    pub use_: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vars: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExternalNode {
    #[serde(flatten)]
    pub common: Common,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

// ---------------------------------------------------------------------------
// Component file and job file
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentFile {
    /// Always `"fastframes-component"`.
    pub format: String,
    /// Always `1`.
    pub version: u32,
    pub name: String,
    pub revision: u32,
    pub params: BTreeMap<String, InputDecl>,
    pub size: ComponentSize,
    pub nodes: Vec<Node>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentSize {
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobFile {
    /// Always `"fastframes-job"`.
    pub format: String,
    /// Always `1`.
    pub version: u32,
    pub document: DocumentRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<Vec<Override>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentRef {
    pub src: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// Sets dotted paths on the node with the given id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Override {
    pub id: String,
    pub set: BTreeMap<String, Value>,
}
