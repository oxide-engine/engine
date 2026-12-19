//! Lightning: the bolt, its flash and its restrikes.
//!
//! The schedule (when and where) is in `oxide_weather_core::strikes_between`; each
//! strike arrives as a [`LightningStrike`] message. Here it becomes:
//!
//! - **the bolt**: a branched path made on the CPU by midpoint displacement, drawn as
//!   additive strips facing the camera (a mesh rebuilt while it lasts);
//! - **the flash**: a short directional light from the bolt, one pulse per restrike;
//!
//! both scaled by `r.weather.lightning_flash` for players sensitive to flashes.

use bevy::asset::RenderAssetUsages;
use bevy::light::NotShadowCaster;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use super::{LightningStrike, WeatherSystems, WeatherViewer};
use crate::scalability::RenderScalability;
use crate::settings::RenderInternal;

/// How long a bolt stays, seconds.
const BOLT_LIFE: f32 = 0.9;
/// Where bolts start, metres above the ground.
const CLOUD_BASE: f32 = 1400.0;
/// The illuminance of the flash of a strike at 500 m, lux.
const FLASH_LUX: f32 = 60_000.0;

/// One bolt on screen.
#[derive(Component)]
struct Bolt {
    /// Segments of the path, in the world (trunk and branches).
    segments: Vec<(Vec3, Vec3, f32)>,
    age: f32,
    flashes: u32,
    distance: f32,
    mesh: Handle<Mesh>,
    material: Handle<StandardMaterial>,
}

/// The light of the flash.
#[derive(Component)]
struct FlashLight;

pub(crate) fn build(app: &mut App) {
    app.add_systems(PostUpdate, (spawn_bolts, update_bolts).chain().after(WeatherSystems::Resolve).before(TransformSystems::Propagate));
}

/// A small random generator for the shape of a bolt (from the strike's seed).
struct Shape(u64);

impl Shape {
    fn next(&mut self) -> f32 {
        self.0 = oxide_weather_core::hash_u64(self.0, 0x5EED);
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    fn signed(&mut self) -> f32 {
        self.next() * 2.0 - 1.0
    }
}

/// The path of a bolt from the cloud to `ground`: a jagged trunk by midpoint
/// displacement and a few branches that die out. Segments carry their width (0–1).
pub fn bolt_path(ground: Vec3, seed: u64) -> Vec<(Vec3, Vec3, f32)> {
    let mut rng = Shape(seed);
    let top = ground + Vec3::new(rng.signed() * 300.0, rng.signed() * 300.0, CLOUD_BASE);
    let mut trunk = vec![top, ground];
    let mut spread = CLOUD_BASE * 0.18;
    for _ in 0..7 {
        let mut next = Vec::with_capacity(trunk.len() * 2);
        for pair in trunk.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let mid = (a + b) * 0.5 + Vec3::new(rng.signed(), rng.signed(), rng.signed() * 0.3) * spread;
            next.push(a);
            next.push(mid);
        }
        next.push(*trunk.last().unwrap());
        trunk = next;
        spread *= 0.55;
    }
    let mut segments: Vec<(Vec3, Vec3, f32)> = trunk.windows(2).map(|p| (p[0], p[1], 1.0)).collect();
    // Branches from the upper two thirds of the trunk.
    let branches = 3 + (rng.next() * 4.0) as usize;
    for _ in 0..branches {
        let start = (rng.next() * trunk.len() as f32 * 0.66) as usize;
        let mut at = trunk[start.min(trunk.len() - 1)];
        let mut direction = (Vec3::new(rng.signed(), rng.signed(), -1.0 - rng.next())).normalize();
        let steps = 6 + (rng.next() * 10.0) as usize;
        let step = 25.0 + rng.next() * 40.0;
        for i in 0..steps {
            direction = (direction + Vec3::new(rng.signed(), rng.signed(), -0.2) * 0.5).normalize();
            let next = at + direction * step;
            if next.z < ground.z {
                break;
            }
            segments.push((at, next, 0.5 * (1.0 - i as f32 / steps as f32)));
            at = next;
        }
    }
    segments
}

/// The brightness of a bolt over its life: one sharp pulse per flash.
pub fn flash_envelope(age: f32, flashes: u32) -> f32 {
    const STARTS: [f32; 3] = [0.0, 0.14, 0.33];
    let mut value: f32 = 0.0;
    for start in STARTS.iter().take(flashes.clamp(1, 3) as usize) {
        let t = age - start;
        if t >= 0.0 {
            value = value.max((-t / 0.06).exp());
        }
    }
    value
}

fn spawn_bolts(
    mut commands: Commands,
    mut strikes: MessageReader<LightningStrike>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    lights: Query<(), With<FlashLight>>,
) {
    let mut any = false;
    for strike in strikes.read() {
        any = true;
        let mesh = meshes.add(Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default()));
        let material = materials.add(StandardMaterial {
            base_color: Color::BLACK,
            emissive: LinearRgba::rgb(0.8, 0.85, 1.0) * 0.0,
            unlit: true,
            alpha_mode: AlphaMode::Add,
            ..default()
        });
        commands.spawn((
            Name::new("Lightning Bolt"),
            RenderInternal,
            NotShadowCaster,
            Mesh3d(mesh.clone()),
            MeshMaterial3d(material.clone()),
            Transform::IDENTITY,
            Bolt { segments: bolt_path(strike.position, strike.seed), age: 0.0, flashes: strike.flashes, distance: strike.distance, mesh, material },
        ));
    }
    // The light exists only while bolts do (the first directional light is the sun's
    // for the cloud shadows).
    if any && lights.is_empty() {
        commands.spawn((
            Name::new("Lightning Flash"),
            RenderInternal,
            FlashLight,
            DirectionalLight { illuminance: 0.0, shadow_maps_enabled: false, color: Color::srgb(0.85, 0.9, 1.0), ..default() },
            Transform::IDENTITY,
        ));
    }
}

#[allow(clippy::type_complexity)]
fn update_bolts(
    mut commands: Commands,
    time: Res<Time<Real>>,
    viewer: Res<WeatherViewer>,
    scalability: Option<Res<RenderScalability>>,
    mut bolts: Query<(Entity, &mut Bolt)>,
    mut flash: Query<(Entity, &mut DirectionalLight, &mut Transform), With<FlashLight>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let dt = time.delta_secs().min(0.1);
    let strength = scalability.as_ref().map_or(1.0, |s| s.weather.lightning_flash.clamp(0.0, 1.0));
    let mut light = 0.0f32;
    let mut light_from = Vec3::NEG_Z;
    for (entity, mut bolt) in &mut bolts {
        bolt.age += dt;
        if bolt.age > BOLT_LIFE {
            meshes.remove(&bolt.mesh);
            materials.remove(&bolt.material);
            commands.entity(entity).despawn();
            continue;
        }
        let envelope = flash_envelope(bolt.age, bolt.flashes);
        // A soft glow instead of a flash for sensitive players.
        let brightness = envelope * (0.15 + 0.85 * strength);
        let lux = FLASH_LUX * brightness * (500.0 / bolt.distance.max(500.0)).powf(1.2) * strength.max(0.05);
        if lux > light {
            light = lux;
            light_from = bolt.segments.first().map_or(Vec3::NEG_Z, |s| (viewer.position - s.0).normalize_or(Vec3::NEG_Z));
        }
        if let Some(mut material) = materials.get_mut(&bolt.material) {
            material.emissive = LinearRgba::rgb(0.75, 0.82, 1.0) * (40_000.0 * brightness);
        }
        if let Some(mut mesh) = meshes.get_mut(&bolt.mesh) {
            build_strips(&mut mesh, &bolt.segments, viewer.position, bolt.distance);
        }
    }
    if bolts.is_empty() {
        for (entity, ..) in &flash {
            commands.entity(entity).despawn();
        }
        return;
    }
    if let Ok((_, mut directional, mut transform)) = flash.single_mut() {
        if (directional.illuminance - light).abs() > 1.0 || (light == 0.0 && directional.illuminance != 0.0) {
            directional.illuminance = light;
        }
        if light > 0.0 {
            *transform = Transform::IDENTITY.looking_to(light_from, Vec3::Z);
        }
    }
}

/// Strips facing the camera along the segments.
fn build_strips(mesh: &mut Mesh, segments: &[(Vec3, Vec3, f32)], eye: Vec3, distance: f32) {
    // Wide enough to read from kilometres away.
    let base_width = (distance * 0.0025).clamp(1.5, 20.0);
    let mut positions: Vec<[f32; 3]> = Vec::with_capacity(segments.len() * 4);
    let mut indices: Vec<u32> = Vec::with_capacity(segments.len() * 6);
    for (a, b, width) in segments {
        let along = (*b - *a).normalize_or(Vec3::Z);
        let to_eye = (eye - (*a + *b) * 0.5).normalize_or(Vec3::X);
        let side = along.cross(to_eye).normalize_or(Vec3::X) * base_width * width.max(0.1) * 0.5;
        let start = positions.len() as u32;
        positions.extend([(*a - side).to_array(), (*a + side).to_array(), (*b - side).to_array(), (*b + side).to_array()]);
        indices.extend([start, start + 1, start + 2, start + 2, start + 1, start + 3]);
    }
    let normals = vec![[0.0, 0.0, 1.0]; positions.len()];
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_indices(Indices::U32(indices));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(spawn_bolts).initialize(&mut World::new());
        IntoSystem::into_system(update_bolts).initialize(&mut World::new());
    }

    #[test]
    fn a_bolt_goes_from_the_cloud_to_the_ground_and_branches() {
        let ground = Vec3::new(1000.0, -200.0, 0.0);
        let path = bolt_path(ground, 42);
        assert_eq!(path, bolt_path(ground, 42), "the same seed gives the same bolt");
        let trunk: Vec<_> = path.iter().filter(|s| s.2 == 1.0).collect();
        assert!(trunk.len() >= 100);
        assert!((trunk.first().unwrap().0.z - CLOUD_BASE).abs() < 1.0);
        assert!(trunk.last().unwrap().1.distance(ground) < 1e-3);
        assert!(path.len() > trunk.len(), "branches");
        assert!(path.iter().all(|s| s.0.z >= ground.z - 1.0 && s.1.z >= ground.z - 1.0));
    }

    #[test]
    fn the_flash_pulses_once_per_restrike() {
        assert!((flash_envelope(0.0, 1) - 1.0).abs() < 1e-5);
        assert!(flash_envelope(0.3, 1) < 0.01);
        assert!(flash_envelope(0.335, 3) > 0.9);
        assert!(flash_envelope(0.14, 2) > 0.9 && flash_envelope(0.14, 1) < 0.2);
    }
}
