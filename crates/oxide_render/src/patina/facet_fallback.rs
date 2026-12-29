//! Facet fallback meshes and distance-capped foliage proxies for Patina.
//!
//! Facet replaces `Mesh3d` with [`FacetMesh3d`] and packs terrain foliage into
//! [`FacetInstances`]. Patina's distance fields, surface-cache cards and
//! hardware ray tracing need ordinary indexed triangle meshes, so this module:
//! - caches one shared Bevy `Mesh` per `(AssetId<FacetAsset>, mesh_index)` from
//!   [`FacetAsset::fallback_mesh`], invalidated whenever the `FacetAsset` is
//!   reloaded or removed;
//! - maintains a distance-capped, count-capped set of hidden proxy entities
//!   ([`PatinaFoliageProxy`]) for nearby bulk foliage instances so trees and
//!   large bushes enter Patina's SDF, surface cache and hardware RT without
//!   stuttering as the camera moves.

use std::sync::Arc;

use bevy::camera::visibility::RenderLayers;
use bevy::light::NotShadowCaster;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;

use super::core::units;
use super::settings::{Patina, PatinaSettings};
use super::surface_cache::PatinaInternal;
use crate::facet::{FacetAsset, FacetInstances, FacetMesh3d, FarCopies};
use crate::material_graph::GraphMaterialAsset;

/// Camera displacement (metres) before re-evaluating the nearest foliage
/// instances when no `FacetInstances` batch changed. Avoids per-frame churn.
const FOLIAGE_HYSTERESIS_MOVE: f32 = 20.0;
/// Minimum wall-clock seconds between camera-motion foliage proxy resyncs so
/// fast camera flyovers do not saturate Patina's surface-cache capture queue.
const FOLIAGE_RESYNC_COOLDOWN: f32 = 1.0;
/// Maximum new foliage proxies spawned per camera-motion resync once the initial
/// set is populated. Keeps newly queued surface-cache cards below the backlog
/// burst threshold so moving the camera stays smooth without capture stutters.
const FOLIAGE_MAX_SPAWNS_PER_MOVE: usize = 8;
/// Extra distance multiplier given to already-active foliage proxies so trees
/// near the distance boundary do not flicker in and out as the camera moves.
const FOLIAGE_KEEP_MARGIN: f32 = 1.2;
/// Minimum world-space bounding radius (metres) for non-shadow-casting foliage
/// to enter Patina. Ground grass and small clutter (`cast_shadows = false`,
/// typically < 1 m) are skipped so they never displace trees from the proxy budget.
const FOLIAGE_MIN_UNSHADOWED_RADIUS: f32 = units::MIN_OBJECT_RADIUS * 5.0;

/// Shared Bevy `Mesh` built from `FacetAsset::fallback_mesh`, one per
/// `(AssetId<FacetAsset>, mesh_index)`.
#[derive(Resource, Default)]
pub struct FacetFallbackMeshes {
    meshes: HashMap<(AssetId<FacetAsset>, u32), Option<Handle<Mesh>>>,
    /// Changes when one is made or goes away.
    pub(super) revision: u64,
}

impl FacetFallbackMeshes {
    /// Cached fallback handle for `(asset, mesh)`, if it exists and has triangles.
    pub fn get(&self, asset: AssetId<FacetAsset>, mesh: u32) -> Option<&Handle<Mesh>> {
        self.meshes.get(&(asset, mesh)).and_then(Option::as_ref)
    }

    /// Cached fallback mesh `AssetId<Mesh>` for `(asset, mesh)`.
    pub fn mesh_id(&self, asset: AssetId<FacetAsset>, mesh: u32) -> Option<AssetId<Mesh>> {
        self.get(asset, mesh).map(Handle::id)
    }

    pub(super) fn count(&self) -> usize {
        self.meshes.len()
    }

    fn ensure(
        &mut self,
        asset_id: AssetId<FacetAsset>,
        mesh_index: u32,
        facets: &Assets<FacetAsset>,
        meshes: &mut Assets<Mesh>,
    ) {
        let key = (asset_id, mesh_index);
        if self.meshes.contains_key(&key) {
            return;
        }
        let Some(asset) = facets.get(asset_id) else {
            return;
        };
        let handle = asset
            .meshes
            .get(mesh_index as usize)
            .filter(|m| m.fallback.indices.len() >= 3)
            .map(|_| meshes.add(asset.fallback_mesh(mesh_index)));
        self.meshes.insert(key, handle);
        self.revision += 1;
    }
}

/// Hidden proxy entity representing one nearby bulk foliage instance
/// (`FacetInstances`) for Patina's SDF, surface cache and hardware RT.
///
/// Placed on `RenderLayers::none()` with `NotShadowCaster` so normal cameras
/// and shadow cascades never draw it; `CardCaptureCamera` temporarily adds its
/// capture layer when capturing the proxy's surface-cache cards.
#[derive(Component)]
pub(super) struct PatinaFoliageProxy;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProxyMaterialId {
    Standard(AssetId<StandardMaterial>),
    Graph(AssetId<GraphMaterialAsset>),
}

struct ActiveProxy {
    entity: Entity,
    mesh: AssetId<Mesh>,
    material: ProxyMaterialId,
    world_from_local: Mat4,
}

/// Cached per-batch summary so grass batches (tens of thousands of small
/// unshadowed instances) and far-away tree cells are skipped in O(1) without
/// walking every instance on each resync.
struct BatchSummary {
    /// Raw pointer of `Arc::as_ptr(&batch.instances)` + length + shadow flag
    /// used to detect when a cell's instance list was replaced.
    ptr: usize,
    len: usize,
    cast_shadows: bool,
    min: Vec3,
    max: Vec3,
    eligible: bool,
}

/// Persistent set of active [`PatinaFoliageProxy`] entities, keyed by
/// `(batch_entity, instance_index)` so surviving trees keep their entity ID
/// and warm surface-cache cards across camera movement.
#[derive(Resource, Default)]
struct FoliageProxies {
    active: HashMap<(Entity, u32), ActiveProxy>,
    summaries: HashMap<Entity, BatchSummary>,
    last_camera: Option<Vec3>,
    last_resync_secs: f32,
    dirty: bool,
    last_distance: f32,
    last_max_instances: u32,
    last_fallback_count: usize,
}

pub(super) fn build(app: &mut App) {
    app.init_resource::<FacetFallbackMeshes>()
        .init_resource::<FoliageProxies>()
        .add_systems(
            PostUpdate,
            (sync_facet_fallbacks, sync_foliage_proxies)
                .chain()
                .before(TransformSystems::Propagate)
                .in_set(super::PatinaPrepares),
        );
}

type InScene = (Without<crate::settings::RenderInternal>, Without<PatinaInternal>);

/// Builds and caches fallback `Mesh` assets for every `FacetMesh3d` and
/// `FacetInstances` referenced in the scene, and evicts stale entries when a
/// `FacetAsset` is modified or removed. Looks only at what is new, and at everything when an
/// asset arrives.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn sync_facet_fallbacks(
    mut fallbacks: ResMut<FacetFallbackMeshes>,
    mut events: MessageReader<AssetEvent<FacetAsset>>,
    facets: Option<Res<Assets<FacetAsset>>>,
    mut meshes: ResMut<Assets<Mesh>>,
    all_meshes: Query<&FacetMesh3d, InScene>,
    all_instances: Query<&FacetInstances, (Without<FarCopies>, InScene)>,
    new_meshes: Query<&FacetMesh3d, (Changed<FacetMesh3d>, InScene)>,
    new_instances: Query<&FacetInstances, (Changed<FacetInstances>, Without<FarCopies>, InScene)>,
    cameras: Query<(), With<Patina>>,
    mut looked: Local<bool>,
) {
    let mut everything = !*looked;
    for event in events.read() {
        everything = true;
        match event {
            AssetEvent::Modified { id } | AssetEvent::Removed { id } => {
                fallbacks.meshes.retain(|(asset, _), _| asset != id);
                fallbacks.revision += 1;
            }
            _ => {}
        }
    }
    *looked = !cameras.is_empty();
    let Some(facets) = facets.filter(|_| *looked) else { return };
    let mut used: HashSet<(AssetId<FacetAsset>, u32)> = HashSet::default();
    if everything {
        used.extend(all_meshes.iter().map(|facet| (facet.asset.id(), facet.mesh)));
        used.extend(all_instances.iter().map(|batch| (batch.asset.id(), batch.mesh)));
    } else {
        used.extend(new_meshes.iter().map(|facet| (facet.asset.id(), facet.mesh)));
        used.extend(new_instances.iter().map(|batch| (batch.asset.id(), batch.mesh)));
    }
    for (asset, mesh) in used {
        fallbacks.ensure(asset, mesh, &facets, &mut meshes);
    }
}

/// Approximate local-space bounding sphere radius from a `FacetAsset` mesh AABB.
fn local_radius(facets: &Assets<FacetAsset>, asset: AssetId<FacetAsset>, mesh: u32) -> Option<f32> {
    let data = facets.get(asset)?.meshes.get(mesh as usize)?;
    let min = Vec3::from_array(data.aabb_min);
    let max = Vec3::from_array(data.aabb_max);
    Some(0.5 * (max - min).length())
}

/// Synchronizes distance-capped [`PatinaFoliageProxy`] entities from
/// [`FacetInstances`] batches around the active Patina camera.
#[allow(clippy::too_many_arguments)]
fn sync_foliage_proxies(
    mut commands: Commands,
    time: Option<Res<Time<Real>>>,
    settings: Res<PatinaSettings>,
    fallbacks: Res<FacetFallbackMeshes>,
    facets: Option<Res<Assets<FacetAsset>>>,
    mut state: ResMut<FoliageProxies>,
    cameras: Query<(&Camera, &GlobalTransform), (With<Patina>, Without<super::surface_cache::CardCaptureCamera>)>,
    batches: Query<(Entity, &FacetInstances, &InheritedVisibility), (Without<FarCopies>, Without<crate::settings::RenderInternal>, Without<PatinaInternal>)>,
    changed_batches: Query<(), (Without<FarCopies>, Or<(Changed<FacetInstances>, Changed<InheritedVisibility>)>)>,
    mut removed_batches: RemovedComponents<FacetInstances>,
    mut facet_events: MessageReader<AssetEvent<FacetAsset>>,
) {
    let camera_pos = super::surface_cache::viewer_position(cameras.iter());
    let max_distance = settings.foliage_rt_distance.max(0.0);
    let max_instances = settings.foliage_rt_max_instances as usize;
    let now = time.map_or(f32::INFINITY, |t| t.elapsed_secs());

    let clear = |state: &mut FoliageProxies, commands: &mut Commands| {
        for (_, proxy) in state.active.drain() {
            commands.entity(proxy.entity).try_despawn();
        }
        state.last_camera = None;
    };

    let Some(camera) = camera_pos.filter(|_| max_distance > 0.0 && max_instances > 0) else {
        clear(&mut state, &mut commands);
        return;
    };
    let Some(facets) = facets else {
        clear(&mut state, &mut commands);
        return;
    };

    let any_removed = removed_batches.read().next().is_some();
    let any_facet_event = facet_events.read().any(|e| matches!(e, AssetEvent::Added { .. } | AssetEvent::Modified { .. } | AssetEvent::Removed { .. }));
    let settings_changed = (state.last_distance - max_distance).abs() > 1e-3
        || state.last_max_instances != settings.foliage_rt_max_instances
        || state.last_fallback_count != fallbacks.count();

    // Immediately drop proxies whose owning `FacetInstances` batch was despawned
    // (for example when terrain cells stream out), without triggering a full resync.
    if any_removed {
        state.active.retain(|(batch_entity, _), proxy| {
            if batches.contains(*batch_entity) {
                true
            } else {
                commands.entity(proxy.entity).try_despawn();
                false
            }
        });
        state.summaries.retain(|batch_entity, _| batches.contains(*batch_entity));
    }

    if !changed_batches.is_empty() || any_removed {
        state.dirty = true;
    }

    let initial = state.active.is_empty();
    let cooldown_ready = state.last_camera.is_none() || (now - state.last_resync_secs) >= FOLIAGE_RESYNC_COOLDOWN;
    let moved_enough = state
        .last_camera
        .is_none_or(|prev| prev.distance_squared(camera) >= FOLIAGE_HYSTERESIS_MOVE * FOLIAGE_HYSTERESIS_MOVE);
    // Terrain foliage streams cells in/out continuously as the camera moves, so
    // non-initial batch changes share the cooldown and incremental spawn cap
    // instead of firing every frame and saturating the surface-cache queue.
    let force_now = settings_changed || any_facet_event || (initial && state.dirty);
    let periodic_update = cooldown_ready && (moved_enough || state.dirty);

    if !force_now && !periodic_update {
        return;
    }

    let incremental = !initial && !settings_changed && !any_facet_event;
    state.last_camera = Some(camera);
    state.last_resync_secs = now;
    state.dirty = false;
    state.last_distance = max_distance;
    state.last_max_instances = settings.foliage_rt_max_instances;
    state.last_fallback_count = fallbacks.count();

    let enter_dist_sq = max_distance * max_distance;
    let keep_dist_sq = (max_distance * FOLIAGE_KEEP_MARGIN) * (max_distance * FOLIAGE_KEEP_MARGIN);

    struct Candidate {
        cast_shadows: bool,
        /// Lower is higher priority: squared distance divided by squared world radius
        /// (inverse solid angle), so closer and larger trees win first.
        score: f32,
        key: (Entity, u32),
        mesh: Handle<Mesh>,
        material: Handle<StandardMaterial>,
        graph_material: Option<Handle<GraphMaterialAsset>>,
        world_from_local: Mat4,
    }

    let mut candidates: Vec<Candidate> = Vec::new();
    for (batch_entity, batch, visibility) in &batches {
        if !visibility.get() || batch.instances.is_empty() {
            continue;
        }
        let Some(fallback_handle) = fallbacks.get(batch.asset.id(), batch.mesh) else {
            continue;
        };
        let Some(base_radius) = local_radius(&facets, batch.asset.id(), batch.mesh) else {
            continue;
        };
        let ptr = Arc::as_ptr(&batch.instances) as usize;
        let len = batch.instances.len();
        let summary = state.summaries.entry(batch_entity).or_insert_with(|| BatchSummary {
            ptr: 0,
            len: 0,
            cast_shadows: false,
            min: Vec3::ZERO,
            max: Vec3::ZERO,
            eligible: false,
        });
        if summary.ptr != ptr || summary.len != len || summary.cast_shadows != batch.cast_shadows {
            let mut min = Vec3::splat(f32::INFINITY);
            let mut max = Vec3::splat(f32::NEG_INFINITY);
            let mut eligible = batch.cast_shadows;
            for instance in batch.instances.iter() {
                let pos = Vec3::from(instance.world_from_local.translation);
                min = min.min(pos);
                max = max.max(pos);
                if !eligible {
                    let col_x = instance.world_from_local.matrix3.x_axis.length_squared();
                    let col_y = instance.world_from_local.matrix3.y_axis.length_squared();
                    let col_z = instance.world_from_local.matrix3.z_axis.length_squared();
                    if base_radius * col_x.max(col_y).max(col_z).sqrt() >= FOLIAGE_MIN_UNSHADOWED_RADIUS {
                        eligible = true;
                    }
                }
            }
            *summary = BatchSummary { ptr, len, cast_shadows: batch.cast_shadows, min, max, eligible };
        }
        if !summary.eligible {
            continue;
        }
        let closest = camera.clamp(summary.min, summary.max);
        if closest.distance_squared(camera) > keep_dist_sq {
            continue;
        }
        for (index, instance) in batch.instances.iter().enumerate() {
            let pos = Vec3::from(instance.world_from_local.translation);
            let dist_sq = pos.distance_squared(camera);
            let key = (batch_entity, index as u32);
            let limit_sq = if state.active.contains_key(&key) { keep_dist_sq } else { enter_dist_sq };
            if dist_sq > limit_sq {
                continue;
            }
            if instance.draw_distance > 0.0 && dist_sq > instance.draw_distance * instance.draw_distance {
                continue;
            }
            let col_x = instance.world_from_local.matrix3.x_axis.length_squared();
            let col_y = instance.world_from_local.matrix3.y_axis.length_squared();
            let col_z = instance.world_from_local.matrix3.z_axis.length_squared();
            let world_radius = base_radius * col_x.max(col_y).max(col_z).sqrt();
            if !batch.cast_shadows && world_radius < FOLIAGE_MIN_UNSHADOWED_RADIUS {
                continue;
            }
            let radius_sq = (world_radius * world_radius).max(0.01);
            candidates.push(Candidate {
                cast_shadows: batch.cast_shadows,
                score: dist_sq / radius_sq,
                key,
                mesh: fallback_handle.clone(),
                material: batch.material.clone(),
                graph_material: batch.graph_material.clone(),
                world_from_local: Mat4::from(instance.world_from_local),
            });
        }
    }

    if candidates.len() > max_instances {
        candidates.select_nth_unstable_by(max_instances, |a, b| {
            b.cast_shadows.cmp(&a.cast_shadows).then_with(|| a.score.total_cmp(&b.score))
        });
        candidates.truncate(max_instances);
    }
    if incremental {
        // Prioritize closest/largest trees when incrementally streaming in new proxies.
        candidates.sort_unstable_by(|a, b| {
            b.cast_shadows.cmp(&a.cast_shadows).then_with(|| a.score.total_cmp(&b.score))
        });
    }

    let wanted: HashSet<(Entity, u32)> = candidates.iter().map(|c| c.key).collect();
    state.active.retain(|key, proxy| {
        if wanted.contains(key) {
            true
        } else {
            commands.entity(proxy.entity).try_despawn();
            false
        }
    });

    let mut spawned_this_step = 0usize;
    for candidate in candidates {
        let mesh_id = candidate.mesh.id();
        let material_id = match &candidate.graph_material {
            Some(graph) => ProxyMaterialId::Graph(graph.id()),
            None => ProxyMaterialId::Standard(candidate.material.id()),
        };
        if let Some(existing) = state.active.get_mut(&candidate.key) {
            if existing.mesh != mesh_id || existing.material != material_id {
                let mut e = commands.entity(existing.entity);
                e.try_insert(Mesh3d(candidate.mesh));
                if let Some(graph) = candidate.graph_material {
                    e.try_remove::<MeshMaterial3d<StandardMaterial>>().try_insert(MeshMaterial3d(graph));
                } else {
                    e.try_remove::<MeshMaterial3d<GraphMaterialAsset>>().try_insert(MeshMaterial3d(candidate.material));
                }
                existing.mesh = mesh_id;
                existing.material = material_id;
            }
            if existing.world_from_local != candidate.world_from_local {
                let transform = Transform::from_matrix(candidate.world_from_local);
                commands.entity(existing.entity).try_insert((transform, GlobalTransform::from(transform)));
                existing.world_from_local = candidate.world_from_local;
            }
            continue;
        }
        if incremental && spawned_this_step >= FOLIAGE_MAX_SPAWNS_PER_MOVE {
            state.dirty = true;
            continue;
        }
        spawned_this_step += 1;
        let transform = Transform::from_matrix(candidate.world_from_local);
        let mut spawned = commands.spawn((
            Name::new("Patina Foliage Proxy"),
            PatinaInternal,
            PatinaFoliageProxy,
            NotShadowCaster,
            Mesh3d(candidate.mesh),
            RenderLayers::none(),
            transform,
            GlobalTransform::from(transform),
            Visibility::Visible,
        ));
        if let Some(graph) = candidate.graph_material {
            spawned.insert(MeshMaterial3d(graph));
        } else {
            spawned.insert(MeshMaterial3d(candidate.material));
        }
        let entity = spawned.id();
        state.active.insert(
            candidate.key,
            ActiveProxy { entity, mesh: mesh_id, material: material_id, world_from_local: candidate.world_from_local },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facet::core::{dag, encode, hierarchy, testmesh};
    use crate::facet::BulkInstance;
    use bevy::math::Affine3A;
    use std::sync::Arc;

    fn sample_facet_asset() -> FacetAsset {
        let mut source = testmesh::cube_sphere(8, glam::Vec3::ZERO, 1.0, 0.0);
        let d = dag::build(&mut source);
        let h = hierarchy::build(&d);
        let enc = encode::encode("Mesh0/Primitive0", &source, &d, &h, encode::DEFAULT_POSITION_PRECISION);
        FacetAsset::in_memory(vec![Arc::new(enc.mesh)], enc.streaming)
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(sync_facet_fallbacks).initialize(&mut World::new());
        IntoSystem::into_system(sync_foliage_proxies).initialize(&mut World::new());
    }

    #[test]
    fn fallback_cache_builds_once_and_evicts_on_modify() {
        let mut facets = Assets::<FacetAsset>::default();
        let mut meshes = Assets::<Mesh>::default();
        let handle = facets.add(sample_facet_asset());
        let id = handle.id();

        let mut cache = FacetFallbackMeshes::default();
        cache.ensure(id, 0, &facets, &mut meshes);
        let first = cache.mesh_id(id, 0).expect("fallback mesh created");
        assert!(meshes.get(first).is_some());

        // Calling ensure again reuses the exact same Mesh handle.
        cache.ensure(id, 0, &facets, &mut meshes);
        assert_eq!(cache.mesh_id(id, 0), Some(first));

        // Evicting on asset modification drops the cached entry.
        cache.meshes.retain(|(asset, _), _| *asset != id);
        assert!(cache.mesh_id(id, 0).is_none());
    }

    /// The object before its asset, the asset before its object, and a camera that comes last.
    #[test]
    fn every_mesh_has_its_simple_one_whoever_comes_first() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<FacetAsset>().init_asset::<Mesh>();
        app.init_resource::<FacetFallbackMeshes>().add_systems(PostUpdate, sync_facet_fallbacks);
        let has = |app: &App, asset: &Handle<FacetAsset>| app.world().resource::<FacetFallbackMeshes>().mesh_id(asset.id(), 0).is_some();
        let late = app.world().resource::<Assets<FacetAsset>>().reserve_handle();
        let early = app.world_mut().resource_mut::<Assets<FacetAsset>>().add(sample_facet_asset());
        for asset in [&late, &early] {
            app.world_mut().spawn(FacetMesh3d { asset: asset.clone(), mesh: 0 });
        }
        app.update();
        assert!(!has(&app, &early), "nobody looks");
        app.world_mut().spawn(Patina::default());
        app.update();
        assert!(has(&app, &early) && !has(&app, &late));
        app.world_mut().resource_mut::<Assets<FacetAsset>>().insert(late.id(), sample_facet_asset()).unwrap();
        app.update();
        app.update();
        assert!(has(&app, &late));
        let other = app.world_mut().resource_mut::<Assets<FacetAsset>>().add(sample_facet_asset());
        for _ in 0..3 {
            app.update();
        }
        assert!(!has(&app, &other));
        app.world_mut().spawn(FacetMesh3d { asset: other.clone(), mesh: 0 });
        app.update();
        assert!(has(&app, &other));
    }

    #[test]
    fn foliage_proxies_respect_distance_cap_and_skip_tiny_unshadowed_grass() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<Assets<FacetAsset>>();
        app.init_resource::<Assets<Mesh>>();
        app.init_resource::<Assets<StandardMaterial>>();
        app.init_resource::<Messages<AssetEvent<FacetAsset>>>();
        app.init_resource::<PatinaSettings>();
        app.init_resource::<FacetFallbackMeshes>();
        app.init_resource::<FoliageProxies>();
        app.add_systems(Update, (sync_facet_fallbacks, sync_foliage_proxies).chain());

        app.world_mut().resource_mut::<PatinaSettings>().foliage_rt_distance = 50.0;
        app.world_mut().resource_mut::<PatinaSettings>().foliage_rt_max_instances = 2;

        let asset = app.world_mut().resource_mut::<Assets<FacetAsset>>().add(sample_facet_asset());
        let mat = app.world_mut().resource_mut::<Assets<StandardMaterial>>().add(StandardMaterial::default());

        // Camera at origin.
        app.world_mut().spawn((Patina::default(), Camera::default(), GlobalTransform::IDENTITY));
        // The camera of the level while the editor looks through its own: not the viewer.
        app.world_mut().spawn((Patina::default(), Camera { is_active: false, ..default() }, GlobalTransform::from_xyz(80.0, 0.0, 0.0)));

        // 3 trees casting shadows at 10m, 20m, 80m (only 10m and 20m are within 50m; cap=2).
        let tree_instances = vec![
            BulkInstance { world_from_local: Affine3A::from_translation(Vec3::new(10.0, 0.0, 0.0)), draw_distance: 0.0, foot: default(), shift: Vec3::ZERO },
            BulkInstance { world_from_local: Affine3A::from_translation(Vec3::new(20.0, 0.0, 0.0)), draw_distance: 0.0, foot: default(), shift: Vec3::ZERO },
            BulkInstance { world_from_local: Affine3A::from_translation(Vec3::new(80.0, 0.0, 0.0)), draw_distance: 0.0, foot: default(), shift: Vec3::ZERO },
        ];
        app.world_mut().spawn((
            FacetInstances {
                asset: asset.clone(),
                mesh: 0,
                material: mat.clone(),
                graph_material: None,
                instances: Arc::new(tree_instances),
                cast_shadows: true,
                wind: 0.1,
                color_variation: 0.0,
                on_ground: default(),
                subsurface: 0.0,
            },
            InheritedVisibility::VISIBLE,
        ));

        // Ground grass (radius ≈ 0.8 m < 1.5 m, cast_shadows = false) right at 5 m: must be skipped.
        let grass_instances = vec![BulkInstance {
            world_from_local: Affine3A::from_scale_rotation_translation(Vec3::splat(0.45), Quat::IDENTITY, Vec3::new(5.0, 0.0, 0.0)),
            draw_distance: 40.0,
            foot: default(),
            shift: Vec3::ZERO,
        }];
        app.world_mut().spawn((
            FacetInstances {
                asset,
                mesh: 0,
                material: mat,
                graph_material: None,
                instances: Arc::new(grass_instances),
                cast_shadows: false,
                wind: 0.5,
                color_variation: 0.0,
                on_ground: default(),
                subsurface: 0.0,
            },
            InheritedVisibility::VISIBLE,
        ));

        app.update();

        let proxies: Vec<(Entity, &Mesh3d, &RenderLayers)> = app
            .world_mut()
            .query_filtered::<(Entity, &Mesh3d, &RenderLayers), With<PatinaFoliageProxy>>()
            .iter(app.world())
            .collect();
        assert_eq!(proxies.len(), 2, "expected 2 nearby shadow-casting trees and 0 tiny grass blades");
        for (_, _, layers) in &proxies {
            assert_eq!(*layers, &RenderLayers::none());
        }
    }
}
