//! Wakes on Surface water (`docs/water.md`, *Bodies in the flow*): the
//! waves and the white water that floating bodies leave, on a grid around
//! the camera ([`oxide_water_core::wakes`]), drawn over every Surface body
//! and felt by the query, so a boat rocks on another's wake.
//!
//! Two systems, so the query (which reads the wakes) can be asked while
//! gathering what pushes on them:
//! 1. [`step_wakes`] follows the camera, takes the depths and the pushes
//!    gathered last frame, steps the grid and fills its texture;
//! 2. [`gather_wakes`] asks the water under every floating body and the bed
//!    under the blocks the grid has not measured yet, for the next step; it
//!    also leaves the bow of each body for the spray ([`crate::spray`]).
//!
//! Wakes come from physics, so the water they touch is not deterministic
//! across machines (`docs/water.md`, *Multiplayer*).

use bevy::asset::RenderAssetUsages;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::platform::collections::HashMap;
use oxide_physics::{Collider, Forces, PhysicsQuery, QueryFilter, StillChanged};
use oxide_water_core::wakes::{TELEPORT_SPEED, WakeGrid, WakeSettings, WakeSource};

use crate::body::WaterBody;
use crate::buoyancy::{Buoyancy, BuoyancyHull};
use crate::query::WaterQuery;
use crate::surface::{half_bits, main_camera};

/// Most blocks of the bed measured per frame: the grid fills in over a few
/// frames instead of stalling one.
pub const DEPTH_RAYS_PER_FRAME: usize = 512;

/// The wakes around the camera.
#[derive(Resource)]
pub struct Wakes {
    pub grid: WakeGrid,
    /// `Rg16Float`: height (m), foam (0–1).
    pub image: Option<Handle<Image>>,
    /// CPU time of the last step, milliseconds (smoothed).
    pub ms: f32,
    /// The texture shows waves (a flat grid is not drawn).
    pub shown: bool,
}

impl Default for Wakes {
    fn default() -> Self {
        Self { grid: WakeGrid::new(WakeSettings::default()), image: None, ms: 0.0, shown: false }
    }
}

impl Wakes {
    /// For the material: world x, y of the grid's corner, its side, 1 when
    /// there is something to draw.
    pub fn area(&self) -> Vec4 {
        let corner = self.grid.corner();
        Vec4::new(corner.x, corner.y, self.grid.extent(), if self.shown && self.image.is_some() { 1.0 } else { 0.0 })
    }

    pub fn height_at(&self, point: Vec2) -> f32 {
        if self.shown { self.grid.height_at(point) } else { 0.0 }
    }
}

/// What [`gather_wakes`] found for the next step.
#[derive(Resource, Default)]
pub struct WakeInputs {
    sources: Vec<WakeSource>,
    /// World ground points of blocks and the water depth measured there.
    depths: Vec<(Vec2, f32)>,
    /// `r.water.wakes` is off: nobody takes them.
    off: bool,
}

/// Follows the camera, steps the grid, fills its texture.
pub(crate) fn step_wakes(
    mut wakes: ResMut<Wakes>,
    mut inputs: ResMut<WakeInputs>,
    cameras: Query<(&Camera, &GlobalTransform), crate::Viewers>,
    bodies: Query<(), With<WaterBody>>,
    new_bodies: Query<(), Added<WaterBody>>,
    mut gone_bodies: RemovedComponents<WaterBody>,
    mut bed_changes: MessageReader<StillChanged>,
    time: Res<Time<Real>>,
    mut images: ResMut<Assets<Image>>,
    scalability: Option<Res<oxide_render::scalability::RenderScalability>>,
) {
    // Turned off (`r.water.wakes`): nothing to draw or to feel.
    inputs.off = scalability.is_some_and(|s| !s.water.wakes);
    if inputs.off {
        wakes.shown = false;
        inputs.sources.clear();
        inputs.depths.clear();
        // Turned on again they begin from a bed that nobody has followed.
        bed_changes.clear();
        wakes.grid.forget_depths();
        return;
    }
    // Where the bed changed it is measured again, a few blocks at each frame.
    if !new_bodies.is_empty() || gone_bodies.read().count() > 0 {
        wakes.grid.forget_depths();
    }
    for change in bed_changes.read() {
        wakes.grid.forget_depths_in(change.0.min, change.0.max);
    }
    let Some(camera) = main_camera(cameras.iter()) else { return };
    if bodies.is_empty() {
        inputs.sources.clear();
        return;
    }
    let start = oxide_platform::time::Instant::now();
    let wakes = &mut *wakes;
    wakes.grid.recenter(camera.truncate());
    // The depths measured last frame, where the grid still covers them.
    let blocks = wakes.grid.cells() / oxide_water_core::wakes::BLOCK as usize;
    let block = wakes.grid.settings.cell * oxide_water_core::wakes::BLOCK as f32;
    for (point, depth) in inputs.depths.drain(..) {
        let local = ((point - wakes.grid.corner()) / block).floor();
        if local.x >= 0.0 && local.y >= 0.0 && (local.x as usize) < blocks && (local.y as usize) < blocks {
            wakes.grid.set_depth(local.y as usize * blocks + local.x as usize, depth);
        }
    }
    let sources = std::mem::take(&mut inputs.sources);
    wakes.grid.advance(time.delta_secs(), &sources);
    let active = wakes.grid.is_active();
    // Fill the texture while there are waves, and once more when they end.
    if active || wakes.shown {
        let n = wakes.grid.cells() as u32;
        let mut bytes = Vec::with_capacity((n * n * 4) as usize);
        for (h, f) in wakes.grid.height().iter().zip(wakes.grid.foam()) {
            bytes.extend_from_slice(&half_bits(*h).to_le_bytes());
            bytes.extend_from_slice(&half_bits(*f).to_le_bytes());
        }
        let existing = wakes.image.clone().filter(|handle| images.contains(handle));
        match existing {
            Some(handle) => {
                if let Some(mut image) = images.get_mut(&handle) {
                    image.data = Some(bytes);
                }
            }
            None => {
                let mut image = Image::new(
                    Extent3d { width: n, height: n, depth_or_array_layers: 1 },
                    TextureDimension::D2,
                    bytes,
                    TextureFormat::Rg16Float,
                    RenderAssetUsages::default(),
                );
                image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
                    address_mode_u: ImageAddressMode::ClampToEdge,
                    address_mode_v: ImageAddressMode::ClampToEdge,
                    mag_filter: ImageFilterMode::Linear,
                    min_filter: ImageFilterMode::Linear,
                    ..default()
                });
                wakes.image = Some(images.add(image));
            }
        }
    }
    wakes.shown = active;
    let ms = start.elapsed().as_secs_f32() * 1000.0;
    wakes.ms = wakes.ms * 0.9 + ms * 0.1;
}

/// The size of a floating body, from its hull or collider: length along its
/// forward axis, width, height.
pub(crate) fn body_size(collider: Option<&Collider>, hull: Option<&BuoyancyHull>, scale: Vec3) -> Vec3 {
    let size = match (hull, collider) {
        (Some(hull), _) => {
            let (min, max) = hull.corners.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
            max - min
        }
        (None, Some(Collider::Cuboid { size })) => *size,
        (None, Some(Collider::Sphere { radius })) => Vec3::splat(radius * 2.0),
        (None, Some(Collider::Capsule { radius, height } | Collider::Cylinder { radius, height })) => Vec3::new(radius * 2.0, radius * 2.0, *height),
        _ => Vec3::ONE,
    };
    size * scale.abs()
}

/// The pushes of the floating bodies and the bed under new blocks.
///
/// A body pushes by how it moved since the last frame (as Crest): one
/// standing still, or frozen while the game is stopped, pushes nothing, and
/// one that jumped further than [`TELEPORT_SPEED`] allows was moved, not
/// driven.
pub(crate) fn gather_wakes(
    wakes: Res<Wakes>,
    mut inputs: ResMut<WakeInputs>,
    mut bows: ResMut<crate::spray::Bows>,
    floating: Query<(Entity, &GlobalTransform, Option<&Collider>, Option<&BuoyancyHull>), (With<Buoyancy>, With<Forces>)>,
    water: WaterQuery,
    physics: PhysicsQuery,
    time: Res<Time<Real>>,
    mut last: Local<HashMap<Entity, GlobalTransform>>,
) {
    inputs.sources.clear();
    bows.0.clear();
    if water.is_empty() {
        last.clear();
        return;
    }
    let dt = time.delta_secs();
    let mut seen = HashMap::with_capacity(last.len());
    for (entity, transform, collider, hull) in &floating {
        seen.insert(entity, *transform);
        let Some(before) = last.get(&entity) else { continue };
        if dt <= 0.0 {
            continue;
        }
        let (scale, rotation, center) = transform.to_scale_rotation_translation();
        let size = body_size(collider, hull, scale);
        let ahead = oxide_axes::front(rotation).with_z(0.0).normalize_or(Vec3::X);
        // Spheres along the body, as wide as it is.
        let width = size.y.max(0.2);
        let count = (size.x / width).ceil().clamp(1.0, 6.0) as usize;
        let radius = width * 0.5;
        for i in 0..count {
            let along = if count == 1 { 0.0 } else { (i as f32 / (count - 1) as f32 - 0.5) * (size.x - width).max(0.0) };
            let at = center + ahead * along;
            // The same point of the body a frame ago.
            let was = before.transform_point(transform.affine().inverse().transform_point3(at));
            let moved = (at - was) / dt;
            if moved.length() > TELEPORT_SPEED || moved.length_squared() < 1e-6 {
                continue;
            }
            let Some(hit) = water.at(at) else { continue };
            let velocity = moved - hit.sample.velocity;
            inputs.sources.push(WakeSource { center: at, radius, velocity, surface: hit.sample.height, weight: 1.0 / count as f32 });
        }
        // The bow: the end of the body that leads (the stern when it backs
        // up), where it meets the water.
        let was_center = before.translation();
        let heading = if (center - was_center).dot(ahead) < 0.0 { -ahead } else { ahead };
        let front = center + heading * size.x * 0.5;
        let was = before.transform_point(transform.affine().inverse().transform_point3(front));
        let moved = (front - was) / dt;
        if moved.length() <= TELEPORT_SPEED
            && let Some(hit) = water.at(front)
            && (front.z - hit.sample.height).abs() < (size.z * 0.5).max(0.3)
        {
            bows.0.push(crate::spray::Bow {
                body: entity,
                point: front.with_z(hit.sample.height),
                ahead: heading,
                width: size.y,
                velocity: moved - hit.sample.velocity,
            });
        }
    }
    *last = seen;
    if inputs.off {
        return;
    }
    // The bed under the blocks the grid does not know yet.
    let filter = QueryFilter::default().only_still();
    for (_, point) in wakes.grid.unknown_depths().into_iter().take(DEPTH_RAYS_PER_FRAME) {
        let depth = match water.at(point.extend(0.0)) {
            Some(hit) => {
                let top = hit.sample.height + 200.0;
                match physics.raycast(point.extend(top), Dir3::NEG_Z, 400.0, &filter) {
                    Some(bed) => hit.sample.height - bed.point.z,
                    None => 1000.0,
                }
            }
            // No Surface water here: land for the waves.
            None => -1.0,
        };
        inputs.depths.push((point, depth));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(step_wakes).initialize(&mut World::new());
        IntoSystem::into_system(gather_wakes).initialize(&mut World::new());
    }

    #[test]
    fn a_box_is_measured_along_its_length() {
        let size = body_size(Some(&Collider::Cuboid { size: Vec3::new(4.5, 1.8, 0.7) }), None, Vec3::ONE);
        assert_eq!(size, Vec3::new(4.5, 1.8, 0.7));
        let ball = body_size(Some(&Collider::Sphere { radius: 0.5 }), None, Vec3::splat(2.0));
        assert_eq!(ball, Vec3::splat(2.0));
    }
}
