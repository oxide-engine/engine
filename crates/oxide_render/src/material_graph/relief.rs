//! Where Displacement ends.
//!
//! The shader of a material fades its Displacement with the distance from the camera
//! (`oxide_material::wesl`, `oxmat_relief`), up to where the meshes are no longer subdivided
//! ([`super::tessellation`]). The shadows are drawn from the lights and have to follow the
//! surface that the cameras see: for them, and for all the others, the cameras are here.

use bevy::prelude::*;
use bevy::render::render_resource::{Buffer, BufferDescriptor, BufferUsages};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::{Extract, ExtractSchedule, Render, RenderSystems};

use crate::patina::surface_cache::PatinaInternal;
use crate::scalability::{DisplacementScalability, RenderScalability};
use crate::settings::RenderInternal;

const MAX_EYES: usize = 8;

/// `OxmatEyes` in the shaders.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuEyes {
    count: u32,
    _pad: [u32; 3],
    /// Where a camera is and how far its relief goes: 0 everywhere, below 0 everywhere and for
    /// its picture alone.
    eyes: [[f32; 4]; MAX_EYES],
}

impl GpuEyes {
    /// The cameras of the level first: those of the previews are left out when they are too many.
    fn new(cameras: impl Iterator<Item = (Vec3, bool)>, distance: f32) -> Self {
        let mut cameras: Vec<_> = cameras.collect();
        cameras.sort_by_key(|(_, preview)| *preview);
        let mut eyes = Self { count: cameras.len().min(MAX_EYES) as u32, ..default() };
        for (eye, (at, preview)) in eyes.eyes.iter_mut().zip(cameras) {
            *eye = at.extend(if preview { -1.0 } else { distance.max(0.0) }).to_array();
        }
        eyes
    }
}

/// The buffer that the materials bind (126).
#[derive(Resource)]
pub struct ReliefEyes(pub(super) Buffer);

impl FromWorld for ReliefEyes {
    fn from_world(world: &mut World) -> Self {
        Self(world.resource::<RenderDevice>().create_buffer(&BufferDescriptor {
            label: Some("displacement_eyes"),
            size: size_of::<GpuEyes>() as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }))
    }
}

#[derive(Resource, Default)]
struct ExtractedEyes(GpuEyes);

pub(super) fn build(render_app: &mut SubApp) {
    render_app
        .init_resource::<ReliefEyes>()
        .init_resource::<ExtractedEyes>()
        .add_systems(ExtractSchedule, extract_eyes)
        .add_systems(Render, write_eyes.in_set(RenderSystems::PrepareResources));
}

#[allow(clippy::type_complexity)]
fn extract_eyes(
    cameras: Extract<Query<(&Camera, &GlobalTransform, Has<RenderInternal>), (With<Camera3d>, Without<PatinaInternal>)>>,
    scalability: Extract<Option<Res<RenderScalability>>>,
    mut extracted: ResMut<ExtractedEyes>,
) {
    let distance = scalability.as_ref().map_or_else(|| DisplacementScalability::default().max_distance, |s| s.displacement.max_distance);
    let active = cameras.iter().filter(|(camera, ..)| camera.is_active).map(|(_, at, preview)| (at.translation(), preview));
    extracted.0 = GpuEyes::new(active, distance);
}

fn write_eyes(extracted: Res<ExtractedEyes>, buffer: Res<ReliefEyes>, queue: Res<RenderQueue>, mut written: Local<Option<GpuEyes>>) {
    if *written != Some(extracted.0) {
        queue.write_buffer(&buffer.0, 0, bytemuck::bytes_of(&extracted.0));
        *written = Some(extracted.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_compatible_access() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(extract_eyes).initialize(&mut world);
        IntoSystem::into_system(write_eyes).initialize(&mut World::new());
    }

    #[test]
    fn the_cameras_of_the_level_come_before_the_previews() {
        let previews = (0..9).map(|k| (Vec3::splat(k as f32), true));
        let eyes = GpuEyes::new(previews.chain([(Vec3::new(1.0, 2.0, 3.0), false)]), 25.0);
        assert_eq!((eyes.count, eyes.eyes[0], eyes.eyes[1][3]), (8, [1.0, 2.0, 3.0, 25.0], -1.0));
        // A `u32` and then vectors: they begin at 16.
        assert_eq!(size_of::<GpuEyes>(), 16 + 16 * MAX_EYES);
    }
}
