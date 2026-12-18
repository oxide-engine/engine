//! A particle effect (`.oxfx`): an emitter with a stack of modules
//! (`docs/vfx.md`). The same type is the file, the component of the game
//! (`vfx::ParticleEffect::definition`) and the document of the editor, which
//! does not link Bevy: with the `bevy` feature the types are also `Reflect`.
//!
//! - [`modules`]: every kind of module, its parameters and their limits.
//! - [`codegen`]: the WESL of a stack and the packing of its parameters. The
//!   shader depends only on which modules are in the stack, in which order,
//!   and which are on: changing a value rewrites a uniform, nothing else.
//!
//! A parameter is addressed as `<module id>.<parameter>` (`gravity.acceleration`,
//! `attractor_2.strength`); the id of a module is its kind, with `_2`, `_3`…
//! for the second and third of the same kind. `capacity` is the only field of
//! the emitter itself.

pub mod codegen;
pub mod modules;

pub use modules::*;

use crate::material_graph::core::Value;
#[cfg(feature = "bevy")]
use bevy::prelude::ReflectDefault;
use serde::{Deserialize, Serialize};

/// A particle effect.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bevy", derive(bevy::reflect::Reflect), reflect(Default, Clone, PartialEq))]
#[serde(default)]
pub struct EffectDef {
    /// Particles alive at the same time, at most (size of the GPU buffer).
    pub capacity: u32,
    /// The stack, in order. Each module runs in its stage ([`Stage`]); within a
    /// stage they run in this order.
    pub modules: Vec<Module>,
}

/// Particles alive at most, per emitter.
pub const MAX_CAPACITY: u32 = 1 << 20;

impl Default for EffectDef {
    /// The effect of a new file: a few sparks going up.
    fn default() -> Self {
        Self {
            capacity: 1024,
            modules: vec![
                Module::SpawnRate(SpawnRate { rate: 60.0, ..Default::default() }),
                Module::Lifetime(Lifetime { seconds: [1.0, 2.0], ..Default::default() }),
                Module::Shape(Shape { shape: ShapeKind::Disc, ..Default::default() }),
                Module::Velocity(Velocity::default()),
                Module::ColorOverLife(ColorOverLife::default()),
                Module::SizeOverLife(SizeOverLife::default()),
                Module::Sprite(Sprite::default()),
            ],
        }
    }
}

fn ron_options() -> ron::Options {
    // `Gravity(acceleration: …)` instead of `Gravity((acceleration: …))`.
    ron::Options::default().with_default_extension(ron::extensions::Extensions::UNWRAP_VARIANT_NEWTYPES)
}

impl EffectDef {
    pub fn from_ron(text: &str) -> Result<Self, ron::error::SpannedError> {
        ron_options().from_str(text)
    }

    pub fn to_ron(&self) -> String {
        let config = ron::ser::PrettyConfig::default().struct_names(false);
        ron_options().to_string_pretty(self, config).unwrap_or_default()
    }

    /// The id of every module, in stack order (`gravity`, `gravity_2`…).
    pub fn module_ids(&self) -> Vec<String> {
        let mut seen: Vec<&str> = Vec::new();
        self.modules
            .iter()
            .map(|module| {
                let key = module.info().key;
                seen.push(key);
                match seen.iter().filter(|k| **k == key).count() {
                    1 => key.to_owned(),
                    n => format!("{key}_{n}"),
                }
            })
            .collect()
    }

    /// The index of the module with this id.
    pub fn find(&self, id: &str) -> Option<usize> {
        self.module_ids().iter().position(|m| m.eq_ignore_ascii_case(id))
    }

    /// The modules that are on, in stack order.
    pub fn active(&self) -> impl Iterator<Item = &Module> {
        self.modules.iter().filter(|module| module.enabled())
    }

    /// Splits `module.param` (or `module` alone: its main parameter).
    fn locate(&self, path: &str) -> Option<(usize, &'static Param)> {
        let (id, name) = match path.split_once('.') {
            Some((id, name)) => (id, Some(name)),
            None => (path, None),
        };
        let index = self.find(id)?;
        let info = self.modules[index].info();
        let param = match name {
            Some(name) => info.param(name)?,
            None => info.primary(),
        };
        Some((index, param))
    }

    /// The full name of a parameter (`spawn_rate` becomes `spawn_rate.rate`).
    pub fn resolve(&self, path: &str) -> Option<String> {
        if path == "capacity" {
            return Some(path.to_owned());
        }
        let (index, param) = self.locate(path)?;
        Some(format!("{}.{}", self.module_ids()[index], param.name))
    }

    /// The parameter behind a path, if it exists.
    pub fn param(&self, path: &str) -> Option<&'static Param> {
        self.locate(path).map(|(_, param)| param)
    }

    pub fn get(&self, path: &str) -> Option<Value> {
        if path == "capacity" {
            return Some(Value::Int(self.capacity as i32));
        }
        let (index, param) = self.locate(path)?;
        self.modules[index].slot(param.name).map(Slot::read)
    }

    /// `false` if the parameter does not exist or the value is of another
    /// type. Numbers are kept inside the limits of the parameter.
    pub fn set(&mut self, path: &str, value: &Value) -> bool {
        if path == "capacity" {
            let mut capacity = self.capacity;
            if !capacity.write(value) {
                return false;
            }
            self.capacity = capacity.clamp(1, MAX_CAPACITY);
            return true;
        }
        let Some((index, param)) = self.locate(path) else { return false };
        let value = clamp(value, param);
        self.modules[index].slot_mut(param.name).is_some_and(|slot| slot.write(&value))
    }

    /// Writes numbers coming from a Live signal (`n` components): a number
    /// fills vectors and colours, a choice takes the nearest index.
    pub fn set_numbers(&mut self, path: &str, v: [f32; 4], n: usize) -> Result<(), String> {
        let current = self.get(path).ok_or_else(|| format!("no parameter `{path}`"))?;
        let x = v[0];
        let get = |i: usize| if n > i { v[i] } else { x };
        let value = match current {
            Value::Float(_) => Value::Float(x),
            Value::Int(_) => Value::Int(x.round() as i32),
            Value::Bool(_) => Value::Bool(x > 0.5),
            Value::Vec2(_) => Value::Vec2([get(0), get(1)]),
            Value::Vec3(_) => Value::Vec3([get(0), get(1), get(2)]),
            Value::Vec4(_) => Value::Vec4([get(0), get(1), get(2), get(3)]),
            Value::Color(_) => Value::Color([get(0), get(1), get(2), if n >= 4 { v[3] } else { 1.0 }]),
            Value::Text(_) => Value::Float(x),
            Value::Texture(_) => return Err(format!("`{path}` is a file, not a number")),
            Value::Ramp(_) => return Err(format!("`{path}` is a colour ramp, not a number")),
        };
        if self.set(path, &value) { Ok(()) } else { Err(format!("cannot write `{path}`")) }
    }

    // ----- the stack

    /// Adds a module of a kind (`gravity`) at `index` (the end of its stage
    /// when `None`). Returns its index.
    pub fn add_module(&mut self, key: &str, index: Option<usize>) -> Option<usize> {
        let module = Module::new(ModuleInfo::find(key)?.key)?;
        let stage = module.info().stage;
        let at = match index {
            Some(index) => index.min(self.modules.len()),
            None => self.modules.iter().rposition(|m| m.info().stage <= stage).map_or(0, |i| i + 1),
        };
        self.modules.insert(at, module);
        Some(at)
    }

    pub fn remove_module(&mut self, index: usize) -> Option<Module> {
        (index < self.modules.len()).then(|| self.modules.remove(index))
    }

    /// Moves a module to another place of the stack.
    pub fn move_module(&mut self, from: usize, to: usize) -> bool {
        if from >= self.modules.len() {
            return false;
        }
        let module = self.modules.remove(from);
        self.modules.insert(to.min(self.modules.len()), module);
        true
    }

    /// The modules of a stage, with their index in the stack.
    pub fn stage(&self, stage: Stage) -> impl Iterator<Item = (usize, &Module)> {
        self.modules.iter().enumerate().filter(move |(_, m)| m.info().stage == stage)
    }

    // ----- what the CPU needs

    /// Particles born every second (every Spawn Rate that is on).
    pub fn spawn_rate(&self) -> f32 {
        self.active().filter_map(|m| if let Module::SpawnRate(s) = m { Some(s.rate.max(0.0)) } else { None }).sum()
    }

    /// Every burst that is on: count and interval.
    pub fn bursts(&self) -> Vec<(u32, f32)> {
        self.active().filter_map(|m| if let Module::SpawnBurst(b) = m { Some((b.count, b.interval)) } else { None }).collect()
    }

    /// The longest a particle lives (1 s without a Lifetime module).
    pub fn lifetime(&self) -> [f32; 2] {
        self.active().find_map(|m| if let Module::Lifetime(l) = m { Some(l.seconds) } else { None }).unwrap_or([1.0, 1.0])
    }

    /// The first light that is on.
    pub fn light(&self) -> Option<&Light> {
        self.active().find_map(|m| if let Module::Light(l) = m { Some(l) } else { None })
    }

    /// The modules that draw (Sprite and Ribbon) that are on, in order.
    pub fn renderers(&self) -> impl Iterator<Item = &Module> {
        self.active().filter(|m| m.info().is_renderer())
    }

    /// The first vector field file of a module that is on.
    pub fn vector_field(&self) -> Option<&str> {
        self.active().find_map(|m| if let Module::VectorField(v) = m { Some(v.field.trim()).filter(|f| !f.is_empty()) } else { None })
    }

    /// The first Mesh Surface that is on: its mesh path (may be empty).
    pub fn mesh_surface(&self) -> Option<&str> {
        self.active().find_map(|m| if let Module::MeshSurface(s) = m { Some(s.mesh.trim()) } else { None })
    }

    /// Particles alive in the steady state: how many the buffer must hold.
    pub fn steady_count(&self) -> f32 {
        let lifetime = self.lifetime();
        let lifetime = lifetime[0].max(lifetime[1]).max(0.0);
        let bursts: f32 = self
            .bursts()
            .into_iter()
            .map(|(count, interval)| if interval > 0.0 { count as f32 * (lifetime / interval).ceil().max(1.0) } else { count as f32 })
            .sum();
        self.spawn_rate() * lifetime + bursts
    }

    /// Centre and radius of the space the effect takes, to frame it: the
    /// extreme paths, without turbulence and attractors.
    pub fn bounds(&self) -> ([f32; 3], f32) {
        use glam::Vec3;
        use oxide_axes::UP;
        let shape = self.active().find_map(|m| if let Module::Shape(s) = m { Some(s.clone()) } else { None });
        let velocity = self.active().find_map(|m| if let Module::Velocity(v) = m { Some(v.clone()) } else { None });
        let gravity: Vec3 = self.active().filter_map(|m| if let Module::Gravity(g) = m { Some(Vec3::from(g.acceleration)) } else { None }).sum();
        let drag: f32 = self.active().filter_map(|m| if let Module::Drag(d) = m { Some(d.amount.max(0.0)) } else { None }).sum();
        let size = self.active().find_map(|m| if let Module::SizeOverLife(s) = m { Some(s.start.max(s.end).max(0.0)) } else { None }).unwrap_or(0.1);
        let emitter = match &shape {
            None => 0.0,
            Some(s) if s.shape == ShapeKind::Point => 0.0,
            Some(s) if s.shape == ShapeKind::Box => Vec3::from(s.size).abs().max_element() * 0.5,
            Some(s) => s.radius.max(0.0),
        };
        let (axis, angle, speeds) = match &velocity {
            Some(v) => {
                let outward = v.mode == VelocityMode::Outward;
                let axis = if outward { UP } else { Vec3::from(v.direction).try_normalize().unwrap_or(UP) };
                let angle = if outward { std::f32::consts::PI } else { v.spread.clamp(0.0, 180.0).to_radians() };
                (axis, angle, v.speed)
            }
            None => (UP, 0.0, [0.0, 0.0]),
        };
        let side = axis.any_orthonormal_vector();
        let other = axis.cross(side);
        let mut directions = vec![axis];
        for around in [side, -side, other, -other] {
            directions.push(axis * angle.min(std::f32::consts::FRAC_PI_2).cos() + around * angle.min(std::f32::consts::FRAC_PI_2).sin());
        }
        if angle > std::f32::consts::FRAC_PI_2 {
            directions.push(-axis);
        }
        let margin = emitter + size * 0.5;
        let lifetime = self.lifetime();
        let life = lifetime[0].max(lifetime[1]).clamp(0.01, 30.0);
        let step = life / 48.0;
        let (mut low, mut high) = (Vec3::ZERO, Vec3::ZERO);
        for direction in directions {
            for speed in speeds {
                let (mut position, mut velocity, mut rose) = (Vec3::ZERO, direction * speed, false);
                for _ in 0..48 {
                    velocity = (velocity + gravity * step) * (1.0 - drag * step).max(0.0);
                    position += velocity * step;
                    // What rose and falls back ends under the floor: not framed.
                    rose |= position.z > 0.05;
                    if rose && position.z < 0.0 {
                        break;
                    }
                    (low, high) = (low.min(position), high.max(position));
                }
            }
        }
        let center = (low + high) * 0.5;
        (center.to_array(), (high - low).length() * 0.5 + margin)
    }

    /// Texture and other Content files the effect reads.
    pub fn files(&self) -> Vec<(AssetHint, String)> {
        let mut files = Vec::new();
        for module in &self.modules {
            for param in module.info().params {
                if let Widget::Asset(hint) = param.widget
                    && let Some(Value::Texture(path)) = module.slot(param.name).map(Slot::read)
                    && !path.trim().is_empty()
                {
                    files.push((hint, path.trim().replace('\\', "/")));
                }
            }
        }
        files
    }
}

/// Keeps a number inside the limits of its parameter.
fn clamp(value: &Value, param: &Param) -> Value {
    let one = |x: f32| {
        if !x.is_finite() {
            // Refused by the slot (a clamp would turn NaN into the minimum).
            return x;
        }
        let x = param.min.map_or(x, |min| x.max(min));
        param.max.map_or(x, |max| x.min(max))
    };
    match value {
        Value::Float(x) => Value::Float(one(*x)),
        Value::Int(i) => Value::Int(one(*i as f32).round() as i32),
        Value::Vec2(v) => Value::Vec2(v.map(one)),
        Value::Vec3(v) => Value::Vec3(v.map(one)),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests;
