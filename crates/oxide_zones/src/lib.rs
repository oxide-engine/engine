//! Zones: shapes with a weight that change values of the level by place
//! (`docs/zones.md`).
//!
//! A zone is an entity with a [`Zone`] (strength and overrides) and a shape
//! ([`ZoneSphere`], or [`ZoneRegion`] with the [`Spline`] that outlines it). At a position the shape gives a weight between 0 and 1;
//! the overrides of every zone are blended by weight into a **target**: any
//! reflected value with a name, such as the `RenderSettings` of a camera.
//!
//! A zone never writes into a saved component. Who owns a target takes a copy
//! of its level values and asks [`Zones::resolve`] to blend the overrides into
//! the copy, at the position that matters: the camera for what is drawn, any
//! other point for what belongs to a place.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::reflect::enums::{DynamicEnum, DynamicVariant};
use bevy::reflect::{ReflectMut, ReflectPath};
pub use oxide_spline as spline;
pub use oxide_spline::{Spline, SplinePoint, Tangent};

/// Registers the zone types.
pub struct ZonesPlugin;

impl Plugin for ZonesPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<oxide_spline::SplinePlugin>() {
            app.add_plugins(oxide_spline::SplinePlugin);
        }
        app.register_type::<Zone>().register_type::<ZoneSphere>().register_type::<ZoneRegion>().register_type::<Gradient>().register_type::<ZoneOverride>().register_type::<ZoneValue>();
    }
}

/// What a zone changes, and how much of it.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct Zone {
    /// Multiplies the weight of the shape (0–1): fades the whole zone in and
    /// out, for gameplay.
    pub strength: f32,
    /// The values the zone wants. Only these fields change.
    pub overrides: Vec<ZoneOverride>,
}

impl Default for Zone {
    fn default() -> Self {
        Self { strength: 1.0, overrides: Vec::new() }
    }
}

/// One field of a target and the value a zone wants there.
#[derive(Reflect, Clone, Debug, PartialEq, Default)]
#[reflect(Default)]
pub struct ZoneOverride {
    /// The target and the path of the field in it, as
    /// `RenderSettings.height_fog.density`.
    pub field: String,
    pub value: ZoneValue,
}

impl ZoneOverride {
    pub fn new(field: impl Into<String>, value: ZoneValue) -> Self {
        Self { field: field.into(), value }
    }
}

/// The value of an override. Numbers, vectors and colours fade with the
/// weight; switches and choices change when the weight crosses one half.
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default)]
pub enum ZoneValue {
    Number(f32),
    Vector(Vec3),
    Color(Color),
    Switch(bool),
    /// The name of a variant of an enum field.
    Choice(String),
}

impl Default for ZoneValue {
    fn default() -> Self {
        Self::Number(0.0)
    }
}

/// A weight along a line from 0 (the centre of a sphere) to 1 (its edge):
/// `center` at the start, `edge` at the end, a straight line in between; with
/// `middle` a third stop bends it, as in a colour gradient.
#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Default)]
pub struct Gradient {
    /// The weight at the centre.
    pub center: f32,
    /// The weight at the edge. Beyond the edge the weight is always 0.
    pub edge: f32,
    /// Use the stop in the middle.
    pub middle: bool,
    /// Where the middle stop is, from 0 (the centre) to 1 (the edge).
    pub middle_position: f32,
    /// The weight at the middle stop.
    pub middle_value: f32,
}

impl Default for Gradient {
    fn default() -> Self {
        Self { center: 1.0, edge: 0.0, middle: false, middle_position: 0.5, middle_value: 0.5 }
    }
}

impl Gradient {
    /// The weight at `t`, from 0 (the centre) to 1 (the edge), between 0 and 1.
    pub fn at(&self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let weight = if self.middle {
            let position = self.middle_position.clamp(0.0, 1.0);
            if t <= position {
                if position <= 0.0 { self.middle_value } else { lerp(self.center, self.middle_value, t / position) }
            } else {
                lerp(self.middle_value, self.edge, (t - position) / (1.0 - position))
            }
        } else {
            lerp(self.center, self.edge, t)
        };
        weight.clamp(0.0, 1.0)
    }
}

/// A zone shaped as a sphere around the entity. A scale that is not uniform
/// makes it an ellipsoid.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(Zone, Transform)]
pub struct ZoneSphere {
    /// In metres, before the scale of the entity.
    pub radius: f32,
    /// The weight from the centre to the radius.
    pub falloff: Gradient,
}

impl Default for ZoneSphere {
    fn default() -> Self {
        Self { radius: 10.0, falloff: Gradient::default() }
    }
}

impl ZoneSphere {
    /// The weight at a position in the space of the zone.
    pub fn weight(&self, local: Vec3) -> f32 {
        let radius = self.radius.max(1e-4);
        let t = local.length() / radius;
        if t > 1.0 { 0.0 } else { self.falloff.at(t) }
    }
}

/// A zone shaped as a region of the ground: the inside of the closed
/// [`Spline`] of the entity, seen from above, at any height unless
/// `limit_height` is on.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(Zone, Spline)]
pub struct ZoneRegion {
    /// The width of the transition, in metres, measured inwards from the outline.
    pub fade: f32,
    /// The weight across the transition: `center` is the inside of the region,
    /// beyond the fade; `edge` is the outline.
    pub falloff: Gradient,
    /// Stop the region below and above its outline.
    pub limit_height: bool,
    /// With `limit_height`: how far the region goes under its lowest point, in metres.
    pub below: f32,
    /// With `limit_height`: how far the region goes over its highest point, in metres.
    pub above: f32,
    /// With `limit_height`: the width of the transition at the bottom and at
    /// the top, in metres, measured inwards.
    pub height_fade: f32,
}

impl Default for ZoneRegion {
    fn default() -> Self {
        Self { fade: 5.0, falloff: Gradient::default(), limit_height: false, below: 10.0, above: 50.0, height_fade: 5.0 }
    }
}

/// How many straight pieces stand for each segment of an outline.
pub const OUTLINE_STEPS: usize = 12;

/// The outline of a region in the world, as straight pieces.
pub fn region_outline(spline: &Spline, transform: &GlobalTransform) -> Vec<Vec3> {
    spline.polyline(OUTLINE_STEPS).into_iter().map(|point| transform.transform_point(point)).collect()
}

impl ZoneRegion {
    /// The weight at a position of the world, for an outline in the world
    /// ([`region_outline`]).
    pub fn weight(&self, outline: &[Vec3], position: Vec3) -> f32 {
        if outline.len() < 3 {
            return 0.0;
        }
        let ground: Vec<Vec2> = outline.iter().map(|point| point.truncate()).collect();
        if !oxide_spline::inside(&ground, position.truncate()) {
            return 0.0;
        }
        let inwards = oxide_spline::distance_to_outline(&ground, position.truncate());
        let t = if self.fade > 0.0 { 1.0 - (inwards / self.fade).min(1.0) } else { 0.0 };
        let mut weight = self.falloff.at(t);
        if self.limit_height {
            let lowest = outline.iter().map(|point| point.z).fold(f32::INFINITY, f32::min) - self.below.max(0.0);
            let highest = outline.iter().map(|point| point.z).fold(f32::NEG_INFINITY, f32::max) + self.above.max(0.0);
            let inwards = (position.z - lowest).min(highest - position.z);
            if inwards < 0.0 {
                return 0.0;
            }
            if self.height_fade > 0.0 {
                weight *= (inwards / self.height_fade).clamp(0.0, 1.0);
            }
        }
        weight
    }
}

/// The zones of the level, to ask what they do at a position.
#[derive(SystemParam)]
pub struct Zones<'w, 's> {
    zones: Query<'w, 's, (Entity, &'static Zone, &'static GlobalTransform, Option<&'static ZoneSphere>, Option<&'static ZoneRegion>, Option<&'static Spline>)>,
}

impl Zones<'_, '_> {
    /// No zone in the level: nothing to resolve.
    pub fn is_empty(&self) -> bool {
        self.zones.is_empty()
    }

    /// The zones that count at `position`, with their weight (shape ×
    /// strength), in entity order.
    pub fn weights(&self, position: Vec3) -> Vec<(Entity, f32)> {
        let mut weights: Vec<(Entity, f32)> = self.active(position).map(|(entity, _, weight)| (entity, weight)).collect();
        weights.sort_by_key(|(entity, _)| *entity);
        weights
    }

    fn active(&self, position: Vec3) -> impl Iterator<Item = (Entity, &Zone, f32)> {
        self.zones.iter().filter_map(move |(entity, zone, transform, sphere, region, spline)| {
            let shape = match (sphere, region, spline) {
                (Some(sphere), ..) => sphere.weight(transform.affine().inverse().transform_point3(position)),
                (None, Some(region), Some(spline)) => region.weight(&region_outline(spline, transform), position),
                _ => return None,
            };
            let weight = shape * zone.strength.clamp(0.0, 1.0);
            (weight > 0.0 && weight.is_finite()).then_some((entity, zone, weight))
        })
    }

    /// Blends into `target` the overrides the zones have for it at `position`.
    /// `name` is how overrides call the target (`RenderSettings`). Returns
    /// whether anything was written.
    pub fn resolve(&self, name: &str, target: &mut dyn PartialReflect, position: Vec3) -> bool {
        self.resolve_with(name, target, position, |_| None)
    }

    /// As [`Self::resolve`], for targets with overrides that stand for several
    /// fields (a weather preset): `expand` gets each override of the target
    /// and may give the overrides it stands for, with paths inside the target.
    pub fn resolve_with(
        &self,
        name: &str,
        target: &mut dyn PartialReflect,
        position: Vec3,
        expand: impl Fn(&ZoneOverride) -> Option<Vec<ZoneOverride>>,
    ) -> bool {
        let mut zones: Vec<(Entity, &Zone, f32)> = self.active(position).collect();
        if zones.is_empty() {
            return false;
        }
        // The same order on every frame and on every machine.
        zones.sort_by_key(|(entity, ..)| *entity);
        let mut fields: Vec<(String, Vec<(f32, ZoneValue)>)> = Vec::new();
        for (_, zone, weight) in zones {
            // What this zone wants, one value per field: first what its
            // presets stand for, then the fields it sets itself, which win.
            let mut own: Vec<(&str, ZoneValue)> = Vec::new();
            let mut direct: Vec<(&str, &ZoneValue)> = Vec::new();
            let mut expanded: Vec<ZoneOverride> = Vec::new();
            for o in &zone.overrides {
                let Some(path) = path_in(name, &o.field) else { continue };
                match expand(o) {
                    Some(stands_for) => expanded.extend(stands_for),
                    None => direct.push((path, &o.value)),
                }
            }
            let expanded = expanded.iter().filter_map(|o| Some((path_in(name, &o.field)?, &o.value)));
            for (path, value) in expanded.chain(direct) {
                match own.iter_mut().find(|(field, _)| *field == path) {
                    Some(seen) => seen.1 = value.clone(),
                    None => own.push((path, value.clone())),
                }
            }
            for (path, value) in own {
                match fields.iter_mut().find(|(field, _)| field == path) {
                    Some((_, wanted)) => wanted.push((weight, value)),
                    None => fields.push((path.to_owned(), vec![(weight, value)])),
                }
            }
        }
        let mut written = false;
        for (path, wanted) in &fields {
            let Ok(field) = path.as_str().reflect_element_mut(&mut *target) else { continue };
            written |= blend(field, wanted);
        }
        written
    }
}

/// The path of a field inside the target `name`: `height_fog.density` for
/// `RenderSettings.height_fog.density`. `None` for another target.
pub fn path_in<'a>(name: &str, field: &'a str) -> Option<&'a str> {
    field.strip_prefix(name)?.strip_prefix('.').filter(|path| !path.is_empty())
}

/// The blend of a base value with what the zones want, by weight: with a
/// total weight up to 1 the rest is the base; beyond 1 the base is gone and
/// the zones share by weight.
pub fn blend_numbers<const N: usize>(base: [f32; N], wanted: &[(f32, [f32; N])]) -> [f32; N] {
    let total: f32 = wanted.iter().map(|(weight, _)| weight).sum();
    let mut out = [0.0; N];
    for (weight, value) in wanted {
        for i in 0..N {
            out[i] += weight * value[i];
        }
    }
    for i in 0..N {
        out[i] = if total <= 1.0 { base[i] * (1.0 - total) + out[i] } else { out[i] / total };
    }
    out
}

/// What cannot fade: the zone with the most weight decides, once the zones
/// together weigh at least one half.
fn switched<'a>(wanted: &'a [(f32, ZoneValue)]) -> Option<&'a ZoneValue> {
    let total: f32 = wanted.iter().map(|(weight, _)| weight).sum();
    if total < 0.5 {
        return None;
    }
    wanted.iter().max_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, value)| value)
}

fn number(value: &ZoneValue) -> Option<f32> {
    match value {
        ZoneValue::Number(x) => Some(*x),
        ZoneValue::Switch(on) => Some(f32::from(u8::from(*on))),
        _ => None,
    }
}

fn vector(value: &ZoneValue) -> Option<[f32; 4]> {
    match value {
        ZoneValue::Number(x) => Some([*x; 4]),
        ZoneValue::Vector(v) => Some([v.x, v.y, v.z, 0.0]),
        _ => None,
    }
}

/// Colours blend in linear space.
fn color(value: &ZoneValue) -> Option<[f32; 4]> {
    match value {
        ZoneValue::Color(color) => Some(color.to_linear().to_f32_array()),
        ZoneValue::Vector(v) => Some([v.x, v.y, v.z, 1.0]),
        ZoneValue::Number(x) => Some([*x, *x, *x, 1.0]),
        _ => None,
    }
}

fn numbers<const N: usize>(wanted: &[(f32, ZoneValue)], read: impl Fn(&ZoneValue) -> Option<[f32; N]>) -> Vec<(f32, [f32; N])> {
    wanted.iter().filter_map(|(weight, value)| Some((*weight, read(value)?))).collect()
}

/// Writes into a field the blend of its value with what the zones want.
/// Returns whether the field changed.
/// A field of a target that a zone can override, with the value it has now.
#[derive(Clone, Debug, PartialEq)]
pub struct Overridable {
    /// As [`ZoneOverride::field`]: `RenderSettings.height_fog.density`.
    pub field: String,
    pub value: ZoneValue,
    /// For a [`ZoneValue::Choice`]: the names it can take.
    pub options: Vec<String>,
}

/// Every field of `target` a zone can override (what [`Zones::resolve`]
/// blends), in the order of the type. Lists, optional values and choices
/// that carry data are left out.
pub fn overridable(name: &str, target: &dyn PartialReflect) -> Vec<Overridable> {
    let mut found = Vec::new();
    collect_overridable(name.to_owned(), target, &mut found);
    found
}

fn collect_overridable(path: String, value: &dyn PartialReflect, found: &mut Vec<Overridable>) {
    use bevy::reflect::enums::VariantInfo;
    use bevy::reflect::{ReflectRef, TypeInfo};
    let leaf = if let Some(v) = value.try_downcast_ref::<f32>() {
        Some(ZoneValue::Number(*v))
    } else if let Some(v) = value.try_downcast_ref::<f64>() {
        Some(ZoneValue::Number(*v as f32))
    } else if let Some(v) = value.try_downcast_ref::<u32>() {
        Some(ZoneValue::Number(*v as f32))
    } else if let Some(v) = value.try_downcast_ref::<i32>() {
        Some(ZoneValue::Number(*v as f32))
    } else if let Some(v) = value.try_downcast_ref::<usize>() {
        Some(ZoneValue::Number(*v as f32))
    } else if let Some(v) = value.try_downcast_ref::<Vec2>() {
        Some(ZoneValue::Vector(v.extend(0.0)))
    } else if let Some(v) = value.try_downcast_ref::<Vec3>() {
        Some(ZoneValue::Vector(*v))
    } else if let Some(v) = value.try_downcast_ref::<Color>() {
        Some(ZoneValue::Color(*v))
    } else if let Some(v) = value.try_downcast_ref::<LinearRgba>() {
        Some(ZoneValue::Color(Color::LinearRgba(*v)))
    } else {
        value.try_downcast_ref::<bool>().map(|v| ZoneValue::Switch(*v))
    };
    if let Some(value) = leaf {
        found.push(Overridable { field: path, value, options: Vec::new() });
        return;
    }
    match value.reflect_ref() {
        ReflectRef::Struct(fields) => {
            for (name, field) in fields.iter_fields() {
                collect_overridable(format!("{path}.{name}"), field, found);
            }
        }
        ReflectRef::TupleStruct(fields) => {
            for (index, field) in fields.iter_fields().enumerate() {
                collect_overridable(format!("{path}.{index}"), field, found);
            }
        }
        ReflectRef::Enum(current) => {
            // A choice among names: every variant is a plain name.
            let Some(TypeInfo::Enum(info)) = value.get_represented_type_info() else { return };
            if info.iter().all(|variant| matches!(variant, VariantInfo::Unit(_))) {
                let options = info.iter().map(|variant| variant.name().to_owned()).collect();
                found.push(Overridable { field: path, value: ZoneValue::Choice(current.variant_name().to_owned()), options });
            }
        }
        _ => {}
    }
}

fn blend(field: &mut dyn PartialReflect, wanted: &[(f32, ZoneValue)]) -> bool {
    let scalars = numbers(wanted, |value| number(value).map(|x| [x]));
    let one = |base: f32| blend_numbers([base], &scalars)[0];
    macro_rules! set {
        ($field:expr, $value:expr) => {{
            let value = $value;
            if *$field != value {
                *$field = value;
                true
            } else {
                false
            }
        }};
    }
    if let Some(v) = field.try_downcast_mut::<f32>() {
        return !scalars.is_empty() && set!(v, one(*v));
    }
    if let Some(v) = field.try_downcast_mut::<f64>() {
        return !scalars.is_empty() && set!(v, f64::from(one(*v as f32)));
    }
    if let Some(v) = field.try_downcast_mut::<u32>() {
        return !scalars.is_empty() && set!(v, one(*v as f32).round().max(0.0) as u32);
    }
    if let Some(v) = field.try_downcast_mut::<i32>() {
        return !scalars.is_empty() && set!(v, one(*v as f32).round() as i32);
    }
    if let Some(v) = field.try_downcast_mut::<usize>() {
        return !scalars.is_empty() && set!(v, one(*v as f32).round().max(0.0) as usize);
    }
    if let Some(v) = field.try_downcast_mut::<Vec2>() {
        let wanted = numbers(wanted, vector);
        return !wanted.is_empty() && set!(v, Vec4::from_array(blend_numbers([v.x, v.y, 0.0, 0.0], &wanted)).truncate().truncate());
    }
    if let Some(v) = field.try_downcast_mut::<Vec3>() {
        let wanted = numbers(wanted, vector);
        return !wanted.is_empty() && set!(v, Vec4::from_array(blend_numbers([v.x, v.y, v.z, 0.0], &wanted)).truncate());
    }
    if let Some(v) = field.try_downcast_mut::<Color>() {
        let wanted = numbers(wanted, color);
        if wanted.is_empty() {
            return false;
        }
        let [r, g, b, a] = blend_numbers(v.to_linear().to_f32_array(), &wanted);
        // The colour keeps the space it was written in.
        let blended = LinearRgba::new(r, g, b, a);
        let value = match *v {
            Color::Srgba(_) => Color::Srgba(blended.into()),
            _ => Color::LinearRgba(blended),
        };
        return set!(v, value);
    }
    if let Some(v) = field.try_downcast_mut::<LinearRgba>() {
        let wanted = numbers(wanted, color);
        return !wanted.is_empty() && set!(v, LinearRgba::from_f32_array(blend_numbers(v.to_f32_array(), &wanted)));
    }
    if let Some(v) = field.try_downcast_mut::<bool>() {
        return match switched(wanted).and_then(number) {
            Some(x) => set!(v, x > 0.5),
            None => false,
        };
    }
    if let ReflectMut::Enum(current) = field.reflect_mut() {
        let Some(ZoneValue::Choice(name)) = switched(wanted) else { return false };
        if current.variant_name() == name {
            return false;
        }
        return field.try_apply(&DynamicEnum::new(name.clone(), DynamicVariant::Unit)).is_ok();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::SystemState;

    #[derive(Reflect, Clone, Debug, PartialEq, Default)]
    enum Mode {
        #[default]
        Calm,
        Storm,
    }

    #[derive(Reflect, Clone, Debug, PartialEq)]
    struct Fog {
        density: f32,
        color: Color,
        steps: u32,
    }

    #[derive(Reflect, Clone, Debug, PartialEq)]
    struct Settings {
        fog: Fog,
        wind: Vec3,
        enabled: bool,
        mode: Mode,
    }

    fn settings() -> Settings {
        Settings { fog: Fog { density: 0.01, color: Color::linear_rgb(0.0, 0.0, 0.0), steps: 8 }, wind: Vec3::ZERO, enabled: false, mode: Mode::Calm }
    }

    #[test]
    fn the_fields_a_zone_can_override_are_the_ones_it_blends() {
        let list = overridable("Settings", &settings());
        let names: Vec<&str> = list.iter().map(|o| o.field.as_str()).collect();
        assert_eq!(names, ["Settings.fog.density", "Settings.fog.color", "Settings.fog.steps", "Settings.wind", "Settings.enabled", "Settings.mode"]);
        assert_eq!(list[0].value, ZoneValue::Number(0.01));
        assert_eq!(list[4].value, ZoneValue::Switch(false));
        assert_eq!((list[5].value.clone(), list[5].options.clone()), (ZoneValue::Choice("Calm".into()), vec!["Calm".to_owned(), "Storm".to_owned()]));
        // Each of them is a path `resolve` finds.
        for o in &list {
            let path = path_in("Settings", &o.field).unwrap();
            assert!(path.reflect_element(settings().as_partial_reflect()).is_ok(), "{path}");
        }
    }

    fn sphere(world: &mut World, at: Vec3, radius: f32, overrides: Vec<ZoneOverride>) -> Entity {
        let transform = Transform::from_translation(at);
        world.spawn((ZoneSphere { radius, ..default() }, Zone { strength: 1.0, overrides }, transform, GlobalTransform::from(transform))).id()
    }

    fn resolve(world: &mut World, position: Vec3) -> Settings {
        let mut state: SystemState<Zones> = SystemState::new(world);
        let zones = state.get(world).unwrap();
        let mut s = settings();
        zones.resolve("Settings", &mut s, position);
        s
    }

    fn density(x: f32) -> ZoneOverride {
        ZoneOverride::new("Settings.fog.density", ZoneValue::Number(x))
    }

    #[test]
    fn a_gradient_is_a_lerp_with_an_optional_stop() {
        let g = Gradient::default();
        assert_eq!((g.at(0.0), g.at(0.5), g.at(1.0)), (1.0, 0.5, 0.0));
        let ring = Gradient { center: 0.0, edge: 1.0, ..default() };
        assert_eq!((ring.at(0.0), ring.at(0.25), ring.at(1.0)), (0.0, 0.25, 1.0));
        // The stop near the edge keeps the zone full for longer.
        let late = Gradient { middle: true, middle_position: 0.8, middle_value: 1.0, ..default() };
        assert_eq!((late.at(0.0), late.at(0.4), late.at(0.8)), (1.0, 1.0, 1.0));
        assert!((late.at(0.9) - 0.5).abs() < 1e-6);
        assert_eq!(late.at(1.0), 0.0);
        // A stop at the centre or at the edge does not divide by zero.
        let at_center = Gradient { middle: true, middle_position: 0.0, middle_value: 0.3, ..default() };
        assert!((at_center.at(0.0) - 0.3).abs() < 1e-6 && at_center.at(1.0) == 0.0);
        let at_edge = Gradient { middle: true, middle_position: 1.0, middle_value: 0.3, ..default() };
        assert!((at_edge.at(1.0) - 0.3).abs() < 1e-6 && at_edge.at(0.0) == 1.0);
        // Values outside 0–1 are clamped.
        assert_eq!(Gradient { center: 3.0, ..default() }.at(0.0), 1.0);
    }

    #[test]
    fn a_sphere_ends_at_its_radius() {
        let s = ZoneSphere { radius: 10.0, falloff: Gradient { center: 1.0, edge: 1.0, ..default() } };
        assert_eq!(s.weight(Vec3::new(9.99, 0.0, 0.0)), 1.0);
        assert_eq!(s.weight(Vec3::new(10.01, 0.0, 0.0)), 0.0);
        assert_eq!(ZoneSphere::default().weight(Vec3::new(0.0, 5.0, 0.0)), 0.5);
    }

    #[test]
    fn blending_is_by_weight() {
        // One zone: the rest is the base.
        assert_eq!(blend_numbers([10.0], &[(0.25, [20.0])]), [12.5]);
        assert_eq!(blend_numbers([10.0], &[(1.0, [20.0])]), [20.0]);
        // Two zones under a total of 1.
        assert_eq!(blend_numbers([10.0], &[(0.25, [20.0]), (0.25, [40.0])]), [20.0]);
        // Over 1: the base is gone, two full zones give their mean.
        assert_eq!(blend_numbers([10.0], &[(1.0, [20.0]), (1.0, [40.0])]), [30.0]);
        assert_eq!(blend_numbers([10.0], &[(1.0, [20.0]), (0.5, [50.0])]), [30.0]);
        assert_eq!(blend_numbers([10.0], &[]), [10.0]);
    }

    #[test]
    fn a_zone_changes_only_its_fields_and_fades_with_distance() {
        let mut world = World::new();
        sphere(&mut world, Vec3::new(100.0, 0.0, 0.0), 10.0, vec![density(0.05), ZoneOverride::new("Other.fog.density", ZoneValue::Number(9.0))]);
        assert_eq!(resolve(&mut world, Vec3::ZERO), settings(), "outside the zone nothing changes");
        let center = resolve(&mut world, Vec3::new(100.0, 0.0, 0.0));
        assert_eq!(center.fog.density, 0.05);
        assert_eq!(Settings { fog: Fog { density: 0.01, ..center.fog.clone() }, ..center }, settings(), "only the density changed");
        let half = resolve(&mut world, Vec3::new(100.0, 5.0, 0.0));
        assert!((half.fog.density - 0.03).abs() < 1e-6, "{}", half.fog.density);
    }

    #[test]
    fn overlapping_zones_share_by_weight() {
        let mut world = World::new();
        let full = Gradient { center: 1.0, edge: 1.0, ..default() };
        for wanted in [0.03, 0.07] {
            let zone = sphere(&mut world, Vec3::ZERO, 10.0, vec![density(wanted)]);
            world.get_mut::<ZoneSphere>(zone).unwrap().falloff = full;
        }
        assert!((resolve(&mut world, Vec3::ZERO).fog.density - 0.05).abs() < 1e-6);
    }

    #[test]
    fn strength_fades_a_zone_and_scale_stretches_it() {
        let mut world = World::new();
        let zone = sphere(&mut world, Vec3::ZERO, 10.0, vec![density(0.05)]);
        world.get_mut::<Zone>(zone).unwrap().strength = 0.5;
        assert!((resolve(&mut world, Vec3::ZERO).fog.density - 0.03).abs() < 1e-6);
        world.get_mut::<Zone>(zone).unwrap().strength = 0.0;
        assert_eq!(resolve(&mut world, Vec3::ZERO), settings());
        world.get_mut::<Zone>(zone).unwrap().strength = 1.0;
        // Twice as long along X: 15 m away is inside along X, outside along Y.
        *world.get_mut::<GlobalTransform>(zone).unwrap() = GlobalTransform::from(Transform::from_scale(Vec3::new(2.0, 1.0, 1.0)));
        assert!(resolve(&mut world, Vec3::new(15.0, 0.0, 0.0)).fog.density > 0.01);
        assert_eq!(resolve(&mut world, Vec3::new(0.0, 15.0, 0.0)), settings());
    }

    #[test]
    fn every_kind_of_field_takes_its_value() {
        let mut world = World::new();
        sphere(
            &mut world,
            Vec3::ZERO,
            10.0,
            vec![
                ZoneOverride::new("Settings.fog.color", ZoneValue::Color(Color::linear_rgb(1.0, 0.5, 0.0))),
                ZoneOverride::new("Settings.fog.steps", ZoneValue::Number(16.0)),
                ZoneOverride::new("Settings.wind", ZoneValue::Vector(Vec3::new(4.0, 0.0, 2.0))),
                ZoneOverride::new("Settings.enabled", ZoneValue::Switch(true)),
                ZoneOverride::new("Settings.mode", ZoneValue::Choice("Storm".into())),
                ZoneOverride::new("Settings.no_such_field", ZoneValue::Number(1.0)),
            ],
        );
        let s = resolve(&mut world, Vec3::new(2.5, 0.0, 0.0));
        assert_eq!(s.fog.color.to_linear().to_f32_array(), [0.75, 0.375, 0.0, 1.0]);
        assert_eq!(s.fog.steps, 14);
        assert_eq!(s.wind, Vec3::new(3.0, 0.0, 1.5));
        assert!(s.enabled && s.mode == Mode::Storm, "above one half they switch");
        let far = resolve(&mut world, Vec3::new(7.5, 0.0, 0.0));
        assert!(!far.enabled && far.mode == Mode::Calm, "below one half they do not");
        assert_eq!(far.wind, Vec3::new(1.0, 0.0, 0.5));
    }

    #[test]
    fn an_override_can_stand_for_several_fields() {
        let mut world = World::new();
        sphere(
            &mut world,
            Vec3::ZERO,
            10.0,
            vec![ZoneOverride::new("Settings.preset", ZoneValue::Choice("storm".into())), ZoneOverride::new("Settings.fog.steps", ZoneValue::Number(32.0))],
        );
        let mut state: SystemState<Zones> = SystemState::new(&mut world);
        let zones = state.get(&world).unwrap();
        let mut s = settings();
        let written = zones.resolve_with("Settings", &mut s, Vec3::ZERO, |o| {
            (o.field == "Settings.preset").then(|| vec![density(0.2), ZoneOverride::new("Settings.fog.steps", ZoneValue::Number(64.0))])
        });
        assert!(written);
        assert_eq!(s.fog.density, 0.2, "the preset fades as numbers");
        assert_eq!(s.fog.steps, 32, "a field set next to the preset wins over it");
    }

    fn square(size: f32) -> Spline {
        let mut spline = Spline::outline([Vec3::ZERO, Vec3::new(size, 0.0, 0.0), Vec3::new(size, size, 0.0), Vec3::new(0.0, size, 0.0)]);
        for point in &mut spline.points {
            point.mode = Tangent::Linear;
        }
        spline
    }

    #[test]
    fn a_region_fades_inwards_from_its_outline() {
        let outline = region_outline(&square(100.0), &GlobalTransform::IDENTITY);
        let region = ZoneRegion { fade: 10.0, ..default() };
        assert_eq!(region.weight(&outline, Vec3::new(50.0, 50.0, 0.0)), 1.0);
        assert_eq!(region.weight(&outline, Vec3::new(50.0, 50.0, 9000.0)), 1.0, "a column of any height");
        assert!((region.weight(&outline, Vec3::new(5.0, 50.0, 0.0)) - 0.5).abs() < 1e-5);
        assert!(region.weight(&outline, Vec3::new(0.01, 50.0, 0.0)) < 0.01);
        assert_eq!(region.weight(&outline, Vec3::new(-1.0, 50.0, 0.0)), 0.0);
        // No fade: full up to the outline.
        let sharp = ZoneRegion { fade: 0.0, ..default() };
        assert_eq!(sharp.weight(&outline, Vec3::new(0.5, 50.0, 0.0)), 1.0);
        // The same stop in the middle as the sphere.
        let late = ZoneRegion { fade: 10.0, falloff: Gradient { middle: true, middle_position: 0.8, middle_value: 1.0, ..default() }, ..default() };
        assert_eq!(late.weight(&outline, Vec3::new(5.0, 50.0, 0.0)), 1.0);
        assert_eq!(region.weight(&outline[..2], Vec3::ZERO), 0.0, "two points outline nothing");
    }

    #[test]
    fn a_region_can_stop_below_and_above() {
        let outline = region_outline(&square(100.0), &GlobalTransform::from(Transform::from_xyz(0.0, 0.0, 20.0)));
        let region = ZoneRegion { fade: 0.0, limit_height: true, below: 10.0, above: 30.0, height_fade: 5.0, ..default() };
        let at = |z: f32| region.weight(&outline, Vec3::new(50.0, 50.0, z));
        assert_eq!((at(9.0), at(51.0)), (0.0, 0.0));
        assert_eq!((at(20.0), at(40.0)), (1.0, 1.0));
        assert!((at(12.5) - 0.5).abs() < 1e-5 && (at(47.5) - 0.5).abs() < 1e-5);
    }

    #[test]
    fn a_region_zone_follows_its_entity() {
        let mut world = World::new();
        let transform = Transform::from_xyz(1000.0, 0.0, 0.0);
        world.spawn((
            ZoneRegion { fade: 10.0, ..default() },
            square(100.0),
            Zone { strength: 1.0, overrides: vec![density(0.05)] },
            transform,
            GlobalTransform::from(transform),
        ));
        assert_eq!(resolve(&mut world, Vec3::new(50.0, 50.0, 0.0)), settings());
        assert_eq!(resolve(&mut world, Vec3::new(1050.0, 50.0, 0.0)).fog.density, 0.05);
        assert!((resolve(&mut world, Vec3::new(1005.0, 50.0, 0.0)).fog.density - 0.03).abs() < 1e-6);
    }

    #[test]
    fn weights_list_the_zones_at_a_position() {
        let mut world = World::new();
        let near = sphere(&mut world, Vec3::ZERO, 10.0, vec![]);
        sphere(&mut world, Vec3::new(500.0, 0.0, 0.0), 10.0, vec![]);
        let mut state: SystemState<Zones> = SystemState::new(&mut world);
        let zones = state.get(&world).unwrap();
        assert_eq!(zones.weights(Vec3::new(0.0, 0.0, 2.5)), vec![(near, 0.75)]);
        assert!(!zones.is_empty());
    }
}
