//! Reflection probes: local reflections and ambient light from a cubemap, as a
//! data component saved in the scene ([`ReflectionProbe`]).
//!
//! The probe is a volume (1×1×1 cube scaled by the `Transform`): the surfaces
//! inside take reflections and diffuse light from its cubemap, filtered on the
//! GPU by Bevy (`GeneratedEnvironmentMapLight`).
//!
//! **Bake** ([`BakeProbe`]): six HDR cameras at 90° at the position of the probe,
//! without tonemapping, render the scene; after a few frames (Facet and Patina
//! converge) the images are read from the GPU and reprojected into an
//! RGBA16F cubemap, saved as KTX2 in the Content and used right away by the probe.
//! The file is loaded from the Content after the import (`.ktx2` is copied as is).
//!
//! The cubemap is a usual one (Y up, front +Z, see [`crate::axes`]): its front
//! is the local +X of the probe, its top the local +Z. The six cameras keep
//! Bevy's picture ([`Unmirrored`]) and [`project`] reads them with it.

use std::path::PathBuf;

use bevy::asset::RenderAssetUsages;
use bevy::camera::{Hdr, ImageRenderTarget, RenderTarget};
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::light::{GeneratedEnvironmentMapLight, LightProbe};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::render_resource::{
    Extent3d, TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor, TextureViewDimension,
};
use bevy::render::view::Msaa;

use crate::axes::{BACK, DOWN, FORWARD, LEFT, RIGHT, UP, Unmirrored, cube_direction_back};
use crate::settings::{RenderInternal, SceneCapture};

#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
#[require(Transform, Visibility)]
pub struct ReflectionProbe {
    /// `.ktx2` cubemap in the Content (usually from a bake); empty = no effect.
    pub cubemap: String,
    /// Luminance of the cubemap, in cd/m² (like `GeneratedEnvironmentMapLight`).
    pub intensity: f32,
    /// Side of a face in the bake (power of two, from 32 to 2048).
    pub bake_resolution: u32,
}

impl Default for ReflectionProbe {
    fn default() -> Self {
        Self { cubemap: String::new(), intensity: 1.0, bake_resolution: 256 }
    }
}

/// Asks for the bake of the probe it is on: where to write the KTX2 and with which
/// Content path to find it again. The bake removes it when it finishes.
#[derive(Component, Clone, Debug)]
pub struct BakeProbe {
    pub output: Option<PathBuf>,
    pub logical: String,
}

/// The last bake finished or failed, for whoever asked for it (BRP, editor).
#[derive(Resource, Default, Clone, Debug)]
pub struct LastProbeBake {
    pub entity: Option<Entity>,
    pub logical: String,
    pub error: Option<String>,
    pub finished: bool,
}

/// Cubemaps already in memory by path (from the bakes of this run):
/// the probe uses them until the file is imported.
#[derive(Resource, Default)]
struct BakedCubemaps(HashMap<String, Handle<Image>>);

/// Frames to wait before reading the faces: Facet loads the pages,
/// Patina updates the light.
const BAKE_FRAMES: u32 = 30;

struct Bake {
    probe: Entity,
    size: u32,
    origin: Vec3,
    rotation: Quat,
    output: Option<PathBuf>,
    logical: String,
    cameras: Vec<Entity>,
    images: Vec<Handle<Image>>,
    frames: u32,
    faces: Vec<Option<Vec<u8>>>,
    readers: Vec<Entity>,
}

#[derive(Resource, Default)]
struct Bakes(Vec<Bake>);

pub struct ProbePlugin;

impl Plugin for ProbePlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<ReflectionProbe>()
            .init_resource::<BakedCubemaps>()
            .init_resource::<Bakes>()
            .init_resource::<LastProbeBake>()
            .add_observer(collect_face)
            .add_systems(PostUpdate, (start_bakes, advance_bakes, apply_probes).chain());
    }
}

/// The directions of the six cameras (axes of the world) with the top of their
/// pictures.
const CAMERA_AXES: [(Vec3, Vec3); 6] = [(FORWARD, UP), (BACK, UP), (RIGHT, UP), (LEFT, UP), (UP, FORWARD), (DOWN, FORWARD)];

fn start_bakes(
    mut commands: Commands,
    requests: Query<(Entity, &BakeProbe, &GlobalTransform, Option<&ReflectionProbe>)>,
    mut images: ResMut<Assets<Image>>,
    mut bakes: ResMut<Bakes>,
) {
    for (probe, request, transform, settings) in &requests {
        commands.entity(probe).remove::<BakeProbe>();
        if bakes.0.iter().any(|b| b.probe == probe) {
            continue;
        }
        let size = settings.map_or(256, |s| s.bake_resolution).clamp(32, 2048).next_power_of_two();
        let (_, rotation, origin) = transform.to_scale_rotation_translation();
        let mut cameras = Vec::new();
        let mut face_images = Vec::new();
        for (forward, up) in CAMERA_AXES {
            let mut image = Image::new_fill(
                Extent3d { width: size, height: size, depth_or_array_layers: 1 },
                TextureDimension::D2,
                &[0; 8],
                TextureFormat::Rgba16Float,
                RenderAssetUsages::default(),
            );
            image.texture_descriptor.usage =
                TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC | TextureUsages::TEXTURE_BINDING;
            let handle = images.add(image);
            let camera = commands
                .spawn((
                    Name::new("Probe Bake Camera"),
                    RenderInternal,
                    SceneCapture,
                    (Camera3d::default(), Unmirrored),
                    Camera { order: -100, clear_color: ClearColorConfig::Default, ..default() },
                    RenderTarget::Image(ImageRenderTarget::from(handle.clone())),
                    Hdr,
                    Msaa::Off,
                    Tonemapping::None,
                    Projection::Perspective(PerspectiveProjection {
                        fov: std::f32::consts::FRAC_PI_2,
                        aspect_ratio: 1.0,
                        near: 0.05,
                        ..default()
                    }),
                    Transform::from_translation(origin).looking_to(forward, up),
                ))
                .id();
            cameras.push(camera);
            face_images.push(handle);
        }
        bakes.0.push(Bake {
            probe,
            size,
            origin,
            rotation,
            output: request.output.clone(),
            logical: request.logical.clone(),
            cameras,
            images: face_images,
            frames: 0,
            faces: vec![None; 6],
            readers: Vec::new(),
        });
        info!("Probe: baking {probe} ({size}×{size} per face)");
    }
}

fn advance_bakes(
    mut commands: Commands,
    mut bakes: ResMut<Bakes>,
    mut images: ResMut<Assets<Image>>,
    mut baked: ResMut<BakedCubemaps>,
    mut probes: Query<&mut ReflectionProbe>,
    mut last: ResMut<LastProbeBake>,
) {
    let mut finished = Vec::new();
    for (index, bake) in bakes.0.iter_mut().enumerate() {
        bake.frames += 1;
        if bake.frames == BAKE_FRAMES {
            for (face, image) in bake.images.iter().enumerate() {
                let reader = commands.spawn((Name::new("Probe Bake Readback"), RenderInternal, Readback::texture(image.clone()), FaceOf(index, face))).id();
                bake.readers.push(reader);
            }
        }
        if bake.faces.iter().all(Option::is_some) {
            finished.push(index);
        } else if bake.frames > BAKE_FRAMES + 600 {
            finished.push(index);
        }
    }
    for index in finished.into_iter().rev() {
        let bake = bakes.0.remove(index);
        for entity in bake.cameras.iter().chain(&bake.readers) {
            if let Ok(mut e) = commands.get_entity(*entity) {
                e.despawn();
            }
        }
        *last = LastProbeBake { entity: Some(bake.probe), logical: bake.logical.clone(), error: None, finished: true };
        let Some(faces) = bake.faces.iter().map(|f| f.as_deref()).collect::<Option<Vec<&[u8]>>>() else {
            last.error = Some("the faces never came back from the GPU".into());
            warn!("Probe: baking {} failed, missing faces", bake.probe);
            continue;
        };
        let cube = assemble_cubemap(bake.size, bake.rotation, &faces);
        if let Some(output) = &bake.output {
            let ktx2 = ktx2_cubemap_rgba16f(bake.size, &cube);
            let written = output.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(output, &ktx2));
            if let Err(err) = written {
                last.error = Some(format!("cannot write {}: {err}", output.display()));
                warn!("Probe: cannot write {}: {err}", output.display());
            }
        }
        let mut image = Image::new(
            Extent3d { width: bake.size, height: bake.size, depth_or_array_layers: 6 },
            TextureDimension::D2,
            cube,
            TextureFormat::Rgba16Float,
            RenderAssetUsages::RENDER_WORLD,
        );
        image.texture_view_descriptor =
            Some(TextureViewDescriptor { dimension: Some(TextureViewDimension::Cube), ..default() });
        baked.0.insert(bake.logical.clone(), images.add(image));
        if let Ok(mut probe) = probes.get_mut(bake.probe)
            && probe.cubemap != bake.logical
        {
            probe.cubemap = bake.logical.clone();
        }
        info!("Probe: baked {} into {} ({} m from the origin)", bake.probe, bake.logical, bake.origin.length());
    }
}

#[derive(Component)]
struct FaceOf(usize, usize);

fn collect_face(event: On<ReadbackComplete>, mut commands: Commands, faces: Query<&FaceOf>, mut bakes: ResMut<Bakes>) {
    let Ok(&FaceOf(index, face)) = faces.get(event.entity) else { return };
    if let Some(bake) = bakes.0.get_mut(index)
        && bake.faces[face].is_none()
    {
        bake.faces[face] = Some(event.data.clone());
    }
    commands.entity(event.entity).remove::<Readback>();
}

/// The cubemap (faces +X, −X, +Y, −Y, +Z, −Z, RGBA16F) from the six pictures of
/// the cameras. Every texel takes its direction from the table of the faces
/// (Vulkan's), carries it into the world the way the shaders read a cubemap
/// ([`cube_direction_back`], then the rotation of the probe) and reads the pixel
/// of the camera of that axis.
pub fn assemble_cubemap(size: u32, rotation: Quat, faces: &[&[u8]]) -> Vec<u8> {
    let n = size as usize;
    let row = (n * 8).div_ceil(256) * 256;
    let mut out = vec![0u8; n * n * 8 * 6];
    for face in 0..6 {
        for j in 0..n {
            for i in 0..n {
                let uc = 2.0 * (i as f32 + 0.5) / n as f32 - 1.0;
                let vc = 2.0 * (j as f32 + 0.5) / n as f32 - 1.0;
                let d = match face {
                    0 => Vec3::new(1.0, -vc, -uc),
                    1 => Vec3::new(-1.0, -vc, uc),
                    2 => Vec3::new(uc, 1.0, vc),
                    3 => Vec3::new(uc, -1.0, -vc),
                    4 => Vec3::new(uc, -vc, 1.0),
                    _ => Vec3::new(-uc, -vc, -1.0),
                };
                let world = rotation * cube_direction_back(d);
                let (camera, x, y) = project(world);
                let px = (((x + 1.0) * 0.5 * n as f32) as usize).min(n - 1);
                let py = (((1.0 - y) * 0.5 * n as f32) as usize).min(n - 1);
                let src = &faces[camera][py * row + px * 8..py * row + px * 8 + 8];
                let dst = ((face * n + j) * n + i) * 8;
                out[dst..dst + 8].copy_from_slice(src);
            }
        }
    }
    out
}

/// The camera that sees `d` (its dominant axis) and the NDC of the point, in
/// Bevy's picture: the right is `forward × up`.
fn project(d: Vec3) -> (usize, f32, f32) {
    let a = d.abs();
    let camera = if a.x >= a.y && a.x >= a.z {
        if d.x > 0.0 { 0 } else { 1 }
    } else if a.y >= a.z {
        if d.y > 0.0 { 2 } else { 3 }
    } else if d.z > 0.0 {
        4
    } else {
        5
    };
    let (forward, up) = CAMERA_AXES[camera];
    let right = forward.cross(up);
    let depth = d.dot(forward);
    (camera, (d.dot(right) / depth).clamp(-1.0, 1.0), (d.dot(up) / depth).clamp(-1.0, 1.0))
}

/// KTX2 of an RGBA16F cubemap with a single level, without supercompression.
pub fn ktx2_cubemap_rgba16f(size: u32, faces: &[u8]) -> Vec<u8> {
    const VK_FORMAT_R16G16B16A16_SFLOAT: u32 = 97;
    // Data Format Descriptor: a basic block with four half float samples.
    let mut dfd_block = Vec::new();
    let samples = 4u32;
    let block_size = 24 + 16 * samples;
    dfd_block.extend_from_slice(&0u32.to_le_bytes()); // vendor 0, type 0 (basic)
    dfd_block.extend_from_slice(&2u16.to_le_bytes()); // version
    dfd_block.extend_from_slice(&(block_size as u16).to_le_bytes());
    dfd_block.extend_from_slice(&[1, 1, 1, 0]); // RGBSDA model, BT709, linear, alpha not premultiplied
    dfd_block.extend_from_slice(&[0, 0, 0, 0]); // 1×1×1×1 block
    dfd_block.extend_from_slice(&[8, 0, 0, 0, 0, 0, 0, 0]); // bytes per plane
    for (index, channel) in [0u8, 1, 2, 15].into_iter().enumerate() {
        dfd_block.extend_from_slice(&((index as u16) * 16).to_le_bytes()); // offset in bits
        dfd_block.push(15); // length in bits − 1
        dfd_block.push(channel | 0x80 | 0x40); // channel, float, signed
        dfd_block.extend_from_slice(&[0, 0, 0, 0]); // sample position
        dfd_block.extend_from_slice(&(-1.0f32).to_bits().to_le_bytes());
        dfd_block.extend_from_slice(&1.0f32.to_bits().to_le_bytes());
    }
    let dfd_total = 4 + dfd_block.len() as u32;

    let header_len = 12 + 9 * 4 + 4 * 4 + 2 * 8;
    let level_index_len = 3 * 8;
    let dfd_offset = (header_len + level_index_len) as u32;
    let data_offset = (dfd_offset + dfd_total).div_ceil(8) * 8;

    let mut out = Vec::with_capacity(data_offset as usize + faces.len());
    out.extend_from_slice(&[0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A]);
    for value in [VK_FORMAT_R16G16B16A16_SFLOAT, 2, size, size, 0, 0, 6, 1, 0] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    for value in [dfd_offset, dfd_total, 0, 0] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    for value in [data_offset as u64, faces.len() as u64, faces.len() as u64] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&dfd_total.to_le_bytes());
    out.extend_from_slice(&dfd_block);
    out.resize(data_offset as usize, 0);
    out.extend_from_slice(faces);
    out
}

/// Every probe with a cubemap gets `LightProbe` and the environment map.
fn apply_probes(
    mut commands: Commands,
    probes: Query<(Entity, &ReflectionProbe, Option<&GeneratedEnvironmentMapLight>)>,
    baked: Res<BakedCubemaps>,
    assets: Res<AssetServer>,
    mut built: Local<HashMap<Entity, ReflectionProbe>>,
) {
    let mut seen = Vec::new();
    for (entity, probe, current) in &probes {
        seen.push(entity);
        let baked_now = baked.0.get(&probe.cubemap);
        let stale = current.is_some_and(|c| baked_now.is_some_and(|b| &c.environment_map != b));
        if built.get(&entity) == Some(probe) && !stale {
            continue;
        }
        let mut e = commands.entity(entity);
        if probe.cubemap.trim().is_empty() {
            e.remove::<(LightProbe, GeneratedEnvironmentMapLight)>();
        } else {
            let map = baked_now.cloned().unwrap_or_else(|| assets.load(probe.cubemap.trim().to_owned()));
            e.insert((
                LightProbe::default(),
                GeneratedEnvironmentMapLight { environment_map: map, intensity: probe.intensity, ..default() },
            ));
        }
        built.insert(entity, probe.clone());
    }
    built.retain(|entity, _| seen.contains(entity));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every test picture has the colour of its camera: the assembled cubemap
    /// must show the right cameras on its faces.
    #[test]
    fn faces_of_the_cubemap() {
        let n = 32usize;
        let row = (n * 8).div_ceil(256) * 256;
        let faces: Vec<Vec<u8>> = (0..6u8).map(|c| vec![c + 1; row * n]).collect();
        let refs: Vec<&[u8]> = faces.iter().map(|f| f.as_slice()).collect();
        let cube = assemble_cubemap(n as u32, Quat::IDENTITY, &refs);
        let center = |face: usize| cube[((face * n + n / 2) * n + n / 2) * 8];
        // +X of the cubemap is the right of the world (camera 2), +Y its top
        // (camera 4), +Z its front (camera 0).
        assert_eq!([0, 1, 2, 3, 4, 5].map(center), [3, 4, 5, 6, 1, 2]);
        // With the probe turned right by 90° its front is the right of the world.
        let turned = assemble_cubemap(n as u32, Quat::from_rotation_z(90f32.to_radians()), &refs);
        assert_eq!(turned[((4 * n + n / 2) * n + n / 2) * 8], 3);
    }

    /// The front face reads from left to right and from top to bottom as a
    /// person who looks forward sees it, whatever the camera that took it.
    #[test]
    fn the_faces_are_not_mirrored() {
        use crate::axes::cube_direction;
        // What a texel of the assembled cubemap reads: the NDC of Bevy's picture.
        let read = |cube: Vec3| project(cube_direction_back(cube));
        // A little to the right (+X of the cubemap) and up, looking forward: the
        // unmirrored camera has the right of the world on the left of its picture.
        let (camera, x, y) = read(Vec3::new(0.2, 0.1, 1.0));
        assert_eq!(camera, 0);
        assert!(x < 0.0 && y > 0.0);
        // `project` agrees with a camera of Bevy aimed along the same axes.
        for (index, (forward, up)) in CAMERA_AXES.into_iter().enumerate() {
            let view = Transform::IDENTITY.looking_to(forward, up).rotation.inverse();
            let world = (forward + forward.cross(up) * 0.3 + up * 0.2).normalize();
            let (camera, x, y) = project(world);
            let v = view * world;
            assert_eq!(camera, index);
            assert!((x - v.x / -v.z).abs() < 1e-4 && (y - v.y / -v.z).abs() < 1e-4);
            assert!((cube_direction_back(cube_direction(world)) - world).length() < 1e-6);
        }
    }

    #[test]
    fn ktx2_has_header_and_data() {
        let data = vec![7u8; 4 * 4 * 8 * 6];
        let ktx = ktx2_cubemap_rgba16f(4, &data);
        assert_eq!(&ktx[..12], &[0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A]);
        assert_eq!(u32::from_le_bytes(ktx[12..16].try_into().unwrap()), 97);
        assert_eq!(u32::from_le_bytes(ktx[36..40].try_into().unwrap()), 6);
        assert!(ktx.ends_with(&data));
        let parsed = ktx2::Reader::new(&ktx).expect("readable KTX2");
        assert_eq!(parsed.header().face_count, 6);
        assert_eq!(parsed.levels().next().unwrap().data.len(), data.len());
    }
}
