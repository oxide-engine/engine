//! The shadow maps of spot and point lights are drawn when something in them changes.
//!
//! For Bevy (0.20.1) each of these maps, six for a point light, is a view like that of a
//! camera: at every frame it runs the whole `Core3d` schedule, some hundred systems of
//! which five have something to do. Eight lamps in a small level cost the CPU more than
//! the picture. Two things here:
//!
//! - they run a schedule of their own, [`LightShadowMap`], with those five;
//! - a light with nothing moving in front of it is not drawn again: its map is still in
//!   the texture, where the last drawing left it.
//!
//! What moves is found in the main world, by volumes and not by lists, so that Facet's
//! instances and Bevy's meshes count in the same way: a caster that moved, came, went or
//! changed its mesh, and one that moves by itself (a skeleton, a material that uses the
//! time, plants in the wind), wakes the lights that reach where it is or where it was.
//! A light that wakes is drawn for [`SETTLE`] frames more, for what arrives late (a
//! texture, a shader, the detail of a Facet mesh), and each still light is drawn once
//! every [`REFRESH`] frames all the same, a different one each time.

use bevy::camera::primitives::{Aabb, CubemapFrusta, Frustum, Sphere};
use bevy::camera::visibility::{RenderLayers, VisibilityRange, VisibilitySystems};
use bevy::core_pipeline::schedule::{Core3d, RootNonCameraView};
use bevy::ecs::entity::EntityHashMap;
use bevy::ecs::query::QueryData;
use bevy::ecs::schedule::ScheduleLabel;
use bevy::ecs::system::SystemParam;
use bevy::light::{NotShadowCaster, PointLight, SpotLight};
use bevy::math::{Affine3A, Vec3A};
use bevy::mesh::morph::MeshMorphWeights;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::pbr::{
    EARLY_SHADOW_PASS, ExtractedDirectionalLight, ShadowView, ViewShadowBindings, allocate_uniforms, early_gpu_preprocess,
    early_prepass_build_indirect_parameters, prepare_lights, shared_shadow_pass, unpack_bins,
};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::occlusion_culling::OcclusionCulling;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::view::{ExtractedView, RetainedViewEntity};
use bevy::render::{Render, RenderApp, RenderSystems};

use std::sync::atomic::{AtomicU32, Ordering};

use crate::facet::{FacetAsset, FacetInstances, FacetMesh3d, FarCopies};
use crate::material_graph::GraphMaterialAsset;
use crate::patina::surface_cache::CAPTURE_LAYER_BASE;
use crate::scalability::RenderScalability;

/// Frames a light is drawn for after the last change in front of it.
const SETTLE: u32 = 30;
/// A still light is drawn again once in this many frames.
const REFRESH: u32 = 64;

/// The shadow maps of spot and point lights in the last frame: drawn, and in all. A point
/// light has six.
#[derive(Resource, Clone, Default)]
pub struct LightShadowMaps(std::sync::Arc<(AtomicU32, AtomicU32)>);

impl LightShadowMaps {
    pub fn read(&self) -> (u32, u32) {
        (self.0.0.load(Ordering::Relaxed), self.0.1.load(Ordering::Relaxed))
    }
}

pub(crate) fn plugin(app: &mut App) {
    let maps = LightShadowMaps::default();
    app.insert_resource(maps.clone());
    app.init_resource::<LightChanges>().add_plugins(ExtractResourcePlugin::<LightChanges>::default()).add_systems(
        PostUpdate,
        find_changes.after(TransformSystems::Propagate).after(VisibilitySystems::CalculateBounds).after(VisibilitySystems::VisibilityPropagate),
    );
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .insert_resource(maps)
        .init_resource::<DrawnMaps>()
        .init_schedule(LightShadowMap)
        .init_schedule(StillShadowMap)
        .add_systems(
            LightShadowMap,
            (
                allocate_uniforms,
                unpack_bins,
                early_gpu_preprocess,
                early_prepass_build_indirect_parameters,
                shared_shadow_pass::<EARLY_SHADOW_PASS>,
                crate::facet::render::shared_shadow_pass,
            )
                .chain(),
        )
        .add_systems(Render, rest_still_lights.after(prepare_lights).in_set(RenderSystems::PrepareViews));
}

/// Draws the shadow map of a spot light, or a face of that of a point light.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct LightShadowMap;

/// Draws nothing: the map is there already.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct StillShadowMap;

/// For how many frames nothing has changed in front of each light with shadows.
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
struct LightChanges {
    enabled: bool,
    frame: u32,
    still_for: EntityHashMap<u32>,
}

/// Where something is, in the world.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Ball {
    centre: Vec3A,
    radius: f32,
}

impl Ball {
    fn touches(&self, other: &Self) -> bool {
        let reach = self.radius + other.radius;
        self.centre.distance_squared(other.centre) <= reach * reach
    }

    fn is_in(&self, frustum: &Frustum) -> bool {
        frustum.intersects_sphere(&Sphere { center: self.centre, radius: self.radius }, false)
    }
}

/// What a caster was when it was last looked at.
#[derive(Clone, PartialEq)]
struct Caster {
    /// `None`: it is not known how large it is.
    ball: Option<Ball>,
    transform: GlobalTransform,
    visible: bool,
    /// It changes without anything being written in its components.
    alive: bool,
    /// The lights of these layers alone see it.
    layers: RenderLayers,
}

#[derive(QueryData)]
struct CasterData {
    entity: Entity,
    transform: &'static GlobalTransform,
    visible: Option<&'static InheritedVisibility>,
    aabb: Option<&'static Aabb>,
    facet: Option<&'static FacetMesh3d>,
    bulk: Option<&'static FacetInstances>,
    mesh: Option<&'static Mesh3d>,
    graph: Option<&'static MeshMaterial3d<GraphMaterialAsset>>,
    layers: Option<&'static RenderLayers>,
    alive: (Has<SkinnedMesh>, Has<MeshMorphWeights>, Has<VisibilityRange>),
}

type IsCaster = (Or<(With<Mesh3d>, With<FacetMesh3d>, With<FacetInstances>)>, Without<NotShadowCaster>, Without<FarCopies>);

type CasterMoved = Or<(Changed<GlobalTransform>, Changed<InheritedVisibility>, Changed<Aabb>, Changed<RenderLayers>)>;

/// A new value here is a change, whatever it is.
type CasterReplaced = Or<(
    Changed<Mesh3d>,
    Changed<FacetMesh3d>,
    Changed<FacetInstances>,
    Changed<MeshMaterial3d<StandardMaterial>>,
    Changed<MeshMaterial3d<GraphMaterialAsset>>,
)>;

#[derive(SystemParam)]
struct Casters<'w, 's> {
    all: Query<'w, 's, CasterData, IsCaster>,
    moved: Query<'w, 's, Entity, (IsCaster, CasterMoved)>,
    replaced: Query<'w, 's, Entity, (IsCaster, CasterReplaced)>,
    without_shadow: Query<'w, 's, Entity, Added<NotShadowCaster>>,
    with_shadow: RemovedComponents<'w, 's, NotShadowCaster>,
    without_layers: RemovedComponents<'w, 's, RenderLayers>,
    gone: (RemovedComponents<'w, 's, Mesh3d>, RemovedComponents<'w, 's, FacetMesh3d>, RemovedComponents<'w, 's, FacetInstances>),
}

#[derive(SystemParam)]
struct CasterAssets<'w, 's> {
    facets: Option<Res<'w, Assets<FacetAsset>>>,
    graphs: Option<Res<'w, Assets<GraphMaterialAsset>>>,
    standard: Option<Res<'w, Assets<StandardMaterial>>>,
    meshes_changed: MessageReader<'w, 's, AssetEvent<Mesh>>,
    facets_changed: MessageReader<'w, 's, AssetEvent<FacetAsset>>,
    graphs_changed: MessageReader<'w, 's, AssetEvent<GraphMaterialAsset>>,
    standard_changed: MessageReader<'w, 's, AssetEvent<StandardMaterial>>,
}

/// The assets named by the events that change what is drawn.
fn changed_assets<A: Asset>(events: &mut MessageReader<AssetEvent<A>>) -> HashSet<AssetId<A>> {
    events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } | AssetEvent::LoadedWithDependencies { id } => Some(*id),
            _ => None,
        })
        .collect()
}

fn longest_axis(affine: &Affine3A) -> f32 {
    let axes = affine.matrix3;
    axes.x_axis.length().max(axes.y_axis.length()).max(axes.z_axis.length())
}

/// The ball around a box, in the world.
fn ball_of(aabb: &Aabb, transform: &GlobalTransform) -> Ball {
    let affine = transform.affine();
    Ball { centre: affine.transform_point3a(aabb.center), radius: aabb.half_extents.length() * longest_axis(&affine) }
}

/// The ball around the copies of a bulk instance.
fn ball_of_copies(bulk: &FacetInstances, facets: Option<&Assets<FacetAsset>>) -> Option<Ball> {
    let mesh = facets?.get(&bulk.asset)?.meshes.get(bulk.mesh as usize)?;
    let reach = Vec3::from(mesh.aabb_min).abs().max(Vec3::from(mesh.aabb_max).abs()).length();
    let (mut min, mut max, mut scale) = (Vec3::INFINITY, Vec3::NEG_INFINITY, 0.0f32);
    for copy in bulk.instances.iter() {
        let place = Vec3::from(copy.world_from_local.translation);
        min = min.min(place);
        max = max.max(place);
        scale = scale.max(longest_axis(&copy.world_from_local));
    }
    (scale > 0.0).then(|| Ball { centre: ((min + max) * 0.5).into(), radius: (max - min).length() * 0.5 + reach * scale })
}

/// The layers of a caster, without those that Patina adds for a moment to capture its cards:
/// no light has them.
pub(crate) fn layers_of(layers: Option<&RenderLayers>) -> RenderLayers {
    let Some(layers) = layers else { return RenderLayers::default() };
    if layers.bits().len() * 64 <= CAPTURE_LAYER_BASE {
        return layers.clone();
    }
    layers.iter().filter(|layer| *layer < CAPTURE_LAYER_BASE).fold(RenderLayers::none(), RenderLayers::with)
}

impl CasterAssets<'_, '_> {
    fn look_at(&self, caster: &CasterDataItem) -> Caster {
        let facets = self.facets.as_deref();
        let moves_by_itself = |id: AssetId<GraphMaterialAsset>| {
            self.graphs.as_ref().and_then(|graphs| graphs.get(id)).is_some_and(|material| material.extension.moving_outline)
        };
        let in_the_wind = caster.bulk.is_some_and(|bulk| {
            bulk.wind > 0.0 || bulk.on_ground.relief > 0.0 || bulk.graph_material.as_ref().is_some_and(|graph| moves_by_itself(graph.id()))
        });
        let mut ball = match (caster.bulk, caster.facet) {
            (Some(bulk), _) => ball_of_copies(bulk, facets),
            (_, Some(facet)) => facets.and_then(|facets| facets.get(&facet.asset)).and_then(|asset| asset.meshes.get(facet.mesh as usize)).map(|mesh| {
                ball_of(&Aabb::from_min_max(mesh.aabb_min.into(), mesh.aabb_max.into()), caster.transform)
            }),
            _ => caster.aabb.map(|aabb| ball_of(aabb, caster.transform)),
        };
        let (skinned, morphed, by_distance) = caster.alive;
        if skinned || morphed {
            // The box is that of the pose at rest.
            ball = ball.map(|ball| Ball { radius: ball.radius * 2.0, ..ball });
        }
        Caster {
            ball,
            transform: *caster.transform,
            layers: layers_of(caster.layers),
            visible: caster.visible.is_none_or(|visible| visible.get()),
            alive: skinned || morphed || by_distance || in_the_wind || caster.graph.is_some_and(|graph| moves_by_itself(graph.id())),
        }
    }
}

/// Where something changed in this frame.
#[derive(Default)]
struct Disturbed {
    everywhere: bool,
    balls: Vec<(Ball, RenderLayers)>,
}

impl Disturbed {
    fn add(&mut self, caster: &Caster) {
        match caster.ball {
            _ if !caster.visible => {}
            Some(ball) => self.balls.push((ball, caster.layers.clone())),
            None => self.everywhere = true,
        }
    }

    fn reaches(&self, light: Option<&RenderLayers>, hit: impl Fn(&Ball) -> bool) -> bool {
        let light = light.unwrap_or_default();
        self.everywhere || self.balls.iter().any(|(ball, layers)| hit(ball) && layers.intersects(light))
    }
}

type Lights<'w, 's, L, F> = Query<'w, 's, (Entity, &'static L, Ref<'static, F>, &'static GlobalTransform, Option<Ref<'static, RenderLayers>>)>;

fn find_changes(
    mut changes: ResMut<LightChanges>,
    scalability: Option<Res<RenderScalability>>,
    mut known: Local<EntityHashMap<Caster>>,
    // Those that move by themselves.
    mut alive: Local<HashSet<Entity>>,
    mut casters: Casters,
    mut assets: CasterAssets,
    spots: Lights<SpotLight, Frustum>,
    points: Lights<PointLight, CubemapFrusta>,
) {
    let changes = &mut *changes;
    changes.frame = changes.frame.wrapping_add(1);
    changes.enabled = scalability.is_none_or(|s| s.shadows.still_lights);
    let mut disturbed = Disturbed::default();

    // The assets first: a caster whose mesh or material changed is looked at again.
    let meshes = changed_assets(&mut assets.meshes_changed);
    let facets = changed_assets(&mut assets.facets_changed);
    let graphs = changed_assets(&mut assets.graphs_changed);
    let standard = changed_assets(&mut assets.standard_changed);
    // Of a standard material only a cut-out has an outline of its own.
    disturbed.everywhere |= standard.iter().any(|id| {
        assets.standard.as_ref().and_then(|all| all.get(*id)).is_some_and(|material| material.alpha_mode != AlphaMode::Opaque)
    });
    let mut again: Vec<(Entity, bool)> = Vec::new();
    if !(meshes.is_empty() && facets.is_empty() && graphs.is_empty()) {
        again.extend(casters.all.iter().filter_map(|caster| {
            let changed = caster.mesh.is_some_and(|mesh| meshes.contains(&mesh.id()))
                || caster.facet.is_some_and(|facet| facets.contains(&facet.asset.id()))
                || caster.graph.is_some_and(|graph| graphs.contains(&graph.id()))
                || caster.bulk.is_some_and(|bulk| {
                    facets.contains(&bulk.asset.id()) || bulk.graph_material.as_ref().is_some_and(|graph| graphs.contains(&graph.id()))
                });
            changed.then_some((caster.entity, true))
        }));
    }
    again.extend(casters.replaced.iter().map(|entity| (entity, true)));
    again.extend(casters.with_shadow.read().map(|entity| (entity, true)));
    again.extend(casters.moved.iter().chain(casters.without_layers.read()).map(|entity| (entity, false)));
    for (entity, replaced) in again {
        let Ok(caster) = casters.all.get(entity) else { continue };
        let now = assets.look_at(&caster);
        let alive_now = now.alive;
        let before = known.insert(entity, now.clone());
        // A transform written again with the same value is not a movement.
        if replaced || before.as_ref() != Some(&now) {
            before.iter().chain([&now]).for_each(|caster| disturbed.add(caster));
        }
        if alive_now {
            alive.insert(entity);
        } else {
            alive.remove(&entity);
        }
    }

    let (meshes, facets, bulks) = &mut casters.gone;
    for entity in meshes.read().chain(facets.read()).chain(bulks.read()).chain(casters.without_shadow.iter()) {
        // A mesh taken by Facet leaves one component and has the other.
        if !casters.all.contains(entity) {
            alive.remove(&entity);
            if let Some(caster) = known.remove(&entity) {
                disturbed.add(&caster);
            }
        }
    }
    alive.iter().filter_map(|entity| known.get(entity)).for_each(|caster| disturbed.add(caster));

    let mut before = std::mem::take(&mut changes.still_for);
    let mut still_for = |light: Entity, changed: bool| {
        let frames = if changed { 0 } else { before.remove(&light).map_or(0, |frames| frames.saturating_add(1)) };
        changes.still_for.insert(light, frames);
    };
    for (light, spot, frustum, transform, layers) in &spots {
        if spot.shadow_maps_enabled {
            let reach = Ball { centre: transform.translation_vec3a(), radius: spot.range };
            let hit = |ball: &Ball| reach.touches(ball) && ball.is_in(&frustum);
            still_for(light, layers.as_ref().is_some_and(|layers| layers.is_changed()) || disturbed.reaches(layers.as_deref(), hit));
        }
    }
    for (light, point, _, transform, layers) in &points {
        if point.shadow_maps_enabled {
            let reach = Ball { centre: transform.translation_vec3a(), radius: point.range };
            still_for(light, layers.as_ref().is_some_and(|layers| layers.is_changed()) || disturbed.reaches(layers.as_deref(), |ball| reach.touches(ball)));
        }
    }
}

/// What a shadow map was drawn with: another place, lens or texture is another map.
#[derive(Clone, PartialEq)]
struct Drawn {
    /// It names the layer of the texture.
    name: String,
    texture: Option<bevy::render::render_resource::TextureId>,
    /// The cascades of the suns come before the spot lights in the same texture.
    cascades: usize,
    viewport: UVec4,
    world_from_view: GlobalTransform,
    clip_from_view: Mat4,
}

#[derive(Resource, Default)]
struct DrawnMaps(HashMap<RetainedViewEntity, Drawn>);

fn rest_still_lights(
    changes: Option<Res<LightChanges>>,
    mut drawn: ResMut<DrawnMaps>,
    mut views: Query<(&ShadowView, &ExtractedView, &mut RootNonCameraView, Has<OcclusionCulling>)>,
    suns: Query<&ExtractedDirectionalLight>,
    textures: Query<&ViewShadowBindings>,
    maps: Option<Res<LightShadowMaps>>,
) {
    let (mut redrawn, mut all) = (0, 0);
    let mut before = std::mem::take(&mut drawn.0);
    let textures = textures.iter().next();
    let cascades = suns.iter().filter(|sun| sun.shadow_maps_enabled).map(|sun| sun.cascade_shadow_config.bounds.len()).sum();
    for (shadow, view, mut root, occlusion) in &mut views {
        // Only what Bevy says is to be drawn as any other view, without the late phase of
        // the occlusion culling.
        if root.0 != Core3d.intern() || occlusion {
            continue;
        }
        let key = view.retained_view_entity;
        let light = key.main_entity.id();
        let now = Drawn {
            texture: textures.map(|bindings| {
                let spot = shadow.pass_name.starts_with("shadow_spot");
                if spot { bindings.directional_light_depth_texture.id() } else { bindings.point_light_depth_texture.id() }
            }),
            name: shadow.pass_name.clone(),
            cascades,
            viewport: view.viewport,
            world_from_view: view.world_from_view,
            clip_from_view: view.clip_from_view,
        };
        let same = before.remove(&key).is_some_and(|before| before == now) && now.texture.is_some();
        let still = changes.as_ref().is_some_and(|changes| {
            changes.enabled
                && changes.still_for.get(&light).is_some_and(|frames| *frames > SETTLE)
                && !(changes.frame.wrapping_add(light.index_u32().wrapping_mul(7)).wrapping_add(key.subview_index * 11)).is_multiple_of(REFRESH)
        });
        all += 1;
        redrawn += u32::from(!(same && still));
        root.0 = if same && still { StillShadowMap.intern() } else { LightShadowMap.intern() };
        drawn.0.insert(key, now);
    }
    if let Some(maps) = maps {
        maps.0.0.store(redrawn, Ordering::Relaxed);
        maps.0.1.store(all, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Level {
        app: App,
        lamp: Entity,
        near: Entity,
        far: Entity,
    }

    /// A lamp that reaches 10 m, a box next to it and one far away.
    fn level() -> Level {
        let mut app = App::new();
        app.init_resource::<LightChanges>()
            .add_message::<AssetEvent<Mesh>>()
            .add_message::<AssetEvent<FacetAsset>>()
            .add_message::<AssetEvent<GraphMaterialAsset>>()
            .add_message::<AssetEvent<StandardMaterial>>()
            .add_systems(PostUpdate, find_changes);
        let caster = |x: f32| {
            let aabb = Aabb::from_min_max(Vec3::splat(-0.5), Vec3::splat(0.5));
            (Mesh3d::default(), aabb, GlobalTransform::from_xyz(x, 0.0, 0.0))
        };
        let world = app.world_mut();
        let near = world.spawn(caster(3.0)).id();
        let far = world.spawn(caster(50.0)).id();
        let lamp = world
            .spawn((PointLight { range: 10.0, shadow_maps_enabled: true, ..default() }, CubemapFrusta::default(), GlobalTransform::IDENTITY))
            .id();
        app.update();
        Level { app, lamp, near, far }
    }

    impl Level {
        fn still_for(&mut self) -> u32 {
            self.app.update();
            self.app.world().resource::<LightChanges>().still_for[&self.lamp]
        }

        fn put(&mut self, caster: Entity, x: f32) {
            *self.app.world_mut().get_mut::<GlobalTransform>(caster).unwrap() = GlobalTransform::from_xyz(x, 0.0, 0.0);
        }
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(find_changes).initialize(&mut world);
        IntoSystem::into_system(rest_still_lights).initialize(&mut world);
    }

    #[test]
    fn a_lamp_rests_while_nothing_moves_near_it() {
        let mut level = level();
        assert_eq!((level.still_for(), level.still_for()), (1, 2));
        let far = level.far;
        level.put(far, 60.0);
        assert_eq!(level.still_for(), 3, "it does not reach there");
        let near = level.near;
        level.put(near, 3.0);
        assert_eq!(level.still_for(), 4, "the same place, written again");
        level.put(near, 4.0);
        assert_eq!(level.still_for(), 0);
        assert_eq!(level.still_for(), 1);
    }

    #[test]
    fn what_leaves_the_light_wakes_it_too() {
        let mut level = level();
        let near = level.near;
        level.put(near, 90.0);
        assert_eq!(level.still_for(), 0, "its shadow has to go");
        level.put(near, 95.0);
        assert_eq!(level.still_for(), 1);
        level.put(near, 2.0);
        assert_eq!(level.still_for(), 0);
        level.app.world_mut().despawn(near);
        assert_eq!(level.still_for(), 0);
        assert_eq!(level.still_for(), 1);
    }

    #[test]
    fn what_casts_no_shadow_does_not_count() {
        let mut level = level();
        let near = level.near;
        level.app.world_mut().entity_mut(near).insert(NotShadowCaster);
        assert_eq!(level.still_for(), 0, "its shadow has to go");
        level.put(near, 5.0);
        assert_eq!(level.still_for(), 1);
        level.app.world_mut().entity_mut(near).remove::<NotShadowCaster>();
        assert_eq!(level.still_for(), 0);
    }

    #[test]
    fn a_skeleton_keeps_the_lamp_awake() {
        let mut level = level();
        let near = level.near;
        level.app.world_mut().entity_mut(near).insert((SkinnedMesh::default(), Mesh3d::default()));
        assert_eq!((level.still_for(), level.still_for(), level.still_for()), (0, 0, 0));
    }

    #[test]
    fn a_capture_of_the_indirect_light_changes_no_shadow() {
        let mut level = level();
        level.still_for();
        let near = level.near;
        level.app.world_mut().entity_mut(near).insert(RenderLayers::default().with(CAPTURE_LAYER_BASE + 1));
        assert_eq!(level.still_for(), 2);
        level.app.world_mut().entity_mut(near).remove::<RenderLayers>();
        assert_eq!(level.still_for(), 3);
        // Other layers of the light's own are a change.
        level.app.world_mut().entity_mut(near).insert(RenderLayers::layer(5));
        assert_eq!(level.still_for(), 0, "its shadow has to go");
        level.app.world_mut().entity_mut(near).remove::<RenderLayers>();
        assert_eq!(level.still_for(), 0, "and come back");
    }

    #[test]
    fn a_mesh_that_changes_wakes_the_lamps_around_who_uses_it() {
        let mut level = level();
        level.still_for();
        let changed = AssetEvent::Modified { id: Mesh3d::default().id() };
        level.app.world_mut().write_message(changed);
        assert_eq!(level.still_for(), 0);
    }
}
