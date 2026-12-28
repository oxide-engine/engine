use super::*;
use crate::store::begin_frame;
use bevy::asset::AssetEvent;
use bevy::camera::visibility::{NoCpuCulling, VisibilityPlugin};
use bevy::camera::{ComputedCameraValues, RenderTargetInfo};
use bevy::render::storage::ShaderBufferData;
use bevy::transform::TransformPlugin;

const PATH: &str = "hills.oxterrain";

/// What the render world has at the end of a frame: the buffer goes there only when its asset
/// is announced, the entities at once.
#[derive(Resource, Default)]
struct Drawn {
    patches: Vec<UVec4>,
    /// How many times each square of each terrain is drawn.
    cover: EntityHashMap<Vec<u8>>,
    chunks: usize,
    near: usize,
}

/// Stands for `update_materials`, which wants the assets of the material graphs.
fn materials(mut gpus: ResMut<TerrainGpus>, mut materials: ResMut<Assets<TerrainMaterial>>) {
    for gpu in gpus.terrains.values_mut().filter(|gpu| gpu.shader.is_none()) {
        let _ = materials.insert(&gpu.near_material, TerrainMaterial { base: default(), extension: default() });
        gpu.shader = Some(Handle::default());
    }
}

type Pieces<'w, 's> = Query<'w, 's, (Entity, Option<&'static TerrainChunk>, &'static Mesh3d, &'static MeshTag, &'static ViewVisibility, &'static GlobalTransform)>;

/// Draws as the GPU would, with what has reached it.
fn draw(
    mut drawn: ResMut<Drawn>,
    mut events: MessageReader<AssetEvent<ShaderBuffer>>,
    buffers: Res<Assets<ShaderBuffer>>,
    gpus: Res<TerrainGpus>,
    views: Res<Views>,
    terrains: Res<Terrains>,
    scene: Query<(Entity, &Terrain, &GlobalTransform)>,
    pieces: Pieces,
) {
    let changed = |event: &AssetEvent<ShaderBuffer>| {
        matches!(event, AssetEvent::Added { id } | AssetEvent::Modified { id } if *id == gpus.patches.id())
    };
    if events.read().filter(|event| changed(event)).count() > 0 {
        let Some(ShaderBufferData::Initialized { data, .. }) = buffers.get(&gpus.patches).map(|buffer| &buffer.data) else { panic!("no patches") };
        drawn.patches = data.chunks_exact(16).map(|b| UVec4::from_array(std::array::from_fn(|i| u32::from_le_bytes(b[i * 4..][..4].try_into().unwrap())))).collect();
    }
    drawn.cover.clear();
    (drawn.chunks, drawn.near) = (0, 0);
    for (entity, terrain, at) in &scene {
        let Some(state) = terrains.get(&normalize(&terrain.asset)) else { continue };
        let quads = state.data().size - 1;
        let mut cover = vec![0u8; (quads.x * quads.y) as usize];
        let mut add = |origin: UVec2, side: u32| {
            for y in origin.y..origin.y + side {
                for x in origin.x..origin.x + side {
                    cover[(y * quads.x + x) as usize] += 1;
                }
            }
        };
        let Some(view) = views.0.get(&entity) else { continue };
        for &piece in view.chunks.iter().chain(&view.near.entities) {
            let Ok((_, chunk, _, tag, visible, place)) = pieces.get(piece) else { continue };
            if !visible.get() {
                continue;
            }
            assert_eq!(place, at, "a piece is not where its terrain is");
            match chunk {
                Some(chunk) => {
                    drawn.chunks += 1;
                    add(chunk.coord * CHUNK_QUADS, CHUNK_QUADS);
                }
                None => {
                    drawn.near += 1;
                    let bits = drawn.patches[tag.value as usize];
                    assert_ne!(bits, UVec4::ZERO, "a patch is drawn that the GPU does not have");
                    add(bits.xy(), 1 << (bits.z & 15));
                }
            }
        }
        drawn.cover.insert(entity, cover);
    }
}

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin, VisibilityPlugin));
    order_systems(&mut app);
    app.init_asset::<Mesh>()
        .init_asset::<Image>()
        .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
        .init_asset::<Shader>()
        .init_asset::<ShaderBuffer>()
        .init_asset::<TerrainMaterial>()
        .init_resource::<Terrains>()
        .init_resource::<TerrainGpus>()
        .init_resource::<TerrainUploads>()
        .init_resource::<NearPipelines>()
        .init_resource::<Views>()
        .init_resource::<CurrentGround>()
        .init_resource::<Drawn>()
        .add_systems(Startup, create_grids)
        .add_systems(PostUpdate, begin_frame.in_set(TerrainSystems::Begin))
        .add_systems(PostUpdate, (update_textures, choose_ground, materials, update_chunks).chain().in_set(TerrainSystems::Render))
        .add_systems(Last, draw);
    let ground = app.world_mut().resource_scope(|world, mut images: Mut<Assets<Image>>| {
        GroundTexture::new(1, oxide_render::ground_pages::AtlasSize::NONE, &mut images, &mut world.resource_mut::<Assets<ShaderBuffer>>())
    });
    app.insert_resource(ground);
    let mut computed = ComputedCameraValues::default();
    computed.target_info = Some(RenderTargetInfo { physical_size: UVec2::new(1280, 720), scale_factor: 1.0 });
    app.world_mut().spawn((Camera3d::default(), Camera { computed, ..default() }, NoCpuCulling, Transform::default()));
    pipelines(&mut app, Pipelines::Ready);
    app
}

fn pipelines(app: &mut App, state: Pipelines) {
    app.world().resource::<NearPipelines>().0.lock().unwrap().insert(AssetId::default(), state);
}

/// A terrain with hills and relief, as large as two chunks and a half around the camera.
fn terrain(app: &mut App, path: &str, at: Vec3) -> Entity {
    let mut def = TerrainDef { chunks: [6, 6], ..default() };
    def.layers.iter_mut().for_each(|layer| layer.displacement = 0.08);
    let scale = Scale::new(&def);
    let mut data = TerrainData::flat(&def);
    for y in 0..data.size.y {
        for x in 0..data.size.x {
            let i = data.index(x, y);
            data.heights[i] = scale.value((x as f32 * 0.05).sin() * 6.0 + (y as f32 * 0.03).cos() * 9.0) as u16;
        }
    }
    app.world_mut().resource_mut::<Terrains>().insert(path, def, Some(data));
    app.world_mut().spawn((Terrain::new(path), Transform::from_translation(at))).id()
}

fn look_from(app: &mut App, eye: Vec3) {
    let mut cameras = app.world_mut().query_filtered::<&mut Transform, With<Camera3d>>();
    cameras.single_mut(app.world_mut()).unwrap().translation = eye;
}

/// Goes on by a frame, after which every square of the ground is drawn once.
fn frame(app: &mut App, what: &str) {
    app.update();
    let drawn = app.world().resource::<Drawn>();
    assert!(!drawn.cover.is_empty(), "{what}: no ground");
    for cover in drawn.cover.values() {
        let holes = cover.iter().filter(|&&times| times == 0).count();
        let twice = cover.iter().filter(|&&times| times > 1).count();
        assert_eq!((holes, twice), (0, 0), "{what}: squares without ground, and drawn twice, of {}", cover.len());
    }
}

fn counts(app: &App) -> (usize, usize) {
    let drawn = app.world().resource::<Drawn>();
    (drawn.chunks, drawn.near)
}

/// The path of the report: up and down between 5 and 60 metres. Then faster, and by jumps.
#[test]
fn the_ground_is_whole_while_the_camera_moves() {
    let mut app = app();
    terrain(&mut app, PATH, Vec3::ZERO);
    let mut seen = HashMap::<(usize, usize), usize>::default();
    for period in [120, 7] {
        for k in 0..period.max(40) {
            let wave = 0.5 - 0.5 * (k as f32 / period as f32 * std::f32::consts::TAU).cos();
            look_from(&mut app, Vec3::new(-90.0 + k as f32 * 0.3, 0.0, 5.0 + 55.0 * wave));
            frame(&mut app, &format!("frame {k} of {period}"));
            *seen.entry(counts(&app)).or_default() += 1;
        }
    }
    for k in 0..40u32 {
        let random = |n: u32| (n.wrapping_mul(2_654_435_761) >> 16) as f32 / 65535.0;
        look_from(&mut app, Vec3::new(random(k) - 0.5, random(k + 99) - 0.5, 0.0) * 380.0 + UP * (5.0 + 100.0 * random(k + 7)));
        frame(&mut app, &format!("jump {k}"));
        *seen.entry(counts(&app)).or_default() += 1;
    }
    assert!(seen.len() > 20 && seen.keys().any(|(_, near)| *near == 0) && seen.keys().any(|(_, near)| *near > 100), "{seen:?}");
}

/// From the first frame it is there, and when something other than the camera changes.
#[test]
fn the_ground_is_whole_when_the_scene_changes() {
    let mut app = app();
    look_from(&mut app, Vec3::new(3.0, 4.0, 20.0));
    let ground = terrain(&mut app, PATH, Vec3::ZERO);
    for k in 0..3 {
        frame(&mut app, &format!("born, frame {k}"));
    }
    assert!(counts(&app).1 > 0);

    app.world_mut().entity_mut(ground).get_mut::<Terrain>().unwrap().cast_shadows = false;
    for k in 0..3 {
        frame(&mut app, &format!("without shadows, frame {k}"));
    }
    app.world_mut().entity_mut(ground).get_mut::<Transform>().unwrap().translation = Vec3::new(40.0, -7.0, 2.0);
    for k in 0..3 {
        frame(&mut app, &format!("moved, frame {k}"));
    }

    // Hidden it disappears at once, chunks and patches.
    app.world_mut().entity_mut(ground).insert(Visibility::Hidden);
    app.update();
    assert_eq!(counts(&app), (0, 0));
    app.world_mut().entity_mut(ground).insert(Visibility::Inherited);
    frame(&mut app, "shown again");

    // Another grid.
    let mut def = app.world().resource::<Terrains>().get(PATH).unwrap().def().clone();
    def.chunks = [4, 5];
    app.world_mut().resource_mut::<Terrains>().get_mut(PATH).unwrap().replace(def, None);
    for k in 0..3 {
        frame(&mut app, &format!("another grid, frame {k}"));
    }
    assert!(counts(&app).1 > 0);
}

/// The patches of all the terrains are in one buffer: the ground goes from one to the other
/// and back, whichever comes first.
#[test]
fn the_ground_is_whole_from_a_terrain_to_the_next() {
    let mut app = app();
    terrain(&mut app, "west.oxterrain", Vec3::NEG_X * 200.0);
    terrain(&mut app, "east.oxterrain", Vec3::X * 200.0);
    for k in 0..60 {
        let side = if k / 5 % 2 == 0 { -1.0 } else { 1.0 };
        look_from(&mut app, Vec3::new(side * (30.0 + k as f32), 0.0, 15.0));
        frame(&mut app, &format!("frame {k}"));
        assert!(k < 2 || counts(&app).1 > 0, "frame {k}");
    }
}

/// Until the GPU can draw the patches the chunks stay, and if it never can too.
#[test]
fn the_chunks_stay_until_the_patches_can_be_drawn() {
    let mut app = app();
    pipelines(&mut app, Pipelines::Compiling);
    look_from(&mut app, Vec3::new(3.0, 4.0, 20.0));
    terrain(&mut app, PATH, Vec3::ZERO);
    for _ in 0..3 {
        app.update();
        assert_eq!(counts(&app).0, 36);
    }
    // They are in view: the GPU would never begin otherwise.
    assert!(counts(&app).1 > 0);
    pipelines(&mut app, Pipelines::Ready);
    frame(&mut app, "ready");
    assert!(counts(&app).0 < 36);
    pipelines(&mut app, Pipelines::Failed);
    frame(&mut app, "failed");
    assert_eq!(counts(&app), (36, 0));
}
