//! Pin types, values and implicit conversions.

use serde::{Deserialize, Serialize};

/// The type of a pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PinType {
    Float,
    Vec2,
    Vec3,
    Vec4,
    /// Linear RGBA: in WGSL it is a `vec4<f32>`, but the editor shows it as a color.
    Color,
    Bool,
    Texture2d,
    Sampler,
}

impl PinType {
    pub const ALL: [PinType; 8] =
        [Self::Float, Self::Vec2, Self::Vec3, Self::Vec4, Self::Color, Self::Bool, Self::Texture2d, Self::Sampler];

    /// The WGSL type.
    pub fn wgsl(self) -> &'static str {
        match self {
            Self::Float => "f32",
            Self::Vec2 => "vec2<f32>",
            Self::Vec3 => "vec3<f32>",
            Self::Vec4 | Self::Color => "vec4<f32>",
            Self::Bool => "bool",
            Self::Texture2d => "texture_2d<f32>",
            Self::Sampler => "sampler",
        }
    }

    /// Number of components of the numeric types (`None` for bool, texture, sampler).
    pub fn components(self) -> Option<usize> {
        match self {
            Self::Float => Some(1),
            Self::Vec2 => Some(2),
            Self::Vec3 => Some(3),
            Self::Vec4 | Self::Color => Some(4),
            Self::Bool | Self::Texture2d | Self::Sampler => None,
        }
    }

    pub fn is_numeric(self) -> bool {
        self.components().is_some()
    }

    /// The numeric type with `n` components.
    pub fn with_components(n: usize) -> PinType {
        match n {
            0 | 1 => Self::Float,
            2 => Self::Vec2,
            3 => Self::Vec3,
            _ => Self::Vec4,
        }
    }

    /// Name shown by the editor.
    pub fn label(self) -> &'static str {
        match self {
            Self::Float => "Float",
            Self::Vec2 => "Vector 2",
            Self::Vec3 => "Vector 3",
            Self::Vec4 => "Vector 4",
            Self::Color => "Color",
            Self::Bool => "Bool",
            Self::Texture2d => "Texture 2D",
            Self::Sampler => "Sampler",
        }
    }

    /// The widest of two numeric types (for the nodes with a dynamic type): with
    /// the same number of components the color wins over the vector.
    pub fn widest(a: PinType, b: PinType) -> PinType {
        match (a.components(), b.components()) {
            (Some(x), Some(y)) if y > x => b,
            (Some(x), Some(y)) if x == y && b == Self::Color => b,
            (Some(_), _) => a,
            (None, Some(_)) => b,
            (None, None) => a,
        }
    }
}

/// How a value of one type becomes another without a conversion node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conversion {
    /// Same WGSL type.
    Identity,
    /// Scalar repeated on all the components (`vec3(x)`).
    Splat,
    /// The first components (`.xy`, `.xyz`, `.x`): an implicit swizzle.
    Truncate,
    /// `vec3` → `vec4`/color, with `w = 1`.
    ExtendOne,
    /// `bool` → `f32` (1 or 0) and then, if needed, repeated.
    BoolToNumber,
    /// Number → `bool`: the first component above 0.5.
    NumberToBool,
}

/// The implicit conversion from `from` to `to`, if it exists.
///
/// Rules: a scalar goes into any vector; a vector goes into a shorter
/// one (first components) and `vec3` goes into `vec4`/color with alpha 1;
/// `vec2` does not widen by itself (an Append is needed); bool and numbers
/// convert among themselves; textures and samplers only into themselves.
pub fn conversion(from: PinType, to: PinType) -> Option<Conversion> {
    use PinType::*;
    if from.wgsl() == to.wgsl() {
        return Some(Conversion::Identity);
    }
    match (from, to) {
        (Bool, t) if t.is_numeric() => Some(Conversion::BoolToNumber),
        (f, Bool) if f.is_numeric() => Some(Conversion::NumberToBool),
        (Float, t) if t.is_numeric() => Some(Conversion::Splat),
        (Vec3, Vec4 | Color) => Some(Conversion::ExtendOne),
        (f, t) => match (f.components(), t.components()) {
            (Some(a), Some(b)) if a > b => Some(Conversion::Truncate),
            _ => None,
        },
    }
}

/// The WGSL expression of `expr` (of type `from`) converted to `to`.
pub fn convert_expr(expr: &str, from: PinType, to: PinType) -> Option<String> {
    Some(match conversion(from, to)? {
        Conversion::Identity => expr.to_owned(),
        Conversion::Splat => format!("{}({expr})", to.wgsl()),
        Conversion::Truncate => {
            let swizzle = ["x", "xy", "xyz"][to.components().unwrap_or(1) - 1];
            format!("({expr}).{swizzle}")
        }
        Conversion::ExtendOne => format!("vec4<f32>({expr}, 1.0)"),
        Conversion::BoolToNumber => {
            let number = format!("select(0.0, 1.0, {expr})");
            if to == PinType::Float { number } else { format!("{}({number})", to.wgsl()) }
        }
        Conversion::NumberToBool => {
            if from == PinType::Float { format!("(({expr}) > 0.5)") } else { format!("((({expr}).x) > 0.5)") }
        }
    })
}

/// A value: the default of an unconnected pin, a property of a node,
/// the value of a parameter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Float(f32),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
    /// Linear RGBA.
    Color([f32; 4]),
    Bool(bool),
    Int(i32),
    /// Free text or the name of a choice (masks, modes).
    Text(String),
    /// Path of a texture in the Content (empty = none).
    Texture(String),
    /// The colour stops of a Smooth Ramp, by position.
    Ramp(Vec<RampStop>),
}

/// A colour stop of a ramp: where it sits (0..1) and its linear RGBA.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RampStop {
    pub position: f32,
    pub color: [f32; 4],
}

impl RampStop {
    pub fn new(position: f32, color: [f32; 4]) -> Self {
        Self { position, color }
    }
}

/// The stops of a ramp sorted by position, never empty (black to white when
/// there are none).
pub fn sorted_stops(stops: &[RampStop]) -> Vec<RampStop> {
    let mut sorted: Vec<RampStop> = stops.iter().map(|stop| RampStop { position: if stop.position.is_finite() { stop.position.clamp(0.0, 1.0) } else { 0.0 }, ..*stop }).collect();
    sorted.sort_by(|a, b| a.position.total_cmp(&b.position));
    if sorted.is_empty() {
        sorted = default_ramp();
    }
    sorted
}

/// The ramp of a new Smooth Ramp: black at 0, white at 1.
pub fn default_ramp() -> Vec<RampStop> {
    vec![RampStop::new(0.0, [0.0, 0.0, 0.0, 1.0]), RampStop::new(1.0, [1.0, 1.0, 1.0, 1.0])]
}

/// The interpolation modes of a ramp, as the editor names them.
pub const RAMP_MODES: &[&str] = &["Ease", "Linear", "Constant"];

/// The colour of a ramp at `t`, as the shader computes it (editor drawing, tests).
pub fn ramp_color(stops: &[RampStop], mode: &str, t: f32) -> [f32; 4] {
    let stops = sorted_stops(stops);
    let mut color = stops[0].color;
    for pair in stops.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let w = match mode {
            "Constant" => {
                if t >= b.position {
                    1.0
                } else {
                    0.0
                }
            }
            _ => {
                let x = ((t - a.position) / (b.position - a.position).max(1e-5)).clamp(0.0, 1.0);
                if mode == "Linear" { x } else { x * x * (3.0 - 2.0 * x) }
            }
        };
        for (c, target) in color.iter_mut().zip(b.color) {
            *c += (target - *c) * w;
        }
    }
    color
}

impl Value {
    /// The pin type of the value (`None` for integers and text, which are only properties).
    pub fn pin_type(&self) -> Option<PinType> {
        Some(match self {
            Self::Float(_) => PinType::Float,
            Self::Vec2(_) => PinType::Vec2,
            Self::Vec3(_) => PinType::Vec3,
            Self::Vec4(_) => PinType::Vec4,
            Self::Color(_) => PinType::Color,
            Self::Bool(_) => PinType::Bool,
            Self::Texture(_) => PinType::Texture2d,
            Self::Int(_) | Self::Text(_) | Self::Ramp(_) => return None,
        })
    }

    /// The default value of a type.
    pub fn default_for(ty: PinType) -> Value {
        match ty {
            PinType::Float => Self::Float(0.0),
            PinType::Vec2 => Self::Vec2([0.0; 2]),
            PinType::Vec3 => Self::Vec3([0.0; 3]),
            PinType::Vec4 => Self::Vec4([0.0; 4]),
            PinType::Color => Self::Color([1.0; 4]),
            PinType::Bool => Self::Bool(false),
            PinType::Texture2d | PinType::Sampler => Self::Texture(String::new()),
        }
    }

    /// The numeric components, completed to four (`None` for text and textures).
    pub fn as_vec4(&self) -> Option<[f32; 4]> {
        Some(match self {
            Self::Float(x) => [*x, 0.0, 0.0, 0.0],
            Self::Vec2([x, y]) => [*x, *y, 0.0, 0.0],
            Self::Vec3([x, y, z]) => [*x, *y, *z, 0.0],
            Self::Vec4(v) | Self::Color(v) => *v,
            Self::Bool(b) => [f32::from(u8::from(*b)), 0.0, 0.0, 0.0],
            Self::Int(i) => [*i as f32, 0.0, 0.0, 0.0],
            Self::Text(_) | Self::Texture(_) | Self::Ramp(_) => return None,
        })
    }

    pub fn as_f32(&self) -> Option<f32> {
        self.as_vec4().map(|v| v[0])
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            other => other.as_f32().map(|x| x > 0.5),
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) | Self::Texture(s) => Some(s),
            _ => None,
        }
    }

    /// The value brought to type `ty` with the same rules as the links
    /// (for the instance overrides and the pin defaults).
    pub fn coerce(&self, ty: PinType) -> Option<Value> {
        if let Self::Int(i) = self {
            return Value::Float(*i as f32).coerce(ty);
        }
        let from = self.pin_type()?;
        if from == ty {
            return Some(self.clone());
        }
        if ty == PinType::Texture2d || ty == PinType::Sampler || from == PinType::Texture2d {
            return None;
        }
        let v = self.as_vec4()?;
        Some(match (conversion(from, ty)?, ty) {
            (_, PinType::Bool) => Value::Bool(v[0] > 0.5),
            (Conversion::Splat | Conversion::BoolToNumber, PinType::Float) => Value::Float(v[0]),
            (Conversion::Splat | Conversion::BoolToNumber, PinType::Vec2) => Value::Vec2([v[0]; 2]),
            (Conversion::Splat | Conversion::BoolToNumber, PinType::Vec3) => Value::Vec3([v[0]; 3]),
            (Conversion::Splat | Conversion::BoolToNumber, PinType::Vec4) => Value::Vec4([v[0]; 4]),
            (Conversion::Splat | Conversion::BoolToNumber, PinType::Color) => Value::Color([v[0], v[0], v[0], 1.0]),
            (Conversion::ExtendOne, PinType::Color) => Value::Color([v[0], v[1], v[2], 1.0]),
            (Conversion::ExtendOne, _) => Value::Vec4([v[0], v[1], v[2], 1.0]),
            (_, PinType::Float) => Value::Float(v[0]),
            (_, PinType::Vec2) => Value::Vec2([v[0], v[1]]),
            (_, PinType::Vec3) => Value::Vec3([v[0], v[1], v[2]]),
            (_, PinType::Vec4) => Value::Vec4(v),
            (_, PinType::Color) => Value::Color(v),
            (_, PinType::Texture2d | PinType::Sampler) => return None,
        })
    }

    /// The WGSL literal of a numeric or boolean value. Scalars have
    /// the explicit type (`f32(0.5)`): an expression of only abstract
    /// literals, like `mix(0.0, 1.0, 0.5)`, naga does not accept.
    pub fn wgsl(&self) -> Option<String> {
        Some(match self {
            Self::Float(x) => format!("f32({})", float_literal(*x)),
            Self::Vec2(v) => format!("vec2<f32>({}, {})", float_literal(v[0]), float_literal(v[1])),
            Self::Vec3(v) => format!("vec3<f32>({}, {}, {})", float_literal(v[0]), float_literal(v[1]), float_literal(v[2])),
            Self::Vec4(v) | Self::Color(v) => format!(
                "vec4<f32>({}, {}, {}, {})",
                float_literal(v[0]),
                float_literal(v[1]),
                float_literal(v[2]),
                float_literal(v[3])
            ),
            Self::Bool(b) => b.to_string(),
            Self::Int(i) => format!("f32({})", float_literal(*i as f32)),
            Self::Text(_) | Self::Texture(_) | Self::Ramp(_) => return None,
        })
    }
}

/// An `f32` as a WGSL literal: always with the dot, never NaN or infinity.
pub fn float_literal(x: f32) -> String {
    let x = if x.is_finite() { x } else { 0.0 };
    let text = format!("{x:?}");
    // `{:?}` of f32 always gives a dot or an exponent ("1.0", "1e-7").
    if text.contains('.') || text.contains('e') { text } else { format!("{text}.0") }
}
