//! The resolved, immutable scene a renderer consumes.
//!
//! Everything here is final: colors are parsed to non-premultiplied RGBA,
//! times are absolute ticks snapped to the frame grid, components are expanded
//! into groups, defaults are filled in, and animations are lowered to keyframe
//! lists. Nothing in a [`Scene`] needs the original document.

use std::any::Any;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};

use serde_json::Value;

use crate::model::{
    Align, BackgroundMode, Blend, BreakMode, Direction, Fit, HtmlSeek, InputDecl, MaskKind,
    Overflow, Prop, StackAlign, StackDirection, StackJustify, StaggerUnit, StrokeCap, StrokeJoin,
    TextDirection, TextTransform, TransitionKind, VAlign,
};
use crate::prop::EffectField;
use crate::time::{Fps, Ticks};

/// Non-premultiplied RGBA.
pub type Rgba = [u8; 4];

#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub canvas: SceneCanvas,
    /// The latest end among all clips.
    pub duration: Ticks,
    /// Number of frames to render: `duration` in frames.
    pub frames: u64,
    /// Font name -> source path, relative to the document directory.
    pub fonts: BTreeMap<String, String>,
    pub tracks: Vec<STrack>,
    /// The document's input declarations, for tools that edit inputs.
    pub inputs: BTreeMap<String, InputDecl>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SceneCanvas {
    pub width: u32,
    pub height: u32,
    pub fps: Fps,
    /// Opaque black when the document gives none.
    pub background: Rgba,
}

#[derive(Clone, Debug, PartialEq)]
pub struct STrack {
    pub id: String,
    /// Clips in document order.
    pub nodes: Vec<SNode>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SNode {
    /// Unique across the scene; nodes of an expanded component are
    /// `<instance id>/<node id>`.
    pub id: String,
    /// JSON pointer of the node in the raw document. Nodes that come from a
    /// component carry the pointer of the instance.
    pub pointer: String,
    /// Absolute scene time, snapped to the frame grid.
    pub start: Ticks,
    /// Absolute scene time, snapped to the frame grid; always after `start`.
    pub end: Ticks,
    pub common: SCommon,
    pub kind: SKind,
    /// The transition into this clip from the previous clip on its track.
    pub transition: Option<STransition>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SCommon {
    pub boxx: SBox,
    pub transform: STransform,
    pub opacity: f32,
    pub clip: Option<SClip>,
    /// In document order; see [`SAnim`].
    pub anims: Vec<SAnim>,
    /// Applied in order; empty when the node has none.
    pub effects: Vec<SEffect>,
    pub blend: Blend,
    /// Only on shapes.
    pub backdrop: Option<SBackdrop>,
    pub mask: Option<SMask>,
    pub motion: Option<SMotion>,
}

/// A resolved mask. The nodes are drawn in the masked node's box space and
/// carry absolute times like any other node.
#[derive(Clone, Debug, PartialEq)]
pub struct SMask {
    pub kind: MaskKind,
    pub invert: bool,
    pub nodes: Vec<SNode>,
}

/// Motion along a path in parent space.
#[derive(Clone, Debug, PartialEq)]
pub struct SMotion {
    /// SVG path data, syntax-checked.
    pub path: String,
    pub rotate: bool,
    /// Fraction of the path length, `0..=1`.
    pub progress: f32,
    /// Where the renderer keeps the measured path.
    pub measured: Derived,
}

impl SKind {
    /// The node type as written in documents (`rect`, `group`, ...).
    pub fn type_name(&self) -> &'static str {
        match self {
            SKind::Rect { .. } => "rect",
            SKind::Ellipse { .. } => "ellipse",
            SKind::Path { .. } => "path",
            SKind::Text(_) => "text",
            SKind::Captions(_) => "captions",
            SKind::Image { .. } => "image",
            SKind::Video(_) => "video",
            SKind::Audio(_) => "audio",
            SKind::Html(_) => "html",
            SKind::Group { .. } => "group",
            SKind::Repeat(_) => "repeat",
            SKind::Stack(_) => "stack",
            SKind::External { .. } => "external",
        }
    }

    /// The node's stroke: on shapes, stacks, text and captions.
    pub fn stroke(&self) -> Option<&SStroke> {
        match self {
            SKind::Rect { stroke, .. }
            | SKind::Ellipse { stroke, .. }
            | SKind::Path { stroke, .. } => stroke.as_ref(),
            SKind::Stack(st) => st.stroke.as_ref(),
            SKind::Text(t) => t.props.stroke.as_ref(),
            SKind::Captions(c) => c.props.stroke.as_ref(),
            _ => None,
        }
    }
}

impl SNode {
    /// The nodes this node holds: a group's children, then its mask's nodes.
    pub fn sub_nodes(&self) -> impl Iterator<Item = &SNode> {
        let children: &[SNode] = match &self.kind {
            SKind::Group { children, .. } => children,
            SKind::Repeat(r) => &r.children,
            SKind::Stack(st) => &st.children,
            _ => &[],
        };
        let mask: &[SNode] = self.common.mask.as_ref().map_or(&[], |m| &m.nodes);
        children.iter().chain(mask)
    }
}

/// The largest size of an effect offset (`dx`, `dy`) or angle (`deg`).
pub const EFFECT_LIMIT: f32 = 1.0e6;

/// A filter effect with its static values. Lengths are node-local pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SEffect {
    /// Standard deviation in node-local pixels.
    Blur(f32),
    Brightness(f32),
    Contrast(f32),
    Saturate(f32),
    Grayscale(f32),
    Invert(f32),
    Sepia(f32),
    /// Degrees.
    HueRotate(f32),
    /// `blur` follows the `shadow` rule: the standard deviation is half of it.
    DropShadow(SShadow),
}

impl SEffect {
    /// The document name of the effect's `type`.
    pub fn type_name(&self) -> &'static str {
        match self {
            SEffect::Blur(_) => "blur",
            SEffect::Brightness(_) => "brightness",
            SEffect::Contrast(_) => "contrast",
            SEffect::Saturate(_) => "saturate",
            SEffect::Grayscale(_) => "grayscale",
            SEffect::Invert(_) => "invert",
            SEffect::Sepia(_) => "sepia",
            SEffect::HueRotate(_) => "hue_rotate",
            SEffect::DropShadow(_) => "drop_shadow",
        }
    }

    /// The fields this effect has, in document order.
    pub fn fields(&self) -> &'static [EffectField] {
        match self {
            SEffect::Blur(_) => &[EffectField::Radius],
            SEffect::Brightness(_)
            | SEffect::Contrast(_)
            | SEffect::Saturate(_)
            | SEffect::Grayscale(_)
            | SEffect::Invert(_)
            | SEffect::Sepia(_) => &[EffectField::Amount],
            SEffect::HueRotate(_) => &[EffectField::Deg],
            SEffect::DropShadow(_) => &[
                EffectField::Dx,
                EffectField::Dy,
                EffectField::Blur,
                EffectField::Color,
            ],
        }
    }

    /// The allowed range of a numeric field; `None` when the effect has no
    /// such numeric field. Offsets and angles may be any number up to
    /// [`EFFECT_LIMIT`] in size.
    pub fn range(&self, field: EffectField) -> Option<(f32, f32)> {
        match (self, field) {
            (SEffect::HueRotate(_), EffectField::Deg)
            | (SEffect::DropShadow(_), EffectField::Dx | EffectField::Dy) => {
                Some((-EFFECT_LIMIT, EFFECT_LIMIT))
            }
            (SEffect::Blur(_), EffectField::Radius) => Some((0.0, 250.0)),
            (SEffect::DropShadow(_), EffectField::Blur) => Some((0.0, 250.0)),
            (
                SEffect::Brightness(_) | SEffect::Contrast(_) | SEffect::Saturate(_),
                EffectField::Amount,
            ) => Some((0.0, 10.0)),
            (
                SEffect::Grayscale(_) | SEffect::Invert(_) | SEffect::Sepia(_),
                EffectField::Amount,
            ) => Some((0.0, 1.0)),
            _ => None,
        }
    }

    /// The static value of a field the effect has.
    pub fn value(&self, field: EffectField) -> Option<AnimValue> {
        let n = |v: f32| Some(AnimValue::Number(v));
        match (self, field) {
            (SEffect::Blur(r), EffectField::Radius) => n(*r),
            (
                SEffect::Brightness(a)
                | SEffect::Contrast(a)
                | SEffect::Saturate(a)
                | SEffect::Grayscale(a)
                | SEffect::Invert(a)
                | SEffect::Sepia(a),
                EffectField::Amount,
            ) => n(*a),
            (SEffect::HueRotate(d), EffectField::Deg) => n(*d),
            (SEffect::DropShadow(s), EffectField::Dx) => n(s.dx),
            (SEffect::DropShadow(s), EffectField::Dy) => n(s.dy),
            (SEffect::DropShadow(s), EffectField::Blur) => n(s.blur),
            (SEffect::DropShadow(s), EffectField::Color) => Some(AnimValue::Color(s.color)),
            _ => None,
        }
    }
}

/// A backdrop blur with defaults filled in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SBackdrop {
    /// Standard deviation in node-local pixels.
    pub blur: f32,
    pub brightness: f32,
    pub saturate: f32,
}

/// `w` and `h` are `None` when the node takes the parent's size (or, for
/// text, an automatic height).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SBox {
    pub x: f32,
    pub y: f32,
    pub w: Option<f32>,
    pub h: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct STransform {
    pub translate: [f32; 2],
    pub scale: [f32; 2],
    /// Degrees.
    pub rotate: f32,
    /// Fraction of the box.
    pub origin: [f32; 2],
}

/// A clip shape in box-relative pixels. `w`/`h` default to the box size.
#[derive(Clone, Debug, PartialEq)]
pub enum SClip {
    Rect {
        x: f32,
        y: f32,
        w: Option<f32>,
        h: Option<f32>,
        radius: f32,
    },
    Ellipse {
        x: f32,
        y: f32,
        w: Option<f32>,
        h: Option<f32>,
    },
    Path {
        d: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct STransition {
    pub kind: TransitionKind,
    /// Equal to the overlap with the previous clip.
    pub dur: Ticks,
    pub direction: Option<Direction>,
}

// --- Paint ------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum SFill {
    Solid(Rgba),
    /// Coordinates are fractions of the box.
    Linear {
        from: [f32; 2],
        to: [f32; 2],
        stops: Vec<SStop>,
    },
    /// Center and radius are fractions of the box.
    Radial {
        center: [f32; 2],
        radius: f32,
        stops: Vec<SStop>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SStop {
    pub offset: f32,
    pub color: Rgba,
}

/// A stroke with defaults filled in. `dash` is empty for a solid stroke;
/// `trim` is `[start, end, offset]`, `[0, 1, 0]` when the stroke is whole.
#[derive(Clone, Debug, PartialEq)]
pub struct SStroke {
    pub color: Rgba,
    pub width: f32,
    pub cap: StrokeCap,
    pub join: StrokeJoin,
    pub dash: Vec<f32>,
    pub dash_offset: f32,
    pub trim: [f32; 3],
    /// Where the renderer keeps the measured outline of a `path` node.
    pub measured: Derived,
}

/// A slot for something a renderer derives from a scene value, such as a
/// measured path: computed on first use and shared by every clone, so all
/// frames and workers reuse it. The slot remembers the source it was derived
/// from and derives again when asked with another one, so a clone whose
/// source was changed never reads a stale value. It is not part of the
/// value: it compares equal to every other slot and prints the same.
#[derive(Clone, Default)]
pub struct Derived(Arc<RwLock<Option<Entry>>>);

type Entry = (String, Arc<dyn Any + Send + Sync>);

impl Derived {
    /// The value derived from `source`, computing it with `init` unless the
    /// slot already holds a value of type `T` derived from the same source.
    pub fn get_or_init<T: Any + Send + Sync>(
        &self,
        source: &str,
        init: impl FnOnce() -> T,
    ) -> Arc<T> {
        {
            let held = self.0.read().unwrap_or_else(PoisonError::into_inner);
            if let Some((key, value)) = held.as_ref() {
                if key == source {
                    if let Ok(v) = Arc::clone(value).downcast::<T>() {
                        return v;
                    }
                }
            }
        }
        let value = Arc::new(init());
        *self.0.write().unwrap_or_else(PoisonError::into_inner) =
            Some((source.to_string(), value.clone()));
        value
    }
}

impl fmt::Debug for Derived {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Derived")
    }
}

impl PartialEq for Derived {
    fn eq(&self, _: &Derived) -> bool {
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SShadow {
    pub dx: f32,
    pub dy: f32,
    pub blur: f32,
    pub color: Rgba,
}

// --- Animation --------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnimValue {
    Number(f32),
    Color(Rgba),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EaseDir {
    In,
    Out,
    InOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EaseFamily {
    Quad,
    Cubic,
    Quart,
    Quint,
    Sine,
    Expo,
    Circ,
    Back,
}

/// A parsed easing curve.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Easing {
    #[default]
    Linear,
    Ease(EaseDir, EaseFamily),
    CubicBezier {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
    },
    /// `n >= 1` jumps.
    Steps(u32),
    /// The analytic damped response, stretched over the segment.
    Spring {
        stiffness: f32,
        damping: f32,
        mass: f32,
    },
}

/// One key of an animation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SKey {
    /// Ticks from the start of the node the animation belongs to.
    pub t: Ticks,
    pub value: AnimValue,
    /// Easing of the segment that *ends* at this key; ignored on the first key.
    pub ease: Easing,
}

/// A lowered animation: shorthand `from`/`to` animations become two keys,
/// keyframe animations keep their keys. Keys are sorted by time and inside
/// `[0, node duration]`.
///
/// Several animations on one property: the value comes from the last one that
/// has started; before any has started, from the first one's first key. Past
/// its last key an animation holds that value.
#[derive(Clone, Debug, PartialEq)]
pub struct SAnim {
    pub prop: Prop,
    /// Empty for a wiggle.
    pub keys: Vec<SKey>,
    /// Extra plays after the first; [`REPEAT_FOREVER`] for `"forever"`,
    /// `None` without `repeat`. Each play spans the first to the last key.
    pub repeat: Option<u32>,
    /// Odd-numbered plays run backwards.
    pub yoyo: bool,
    /// A shake added to the value the keyed animations give; such an
    /// animation has no keys.
    pub wiggle: Option<SWiggle>,
}

impl SAnim {
    /// Whether the animation changes its property at some time: it has keys
    /// or it wiggles.
    pub fn animates(&self) -> bool {
        !self.keys.is_empty() || self.wiggle.is_some()
    }
}

/// A resolved wiggle: `amp * n(tau * freq) * env(tau)` added to the value
/// over `[start, start + dur)`, `tau` being seconds since `start`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SWiggle {
    /// Ticks from the start of the node.
    pub start: Ticks,
    /// Above 0.
    pub dur: Ticks,
    /// In the property's units, above 0.
    pub amp: f64,
    /// Wiggles per second.
    pub freq: f64,
    pub seed: u32,
    /// Seconds of fade at each end, at most half of `dur`.
    pub fade: f64,
}

/// [`SAnim::repeat`] of an animation that repeats until its node ends.
pub const REPEAT_FOREVER: u32 = u32::MAX;

// --- Node kinds --------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum SKind {
    Rect {
        fill: Option<SFill>,
        stroke: Option<SStroke>,
        radius: f32,
        shadow: Option<SShadow>,
    },
    Ellipse {
        fill: Option<SFill>,
        stroke: Option<SStroke>,
        shadow: Option<SShadow>,
    },
    Path {
        /// SVG path data, syntax-checked.
        d: String,
        fill: Option<SFill>,
        stroke: Option<SStroke>,
        shadow: Option<SShadow>,
    },
    Text(SText),
    Captions(SCaptions),
    Image {
        src: String,
        fit: Fit,
        radius: f32,
    },
    Video(SVideo),
    Audio(SAudio),
    Html(SHtml),
    Group {
        children: Vec<SNode>,
        /// `<name>@<revision>` when the group is an expanded component instance.
        component: Option<String>,
    },
    Repeat(SRepeat),
    Stack(SStack),
    External {
        provider: String,
        /// `null` when the document gives none.
        params: Value,
    },
}

/// A repeater: its children drawn `count` times.
#[derive(Clone, Debug, PartialEq)]
pub struct SRepeat {
    /// `1..=1000`.
    pub count: u32,
    /// The static step between copies: `[x, y, rotate, scale, opacity]`.
    pub offset: [f32; 5],
    /// How much later each copy's children run than the copy before.
    pub delay: Ticks,
    pub children: Vec<SNode>,
}

/// A stack: children laid out in a row or a column at every frame.
#[derive(Clone, Debug, PartialEq)]
pub struct SStack {
    pub direction: StackDirection,
    /// Static gap between children; `gap` animations apply on top.
    pub gap: f32,
    /// `[top, right, bottom, left]`.
    pub padding: [f32; 4],
    pub align: StackAlign,
    pub justify: StackJustify,
    pub wrap: bool,
    pub fill: Option<SFill>,
    pub stroke: Option<SStroke>,
    pub radius: f32,
    pub shadow: Option<SShadow>,
    pub children: Vec<SNode>,
}

/// Text styling shared by `text` and `captions`.
#[derive(Clone, Debug, PartialEq)]
pub struct STextProps {
    /// The primary font; with an array `font`, its first entry.
    pub font: String,
    /// `fallback`, or the rest of an array `font`.
    pub fallback: Vec<String>,
    pub size: f32,
    pub fill: Rgba,
    pub align: Align,
    pub valign: VAlign,
    /// Multiplier of the font size.
    pub line_height: f32,
    /// Pixels.
    pub letter_spacing: f32,
    pub ligatures: bool,
    pub break_mode: BreakMode,
    pub overflow: Overflow,
    pub min_size: Option<f32>,
    pub stroke: Option<SStroke>,
    pub shadow: Option<SShadow>,
    pub background: Option<SBackground>,
    pub underline: bool,
    pub strike: bool,
    pub highlight: Option<Rgba>,
    /// Already applied to the text of the scene.
    pub text_transform: TextTransform,
    pub direction: TextDirection,
}

/// A styled piece of a text node, every field resolved against the node.
#[derive(Clone, Debug, PartialEq)]
pub struct SSpan {
    /// After `text_transform`.
    pub text: String,
    pub fill: Rgba,
    /// The span gives no `fill` of its own, so it follows the node's (animated) fill.
    pub inherits_fill: bool,
    /// Primary font first, then fallbacks.
    pub fonts: Vec<String>,
    /// Pixels, before any shrinking.
    pub size: f32,
    pub underline: bool,
    pub strike: bool,
    pub highlight: Option<Rgba>,
    pub letter_spacing: f32,
    pub ligatures: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SBackground {
    pub fill: SFill,
    pub padding: f32,
    pub radius: f32,
    pub mode: BackgroundMode,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SText {
    /// The text of all spans, after `text_transform`. May be empty, which renders
    /// nothing.
    pub text: String,
    /// One span when the node gives `text`; their texts concatenate to `text`.
    pub spans: Vec<SSpan>,
    /// Whether the node gave `spans` (so diagnostics point at `/spans/...`) rather
    /// than `text`.
    pub has_spans: bool,
    pub props: STextProps,
    pub stagger: Option<SStagger>,
}

/// Per-unit entrance animation. The `i`-th unit starts `i * each` after the
/// node start; the keys of `anims` are relative to the unit's own start.
#[derive(Clone, Debug, PartialEq)]
pub struct SStagger {
    pub unit: StaggerUnit,
    pub each: Ticks,
    /// Only `opacity` and `transform.*` properties.
    pub anims: Vec<SAnim>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SCaptions {
    /// Sorted and non-overlapping; times are relative to the node start.
    pub cues: Vec<SCue>,
    pub props: STextProps,
    /// Style of the word being spoken.
    pub active: Option<SActive>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SCue {
    pub text: String,
    pub start: Ticks,
    pub end: Ticks,
    /// Empty when the cue has no word timing.
    pub words: Vec<SWord>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SWord {
    pub text: String,
    pub start: Ticks,
    pub end: Ticks,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SActive {
    pub fill: Option<Rgba>,
    pub scale: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SVideo {
    pub src: String,
    pub fit: Fit,
    /// Source time where playback starts.
    pub trim_in: Ticks,
    pub speed: f64,
    pub volume: f32,
    pub muted: bool,
    /// Length of the source file when the loader knows it.
    pub source_duration: Option<Ticks>,
}

/// A resolved `html` node.
#[derive(Clone, Debug, PartialEq)]
pub struct SHtml {
    /// The entry file relative to the document; a `dir/` source is
    /// `dir/index.html` here.
    pub src: String,
    /// An object; `{}` when the document gives none.
    pub vars: Value,
    /// `None`: the node's box size at its start.
    pub viewport: Option<[u32; 2]>,
    pub transparent: bool,
    pub seek: HtmlSeek,
    pub fit: Fit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SAudio {
    pub src: String,
    pub trim_in: Ticks,
    pub speed: f64,
    pub volume: f32,
    pub fade_in: Ticks,
    pub fade_out: Ticks,
    pub source_duration: Option<Ticks>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_values_follow_their_source() {
        let slot = Derived::default();
        let copy = slot.clone();
        let mut calls = 0;
        let mut get = |d: &Derived, source: &str| {
            *d.get_or_init(source, || {
                calls += 1;
                source.len()
            })
        };
        assert_eq!(get(&slot, "abc"), 3);
        // Shared by clones, and kept for the same source.
        assert_eq!(get(&copy, "abc"), 3);
        // Another source derives again instead of reading the old value.
        assert_eq!(get(&copy, "abcdef"), 6);
        assert_eq!(get(&slot, "abcdef"), 6);
        assert_eq!(calls, 2);
        // A request for another type derives again too.
        assert_eq!(*slot.get_or_init("abcdef", || "text"), "text");
    }
}
