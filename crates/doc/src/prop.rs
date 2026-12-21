//! The closed list of animatable properties and their string form.
//!
//! A property is written as a dotted string (`"opacity"`, `"box.x"`,
//! `"effects.3.amount"`). [`Prop`] stays a small `Copy` value; its serde and
//! JSON Schema forms are written by hand so that the indexed `effects.<i>.*`
//! names need no variant of their own. The schema lists every name in one
//! `enum`, so the structural validator rejects anything else.

use std::borrow::Cow;
use std::fmt;

use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The most effects a node may have; effect indices run `0..MAX_EFFECTS`.
pub const MAX_EFFECTS: usize = 8;

/// A numeric or color field of an effect that can be animated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EffectField {
    Radius,
    Amount,
    Deg,
    Dx,
    Dy,
    Blur,
    Color,
}

impl EffectField {
    pub const ALL: [EffectField; 7] = [
        EffectField::Radius,
        EffectField::Amount,
        EffectField::Deg,
        EffectField::Dx,
        EffectField::Dy,
        EffectField::Blur,
        EffectField::Color,
    ];

    /// The field's name in the document.
    pub fn name(self) -> &'static str {
        match self {
            EffectField::Radius => "radius",
            EffectField::Amount => "amount",
            EffectField::Deg => "deg",
            EffectField::Dx => "dx",
            EffectField::Dy => "dy",
            EffectField::Blur => "blur",
            EffectField::Color => "color",
        }
    }

    fn parse(s: &str) -> Option<EffectField> {
        EffectField::ALL.into_iter().find(|f| f.name() == s)
    }
}

/// An animatable property.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Prop {
    Opacity,
    BoxX,
    BoxY,
    BoxW,
    BoxH,
    TransformTranslateX,
    TransformTranslateY,
    TransformScale,
    TransformScaleX,
    TransformScaleY,
    TransformRotate,
    Fill,
    Size,
    Radius,
    ClipX,
    ClipY,
    ClipW,
    ClipH,
    ClipRadius,
    ShadowDx,
    ShadowDy,
    ShadowBlur,
    ShadowColor,
    BackdropBlur,
    BackdropBrightness,
    BackdropSaturate,
    StrokeWidth,
    StrokeColor,
    StrokeDashOffset,
    StrokeTrimStart,
    StrokeTrimEnd,
    StrokeTrimOffset,
    MotionProgress,
    OffsetX,
    OffsetY,
    OffsetRotate,
    OffsetScale,
    OffsetOpacity,
    Gap,
    /// Field of the effect at an index below [`MAX_EFFECTS`].
    Effect(u8, EffectField),
}

/// Every property without an index, with its name, in documentation order.
const NAMED: [(Prop, &str); 39] = [
    (Prop::Opacity, "opacity"),
    (Prop::BoxX, "box.x"),
    (Prop::BoxY, "box.y"),
    (Prop::BoxW, "box.w"),
    (Prop::BoxH, "box.h"),
    (Prop::TransformTranslateX, "transform.translate.x"),
    (Prop::TransformTranslateY, "transform.translate.y"),
    (Prop::TransformScale, "transform.scale"),
    (Prop::TransformScaleX, "transform.scale.x"),
    (Prop::TransformScaleY, "transform.scale.y"),
    (Prop::TransformRotate, "transform.rotate"),
    (Prop::Fill, "fill"),
    (Prop::Size, "size"),
    (Prop::Radius, "radius"),
    (Prop::ClipX, "clip.x"),
    (Prop::ClipY, "clip.y"),
    (Prop::ClipW, "clip.w"),
    (Prop::ClipH, "clip.h"),
    (Prop::ClipRadius, "clip.radius"),
    (Prop::ShadowDx, "shadow.dx"),
    (Prop::ShadowDy, "shadow.dy"),
    (Prop::ShadowBlur, "shadow.blur"),
    (Prop::ShadowColor, "shadow.color"),
    (Prop::BackdropBlur, "backdrop.blur"),
    (Prop::BackdropBrightness, "backdrop.brightness"),
    (Prop::BackdropSaturate, "backdrop.saturate"),
    (Prop::StrokeWidth, "stroke.width"),
    (Prop::StrokeColor, "stroke.color"),
    (Prop::StrokeDashOffset, "stroke.dash_offset"),
    (Prop::StrokeTrimStart, "stroke.trim.start"),
    (Prop::StrokeTrimEnd, "stroke.trim.end"),
    (Prop::StrokeTrimOffset, "stroke.trim.offset"),
    (Prop::MotionProgress, "motion.progress"),
    (Prop::OffsetX, "offset.x"),
    (Prop::OffsetY, "offset.y"),
    (Prop::OffsetRotate, "offset.rotate"),
    (Prop::OffsetScale, "offset.scale"),
    (Prop::OffsetOpacity, "offset.opacity"),
    (Prop::Gap, "gap"),
];

impl Prop {
    /// Parses a property name; `None` for anything not on the closed list,
    /// including effect indices of [`MAX_EFFECTS`] and above.
    pub fn parse(s: &str) -> Option<Prop> {
        if let Some((p, _)) = NAMED.iter().find(|(_, n)| *n == s) {
            return Some(*p);
        }
        let rest = s.strip_prefix("effects.")?;
        let (index, field) = rest.split_once('.')?;
        // One digit, so `01` or `+1` never alias a valid name.
        let [digit] = index.as_bytes() else {
            return None;
        };
        let i = digit
            .checked_sub(b'0')
            .filter(|i| (*i as usize) < MAX_EFFECTS)?;
        Some(Prop::Effect(i, EffectField::parse(field)?))
    }

    /// The property's name in the document.
    pub fn name(self) -> String {
        match self {
            Prop::Effect(i, f) => format!("effects.{i}.{}", f.name()),
            p => NAMED
                .iter()
                .find(|(q, _)| *q == p)
                .map(|(_, n)| (*n).to_string())
                .unwrap_or_default(),
        }
    }

    /// Every valid property name: the named ones, then `effects.<i>.<field>`
    /// for every index and field.
    pub fn all_names() -> Vec<String> {
        let mut out: Vec<String> = NAMED.iter().map(|(_, n)| (*n).to_string()).collect();
        for i in 0..MAX_EFFECTS as u8 {
            for f in EffectField::ALL {
                out.push(Prop::Effect(i, f).name());
            }
        }
        out
    }

    /// The index of an `offset.*` property in a repeat's offset
    /// `[x, y, rotate, scale, opacity]`.
    pub fn offset_index(self) -> Option<usize> {
        match self {
            Prop::OffsetX => Some(0),
            Prop::OffsetY => Some(1),
            Prop::OffsetRotate => Some(2),
            Prop::OffsetScale => Some(3),
            Prop::OffsetOpacity => Some(4),
            _ => None,
        }
    }

    /// The range an animated value of the property must stay within:
    /// checked on the values a document gives, and clamped to when easing
    /// overshoots. `None` for properties without one, and for `effects.*`,
    /// whose ranges depend on the effect (see `SEffect::range`).
    pub fn value_range(self) -> Option<(f32, f32)> {
        let limit = crate::scene::EFFECT_LIMIT;
        match self {
            Prop::Opacity
            | Prop::OffsetOpacity
            | Prop::StrokeTrimStart
            | Prop::StrokeTrimEnd
            | Prop::StrokeTrimOffset
            | Prop::MotionProgress => Some((0.0, 1.0)),
            Prop::BackdropBlur => Some((0.0, 250.0)),
            Prop::BackdropBrightness | Prop::BackdropSaturate => Some((0.0, 10.0)),
            Prop::OffsetScale | Prop::Gap => Some((0.0, limit)),
            Prop::OffsetX | Prop::OffsetY | Prop::OffsetRotate => Some((-limit, limit)),
            _ => None,
        }
    }

    /// Whether the property's values are colors rather than numbers.
    pub fn is_color(self) -> bool {
        matches!(
            self,
            Prop::Fill
                | Prop::ShadowColor
                | Prop::StrokeColor
                | Prop::Effect(_, EffectField::Color)
        )
    }
}

impl fmt::Display for Prop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

impl Serialize for Prop {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.name())
    }
}

impl<'de> Deserialize<'de> for Prop {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Prop, D::Error> {
        let s = Cow::<'de, str>::deserialize(d)?;
        Prop::parse(&s)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown animatable property \"{s}\"")))
    }
}

impl JsonSchema for Prop {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Prop")
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "The closed list of animatable properties.",
            "type": "string",
            "enum": Prop::all_names(),
        })
    }
}
