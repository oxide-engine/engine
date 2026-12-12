//! Verifica di motion vector e normali del prepass sui pixel di Facet.
//!
//! Una sfera Facet a sinistra e una sfera mesh di Bevy a destra, simmetriche
//! rispetto alla camera, salgono della stessa quantità a ogni frame; una sfera
//! Facet ferma in alto al centro. Al frame 120 si leggono indietro le texture
//! del prepass e si stampano le medie per regione: le due sfere in moto devono
//! dare lo stesso motion vector (verticale; l'orizzontale è zero), la sfera
//! ferma zero, e le normali medie devono essere speculari.
//!
//! ```powershell
//! cargo run -p oxide_render --release --example facet_motion
//! ```

use std::sync::{Arc, Mutex};

use bevy::core_pipeline::core_3d::main_transparent_pass_3d;
use bevy::core_pipeline::prepass::{
    DeferredPrepass, DepthPrepass, MotionVectorPrepass, NormalPrepass, ViewPrepassTextures,
};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::{storage_buffer_sized, texture_2d};
use bevy::render::render_resource::{
    BindGroupEntries, BindGroupLayoutEntries, Buffer, BufferDescriptor, BufferUsages, ComputePassDescriptor, MapMode,
    PipelineCompilationOptions, PipelineLayoutDescriptor, PollType, RawComputePipelineDescriptor, ShaderModuleDescriptor,
    ShaderSource, ShaderStages, TextureSampleType,
};
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::{Render, RenderApp, RenderSystems};
use oxide_render::axes::*;
use oxide_render::facet::core::{dag, encode, hierarchy, testmesh};
use oxide_render::facet::{FacetAsset, FacetMesh3d, FacetPlugin};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const CAPTURE_FRAME: u32 = 120;
/// Salita per frame delle sfere in moto, in metri.
const STEP: f32 = 0.004;

fn main() {
    let mut app = App::new();
    app.add_plugins((
        DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window { resolution: (WIDTH, HEIGHT).into(), ..default() }),
            ..default()
        }),
        AxesPlugin,
        FacetPlugin,
    ))
    .add_systems(Startup, setup)
    .add_systems(Update, rise);
    let render_app = app.sub_app_mut(RenderApp);
    render_app
        .init_resource::<Capture>()
        .add_systems(Core3d, capture.after(main_transparent_pass_3d).in_set(Core3dSystems::MainPass))
        .add_systems(Render, analyze.in_set(RenderSystems::Cleanup));
    app.run();
}

fn build(mesh: dag::SourceMesh, name: &str) -> FacetAsset {
    let mut mesh = mesh;
    mesh.validate().unwrap();
    let dag = dag::build(&mesh);
    let h = hierarchy::build(&dag);
    let precision = encode::effective_precision(&mesh, encode::DEFAULT_POSITION_PRECISION);
    let e = encode::encode(name, &mesh, &dag, &h, precision);
    FacetAsset::in_memory(vec![Arc::new(e.mesh)], e.streaming)
}

#[derive(Component)]
struct Rise;

fn setup(
    mut commands: Commands,
    mut facets: ResMut<Assets<FacetAsset>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    // Senza rumore: la stessa sfera della mesh di Bevy.
    let sphere = facets.add(build(testmesh::cube_sphere(128, Vec3::ZERO, 1.0, 0.0), "sfera"));
    let material = materials.add(StandardMaterial { base_color: Color::srgb(0.7, 0.7, 0.7), ..default() });
    commands.spawn((
        FacetMesh3d { asset: sphere.clone(), mesh: 0 },
        MeshMaterial3d(material.clone()),
        Transform::from_xyz(0.0, -1.6, 0.0),
        Rise,
    ));
    commands.spawn((
        Mesh3d(meshes.add(Sphere::new(1.0).mesh().ico(6).unwrap())),
        MeshMaterial3d(material.clone()),
        Transform::from_xyz(0.0, 1.6, 0.0),
        Rise,
    ));
    commands.spawn((
        FacetMesh3d { asset: sphere, mesh: 0 },
        MeshMaterial3d(material),
        Transform::from_xyz(0.0, 0.0, 2.2).with_scale(Vec3::splat(0.4)),
    ));
    commands.spawn((DirectionalLight { illuminance: 8000.0, ..default() }, Transform::from_xyz(-6.0, 3.0, 8.0).looking_at(Vec3::ZERO, UP)));
    commands.spawn((
        Camera3d::default(),
        Msaa::Off,
        DepthPrepass,
        DeferredPrepass,
        NormalPrepass,
        MotionVectorPrepass,
        Transform::from_xyz(-6.0, 0.0, 0.8).looking_at(Vec3::new(0.0, 0.0, 0.8), UP),
    ));
}

/// Salita per frame (non per tempo): il motion vector atteso non dipende dal frame rate.
fn rise(mut q: Query<&mut Transform, With<Rise>>) {
    for mut t in &mut q {
        t.translation.z += STEP;
    }
}

#[derive(Resource, Default)]
struct Capture {
    frame: u32,
    buffers: Option<(Buffer, u32, u32)>,
}

/// Le texture del prepass non si possono copiare (niente COPY_SRC): una
/// compute le legge e le scrive in un buffer, due `vec4` per pixel (motion
/// vector, poi normale in [0,1]).
const COPY_SHADER: &str = r"
@group(0) @binding(0) var motion: texture_2d<f32>;
@group(0) @binding(1) var normal: texture_2d<f32>;
@group(0) @binding(2) var<storage, read_write> out: array<vec4<f32>>;
@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(motion);
    if any(id.xy >= size) { return; }
    let i = (id.y * size.x + id.x) * 2u;
    out[i] = vec4(textureLoad(motion, id.xy, 0).xy, 0.0, 0.0);
    out[i + 1u] = textureLoad(normal, id.xy, 0);
}
";

fn capture(
    view: ViewQuery<&ViewPrepassTextures>,
    mut state: ResMut<Capture>,
    device: Res<RenderDevice>,
    mut ctx: RenderContext,
) {
    state.frame += 1;
    if state.frame != CAPTURE_FRAME {
        return;
    }
    let prepass = view.into_inner();
    let (Some(motion), Some(normal)) = (prepass.motion_vectors.as_ref(), prepass.normal.as_ref()) else {
        panic!("la camera non ha le texture del prepass");
    };
    let size = prepass.size;
    let bytes = (size.width * size.height) as u64 * 32;
    let storage = device.create_buffer(&BufferDescriptor {
        label: Some("prepass_copy"),
        size: bytes,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("prepass_readback"),
        size: bytes,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let float = || texture_2d(TextureSampleType::Float { filterable: false });
    let entries =
        BindGroupLayoutEntries::sequential(ShaderStages::COMPUTE, (float(), float(), storage_buffer_sized(false, None)));
    let layout = device.create_bind_group_layout("prepass_copy", &entries);
    let module = device.create_and_validate_shader_module(ShaderModuleDescriptor {
        label: Some("prepass_copy"),
        source: ShaderSource::Wgsl(COPY_SHADER.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_compute_pipeline(&RawComputePipelineDescriptor {
        label: Some("prepass_copy"),
        layout: Some(&pipeline_layout),
        module: &module,
        entry_point: Some("main"),
        compilation_options: PipelineCompilationOptions::default(),
        cache: None,
    });
    let bind_group = device.create_bind_group(
        "prepass_copy",
        &layout,
        &BindGroupEntries::sequential((
            &motion.texture.default_view,
            &normal.texture.default_view,
            storage.as_entire_binding(),
        )),
    );
    let encoder = ctx.command_encoder();
    {
        let mut pass =
            encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("prepass_copy"), timestamp_writes: None });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(size.width.div_ceil(8), size.height.div_ceil(8), 1);
    }
    encoder.copy_buffer_to_buffer(&storage, 0, &readback, 0, None);
    state.buffers = Some((readback, size.width, size.height));
}

#[derive(Default, Debug)]
struct Region {
    pixels: u32,
    motion: Vec2,
    normal: Vec3,
    max_motion: f32,
}

fn analyze(mut state: ResMut<Capture>, device: Res<RenderDevice>) {
    let Some((buffer, width, height)) = state.buffers.take() else { return };
    let mapped = Arc::new(Mutex::new(false));
    let flag = mapped.clone();
    buffer.slice(..).map_async(MapMode::Read, move |r| {
        r.unwrap();
        *flag.lock().unwrap() = true;
    });
    let _ = device.poll(PollType::wait_indefinitely());
    assert!(*mapped.lock().unwrap());
    let data: Vec<f32> = bytemuck::cast_slice(&buffer.slice(..).get_mapped_range().unwrap()).to_vec();
    // Regioni: sfera Facet in moto (sinistra), mesh di Bevy in moto (destra),
    // sfera Facet ferma (colonna centrale, in alto).
    let mut regions = [Region::default(), Region::default(), Region::default()];
    let (mut covered, mut uncovered_motion) = (0u32, 0f32);
    for y in 0..height {
        for x in 0..width {
            let i = ((y * width + x) * 8) as usize;
            let mv = Vec2::new(data[i], data[i + 1]);
            // Bevy pulisce la normale a nero opaco: coperto = normale non nulla.
            if data[i + 4] == 0.0 && data[i + 5] == 0.0 && data[i + 6] == 0.0 {
                uncovered_motion = uncovered_motion.max(mv.length());
                continue;
            }
            covered += 1;
            let normal = Vec3::new(data[i + 4], data[i + 5], data[i + 6]) * 2.0 - 1.0;
            // La sfera ferma sta sopra le altre (fino a un terzo dell'altezza).
            let region = if y < height / 3 {
                2
            } else if x < width / 2 {
                0
            } else {
                1
            };
            let r = &mut regions[region];
            r.pixels += 1;
            r.motion += mv;
            r.normal += normal;
            r.max_motion = r.max_motion.max(mv.length());
        }
    }
    for r in &mut regions {
        if r.pixels > 0 {
            r.motion /= r.pixels as f32;
            r.normal /= r.pixels as f32;
        }
    }
    println!("pixel coperti {covered}, motion massimo fuori dalle mesh {uncovered_motion:e}");
    for (name, r) in ["Facet in moto", "Bevy in moto", "Facet ferma"].iter().zip(&regions) {
        println!(
            "{name:>14}: {:>7} pixel, motion medio ({:+.6e}, {:+.6e}), massimo {:.6e}, normale media ({:+.4}, {:+.4}, {:+.4})",
            r.pixels, r.motion.x, r.motion.y, r.max_motion, r.normal.x, r.normal.y, r.normal.z
        );
    }
    let (facet, bevy, still) = (&regions[0], &regions[1], &regions[2]);
    let dy = (facet.motion.y - bevy.motion.y).abs() / bevy.motion.y.abs().max(1e-9);
    // Salgono e basta: il motion orizzontale atteso è zero per entrambe.
    let dx = (facet.motion.x - bevy.motion.x).abs();
    println!("scarto: motion y {:.3}% (relativo), motion x {dx:.2e} (assoluto)", dy * 100.0);
    let ok = facet.pixels > 1000 && bevy.pixels > 1000 && still.pixels > 100 && dy < 0.01 && dx < 1e-6 && still.max_motion < 1e-6;
    println!("{}", if ok { "MOTION OK" } else { "MOTION FALLITO" });
    std::process::exit(if ok { 0 } else { 1 });
}
