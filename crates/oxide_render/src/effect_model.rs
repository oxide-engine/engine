//! Un effetto di particelle (`.oxfx`) senza Bevy, per l'editor: gli stessi
//! campi e lo stesso RON di `vfx::EffectDef`, più l'accesso ai campi per nome
//! (editor visuale e control API). I due tipi devono restare uguali: lo
//! controllano i test.

use crate::material_graph::core::Value;
use serde::{Deserialize, Serialize};

/// Un colore lineare. Nei file è un `Color` di Bevy.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "ColorFile", into = "ColorFile")]
pub struct LinearColor(pub [f32; 4]);

/// Gli spazi di colore che si trovano nei file. Si scrive sempre il lineare.
#[derive(Serialize, Deserialize)]
enum ColorFile {
    LinearRgba(Rgba),
    Srgba(Rgba),
}

#[derive(Serialize, Deserialize)]
struct Rgba {
    red: f32,
    green: f32,
    blue: f32,
    alpha: f32,
}

impl From<ColorFile> for LinearColor {
    fn from(file: ColorFile) -> Self {
        match file {
            ColorFile::LinearRgba(c) => Self([c.red, c.green, c.blue, c.alpha]),
            ColorFile::Srgba(c) => {
                let linear = |x: f32| if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) };
                Self([linear(c.red), linear(c.green), linear(c.blue), c.alpha])
            }
        }
    }
}

impl From<LinearColor> for ColorFile {
    fn from(LinearColor([red, green, blue, alpha]): LinearColor) -> Self {
        Self::LinearRgba(Rgba { red, green, blue, alpha })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shape {
    #[default]
    Point,
    Sphere,
    Hemisphere,
    Cone,
    Box,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Blend {
    #[default]
    Additive,
    Alpha,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Light {
    pub enabled: bool,
    pub color: LinearColor,
    pub intensity: f32,
    pub range: f32,
    pub flicker: f32,
    pub shadows: bool,
}

impl Default for Light {
    fn default() -> Self {
        // `Color::srgb(1.0, 0.6, 0.25)` di `vfx::EffectLight`.
        let color = ColorFile::Srgba(Rgba { red: 1.0, green: 0.6, blue: 0.25, alpha: 1.0 }).into();
        Self { enabled: false, color, intensity: 20_000.0, range: 8.0, flicker: 0.0, shadows: false }
    }
}

/// I campi di `vfx::EffectDef` (lì il significato di ognuno).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectModel {
    pub capacity: u32,
    pub spawn_rate: f32,
    pub burst_count: u32,
    pub burst_interval: f32,
    pub lifetime: [f32; 2],
    pub shape: Shape,
    pub shape_radius: f32,
    pub cone_angle: f32,
    pub box_size: [f32; 3],
    pub direction: [f32; 3],
    pub speed: [f32; 2],
    pub gravity: [f32; 3],
    pub drag: f32,
    pub turbulence: f32,
    pub color_start: LinearColor,
    pub color_mid: LinearColor,
    pub color_end: LinearColor,
    pub color_mid_time: f32,
    pub intensity: f32,
    pub size_start: f32,
    pub size_end: f32,
    pub size_random: f32,
    pub stretch: f32,
    pub spin: [f32; 2],
    pub texture: String,
    pub flipbook_columns: u32,
    pub flipbook_rows: u32,
    pub flipbook_fps: f32,
    pub blend: Blend,
    pub soft_distance: f32,
    pub light: Light,
}

impl Default for EffectModel {
    fn default() -> Self {
        Self {
            capacity: 2048,
            spawn_rate: 60.0,
            burst_count: 0,
            burst_interval: 0.0,
            lifetime: [1.0, 2.0],
            shape: Shape::Cone,
            shape_radius: 0.1,
            cone_angle: 20.0,
            box_size: [1.0; 3],
            direction: [0.0, 1.0, 0.0],
            speed: [1.0, 2.0],
            gravity: [0.0; 3],
            drag: 0.0,
            turbulence: 0.0,
            color_start: LinearColor([1.0; 4]),
            color_mid: LinearColor([1.0; 4]),
            color_end: LinearColor([1.0, 1.0, 1.0, 0.0]),
            color_mid_time: 0.5,
            intensity: 1.0,
            size_start: 0.2,
            size_end: 0.4,
            size_random: 0.2,
            stretch: 0.0,
            spin: [0.0; 2],
            texture: String::new(),
            flipbook_columns: 1,
            flipbook_rows: 1,
            flipbook_fps: 0.0,
            blend: Blend::Additive,
            soft_distance: 0.3,
            light: Light::default(),
        }
    }
}

/// Un campo leggibile e scrivibile come [`Value`].
trait Slot {
    fn read(&self) -> Value;
    /// `false` se il valore non è del tipo giusto.
    fn write(&mut self, value: &Value) -> bool;
}

macro_rules! slot {
    ($ty:ty, $read:expr, $($pattern:pat $(if $guard:expr)? => $write:expr),+) => {
        impl Slot for $ty {
            fn read(&self) -> Value {
                let read: fn(&$ty) -> Value = $read;
                read(self)
            }
            fn write(&mut self, value: &Value) -> bool {
                match value {
                    $($pattern $(if $guard)? => *self = $write,)+
                    _ => return false,
                }
                true
            }
        }
    };
}

slot!(f32, |x| Value::Float(*x), Value::Float(x) if x.is_finite() => *x, Value::Int(i) => *i as f32);
slot!(u32, |x| Value::Int(*x as i32), Value::Int(i) => (*i).max(0) as u32, Value::Float(x) if x.is_finite() => x.round().max(0.0) as u32);
slot!(bool, |x| Value::Bool(*x), Value::Bool(b) => *b);
slot!([f32; 2], |v| Value::Vec2(*v), Value::Vec2(v) => *v);
slot!([f32; 3], |v| Value::Vec3(*v), Value::Vec3(v) => *v);
slot!(LinearColor, |c| Value::Color(c.0), Value::Color(c) => LinearColor(*c), Value::Vec4(c) => LinearColor(*c), Value::Vec3([r, g, b]) => LinearColor([*r, *g, *b, 1.0]));
slot!(String, |s| Value::Texture(s.clone()), Value::Texture(s) => s.replace('\\', "/"), Value::Text(s) => s.replace('\\', "/"));

impl Slot for Shape {
    fn read(&self) -> Value {
        Value::Text(format!("{self:?}"))
    }
    fn write(&mut self, value: &Value) -> bool {
        let Value::Text(name) = value else { return false };
        let found = [Self::Point, Self::Sphere, Self::Hemisphere, Self::Cone, Self::Box].into_iter().find(|s| format!("{s:?}").eq_ignore_ascii_case(name));
        found.map(|shape| *self = shape).is_some()
    }
}

impl Slot for Blend {
    fn read(&self) -> Value {
        Value::Text(format!("{self:?}"))
    }
    fn write(&mut self, value: &Value) -> bool {
        let Value::Text(name) = value else { return false };
        let found = [Self::Additive, Self::Alpha].into_iter().find(|b| format!("{b:?}").eq_ignore_ascii_case(name));
        found.map(|blend| *self = blend).is_some()
    }
}

macro_rules! fields {
    ($($name:literal => $($path:ident).+,)+) => {
        /// Tutti i campi, per nome, nell'ordine del file.
        pub const FIELDS: &[&str] = &[$($name),+];

        impl EffectModel {
            fn slot(&self, name: &str) -> Option<&dyn Slot> {
                Some(match name {
                    $($name => &self.$($path).+,)+
                    _ => return None,
                })
            }

            fn slot_mut(&mut self, name: &str) -> Option<&mut dyn Slot> {
                Some(match name {
                    $($name => &mut self.$($path).+,)+
                    _ => return None,
                })
            }
        }
    };
}

fields! {
    "capacity" => capacity,
    "spawn_rate" => spawn_rate,
    "burst_count" => burst_count,
    "burst_interval" => burst_interval,
    "lifetime" => lifetime,
    "shape" => shape,
    "shape_radius" => shape_radius,
    "cone_angle" => cone_angle,
    "box_size" => box_size,
    "direction" => direction,
    "speed" => speed,
    "gravity" => gravity,
    "drag" => drag,
    "turbulence" => turbulence,
    "color_start" => color_start,
    "color_mid" => color_mid,
    "color_end" => color_end,
    "color_mid_time" => color_mid_time,
    "intensity" => intensity,
    "size_start" => size_start,
    "size_end" => size_end,
    "size_random" => size_random,
    "stretch" => stretch,
    "spin" => spin,
    "texture" => texture,
    "flipbook_columns" => flipbook_columns,
    "flipbook_rows" => flipbook_rows,
    "flipbook_fps" => flipbook_fps,
    "blend" => blend,
    "soft_distance" => soft_distance,
    "light.enabled" => light.enabled,
    "light.color" => light.color,
    "light.intensity" => light.intensity,
    "light.range" => light.range,
    "light.flicker" => light.flicker,
    "light.shadows" => light.shadows,
}

impl EffectModel {
    pub fn from_ron(text: &str) -> Result<Self, ron::error::SpannedError> {
        ron::from_str(text)
    }

    pub fn to_ron(&self) -> String {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default().struct_names(false)).unwrap_or_default()
    }

    pub fn get(&self, field: &str) -> Option<Value> {
        self.slot(field).map(Slot::read)
    }

    /// `false` se il campo non esiste o il valore è di un altro tipo.
    pub fn set(&mut self, field: &str, value: &Value) -> bool {
        self.slot_mut(field).is_some_and(|slot| slot.write(value))
    }

    /// Particelle vive a regime: quante il buffer deve tenere almeno.
    pub fn steady_count(&self) -> f32 {
        steady_count(self.lifetime, self.spawn_rate, self.burst_count, self.burst_interval)
    }

    /// Centro e raggio dello spazio che l'effetto occupa, per inquadrarlo:
    /// le traiettorie estreme, senza la turbolenza.
    pub fn bounds(&self) -> ([f32; 3], f32) {
        use glam::Vec3;
        let axis = Vec3::from(self.direction).try_normalize().unwrap_or(Vec3::Y);
        let side = axis.any_orthonormal_vector();
        let other = axis.cross(side);
        let round = matches!(self.shape, Shape::Sphere | Shape::Hemisphere);
        let angle = if round { std::f32::consts::FRAC_PI_2 } else { self.cone_angle.clamp(0.0, 180.0).to_radians() };
        let mut directions = vec![axis];
        for around in [side, -side, other, -other] {
            directions.push(axis * angle.cos() + around * angle.sin());
        }
        if self.shape == Shape::Sphere {
            directions.push(-axis);
        }
        let emitter = match self.shape {
            Shape::Point => 0.0,
            Shape::Box => Vec3::from(self.box_size).abs().max_element() * 0.5,
            _ => self.shape_radius.max(0.0),
        };
        let margin = emitter + self.size_start.max(self.size_end).max(0.0) * 0.5;
        let life = self.lifetime[0].max(self.lifetime[1]).clamp(0.01, 30.0);
        let step = life / 48.0;
        let (mut low, mut high) = (Vec3::ZERO, Vec3::ZERO);
        for direction in directions {
            for speed in self.speed {
                let (mut position, mut velocity, mut rose) = (Vec3::ZERO, direction * speed, false);
                for _ in 0..48 {
                    velocity = (velocity + Vec3::from(self.gravity) * step) * (1.0 - self.drag.max(0.0) * step).max(0.0);
                    position += velocity * step;
                    // Ciò che è salito e ricade finisce sotto il pavimento: non si guarda.
                    rose |= position.y > 0.05;
                    if rose && position.y < 0.0 {
                        break;
                    }
                    (low, high) = (low.min(position), high.max(position));
                }
            }
        }
        let center = (low + high) * 0.5;
        (center.to_array(), (high - low).length() * 0.5 + margin)
    }
}

pub(crate) fn steady_count(lifetime: [f32; 2], spawn_rate: f32, burst_count: u32, burst_interval: f32) -> f32 {
    let lifetime = lifetime[0].max(lifetime[1]).max(0.0);
    let bursts = if burst_interval > 0.0 { burst_count as f32 * (lifetime / burst_interval).ceil().max(1.0) } else { burst_count as f32 };
    spawn_rate.max(0.0) * lifetime + bursts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_field_can_be_read_and_written_by_name() {
        let mut model = EffectModel::default();
        for field in FIELDS {
            let value = model.get(field).unwrap_or_else(|| panic!("{field}"));
            assert!(model.set(field, &value), "{field}");
        }
        assert_eq!(model, EffectModel::default());
        assert!(model.set("light.range", &Value::Float(3.0)) && model.light.range == 3.0);
        assert!(model.set("shape", &Value::Text("sphere".into())) && model.shape == Shape::Sphere);
        assert!(!model.set("shape", &Value::Text("torus".into())));
        assert!(!model.set("spawn_rate", &Value::Float(f32::NAN)) && !model.set("nothing", &Value::Float(1.0)));
    }

    #[test]
    fn bounds_follow_the_motion() {
        let mut model = EffectModel { speed: [2.0, 2.0], lifetime: [1.0, 1.0], cone_angle: 0.0, ..Default::default() };
        let (center, _) = model.bounds();
        assert!((center[1] - 1.0).abs() < 0.05, "{center:?}");
        let up = model.bounds().1;
        model.speed = [8.0, 8.0];
        assert!(model.bounds().1 > up * 2.0);
        model.direction = [0.0; 3];
        assert!(model.bounds().1.is_finite());
    }

    /// Il modello dell'editor e la definizione del gioco sono lo stesso file.
    #[cfg(feature = "bevy")]
    #[test]
    fn same_file_as_the_game() {
        use crate::vfx::EffectDef;
        use bevy::color::ColorToComponents as _;
        assert_eq!(EffectDef::from_ron(&EffectModel::default().to_ron()).unwrap().to_ron(), {
            let mut def = EffectDef::default();
            for color in [&mut def.color_start, &mut def.color_mid, &mut def.color_end, &mut def.light.color] {
                *color = color.to_linear().into();
            }
            def.to_ron()
        });
        for text in [
            EffectDef::default().to_ron(),
            include_str!("../../../templates/game/Content/effects/fire.oxfx").to_owned(),
            include_str!("../../../templates/game/Content/effects/smoke.oxfx").to_owned(),
            include_str!("../../../templates/game/Content/effects/sparks.oxfx").to_owned(),
        ] {
            let model = EffectModel::from_ron(&text).unwrap();
            let (game, back) = (EffectDef::from_ron(&text).unwrap(), EffectDef::from_ron(&model.to_ron()).unwrap());
            assert_eq!(EffectModel::from_ron(&back.to_ron()).unwrap(), model);
            assert_eq!((game.capacity, game.spawn_rate, game.lifetime, &game.texture), (back.capacity, back.spawn_rate, back.lifetime, &back.texture));
            let distance = (game.color_mid.to_linear().to_vec4() - back.color_mid.to_linear().to_vec4()).length();
            assert!(distance < 1e-4 && game.steady_count() == model.steady_count());
        }
    }
}
