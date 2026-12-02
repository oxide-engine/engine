//! Verifica di alpha mask e colori per vertice in Facet.
//!
//! Pannelli con una texture a fori (alpha mask 0,5) e un gradiente di colori
//! per vertice, uno grande vicino (raster hardware) e una griglia di piccoli
//! lontani (raster software), con ombre su un piano. La stessa geometria si
//! disegna come mesh di Bevy (`--bevy`) o come Facet: i due screenshot vanno
//! confrontati.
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
use oxide_render::facet::core::{dag, encode, hierarchy};
use oxide_render::facet::{FacetAsset, FacetMesh3d, FacetPlugin};

fn main() {
    App::new()
        .add_plugins((
            DefaultPlugins.set(WindowPlugin {
                primary_window: Some(Window { resolution: (1280, 720).into(), ..default() }),
                ..default()
            }),
            FacetPlugin,
        ))
        .add_systems(Startup, setup)
        .add_systems(Update, screenshot_and_exit)
        .run();
}

/// Pannello suddiviso con un gradiente di colori per vertice (rosso → blu
/// lungo x, alpha 1).
fn panel() -> Mesh {
    let mut mesh = Plane3d::new(Vec3::Z, Vec2::splat(1.0)).mesh().subdivisions(47).build();
    let Some(VertexAttributeValues::Float32x3(positions)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
        unreachable!()
    };
    let colors: Vec<[f32; 4]> = positions
        .iter()
        .map(|p| {
            let t = (p[0] + 1.0) * 0.5;
            [1.0 - t * 0.8, 0.4 + 0.4 * (p[1] * 3.0).sin().abs(), 0.2 + t * 0.8, 1.0]
        })
        .collect();
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh
}

/// La stessa mesh come sorgente di Facet.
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
    };
    source.validate().unwrap();
    let dag = dag::build(&source);
    let h = hierarchy::build(&dag);
    let precision = encode::effective_precision(&source, encode::DEFAULT_POSITION_PRECISION);
    let e = encode::encode("pannello", &source, &dag, &h, precision);
    FacetAsset::in_memory(vec![Arc::new(e.mesh)], e.streaming)
}

/// Texture a fori: cerchi trasparenti su una griglia 6×6, bordo morbido
/// (l'alpha mask lo taglia a 0,5), colore bianco.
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
        // `--opaque`: stessa scena senza alpha mask, per confronto.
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
    // Vicino: raster hardware. Lontano, piccoli: raster software.
    spawn(Transform::from_xyz(-0.6, 1.2, 0.0).with_rotation(Quat::from_rotation_y(0.5)));
    for i in 0..8 {
        for j in 0..4 {
            spawn(
                Transform::from_xyz(1.0 + i as f32 * 0.45, 0.3 + j as f32 * 0.45, -6.0)
                    .with_scale(Vec3::splat(0.2))
                    .with_rotation(Quat::from_rotation_y(-0.4)),
            );
        }
    }
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(40.0, 40.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.55, 0.55, 0.5))),
    ));
    commands.spawn((
        DirectionalLight { illuminance: 9000.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(2.0, 6.0, 4.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        Camera3d::default(),
        Msaa::Off,
        DepthPrepass,
        DeferredPrepass,
        Transform::from_xyz(0.5, 1.6, 4.0).looking_at(Vec3::new(0.6, 0.9, -1.0), Vec3::Y),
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
