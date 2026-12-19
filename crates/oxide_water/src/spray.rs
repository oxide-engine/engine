//! Spray (`docs/water.md`, *Bodies in the flow*): the white water a floating
//! body throws up where it cuts through the surface fast, and the splash of
//! one that drops in.
//!
//! [`crate::wakes::gather_wakes`] already measures every floating body
//! against the water it moves through; it leaves here the bow of each one
//! (the front of the body at the waterline, where it heads and how fast it
//! moves through the water). Two particle emitters per body follow its bow,
//! one on each side: droplets born across that half of the bow, thrown up and
//! outwards as the bow parts the water, that fall back and die where they
//! meet the water again (the water writes
//! depth, so the collision with what the camera sees finds it). The rate grows
//! with the speed above [`SPRAY_SPEED`] and with the width, so a dinghy at
//! walking pace leaves none and a speedboat a sheet.
//!
//! Falls in Flow domains spray too: where the water drops over a lip (a weir,
//! a step, a waterfall, [`oxide_water_core::flow::FlowState::falls`]) the
//! foot of the fall throws up white water and mist, as much as the power of
//! the fall (flow × drop). The falls of a domain are gathered on a grid of
//! [`FALL_BIN`] metres and the strongest [`MAX_FALLS`] get an emitter.
//!
//! The emitters are the engine's, like the water's drawings: not saved, not
//! listed. One whose body has been gone or still for [`IDLE_SECONDS`] is
//! removed, after its last droplets have fallen.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use oxide_remote::EditorOnly;
use oxide_render::effect_model::{
    Collision, ColorOverLife, Drag, EffectDef, Gravity, LinearColor, Lifetime, Module, ParticleBlend, ParticleLighting,
    Shape, ShapeKind, SizeOverLife, SpawnRate, Sprite, Velocity, Wind,
};
use oxide_water_core::flow::FlowState;

use crate::flow::FlowRuntime;
use oxide_render::scalability::RenderScalability;
use oxide_render::vfx::{ParticleEffect, ParticleOverrides};

/// Speed through the water (m/s) below which a body throws no spray.
pub const SPRAY_SPEED: f32 = 1.5;
/// Droplets per second, per metre of bow width and per m/s above [`SPRAY_SPEED`].
pub const SPRAY_RATE: f32 = 130.0;
/// Most droplets per second from one body.
pub const MAX_SPRAY_RATE: f32 = 900.0;
/// Seconds an emitter waits without spray before it goes (its droplets fall).
pub const IDLE_SECONDS: f32 = 3.0;

/// The bow of a floating body, measured by [`crate::wakes::gather_wakes`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bow {
    pub body: Entity,
    /// The front of the body at the waterline, world.
    pub point: Vec3,
    /// Where the body heads, horizontal and normalised.
    pub ahead: Vec3,
    /// Width of the body, metres.
    pub width: f32,
    /// Velocity of the bow through the water, m/s.
    pub velocity: Vec3,
}

impl Bow {
    /// Droplets per second: the speed that cuts the surface (forwards, or
    /// down into it), above [`SPRAY_SPEED`].
    pub fn rate(&self) -> f32 {
        let cutting = self.velocity.with_z(0.0).length() + (-self.velocity.z).max(0.0);
        ((cutting - SPRAY_SPEED).max(0.0) * self.width.max(0.2) * SPRAY_RATE).min(MAX_SPRAY_RATE)
    }

    /// How fast droplets leave: a little more than half the speed through the
    /// water, a range so they spread.
    pub fn launch_speed(&self) -> [f32; 2] {
        let speed = self.velocity.length();
        [1.0 + speed * 0.3, 1.5 + speed * 0.6]
    }
}

/// Least drop (m) the water must fall to spray.
pub const MIN_DROP: f32 = 0.25;
/// Side of the squares the falls of a domain are gathered in, metres.
pub const FALL_BIN: f32 = 2.0;
/// Most fall emitters per domain.
pub const MAX_FALLS: usize = 8;
/// Droplets per second per m⁴/s of fall power (flow × drop).
pub const FALL_RATE: f32 = 300.0;
/// Weakest fall (m⁴/s, gathered in a square) that sprays.
pub const MIN_FALL_POWER: f32 = 0.02;
/// Seconds between two looks at the falls of the domains.
pub const FALL_INTERVAL: f32 = 0.25;

/// The bows of this frame.
#[derive(Resource, Default)]
pub struct Bows(pub Vec<Bow>);

/// The two sides of a bow: right (+1) and left (-1).
pub const SIDES: [f32; 2] = [1.0, -1.0];

/// An emitter of spray, following one side of the bow of `body`.
#[derive(Component, Debug)]
pub struct WaterSpray {
    pub body: Entity,
    /// +1 right, -1 left.
    pub side: f32,
    /// Seconds without spray.
    idle: f32,
}

/// The effect of one side of a bow: droplets across that half, up and
/// outwards, lit white, gone when they fall back on the water.
pub fn spray_effect(width: f32, side: f32) -> EffectDef {
    let half = (width * 0.5).max(0.1);
    EffectDef {
        capacity: 4096,
        modules: vec![
            Module::SpawnRate(SpawnRate { rate: 0.0, ..Default::default() }),
            Module::Lifetime(Lifetime { seconds: [0.6, 1.4], ..Default::default() }),
            // Local +X is where the body heads (the emitter faces it), +Y its
            // right: the half of the bow on this side.
            Module::Shape(Shape { shape: ShapeKind::Box, size: [0.3, half, 0.1], ..Default::default() }),
            Module::Velocity(Velocity { direction: [0.35, 0.8 * side, 0.9], spread: 25.0, ..Default::default() }),
            Module::Gravity(Gravity::default()),
            Module::Drag(Drag { amount: 0.6, ..Default::default() }),
            Module::Collision(Collision { kill: true, radius: 0.02, thickness: 0.6, ..Default::default() }),
            Module::ColorOverLife(ColorOverLife {
                start: LinearColor([0.95, 0.97, 1.0, 0.95]),
                middle: LinearColor([0.95, 0.97, 1.0, 0.7]),
                end: LinearColor([0.95, 0.97, 1.0, 0.0]),
                ..Default::default()
            }),
            Module::SizeOverLife(SizeOverLife { start: 0.04, end: 0.22, random: 0.6, ..Default::default() }),
            Module::Sprite(Sprite {
                blend: ParticleBlend::Alpha,
                lighting: ParticleLighting::Lit,
                wrap: 0.8,
                soft_distance: 0.15,
                ..Default::default()
            }),
        ],
    }
}

/// Moves the emitters to the bows, sets their rate, adds the missing ones
/// and removes the idle ones.
pub(crate) fn spray(
    mut commands: Commands,
    bows: Res<Bows>,
    time: Res<Time<Real>>,
    scalability: Option<Res<RenderScalability>>,
    mut emitters: Query<(Entity, &mut WaterSpray, &mut Transform, &mut ParticleOverrides)>,
) {
    let dt = time.delta_secs();
    let density = density(scalability.as_deref());
    let by_body: HashMap<Entity, &Bow> = bows.0.iter().map(|bow| (bow.body, bow)).collect();
    let mut served = Vec::with_capacity(bows.0.len());
    for (entity, mut spray, mut transform, mut overrides) in &mut emitters {
        let rate = match by_body.get(&spray.body) {
            Some(bow) => {
                served.push(bow.body);
                *transform = side_transform(bow, spray.side);
                set(&mut overrides, "velocity.speed", bow.launch_speed());
                bow.rate() * 0.5 * density
            }
            None => 0.0,
        };
        set(&mut overrides, "spawn_rate.rate", [rate, 0.0]);
        spray.idle = if rate > 0.0 { 0.0 } else { spray.idle + dt };
        if spray.idle > IDLE_SECONDS {
            commands.entity(entity).despawn();
        }
    }
    for bow in bows.0.iter().filter(|bow| !served.contains(&bow.body) && bow.rate() * density > 0.0) {
        for side in SIDES {
            let mut overrides = ParticleOverrides::default();
            set(&mut overrides, "spawn_rate.rate", [bow.rate() * 0.5 * density, 0.0]);
            set(&mut overrides, "velocity.speed", bow.launch_speed());
            commands.spawn((
                Name::new("Spray"),
                WaterSpray { body: bow.body, side, idle: 0.0 },
                ParticleEffect { effect: String::new(), playing: true, definition: spray_effect(bow.width, side) },
                overrides,
                side_transform(bow, side),
                EditorOnly,
            ));
        }
    }
}

/// At the middle of one half of the bow, facing where the body heads.
fn side_transform(bow: &Bow, side: f32) -> Transform {
    let rotation = oxide_axes::facing(bow.ahead);
    let right = rotation * oxide_axes::RIGHT;
    Transform::from_translation(bow.point + right * side * bow.width * 0.25).with_rotation(rotation)
}

fn set(overrides: &mut ParticleOverrides, path: &str, values: [f32; 2]) {
    let entry = ([values[0], values[1], 0.0, 0.0], if path.ends_with(".rate") { 1 } else { 2 });
    if overrides.values.get(path) != Some(&entry) {
        overrides.values.insert(path.to_string(), entry);
    }
}

/// An emitter at the foot of one of the falls of `domain`.
#[derive(Component, Debug)]
pub struct FallSpray {
    pub domain: Entity,
    /// Its place among the domain's falls, strongest first.
    pub slot: usize,
    idle: f32,
}

/// White water and mist at the foot of a fall: thrown up, carried by the
/// wind, gone on the water or in the air.
pub fn fall_effect() -> EffectDef {
    EffectDef {
        capacity: 4096,
        modules: vec![
            Module::SpawnRate(SpawnRate { rate: 0.0, ..Default::default() }),
            Module::Lifetime(Lifetime { seconds: [0.8, 2.2], ..Default::default() }),
            Module::Shape(Shape { shape: ShapeKind::Box, size: [FALL_BIN * 0.7, FALL_BIN * 0.7, 0.2], ..Default::default() }),
            Module::Velocity(Velocity { direction: [0.0, 0.0, 1.0], spread: 55.0, ..Default::default() }),
            Module::Gravity(Gravity { acceleration: [0.0, 0.0, -4.0], ..Default::default() }),
            Module::Drag(Drag { amount: 1.5, ..Default::default() }),
            Module::Wind(Wind { strength: 1.0, response: 3.0, ..Default::default() }),
            Module::Collision(Collision { kill: true, radius: 0.02, thickness: 0.6, ..Default::default() }),
            Module::ColorOverLife(ColorOverLife {
                start: LinearColor([0.95, 0.97, 1.0, 0.7]),
                middle: LinearColor([0.95, 0.97, 1.0, 0.35]),
                end: LinearColor([0.95, 0.97, 1.0, 0.0]),
                middle_time: 0.3,
                ..Default::default()
            }),
            Module::SizeOverLife(SizeOverLife { start: 0.1, end: 0.7, random: 0.5, ..Default::default() }),
            Module::Sprite(Sprite {
                blend: ParticleBlend::Alpha,
                lighting: ParticleLighting::Lit,
                wrap: 1.0,
                soft_distance: 0.4,
                ..Default::default()
            }),
        ],
    }
}

/// A fall gathered in a square: where (power-weighted), how strong (m⁴/s),
/// how far it drops at most (m).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GatheredFall {
    pub at: Vec3,
    pub power: f32,
    pub drop: f32,
}

/// The falls of a state gathered in squares of [`FALL_BIN`], the strongest
/// [`MAX_FALLS`] above [`MIN_FALL_POWER`], strongest first.
pub fn gather_falls(state: &FlowState) -> Vec<GatheredFall> {
    let mut bins: HashMap<(i32, i32), (Vec3, f32, f32)> = HashMap::default();
    for fall in state.falls(MIN_DROP) {
        let at = state.cell_surface(fall.at);
        let key = ((at.x / FALL_BIN).floor() as i32, (at.y / FALL_BIN).floor() as i32);
        let bin = bins.entry(key).or_insert((Vec3::ZERO, 0.0, 0.0));
        bin.0 += at * fall.power;
        bin.1 += fall.power;
        bin.2 = bin.2.max(fall.drop);
    }
    let mut out: Vec<GatheredFall> = bins
        .into_values()
        .filter(|(_, power, _)| *power >= MIN_FALL_POWER)
        .map(|(sum, power, drop)| GatheredFall { at: sum / power, power, drop })
        .collect();
    out.sort_by(|a, b| b.power.total_cmp(&a.power));
    out.truncate(MAX_FALLS);
    out
}

/// Puts an emitter at the foot of each strong fall of every domain, a few
/// times a second.
pub(crate) fn fall_spray(
    mut commands: Commands,
    domains: Query<(Entity, &FlowRuntime)>,
    time: Res<Time<Real>>,
    scalability: Option<Res<RenderScalability>>,
    mut since: Local<f32>,
    mut emitters: Query<(Entity, &mut FallSpray, &mut Transform, &mut ParticleOverrides)>,
) {
    let dt = time.delta_secs();
    let density = density(scalability.as_deref());
    *since += dt;
    let look = *since >= FALL_INTERVAL;
    if look {
        *since = 0.0;
    }
    let mut falls: HashMap<Entity, Vec<GatheredFall>> = HashMap::default();
    if look && density > 0.0 {
        for (entity, runtime) in &domains {
            falls.insert(entity, gather_falls(&runtime.state));
        }
    }
    let mut taken: Vec<(Entity, usize)> = Vec::new();
    for (entity, mut spray, mut transform, mut overrides) in &mut emitters {
        taken.push((spray.domain, spray.slot));
        if !domains.contains(spray.domain) {
            set(&mut overrides, "spawn_rate.rate", [0.0, 0.0]);
        } else if look {
            match falls.get(&spray.domain).and_then(|list| list.get(spray.slot)) {
                Some(fall) => {
                    transform.translation = fall.at;
                    set(&mut overrides, "spawn_rate.rate", [fall_rate(fall) * density, 0.0]);
                    set(&mut overrides, "velocity.speed", fall_speed(fall));
                }
                None => set(&mut overrides, "spawn_rate.rate", [0.0, 0.0]),
            }
        }
        let rate = overrides.values.get("spawn_rate.rate").map(|(v, _)| v[0]).unwrap_or(0.0);
        spray.idle = if rate > 0.0 { 0.0 } else { spray.idle + dt };
        if spray.idle > IDLE_SECONDS {
            commands.entity(entity).despawn();
        }
    }
    for (domain, list) in &falls {
        for (slot, fall) in list.iter().enumerate() {
            if taken.contains(&(*domain, slot)) {
                continue;
            }
            let mut overrides = ParticleOverrides::default();
            set(&mut overrides, "spawn_rate.rate", [fall_rate(fall) * density, 0.0]);
            set(&mut overrides, "velocity.speed", fall_speed(fall));
            commands.spawn((
                Name::new("Fall Spray"),
                FallSpray { domain: *domain, slot, idle: 0.0 },
                ParticleEffect { effect: String::new(), playing: true, definition: fall_effect() },
                overrides,
                Transform::from_translation(fall.at),
                EditorOnly,
            ));
        }
    }
}

/// Most breaking-crest spray emitters around the camera.
pub const MAX_CRESTS: usize = 6;
/// Minimum wind speed (m/s) before open-sea breaking crests emit mist/spray.
pub const CREST_MIN_WIND: f32 = 8.0;
/// Seconds between scans for steep breaking wave crests around the camera.
pub const CREST_INTERVAL: f32 = 0.25;

/// An emitter of wind-blown mist and droplets on a steep breaking ocean crest.
#[derive(Component, Debug)]
pub struct CrestSpray {
    pub slot: usize,
    idle: f32,
}

/// Sea spray and spindrift blown off a steep breaking crest by the wind.
pub fn crest_effect() -> EffectDef {
    EffectDef {
        capacity: 2048,
        modules: vec![
            Module::SpawnRate(SpawnRate { rate: 0.0, ..Default::default() }),
            Module::Lifetime(Lifetime { seconds: [0.6, 1.6], ..Default::default() }),
            Module::Shape(Shape { shape: ShapeKind::Box, size: [1.8, 1.8, 0.25], ..Default::default() }),
            Module::Velocity(Velocity { direction: [0.5, 0.0, 0.85], spread: 50.0, ..Default::default() }),
            Module::Gravity(Gravity { acceleration: [0.0, 0.0, -3.5], ..Default::default() }),
            Module::Drag(Drag { amount: 1.6, ..Default::default() }),
            Module::Wind(Wind { strength: 1.6, response: 2.5, ..Default::default() }),
            Module::Collision(Collision { kill: true, radius: 0.02, thickness: 0.5, ..Default::default() }),
            Module::ColorOverLife(ColorOverLife {
                start: LinearColor([0.94, 0.97, 1.0, 0.55]),
                middle: LinearColor([0.94, 0.97, 1.0, 0.28]),
                end: LinearColor([0.94, 0.97, 1.0, 0.0]),
                middle_time: 0.35,
                ..Default::default()
            }),
            Module::SizeOverLife(SizeOverLife { start: 0.14, end: 0.85, random: 0.5, ..Default::default() }),
            Module::Sprite(Sprite {
                blend: ParticleBlend::Alpha,
                lighting: ParticleLighting::Lit,
                wrap: 1.0,
                soft_distance: 0.35,
                ..Default::default()
            }),
        ],
    }
}

/// Scans steep breaking crests near the camera on windy oceans and places
/// wind-blown sea-spray mist emitters on the strongest [`MAX_CRESTS`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn crest_spray(
    mut commands: Commands,
    oceans: Query<(&crate::body::WaterBody, &crate::body::BodyWaves, &GlobalTransform)>,
    cameras: Query<(&Camera, &GlobalTransform), crate::Viewers>,
    shore: Option<Res<crate::surface::Shore>>,
    clock: Res<crate::WaterClock>,
    time: Res<Time<Real>>,
    scalability: Option<Res<RenderScalability>>,
    mut since: Local<f32>,
    mut emitters: Query<(Entity, &mut CrestSpray, &mut Transform, &mut ParticleOverrides)>,
) {
    let dt = time.delta_secs();
    let density = density(scalability.as_deref());
    *since += dt;
    let look = *since >= CREST_INTERVAL;
    if look {
        *since = 0.0;
    }
    let mut crests: Vec<(f32, Vec3, f32)> = Vec::new();
    if look && density > 0.0
        && let Some(cam) = crate::surface::main_camera(cameras.iter())
    {
        let t = clock.seconds();
        for (body, waves, at) in &oceans {
            if body.shape != crate::body::WaterShape::Ocean || body.waves.foam <= 0.01 {
                continue;
            }
            let Some(settings) = waves.built.as_ref() else { continue };
            if settings.wind_speed < CREST_MIN_WIND || waves.height < 0.35 {
                continue;
            }
            let level = at.translation().z;
            let wind_factor = ((settings.wind_speed - CREST_MIN_WIND) / 10.0).clamp(0.15, 1.5);
            // Sample an 8x8 grid around the camera (every 9 m, ±36 m).
            let origin = (cam.truncate() / 9.0).floor() * 9.0 - Vec2::splat(31.5);
            for gy in 0..8 {
                for gx in 0..8 {
                    let p = origin + Vec2::new(gx as f32, gy as f32) * 9.0;
                    let (z_scale, bed) = shore.as_deref().map_or((1.0, None), |s| s.at(p));
                    if bed.is_some_and(|d| d < 2.0) {
                        continue;
                    }
                    let sample = waves.field.sample_scaled(p, level, t, z_scale);
                    let h = sample.height - level;
                    let steep = (1.0 - sample.normal.z.clamp(0.0, 1.0)).sqrt();
                    if h > waves.height * 0.28 && steep > 0.26 {
                        let score = (h / waves.height) * steep * wind_factor * body.waves.foam;
                        crests.push((score, Vec3::new(p.x, p.y, sample.height + 0.05), settings.wind_speed));
                    }
                }
            }
        }
        crests.sort_by(|a, b| b.0.total_cmp(&a.0));
        crests.truncate(MAX_CRESTS);
    }

    let mut taken = Vec::new();
    for (entity, mut spray, mut transform, mut overrides) in &mut emitters {
        taken.push(spray.slot);
        if look {
            match crests.get(spray.slot) {
                Some(&(score, pos, wind_speed)) => {
                    transform.translation = pos;
                    let rate = (score * 260.0 * density).min(320.0);
                    set(&mut overrides, "spawn_rate.rate", [rate, 0.0]);
                    set(&mut overrides, "velocity.speed", [1.0 + wind_speed * 0.12, 2.0 + wind_speed * 0.25]);
                }
                None => set(&mut overrides, "spawn_rate.rate", [0.0, 0.0]),
            }
        }
        let rate = overrides.values.get("spawn_rate.rate").map(|(v, _)| v[0]).unwrap_or(0.0);
        spray.idle = if rate > 0.0 { 0.0 } else { spray.idle + dt };
        if spray.idle > IDLE_SECONDS {
            commands.entity(entity).despawn();
        }
    }
    for (slot, &(score, pos, wind_speed)) in crests.iter().enumerate() {
        if taken.contains(&slot) {
            continue;
        }
        let mut overrides = ParticleOverrides::default();
        let rate = (score * 260.0 * density).min(320.0);
        set(&mut overrides, "spawn_rate.rate", [rate, 0.0]);
        set(&mut overrides, "velocity.speed", [1.0 + wind_speed * 0.12, 2.0 + wind_speed * 0.25]);
        commands.spawn((
            Name::new("Crest Spray"),
            CrestSpray { slot, idle: 0.0 },
            ParticleEffect { effect: String::new(), playing: true, definition: crest_effect() },
            overrides,
            Transform::from_translation(pos),
            EditorOnly,
        ));
    }
}

/// `r.water.spray_density`, 0–1.
fn density(scalability: Option<&RenderScalability>) -> f32 {
    scalability.map_or(1.0, |s| s.water.spray_density.clamp(0.0, 1.0))
}

fn fall_rate(fall: &GatheredFall) -> f32 {
    (fall.power * FALL_RATE).min(MAX_SPRAY_RATE)
}

/// Water falling `drop` metres hits at `sqrt(2 g drop)`; the spray leaves
/// at a part of that.
fn fall_speed(fall: &GatheredFall) -> [f32; 2] {
    let impact = (2.0 * 9.81 * fall.drop.max(MIN_DROP)).sqrt();
    [0.3 * impact, 0.7 * impact]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bow(velocity: Vec3, width: f32) -> Bow {
        Bow { body: Entity::PLACEHOLDER, point: Vec3::ZERO, ahead: Vec3::X, width, velocity }
    }

    #[test]
    fn slow_bodies_throw_no_spray() {
        assert_eq!(bow(Vec3::X * 1.0, 2.0).rate(), 0.0);
        assert_eq!(bow(Vec3::Z * 3.0, 2.0).rate(), 0.0, "a body rising out of the water");
    }

    #[test]
    fn spray_grows_with_speed_and_width_and_has_a_ceiling() {
        let slow = bow(Vec3::X * 3.0, 2.0).rate();
        let fast = bow(Vec3::X * 6.0, 2.0).rate();
        let wide = bow(Vec3::X * 3.0, 4.0).rate();
        assert!(slow > 0.0 && fast > slow && (wide - 2.0 * slow).abs() < 1e-3);
        assert_eq!(bow(Vec3::X * 100.0, 10.0).rate(), MAX_SPRAY_RATE);
        assert!(bow(Vec3::NEG_Z * 4.0, 1.0).rate() > 0.0, "a body dropping in splashes");
    }

    #[test]
    fn the_effect_names_the_parameters_the_system_writes() {
        let def = spray_effect(2.0, 1.0);
        let mut overrides = ParticleOverrides::default();
        set(&mut overrides, "spawn_rate.rate", [120.0, 0.0]);
        set(&mut overrides, "velocity.speed", [2.0, 4.0]);
        for (path, (values, count)) in &overrides.values {
            let mut copy = def.clone();
            assert!(copy.set_numbers(path, *values, *count).is_ok(), "{path}");
        }
    }

    #[test]
    fn the_sides_sit_on_either_half_of_the_bow() {
        let b = Bow { body: Entity::PLACEHOLDER, point: Vec3::ZERO, ahead: Vec3::X, width: 2.0, velocity: Vec3::X * 5.0 };
        let right = side_transform(&b, 1.0).translation;
        let left = side_transform(&b, -1.0).translation;
        assert!((right - left).length() > 0.99 && (right + left).length() < 1e-4);
    }

    #[test]
    fn spray_has_compatible_access() {
        IntoSystem::into_system(spray).initialize(&mut World::new());
        IntoSystem::into_system(fall_spray).initialize(&mut World::new());
        IntoSystem::into_system(crest_spray).initialize(&mut World::new());
    }

    #[test]
    fn falls_are_gathered_strongest_first() {
        use oxide_water_core::grid::Grid;
        // A 4 m wide sheet of water falling 1 m: the lip's cells, and nothing
        // where the water is still.
        let mut bed = Grid::new(Vec2::ZERO, 0.5, 20, 8, 0.0);
        for y in 0..8 {
            for x in 0..20 {
                bed.set(x, y, if x < 10 { 1.0 } else { 0.0 });
            }
        }
        let mut state = FlowState::new(&bed);
        for y in 0..8 {
            let i = y * 20 + 9;
            state.depth[i] = 0.2;
            state.u[y * 21 + 10] = 2.0;
        }
        let falls = gather_falls(&state);
        assert!(!falls.is_empty() && falls.len() <= MAX_FALLS);
        assert!(falls.windows(2).all(|w| w[0].power >= w[1].power));
        let total: f32 = falls.iter().map(|f| f.power).sum();
        // 8 faces × 2 m/s × 0.2 m × 0.5 m × 1.2 m of drop.
        assert!((total - 8.0 * 2.0 * 0.2 * 0.5 * 1.2).abs() < 1e-3, "{total}");
        assert!(falls.iter().all(|f| (f.at.x - 5.0).abs() < 0.01 && (f.drop - 1.2).abs() < 1e-4));
        assert!(fall_rate(&falls[0]) > 0.0);
    }
}
