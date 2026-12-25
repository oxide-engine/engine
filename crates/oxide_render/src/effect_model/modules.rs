//! The modules of a particle effect: what each one stores, its parameters with
//! their labels and limits, and how a parameter is read, written and packed
//! for the GPU. One table serves the game, the editor, the control API and the
//! Live bindings.

#[cfg(feature = "bevy")]
use bevy::prelude::ReflectDefault;
use crate::material_graph::core::Value;
use serde::{Deserialize, Serialize};

/// A linear colour. In files `LinearRgba(red: …, green: …, blue: …, alpha: …)`,
/// or `Srgba(…)` (read as sRGB, written linear).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bevy", derive(bevy::reflect::Reflect))]
#[serde(from = "ColorFile", into = "ColorFile")]
pub struct LinearColor(pub [f32; 4]);

impl LinearColor {
    pub const WHITE: Self = Self([1.0; 4]);

    pub fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self([r, g, b, a])
    }

    /// From sRGB components (as `Color::srgb` writes them).
    pub fn srgb(r: f32, g: f32, b: f32) -> Self {
        ColorFile::Srgba(Rgba { red: r, green: g, blue: b, alpha: 1.0 }).into()
    }
}

/// The colour spaces found in files. Always written as linear.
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

/// When a module runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Stage {
    /// On the CPU, every frame: how many particles are born.
    Emit,
    /// On the GPU, once per particle, when it is born.
    Spawn,
    /// On the GPU, every frame, for every living particle.
    Update,
    /// When the particles are drawn.
    Render,
}

impl Stage {
    pub const ALL: [Stage; 4] = [Stage::Emit, Stage::Spawn, Stage::Update, Stage::Render];

    pub fn key(self) -> &'static str {
        match self {
            Self::Emit => "emit",
            Self::Spawn => "spawn",
            Self::Update => "update",
            Self::Render => "render",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Emit => "Emitter",
            Self::Spawn => "Particle Spawn",
            Self::Update => "Particle Update",
            Self::Render => "Render",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|stage| stage.key().eq_ignore_ascii_case(key))
    }
}

/// Which Content assets a path parameter takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetHint {
    Texture,
    Model,
    VectorField,
}

/// How the editor shows a parameter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Widget {
    /// A number with a bar from `slider.0` to `slider.1` (beyond it, typed);
    /// `power` above 1 gives more room to small values.
    Number { slider: (f32, f32), power: f32 },
    /// Minimum and maximum: each particle takes a value in between.
    Range,
    Vector,
    Color,
    Toggle,
    /// Value in the file and label.
    Choice(&'static [(&'static str, &'static str)]),
    Asset(AssetHint),
}

/// A parameter of a module.
#[derive(Clone, Copy, Debug)]
pub struct Param {
    pub name: &'static str,
    pub label: &'static str,
    pub unit: &'static str,
    pub tip: &'static str,
    pub widget: Widget,
    /// Limits of typed and dragged values.
    pub min: Option<f32>,
    pub max: Option<f32>,
}

const fn number(slider: (f32, f32), power: f32) -> Widget {
    Widget::Number { slider, power }
}

/// A value that the editor, the control API and the GPU understand.
pub(crate) trait Slot {
    fn read(&self) -> Value;
    /// `false` if the value is of another type.
    fn write(&mut self, value: &Value) -> bool;
    /// Up to four numbers for the uniform of the shader.
    fn pack(&self) -> [f32; 4];
}

macro_rules! slot {
    ($ty:ty, $read:expr, $pack:expr, $($pattern:pat $(if $guard:expr)? => $write:expr),+) => {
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
            fn pack(&self) -> [f32; 4] {
                let pack: fn(&$ty) -> [f32; 4] = $pack;
                pack(self)
            }
        }
    };
}

slot!(f32, |x| Value::Float(*x), |x| [*x, 0.0, 0.0, 0.0], Value::Float(x) if x.is_finite() => *x, Value::Int(i) => *i as f32);
slot!(u32, |x| Value::Int(*x as i32), |x| [*x as f32, 0.0, 0.0, 0.0], Value::Int(i) => (*i).max(0) as u32, Value::Float(x) if x.is_finite() => x.round().max(0.0) as u32);
slot!(bool, |x| Value::Bool(*x), |x| [f32::from(u8::from(*x)), 0.0, 0.0, 0.0], Value::Bool(b) => *b, Value::Float(x) => *x > 0.5, Value::Int(i) => *i != 0);
slot!([f32; 2], |v| Value::Vec2(*v), |v| [v[0], v[1], 0.0, 0.0], Value::Vec2(v) if v.iter().all(|x| x.is_finite()) => *v, Value::Float(x) if x.is_finite() => [*x, *x]);
slot!([f32; 3], |v| Value::Vec3(*v), |v| [v[0], v[1], v[2], 0.0], Value::Vec3(v) if v.iter().all(|x| x.is_finite()) => *v, Value::Float(x) if x.is_finite() => [*x; 3]);
slot!(
    LinearColor,
    |c| Value::Color(c.0),
    |c| c.0,
    Value::Color(c) | Value::Vec4(c) if c.iter().all(|x| x.is_finite()) => LinearColor(*c),
    Value::Vec3([r, g, b]) if [r, g, b].iter().all(|x| x.is_finite()) => LinearColor([*r, *g, *b, 1.0]),
    Value::Float(x) if x.is_finite() => LinearColor([*x, *x, *x, 1.0])
);
slot!(String, |s| Value::Texture(s.clone()), |s| [f32::from(u8::from(!s.trim().is_empty())), 0.0, 0.0, 0.0], Value::Texture(s) => s.trim().replace('\\', "/"), Value::Text(s) => s.trim().replace('\\', "/"));

/// An enum stored by name in files, by index on the GPU.
macro_rules! choice {
    ($(#[$doc:meta])* $name:ident { $($(#[$vdoc:meta])* $variant:ident => $label:literal),+ $(,)? } default $default:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[cfg_attr(feature = "bevy", derive(bevy::reflect::Reflect))]
        pub enum $name {
            $($(#[$vdoc])* $variant,)+
        }

        impl Default for $name {
            fn default() -> Self {
                Self::$default
            }
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];
            /// For the editor: value in the file and label.
            pub const CHOICES: &'static [(&'static str, &'static str)] = &[$((stringify!($variant), $label)),+];

            pub fn index(self) -> usize {
                Self::ALL.iter().position(|v| *v == self).unwrap_or(0)
            }
        }

        impl Slot for $name {
            fn read(&self) -> Value {
                Value::Text(format!("{self:?}"))
            }
            fn write(&mut self, value: &Value) -> bool {
                let found = match value {
                    Value::Text(name) => Self::ALL.iter().find(|v| format!("{v:?}").eq_ignore_ascii_case(name)).copied(),
                    Value::Float(x) if x.is_finite() => Self::ALL.get(x.round().max(0.0) as usize).copied(),
                    Value::Int(i) => Self::ALL.get((*i).max(0) as usize).copied(),
                    _ => None,
                };
                found.map(|v| *self = v).is_some()
            }
            fn pack(&self) -> [f32; 4] {
                [self.index() as f32, 0.0, 0.0, 0.0]
            }
        }
    };
}

choice!(
    /// Where the Shape module places a new particle.
    ShapeKind {
        Point => "Point",
        Sphere => "Sphere",
        Hemisphere => "Dome",
        /// A flat disc facing the axis (the base of a cone).
        Disc => "Disc",
        Box => "Box",
        /// The rim of a disc.
        Ring => "Ring",
    } default Point
);

choice!(
    /// What the Collision module bounces particles off.
    CollisionSource {
        /// The depth the camera sees: only what is on screen.
        Camera => "What the Camera Sees",
        /// The depth seen from where the rain comes (the weather's precipitation
        /// map around the camera): roofs and the ground, also behind the camera.
        Above => "From Above",
    } default Camera
);

choice!(
    /// Which way the Velocity module throws a new particle.
    VelocityMode {
        /// Around `direction`, opened by `spread`.
        Direction => "Direction",
        /// Away from the shape (outwards from a sphere, along the normal of a mesh).
        Outward => "From Shape",
    } default Direction
);

choice!(
    ParticleBlend {
        /// Adds light: fire, sparks, magic (the order does not matter).
        Additive => "Glow",
        /// Covers what is behind: smoke, dust (sorted back to front).
        Alpha => "Solid",
    } default Additive
);

choice!(
    /// Whether the lights of the scene light the particles.
    ParticleLighting {
        /// The colour of the effect as it is: glows, fire, magic (costs nothing).
        Unlit => "Unlit",
        /// The sun with its shadows, the point and spot lights and the sky
        /// light the colour of the effect: smoke, dust, clouds.
        Lit => "Lit",
    } default Unlit
);

fn is_true(on: &bool) -> bool {
    *on
}

fn yes() -> bool {
    true
}

/// A module struct: its fields with defaults, the parameter table and access
/// to the fields by name. `enabled` is written only when false.
macro_rules! module {
    (
        $(#[$doc:meta])*
        $name:ident {
            $( $(#[$fdoc:meta])* $field:ident : $ty:ty = $default:expr ; $label:literal, $unit:literal, $widget:expr, $min:expr, $max:expr, $tip:literal ;)*
        }
    ) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        // A field that a level does not write has its default there too, as in an `.oxfx`.
        #[cfg_attr(feature = "bevy", derive(bevy::reflect::Reflect), reflect(Default))]
        #[serde(default)]
        pub struct $name {
            /// Off: the module stays in the stack but does nothing.
            #[serde(default = "yes", skip_serializing_if = "is_true")]
            pub enabled: bool,
            $( $(#[$fdoc])* pub $field: $ty, )*
        }

        impl Default for $name {
            fn default() -> Self {
                Self { enabled: true, $( $field: $default, )* }
            }
        }

        impl $name {
            pub const PARAMS: &'static [Param] = &[
                $( Param { name: stringify!($field), label: $label, unit: $unit, tip: $tip, widget: $widget, min: $min, max: $max }, )*
            ];

            #[allow(unused_variables)]
            fn slot(&self, name: &str) -> Option<&dyn Slot> {
                match name {
                    $( stringify!($field) => Some(&self.$field), )*
                    _ => None,
                }
            }

            #[allow(unused_variables)]
            fn slot_mut(&mut self, name: &str) -> Option<&mut dyn Slot> {
                match name {
                    $( stringify!($field) => Some(&mut self.$field), )*
                    _ => None,
                }
            }
        }
    };
}

module!(
    /// Particles born every second, steadily.
    SpawnRate {
        rate: f32 = 20.0; "Rate", "/s", number((0., 2000.), 3.), Some(0.), None, "New particles every second";
    }
);

module!(
    /// Particles born all at once, once or again and again.
    SpawnBurst {
        count: u32 = 30; "Count", "", number((0., 2000.), 3.), Some(0.), Some(1_000_000.), "Particles released all at once";
        interval: f32 = 0.0; "Repeat Every", "s", number((0., 10.), 2.), Some(0.), None, "Seconds between two bursts. 0 releases a single burst when the effect starts";
    }
);

module!(
    /// How long a particle lives.
    Lifetime {
        seconds: [f32; 2] = [1.0, 2.0]; "Lifetime", "s", Widget::Range, Some(0.01), None, "How long a particle lives: each one takes a time between the two";
    }
);

module!(
    /// Where particles are born, in the space of the effect.
    Shape {
        shape: ShapeKind = ShapeKind::Point; "Shape", "", Widget::Choice(ShapeKind::CHOICES), None, None, "Where particles are born";
        radius: f32 = 0.1; "Radius", "m", number((0., 20.), 3.), Some(0.), None, "Size of the sphere, dome, disc or ring particles are born in";
        size: [f32; 3] = [1.0; 3]; "Box Size", "m", Widget::Vector, Some(0.), None, "Length, width and height of the box (X, Y and Z)";
        axis: [f32; 3] = [0.0, 0.0, 1.0]; "Axis", "", Widget::Vector, None, None, "Which way the dome, the disc and the ring face. Up is Z";
        surface: bool = false; "Surface Only", "", Widget::Toggle, None, None, "Born on the surface (or the edge) instead of inside";
    }
);

module!(
    /// Particles born on the surface of a mesh.
    MeshSurface {
        mesh: String = String::new(); "Mesh", "", Widget::Asset(AssetHint::Model), None, None, "The model particles are born on. Empty: the mesh of the entity the effect is on, or of its parent";
        offset: f32 = 0.0; "Offset", "m", number((0., 1.), 2.), None, None, "Moves new particles away from the surface, along its normal";
    }
);

module!(
    /// The speed and direction of a new particle.
    Velocity {
        speed: [f32; 2] = [1.0, 2.0]; "Speed", "m/s", Widget::Range, None, None, "Speed at birth: each particle takes one between the two";
        mode: VelocityMode = VelocityMode::Direction; "Towards", "", Widget::Choice(VelocityMode::CHOICES), None, None, "A fixed direction, or away from the shape (out of a sphere, along the surface of a mesh)";
        direction: [f32; 3] = [0.0, 0.0, 1.0]; "Direction", "", Widget::Vector, None, None, "Where particles go. Up is Z";
        spread: f32 = 20.0; "Spread", "°", number((0., 180.), 1.), Some(0.), Some(180.), "How much particles open up around the direction. 0 is a straight line, 180 is everywhere";
    }
);

module!(
    /// How a particle turns.
    Rotation {
        spin: [f32; 2] = [0.0, 0.0]; "Spin", "°/s", Widget::Range, None, None, "Rotation speed: each particle takes one between the two";
        random_start: bool = true; "Random Start", "", Widget::Toggle, None, None, "Each particle starts turned a different way";
    }
);

module!(
    /// A constant push, like the weight of things.
    Gravity {
        acceleration: [f32; 3] = [0.0, 0.0, -9.81]; "Acceleration", "m/s²", Widget::Vector, None, None, "Earth's gravity is -9.8 on Z; smoke rises with a positive Z";
    }
);

module!(
    /// The air slowing particles down.
    Drag {
        amount: f32 = 0.5; "Amount", "", number((0., 10.), 2.), Some(0.), None, "How fast the air slows particles down";
    }
);

module!(
    /// A swirling noise that makes particles wander.
    Turbulence {
        strength: f32 = 1.0; "Strength", "m/s²", number((0., 20.), 2.), Some(0.), None, "How hard the noise pushes";
        frequency: f32 = 0.7; "Frequency", "1/m", number((0., 5.), 2.), Some(0.), None, "Small values make wide swirls, large values small ones";
        speed: f32 = 1.0; "Speed", "", number((0., 5.), 2.), Some(0.), None, "How fast the swirls change";
    }
);

module!(
    /// Pulls particles towards a point (or pushes them away).
    Attractor {
        position: [f32; 3] = [0.0, 0.0, 1.0]; "Position", "m", Widget::Vector, None, None, "The point, in the space of the effect";
        strength: f32 = 5.0; "Strength", "m/s²", number((-50., 50.), 1.), None, None, "How hard it pulls. Negative pushes away";
        radius: f32 = 0.0; "Radius", "m", number((0., 50.), 2.), Some(0.), None, "Particles farther than this are not pulled. 0: everywhere, with the same strength";
        kill_radius: f32 = 0.0; "Absorb Within", "m", number((0., 5.), 2.), Some(0.), None, "Particles that come this close disappear. 0: never";
    }
);

module!(
    /// Makes particles turn around an axis.
    Vortex {
        center: [f32; 3] = [0.0; 3]; "Center", "m", Widget::Vector, None, None, "A point of the axis, in the space of the effect";
        axis: [f32; 3] = [0.0, 0.0, 1.0]; "Axis", "", Widget::Vector, None, None, "The axis particles turn around";
        strength: f32 = 3.0; "Strength", "m/s²", number((-50., 50.), 1.), None, None, "How fast particles are pushed around. Negative turns the other way";
        pull: f32 = 0.0; "Pull", "m/s²", number((-20., 20.), 1.), None, None, "Pulls particles towards the axis. Negative pushes them out";
    }
);

module!(
    /// Moves particles with a 3D grid of vectors (`.fga`, from Houdini,
    /// EmberGen and similar tools), in the axes of the engine (Z up).
    VectorField {
        field: String = String::new(); "Field", "", Widget::Asset(AssetHint::VectorField), None, None, "A vector field file (.fga) of the Content";
        strength: f32 = 1.0; "Strength", "", number((0., 20.), 2.), None, None, "Multiplies the vectors of the field";
        tightness: f32 = 0.0; "Tightness", "", number((0., 1.), 1.), Some(0.), Some(1.), "0: the field pushes particles. 1: particles move exactly with the field";
        scale: f32 = 1.0; "Scale", "", number((0.01, 20.), 2.), Some(0.001), None, "Size of the field in the space of the effect, in meters: 0.01 for a file in centimeters";
        tile: bool = false; "Repeat", "", Widget::Toggle, None, None, "The field repeats outside its box. Off: it does nothing outside";
    }
);

module!(
    /// Particles bounce off what the camera sees (the depth of the scene).
    Collision {
        bounce: f32 = 0.4; "Bounce", "", number((0., 1.), 1.), Some(0.), Some(1.), "How much speed a particle keeps when it hits. 0: it stops, 1: it bounces back fully";
        friction: f32 = 0.2; "Friction", "", number((0., 1.), 1.), Some(0.), Some(1.), "How much a particle slows down sliding on a surface";
        radius: f32 = 0.02; "Radius", "m", number((0., 1.), 2.), Some(0.), None, "How far from the surface a particle stops";
        thickness: f32 = 0.5; "Thickness", "m", number((0.01, 5.), 2.), Some(0.01), None, "How thick surfaces are: particles farther behind them pass";
        kill: bool = false; "Die on Hit", "", Widget::Toggle, None, None, "Particles disappear when they hit something";
        source: CollisionSource = CollisionSource::Camera; "Collide With", "", Widget::Choice(CollisionSource::CHOICES), None, None, "What the camera sees, or what is seen from above (roofs and ground around the camera, also behind it: rain and snow)";
    }
);

module!(
    /// Particles live in a box that follows the camera and wraps: one that leaves a
    /// side comes back in from the opposite one, so moving never empties the box.
    CameraBox {
        size: [f32; 3] = [40.0, 40.0, 25.0]; "Box Size", "m", Widget::Vector, Some(0.1), None, "Length, width and height of the box around the camera (X, Y and Z)";
        offset: [f32; 3] = [0.0, 0.0, 6.0]; "Offset", "m", Widget::Vector, None, None, "Where the centre of the box is, from the camera. Up is Z";
        wrap: bool = true; "Wrap", "", Widget::Toggle, None, None, "A particle that leaves the box comes back in from the opposite side";
    }
);

module!(
    /// Particles are born on the ground and on the roofs around the camera, where
    /// rain and snow land (the weather's precipitation map).
    GroundSurface {
        radius: f32 = 15.0; "Radius", "m", number((0., 60.), 2.), Some(0.), None, "How far from the camera particles are born";
        offset: f32 = 0.02; "Offset", "m", number((0., 1.), 2.), None, None, "Height above the surface";
    }
);

module!(
    /// The wind of the weather pushes particles (with its gusts).
    Wind {
        strength: f32 = 1.0; "Strength", "×", number((0., 4.), 1.), Some(0.), None, "1: the particles take the weather's wind. 0: no wind";
        response: f32 = 2.0; "Response", "1/s", number((0., 10.), 2.), Some(0.), None, "How fast particles take the speed of the wind: heavy drops fast, snow and dust slower";
    }
);

module!(
    /// Colour and opacity along the life of a particle.
    ColorOverLife {
        start: LinearColor = LinearColor::WHITE; "Birth", "", Widget::Color, None, None, "Color and opacity at birth";
        middle: LinearColor = LinearColor::WHITE; "Middle", "", Widget::Color, None, None, "Color and opacity halfway";
        end: LinearColor = LinearColor([1.0, 1.0, 1.0, 0.0]); "Death", "", Widget::Color, None, None, "Color and opacity at the end of life";
        middle_time: f32 = 0.5; "Middle At", "", number((0., 1.), 1.), Some(0.), Some(1.), "When the middle color comes, along the life (0: birth, 1: death)";
        intensity: f32 = 1.0; "Brightness", "×", number((0., 100.), 3.), Some(0.), None, "Multiplies the color. Above 1 particles glow: use it for fire and sparks";
    }
);

module!(
    /// Size along the life of a particle.
    SizeOverLife {
        start: f32 = 0.2; "At Birth", "m", number((0., 10.), 3.), Some(0.), None, "Size of a new particle";
        end: f32 = 0.4; "At Death", "m", number((0., 10.), 3.), Some(0.), None, "Size of a particle at the end of its life";
        random: f32 = 0.2; "Variation", "", number((0., 1.), 1.), Some(0.), Some(1.), "How much particles differ in size. 0: all the same";
    }
);

module!(
    /// Draws each particle as a picture facing the camera.
    Sprite {
        texture: String = String::new(); "Texture", "", Widget::Asset(AssetHint::Texture), None, None, "The picture on each particle. Empty: a soft disc";
        columns: u32 = 1; "Columns", "", number((1., 16.), 1.), Some(1.), Some(64.), "Frames side by side in the texture, for an animated one";
        rows: u32 = 1; "Rows", "", number((1., 16.), 1.), Some(1.), Some(64.), "Rows of frames in the texture";
        fps: f32 = 0.0; "Frame Rate", "fps", number((0., 60.), 1.), Some(0.), None, "Frames per second. 0 plays them all once along the particle's life";
        stretch: f32 = 0.0; "Stretch", "", number((0., 2.), 2.), Some(0.), None, "Lengthens particles along their motion, like sparks. 0: never";
        blend: ParticleBlend = ParticleBlend::Additive; "Blend", "", Widget::Choice(ParticleBlend::CHOICES), None, None, "Glow adds light to what is behind: fire, sparks, magic. Solid covers it: smoke, dust";
        soft_distance: f32 = 0.3; "Soft Edges", "m", number((0., 5.), 2.), Some(0.), None, "Fades particles near surfaces, so they don't show a hard cut. 0: off";
        lighting: ParticleLighting = ParticleLighting::Unlit; "Lighting", "", Widget::Choice(ParticleLighting::CHOICES), None, None, "Unlit shows the color as it is: fire, sparks, magic. Lit takes the light of the sun, the lamps and the sky: smoke, dust";
        wrap: f32 = 0.5; "Light Wrap", "", number((0., 1.), 1.), Some(0.), Some(1.), "How far the light wraps around the particles. 0: only the side facing the light, like a ball. 1: evenly, like thin smoke";
    }
);

module!(
    /// Joins the particles in the order they were born with a band facing the
    /// camera: a trail behind a moving effect.
    Ribbon {
        texture: String = String::new(); "Texture", "", Widget::Asset(AssetHint::Texture), None, None, "The picture along the ribbon, from the newest particle (left) to the oldest. Empty: a band with soft edges";
        width: f32 = 1.0; "Width", "×", number((0., 4.), 2.), Some(0.), None, "Width of the ribbon, times the size of the particles";
        blend: ParticleBlend = ParticleBlend::Additive; "Blend", "", Widget::Choice(ParticleBlend::CHOICES), None, None, "Glow adds light to what is behind. Solid covers it";
        soft_distance: f32 = 0.3; "Soft Edges", "m", number((0., 5.), 2.), Some(0.), None, "Fades the ribbon near surfaces. 0: off";
        lighting: ParticleLighting = ParticleLighting::Unlit; "Lighting", "", Widget::Choice(ParticleLighting::CHOICES), None, None, "Unlit shows the color as it is. Lit takes the light of the sun, the lamps and the sky";
        wrap: f32 = 0.5; "Light Wrap", "", number((0., 1.), 1.), Some(0.), Some(1.), "How far the light wraps around the ribbon. 0: only the side facing the light. 1: evenly";
    }
);

module!(
    /// A light at the center of the effect, that lights the scene around it.
    Light {
        intensity: f32 = 20_000.0; "Intensity", "lm", number((0., 1_000_000.), 4.), Some(0.), None, "How bright the light is, in lumens";
        color: LinearColor = LinearColor::srgb(1.0, 0.6, 0.25); "Color", "", Widget::Color, None, None, "Color of the light the effect casts around it";
        range: f32 = 8.0; "Range", "m", number((0., 100.), 2.), Some(0.), None, "How far the light reaches";
        flicker: f32 = 0.0; "Flicker", "", number((0., 1.), 1.), Some(0.), Some(1.), "0: steady. 1: trembles like a fire";
        shadows: bool = false; "Cast Shadows", "", Widget::Toggle, None, None, "Things near the effect cast a shadow. It costs more";
    }
);

/// What the editor and the control API know about a kind of module.
#[derive(Clone, Copy, Debug)]
pub struct ModuleInfo {
    /// The name in files and the base of its id (`gravity`, `gravity_2`).
    pub key: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    pub stage: Stage,
    pub description: &'static str,
    pub params: &'static [Param],
}

macro_rules! modules {
    ($($variant:ident => ($key:literal, $stage:ident, $title:literal, $icon:literal, $description:literal)),+ $(,)?) => {
        /// One module of the stack.
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        #[cfg_attr(feature = "bevy", derive(bevy::reflect::Reflect))]
        pub enum Module {
            $($variant($variant),)+
        }

        /// Every kind of module, in the order of the "Add Module" menu.
        pub const MODULE_KINDS: &[ModuleInfo] = &[
            $(ModuleInfo { key: $key, title: $title, icon: $icon, stage: Stage::$stage, description: $description, params: $variant::PARAMS },)+
        ];

        impl Module {
            pub fn info(&self) -> &'static ModuleInfo {
                let key = match self {
                    $(Self::$variant(_) => $key,)+
                };
                MODULE_KINDS.iter().find(|info| info.key == key).expect("every module is in the table")
            }

            /// A new module of a kind, with its defaults.
            pub fn new(key: &str) -> Option<Self> {
                match key {
                    $($key => Some(Self::$variant($variant::default())),)+
                    _ => None,
                }
            }

            pub fn enabled(&self) -> bool {
                match self {
                    $(Self::$variant(m) => m.enabled,)+
                }
            }

            pub fn set_enabled(&mut self, on: bool) {
                match self {
                    $(Self::$variant(m) => m.enabled = on,)+
                }
            }

            pub(crate) fn slot(&self, name: &str) -> Option<&dyn Slot> {
                match self {
                    $(Self::$variant(m) => m.slot(name),)+
                }
            }

            pub(crate) fn slot_mut(&mut self, name: &str) -> Option<&mut dyn Slot> {
                match self {
                    $(Self::$variant(m) => m.slot_mut(name),)+
                }
            }
        }
    };
}

modules! {
    SpawnRate => ("spawn_rate", Emit, "Spawn Rate", "fx-spawn-rate", "Particles born every second, steadily"),
    SpawnBurst => ("spawn_burst", Emit, "Spawn Burst", "fx-burst", "Many particles at once, once or again and again"),
    Lifetime => ("lifetime", Spawn, "Lifetime", "fx-lifetime", "How long particles live"),
    Shape => ("shape", Spawn, "Shape", "fx-shape", "Where particles are born: a point, a sphere, a dome, a disc, a box or a ring"),
    MeshSurface => ("mesh_surface", Spawn, "Mesh Surface", "fx-mesh-surface", "Particles are born on the surface of a mesh"),
    Velocity => ("velocity", Spawn, "Velocity", "fx-motion", "The speed and direction of new particles"),
    Rotation => ("rotation", Spawn, "Rotation", "fx-rotation", "How particles turn"),
    Gravity => ("gravity", Update, "Gravity", "fx-gravity", "A constant push, like weight or a rising heat"),
    Drag => ("drag", Update, "Drag", "fx-drag", "The air slows particles down"),
    Turbulence => ("turbulence", Update, "Turbulence", "fx-turbulence", "A swirling noise that makes particles wander"),
    Attractor => ("attractor", Update, "Attractor", "fx-attractor", "Pulls particles towards a point, or pushes them away"),
    Vortex => ("vortex", Update, "Vortex", "fx-vortex", "Makes particles turn around an axis"),
    VectorField => ("vector_field", Update, "Vector Field", "fx-vector-field", "Moves particles with a 3D grid of vectors (.fga)"),
    Collision => ("collision", Update, "Collision", "fx-collision", "Particles bounce off what the camera sees, or off the ground and the roofs seen from above"),
    CameraBox => ("camera_box", Spawn, "Camera Box", "fx-camera-box", "Particles live in a box around the camera and wrap at its sides: rain, snow, dust"),
    GroundSurface => ("ground_surface", Spawn, "Ground Surface", "fx-ground-surface", "Particles are born where rain and snow land: splashes"),
    Wind => ("wind", Update, "Wind", "fx-wind", "The weather's wind pushes particles"),
    ColorOverLife => ("color", Render, "Color over Life", "fx-color", "Color and opacity along the life of a particle"),
    SizeOverLife => ("size", Render, "Size over Life", "fx-size", "Size along the life of a particle"),
    Sprite => ("sprite", Render, "Sprite", "fx-sprite", "Draws each particle as a picture facing the camera"),
    Ribbon => ("ribbon", Render, "Ribbon", "fx-ribbon", "Joins particles in the order they were born: a trail behind a moving effect"),
    Light => ("light", Render, "Light", "light-point", "A light at the center of the effect"),
}

impl ModuleInfo {
    pub fn find(key: &str) -> Option<&'static ModuleInfo> {
        MODULE_KINDS.iter().find(|info| info.key.eq_ignore_ascii_case(key))
    }

    pub fn param(&self, name: &str) -> Option<&'static Param> {
        self.params.iter().find(|param| param.name == name)
    }

    /// The parameter written by `ParticleEffect("x").<module>` without a
    /// parameter name: the first one, except for the light (its intensity).
    pub fn primary(&self) -> &'static Param {
        &self.params[0]
    }

    /// Draws particles (one draw call each).
    pub fn is_renderer(&self) -> bool {
        matches!(self.key, "sprite" | "ribbon")
    }
}
