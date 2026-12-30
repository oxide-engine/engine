//! Check of alpha mask and per-vertex colors in Facet.
//!
//! Panels with a texture full of holes (alpha mask 0.5) and a gradient of
//! per-vertex colors, one big near (hardware raster) and a grid of small
//! far ones (software raster), with shadows on a plane. The same geometry is
//! drawn as a Bevy mesh (`--bevy`) or as Facet: the two screenshots are to be
//! compared.
//!
//! ```powershell
//! cargo run -p oxide_render --release --example facet_alpha -- --screenshot facet.png
//! cargo run -p oxide_render --release --example facet_alpha -- --bevy --screenshot bevy.png
//! ```

use std::sync::Arc;

use bevy::asset::RenderAssetUsages;
use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass};
use bevy::image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor};
use bevy::mesh::{Indices, VertexAttributeValues};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use oxide_render::axes::*;
use oxide_render::facet::core::{dag, encode, hierarchy};
use oxide_render::facet::{FacetAsset, FacetMesh3d, FacetPlugin};

fn main() {
    App::new()
        .add_plugins((
            DefaultPlugins.set(WindowPlugin {
                primary_window: Some(Window { resolution: (1280, 720).into(), ..default() }),
                ..default()
            }),
            AxesPlugin,
            FacetPlugin,
        ))
        .add_systems(Startup, setup)
        .add_systems(Update, screenshot_and_exit)
        .run();
}

/// A subdivided panel that faces +X, with a gradient of vertex colors (red on
/// the left of who looks at it, blue on the right; alpha 1).
fn panel() -> Mesh {
    let mut mesh = Plane3d::new(Vec3::Z, Vec2::splat(1.0)).mesh().subdivisions(47).z_up();
    let Some(VertexAttributeValues::Float32x3(positions)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
        unreachable!()
    };
    let colors: Vec<[f32; 4]> = positions
        .iter()
        .map(|p| {
            let t = (1.0 - p[1]) * 0.5;
            [1.0 - t * 0.8, 0.4 + 0.4 * (p[2] * 3.0).sin().abs(), 0.2 + t * 0.8, 1.0]
        })
        .collect();
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh
}

/// The same mesh as a Facet source.
fn facet_asset(mesh: &Mesh) -> FacetAsset {
    let attribute = |id| mesh.attribute(id).unwrap();
    let VertexAttributeValues::Float32x3(positions) = attribute(Mesh::ATTRIBUTE_POSITION) else { unreachable!() };
    let VertexAttributeValues::Float32x3(normals) = attribute(Mesh::ATTRIBUTE_NORMAL) else { unreachable!() };
    let VertexAttributeValues::Float32x2(uvs) = attribute(Mesh::ATTRIBUTE_UV_0) else { unreachable!() };
    let VertexAttributeValues::Float32x4(colors) = attribute(Mesh::ATTRIBUTE_COLOR) else { unreachable!() };
    let indices = match mesh.indices().unwrap() {
        Indices::U16(i) => i.iter().map(|&i| i as u32).collect(),
        Indices::U32(i) => i.clone(),
    };
    let mut source = dag::SourceMesh {
        positions: positions.clone(),
        normals: normals.clone(),
        uvs: uvs.clone(),
        colors: colors.clone(),
        indices,
        detail_floor: 0.0,
        solid: false,
    };
    source.validate().unwrap();
    let dag = dag::build(&mut source);
    let h = hierarchy::build(&dag);
    let precision = encode::effective_precision(&source, encode::DEFAULT_POSITION_PRECISION);
    let e = encode::encode("panel", &source, &dag, &h, precision);
    FacetAsset::in_memory(vec![Arc::new(e.mesh)], e.streaming)
}

/// Texture with holes: transparent circles on a 6×6 grid, soft edge
/// (the alpha mask cuts it at 0.5), white color.
fn holes() -> Image {
    let size = 256u32;
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let cell = size as f32 / 6.0;
            let fx = (x as f32 + 0.5) % cell / cell - 0.5;
            let fy = (y as f32 + 0.5) % cell / cell - 0.5;
            let d = (fx * fx + fy * fy).sqrt();
            let alpha = ((d - 0.3) * 20.0 + 0.5).clamp(0.0, 1.0);
            data.extend_from_slice(&[255, 255, 255, (alpha * 255.0) as u8]);
        }
    }
    let mut image = Image::new(
        Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        ..ImageSamplerDescriptor::linear()
    });
    image
}

fn setup(
    mut commands: Commands,
    mut facets: ResMut<Assets<FacetAsset>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let bevy = std::env::args().any(|a| a == "--bevy");
    let mesh = panel();
    let facet = facets.add(facet_asset(&mesh));
    let mesh = meshes.add(mesh);
    let material = materials.add(StandardMaterial {
        base_color_texture: Some(images.add(holes())),
        // `--opaque`: same scene without alpha mask, for comparison.
        alpha_mode: if std::env::args().any(|a| a == "--opaque") { AlphaMode::Opaque } else { AlphaMode::Mask(0.5) },
        double_sided: true,
        cull_mode: None,
        perceptual_roughness: 0.7,
        ..default()
    });
    let mut spawn = |transform: Transform| {
        if bevy {
            commands.spawn((Mesh3d(mesh.clone()), MeshMaterial3d(material.clone()), transform));
        } else {
            commands.spawn((FacetMesh3d { asset: facet.clone(), mesh: 0 }, MeshMaterial3d(material.clone()), transform));
        }
    };
    // Near, turned to the right: hardware raster. Far and small, turned to the
    // left: software raster.
    let towards_camera = |yaw: f32| Quat::from_rotation_z(yaw) * facing(BACK);
    spawn(Transform::from_xyz(0.0, -0.6, 1.2).with_rotation(towards_camera(-0.5)));
    for i in 0..8 {
        for j in 0..4 {
            spawn(
                Transform::from_xyz(6.0, 1.0 + i as f32 * 0.45, 0.3 + j as f32 * 0.45)
                    .with_scale(Vec3::splat(0.2))
                    .with_rotation(towards_camera(0.4)),
            );
        }
    }
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(40.0, 40.0).z_up())),
        MeshMaterial3d(materials.add(Color::srgb(0.55, 0.55, 0.5))),
    ));
    commands.spawn((
        DirectionalLight { illuminance: 9000.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(-4.0, 2.0, 6.0).looking_at(Vec3::ZERO, UP),
    ));
    commands.spawn((
        Camera3d::default(),
        Msaa::Off,
        DepthPrepass,
        DeferredPrepass,
        Transform::from_xyz(-4.0, 0.5, 1.6).looking_at(Vec3::new(1.0, 0.6, 0.9), UP),
    ));
}

fn screenshot_and_exit(mut commands: Commands, mut frame: Local<u32>, mut exit: MessageWriter<AppExit>) {
    let Some(path) = std::env::args().skip_while(|a| a != "--screenshot").nth(1) else { return };
    *frame += 1;
    if *frame == 90 {
        commands.spawn(Screenshot::primary_window()).observe(save_to_disk(path));
    }
    if *frame == 110 {
        exit.write(AppExit::Success);
    }
}
