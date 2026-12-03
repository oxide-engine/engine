//! Tipi dei pin, valori e conversioni implicite.

use serde::{Deserialize, Serialize};

/// Il tipo di un pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PinType {
    Float,
    Vec2,
    Vec3,
    Vec4,
    /// RGBA lineare: in WGSL è un `vec4<f32>`, ma l'editor lo mostra come colore.
    Color,
    Bool,
    Texture2d,
    Sampler,
}

impl PinType {
    pub const ALL: [PinType; 8] =
        [Self::Float, Self::Vec2, Self::Vec3, Self::Vec4, Self::Color, Self::Bool, Self::Texture2d, Self::Sampler];

    /// Il tipo WGSL.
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

    /// Numero di componenti dei tipi numerici (`None` per bool, texture, sampler).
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

    /// Il tipo numerico con `n` componenti.
    pub fn with_components(n: usize) -> PinType {
        match n {
            0 | 1 => Self::Float,
            2 => Self::Vec2,
            3 => Self::Vec3,
            _ => Self::Vec4,
        }
    }

    /// Nome mostrato dall'editor.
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

    /// Il più largo fra due tipi numerici (per i nodi dal tipo dinamico): con
    /// lo stesso numero di componenti il colore vince sul vettore.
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

/// Come un valore di un tipo diventa un altro senza un nodo di conversione.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conversion {
    /// Stesso tipo WGSL.
    Identity,
    /// Scalare ripetuto su tutte le componenti (`vec3(x)`).
    Splat,
    /// Le prime componenti (`.xy`, `.xyz`, `.x`): uno swizzle implicito.
    Truncate,
    /// `vec3` → `vec4`/colore, con `w = 1`.
    ExtendOne,
    /// `bool` → `f32` (1 o 0) e poi, se serve, ripetuto.
    BoolToNumber,
    /// Numero → `bool`: la prima componente oltre 0,5.
    NumberToBool,
}

/// La conversione implicita da `from` a `to`, se esiste.
///
/// Regole: uno scalare va in qualunque vettore; un vettore va in uno più
/// corto (prime componenti) e `vec3` va in `vec4`/colore con alpha 1;
/// `vec2` non si allarga da solo (serve un Append); bool e numeri si
/// convertono fra loro; texture e sampler solo in se stessi.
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

/// L'espressione WGSL di `expr` (di tipo `from`) convertita in `to`.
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

/// Un valore: il default di un pin non collegato, una proprietà di un nodo,
/// il valore di un parametro.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Float(f32),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
    /// RGBA lineare.
    Color([f32; 4]),
    Bool(bool),
    Int(i32),
    /// Testo libero o il nome di una scelta (maschere, modalità).
    Text(String),
    /// Percorso di una texture nel Content (vuoto = nessuna).
    Texture(String),
}

impl Value {
    /// Il tipo di pin del valore (`None` per interi e testo, che sono solo proprietà).
    pub fn pin_type(&self) -> Option<PinType> {
        Some(match self {
            Self::Float(_) => PinType::Float,
            Self::Vec2(_) => PinType::Vec2,
            Self::Vec3(_) => PinType::Vec3,
            Self::Vec4(_) => PinType::Vec4,
            Self::Color(_) => PinType::Color,
            Self::Bool(_) => PinType::Bool,
            Self::Texture(_) => PinType::Texture2d,
            Self::Int(_) | Self::Text(_) => return None,
        })
    }

    /// Il valore di default di un tipo.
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

    /// Le componenti numeriche, completate a quattro (`None` per testo e texture).
    pub fn as_vec4(&self) -> Option<[f32; 4]> {
        Some(match self {
            Self::Float(x) => [*x, 0.0, 0.0, 0.0],
            Self::Vec2([x, y]) => [*x, *y, 0.0, 0.0],
            Self::Vec3([x, y, z]) => [*x, *y, *z, 0.0],
            Self::Vec4(v) | Self::Color(v) => *v,
            Self::Bool(b) => [f32::from(u8::from(*b)), 0.0, 0.0, 0.0],
            Self::Int(i) => [*i as f32, 0.0, 0.0, 0.0],
            Self::Text(_) | Self::Texture(_) => return None,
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

    /// Il valore portato al tipo `ty` con le stesse regole dei collegamenti
    /// (per gli override delle istanze e i default dei pin).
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

    /// Il letterale WGSL di un valore numerico o booleano. Gli scalari hanno
    /// il tipo esplicito (`f32(0.5)`): un'espressione di soli letterali
    /// astratti, come `mix(0.0, 1.0, 0.5)`, naga non la accetta.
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
            Self::Text(_) | Self::Texture(_) => return None,
        })
    }
}

/// Un `f32` come letterale WGSL: sempre con il punto, mai NaN o infinito.
pub fn float_literal(x: f32) -> String {
    let x = if x.is_finite() { x } else { 0.0 };
    let text = format!("{x:?}");
    // `{:?}` di f32 dà sempre un punto o un esponente ("1.0", "1e-7").
    if text.contains('.') || text.contains('e') { text } else { format!("{text}.0") }
}
