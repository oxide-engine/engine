//! Editing operations on entities, called by the editor over BRP: create
//! (Add menu), serialize and respawn groups (copy, paste, duplicate,
//! deletion with undo), change parent, add a component with its
//! default value.
//!
//! Groups travel in the scene format (see [`crate::scene`]): the
//! roots lose `ChildOf` and their parent travels separately, so a group
//! can be respawned under any parent.

use crate::primitives::{BaseColor, Shape};
use crate::scene;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;
use bevy::reflect::serde::TypedReflectSerializer;
use bevy::remote::BrpResult;
use oxide_axes::{DOWN, FORWARD, LOOK_FORWARD, UP};
use oxide_protocol::editing::{
    ComponentDefaults, ComponentDefaultsRequest, ComponentRef, CreateEntity, EntityKind, EntityList, PartInfo, Reparent, RootInfo, SerializedEntities,
    SpawnEntities, SpawnedEntities, methods,
};
use oxide_remote::editor::{EditorCamera, EditorState};
use oxide_remote::{AssetPart, EditorOnly, OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::Value;

/// Distance from the editor camera at which new entities appear.
const SPAWN_DISTANCE: f32 = 5.0;

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::ENTITY_CREATE, create_method)
        .with_method(methods::ENTITY_SERIALIZE, serialize_method)
        .with_method(methods::ENTITY_SPAWN, spawn_method)
        .with_method(methods::ENTITY_DESPAWN, despawn_method)
        .with_method(methods::ENTITY_REPARENT, reparent_method)
        .with_method(methods::COMPONENT_ADD_DEFAULT, add_default_method)
        .with_method(methods::COMPONENT_DEFAULTS, defaults_method)
}

fn json(value: impl serde::Serialize) -> BrpResult {
    serde_json::to_value(value).map_err(|err| internal_error(err.to_string()))
}

fn entity(bits: u64, world: &World) -> Result<Entity, bevy::remote::BrpError> {
    Entity::try_from_bits(bits)
        .filter(|entity| world.get_entity(*entity).is_ok())
        .ok_or_else(|| invalid_params(format!("entity {bits} does not exist")))
}

fn create_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: CreateEntity = parse_params(params)?;
    let parent = request.parent.map(|bits| entity(bits, world)).transpose()?;
    let parent = parent.map(|parent| crate::actors::methods::parent_for(world, parent));
    let ground = match request.viewport {
        Some(point) if parent.is_none() && request.position.is_none() => {
            let point = crate::instances::point_at(world, Some(Vec2::from_array(point))).map_err(internal_error)?;
            let snap = world.get_resource::<EditorState>().and_then(|state| state.snap.translate).filter(|step| *step > 0.0);
            // On the grid along the ground; the height is that of what is there.
            Some(snap.map_or(point, |step| ((point / step).round() * step).with_z(point.z)))
        }
        None if parent.is_none() && request.position.is_none() => request.ground.map(|at| ground_at(world, at.into())),
        _ => None,
    };
    let created = create_all(world, request.kind, parent, ground);
    if let Some(position) = request.position
        && let Some(mut transform) = world.get_mut::<Transform>(created[0])
    {
        transform.translation = position.into();
    }
    // In the window of an actor, everything that came is an object of the actor.
    if let Some(parent) = parent.filter(|parent| is_asleep(world, *parent)) {
        for &entity in &created {
            crate::actors::instance::adopt(world, entity, parent);
        }
    }
    json(EntityList { entities: created.into_iter().map(Entity::to_bits).collect() })
}

/// An object of an actor open in its window ([`crate::actors`]).
fn is_asleep(world: &World, entity: Entity) -> bool {
    world.get::<bevy::ecs::entity_disabling::Disabled>(entity).is_some()
}

/// Where an entity is: in the level, or in the actor whose window it is in.
fn place_of(world: &World, entity: Entity) -> GlobalTransform {
    if is_asleep(world, entity) { crate::actors::instance::place_of(world, entity) } else { world.get::<GlobalTransform>(entity).copied().unwrap_or_default() }
}

/// [`create_all`], without what comes with the entity.
pub fn create(world: &mut World, kind: EntityKind, parent: Option<Entity>) -> Entity {
    create_all(world, kind, parent, None)[0]
}

/// What is drawn on a landscape starts on it: where the middle of the view meets it, or under
/// `position`.
#[cfg(feature = "terrain")]
fn on_the_terrain(world: &mut World, position: Vec3) -> Vec3 {
    /// Farther than this the object would be too small to see.
    const REACH: f32 = 60.0;
    let view = world.query_filtered::<&GlobalTransform, With<EditorCamera>>().iter(world).next().copied();
    ask_the_terrain(world, |terrain| {
        view.and_then(|view| terrain.raycast(Ray3d::new(view.translation(), view.forward()), REACH))
            .or_else(|| terrain.point(position))
            .map(|point| point.position)
    })
    .unwrap_or(position)
}

/// The point of the landscape there, or of the plane at height 0 where there is none. Trees and
/// roofs do not count: seen from above, what is meant is the place.
pub(crate) fn ground_at(world: &mut World, at: Vec2) -> Vec3 {
    #[cfg(feature = "terrain")]
    if let Some(point) = ask_the_terrain(world, |terrain| terrain.point(at.extend(0.0))) {
        return point.position;
    }
    let _ = world;
    at.extend(0.0)
}

/// Where a player stands who starts at a point of the level, turned as the editor's camera is.
#[cfg(feature = "gameplay")]
pub(crate) fn player_at(world: &mut World, at: Vec2) -> Transform {
    let place = ground_at(world, at) + UP * PLAYER_HALF_HEIGHT;
    let view = world.query_filtered::<&Transform, With<EditorCamera>>().iter(world).next();
    let yaw = view.map_or(0.0, |view| oxide_axes::angles_of(view.rotation).0);
    Transform::from_translation(place).with_rotation(Quat::from_rotation_z(yaw))
}

#[cfg(feature = "terrain")]
fn ask_the_terrain<T>(world: &mut World, ask: impl FnOnce(&oxide_terrain::TerrainQuery) -> Option<T>) -> Option<T> {
    if !world.contains_resource::<oxide_terrain::Terrains>() {
        return None;
    }
    let mut state: bevy::ecs::system::SystemState<oxide_terrain::TerrainQuery> = bevy::ecs::system::SystemState::new(world);
    ask(&state.get(world).ok()?)
}

/// Creates an entity of the chosen type in front of the editor camera (or
/// at the parent's origin). The first is the entity; after it, the ones it needs
/// that are not its children.
pub fn create_all(world: &mut World, kind: EntityKind, parent: Option<Entity>, ground: Option<Vec3>) -> Vec<Entity> {
    #[allow(unused_mut)]
    let mut with_it: Vec<Entity> = Vec::new();
    let snap = world.get_resource::<EditorState>().and_then(|state| state.snap.translate);
    let world_position = world
        .query_filtered::<&GlobalTransform, With<EditorCamera>>()
        .iter(world)
        .next()
        .map(|camera| camera.translation() + camera.forward().as_vec3() * SPAWN_DISTANCE)
        .unwrap_or(Vec3::ZERO);
    let world_position = match snap {
        Some(step) if step > 0.0 => (world_position / step).round() * step,
        _ => world_position,
    };
    #[cfg(feature = "terrain")]
    let ground = match kind {
        EntityKind::GroundDecal | EntityKind::LandscapePath | EntityKind::Procedural if parent.is_none() => {
            Some(ground.unwrap_or_else(|| on_the_terrain(world, world_position)))
        }
        _ => ground,
    };
    let world_position = ground.map_or(world_position, |ground| ground + UP * rest_height(kind));
    let transform = match parent.and_then(|parent| world.get::<GlobalTransform>(parent).copied()) {
        Some(_) => Transform::default(),
        None => Transform::from_translation(world_position),
    };

    #[cfg(feature = "gameplay")]
    if matches!(kind, EntityKind::ThirdPersonPlayer | EntityKind::FirstPersonPlayer) {
        match make_player(world, kind, world_position, parent, ground) {
            Ok(made) => return made,
            Err(err) => error!("{}: {err}", kind.label()),
        }
    }
    #[cfg(feature = "gameplay")]
    if kind == EntityKind::PlayerStart {
        return make_start(world, world_position, parent, ground);
    }

    let mut entity = world.spawn((Name::new(kind.label()), transform, Visibility::default()));
    let gray = BaseColor::NEW_SHAPE;
    match kind {
        EntityKind::Empty => {}
        EntityKind::Cube => {
            entity.insert((Shape::Cuboid { size: Vec3::ONE }, gray));
        }
        EntityKind::Sphere => {
            entity.insert((Shape::Sphere { radius: 0.5 }, gray));
        }
        EntityKind::Plane => {
            entity.insert((Shape::Plane { size: Vec2::splat(4.0) }, gray));
        }
        EntityKind::Cylinder => {
            entity.insert((Shape::Cylinder { radius: 0.5, height: 1.0 }, gray));
        }
        EntityKind::Capsule => {
            entity.insert((Shape::Capsule { radius: 0.4, length: 1.0 }, gray));
        }
        // The actors that the simulation moves: they stand still in the editor and
        // fall at Play. Dropped from where they appear, in front of the camera.
        EntityKind::PhysicsCube => {
            entity.insert((Shape::Cuboid { size: Vec3::ONE }, gray));
        }
        EntityKind::PhysicsSphere => {
            entity.insert((Shape::Sphere { radius: 0.5 }, gray));
        }
        EntityKind::DirectionalLight => {
            entity.insert((
                directional_light(),
                Transform::from_translation(transform.translation).looking_to(Vec3::new(0.6, -0.4, -1.0), UP),
            ));
        }
        EntityKind::PointLight => {
            entity.insert(point_light());
        }
        EntityKind::SpotLight => {
            entity.insert((
                spot_light(),
                Transform::from_translation(transform.translation).looking_to(DOWN, FORWARD),
            ));
            // Empty: Details shows where its picture goes.
            #[cfg(feature = "render")]
            entity.insert(oxide_render::light_patterns::LightPattern::default());
        }
        EntityKind::Camera => {
            entity.insert((Camera3d::default(), transform.with_rotation(LOOK_FORWARD)));
        }
        // Twenty metres of gentle curve, and the camera that runs along it.
        EntityKind::CameraRail => {
            #[cfg(feature = "gameplay")]
            {
                use oxide_gameplay::prelude::{CameraRail, Spline};
                let path = [Vec3::new(-10.0, 0.0, 0.0), Vec3::new(-3.0, 2.5, 0.0), Vec3::new(4.0, -1.0, 1.0), Vec3::new(10.0, 1.0, 1.0)];
                entity.insert((Spline::path(path), transform.with_rotation(Quat::IDENTITY)));
                let rail = entity.id();
                entity.world_scope(|world| {
                    world.spawn((Name::new("Rail Camera"), CameraRail::default(), Transform::from_rotation(LOOK_FORWARD), Visibility::default(), ChildOf(rail)));
                });
            }
        }
        // Actors of the engine (above).
        EntityKind::ThirdPersonPlayer | EntityKind::FirstPersonPlayer | EntityKind::PlayerStart => {}
        // The renderer's entities: their look is given by the components of
        // `oxide_render` (without the `render` feature they stay empty).
        EntityKind::RenderSettings => {
            #[cfg(feature = "render")]
            entity.insert(oxide_render::settings::RenderSettings::default());
        }
        // At the origin, like the terrain. If the scene does not have a sun yet one is
        // created: the sky turns it according to the time.
        EntityKind::Sky => {
            #[cfg(feature = "render")]
            {
                entity.insert((oxide_render::sky::Sky::default(), Transform::default()));
                let has_sun = entity.world_scope(|world| world.query::<&DirectionalLight>().iter(world).next().is_some());
                if !has_sun {
                    with_it.push(entity.world_scope(|world| world.spawn((Name::new("Sun"), directional_light(), Transform::default())).id()));
                }
            }
        }
        // Ten metres around the point, fading to nothing at the edge.
        EntityKind::ZoneSphere => {
            #[cfg(feature = "render")]
            entity.insert(oxide_render::zones::ZoneSphere::default());
        }
        // An outline of eight points on a circle, to drag into shape.
        EntityKind::ZoneRegion => {
            #[cfg(feature = "render")]
            entity.insert((oxide_render::zones::ZoneRegion::default(), oxide_render::zones::Spline::circle(10.0, 8)));
        }
        // Water at the height of the point, so it shows in front of the camera.
        EntityKind::Ocean => {
            #[cfg(feature = "water")]
            entity.insert(oxide_water::WaterBody::ocean());
        }
        // A pond of 30 m to drag into shape.
        EntityKind::Lake => {
            #[cfg(feature = "water")]
            entity.insert((oxide_water::WaterBody::lake(), oxide_render::zones::Spline::circle(15.0, 10)));
        }
        // Forty metres of river, 6 wide, going forward and a little down.
        EntityKind::River => {
            #[cfg(feature = "water")]
            {
                let mut path = oxide_render::zones::Spline::path([
                    Vec3::new(-20.0, 0.0, 0.5),
                    Vec3::new(-5.0, 3.0, 0.2),
                    Vec3::new(10.0, -2.0, -0.2),
                    Vec3::new(20.0, 0.0, -0.5),
                ]);
                for point in &mut path.points {
                    point.width = 6.0;
                }
                entity.insert((oxide_water::WaterBody::river(), path));
            }
        }
        EntityKind::FlowDomain => {
            #[cfg(feature = "water")]
            entity.insert(oxide_water::FlowDomain::default());
        }
        EntityKind::FlowSource => {
            #[cfg(feature = "water")]
            entity.insert(oxide_water::FlowModifier::default());
        }
        EntityKind::FlowDrain => {
            #[cfg(feature = "water")]
            entity.insert(oxide_water::FlowModifier { kind: oxide_water::FlowModifierKind::Drain, ..default() });
        }
        EntityKind::FogVolume => {
            entity.insert((bevy::light::FogVolume::default(), transform.with_scale(Vec3::new(20.0, 20.0, 6.0))));
        }
        EntityKind::ReflectionProbe => {
            #[cfg(feature = "render")]
            entity.insert((oxide_render::probes::ReflectionProbe::default(), transform.with_scale(Vec3::new(20.0, 20.0, 10.0))));
        }
        EntityKind::Decal => {
            #[cfg(feature = "render")]
            entity.insert((oxide_render::decals::Decal::default(), transform.with_scale(Vec3::new(2.0, 2.0, 1.0))));
        }
        // Flat, whatever the view: the terrain gives it its slope.
        EntityKind::GroundDecal => {
            #[cfg(feature = "render")]
            entity.insert((
                oxide_render::decals::Decal { kind: oxide_render::decals::DecalKind::Ground, ..default() },
                transform.with_rotation(Quat::IDENTITY).with_scale(Vec3::new(2.0, 2.0, 1.0)),
            ));
        }
        // Twenty metres of path going forward: its points are dragged where it has to go.
        EntityKind::LandscapePath => {
            #[cfg(feature = "terrain")]
            {
                let mut points = [Vec3::new(-10.0, 0.0, 0.0), Vec3::new(-3.0, 1.5, 0.0), Vec3::new(4.0, -1.0, 0.0), Vec3::new(10.0, 0.0, 0.0)];
                if parent.is_none() {
                    entity.world_scope(|world| {
                        ask_the_terrain(world, |terrain| {
                            for point in &mut points {
                                point.z = terrain.point(world_position + *point)?.position.z - world_position.z;
                            }
                            Some(())
                        })
                    });
                }
                entity.insert((oxide_terrain::LandscapeSpline::default(), oxide_render::zones::Spline::path(points)));
            }
        }
        // Without a graph: it is chosen in Details (or a `.oxproc` dragged from the Content
        // Browser creates the object with its graph).
        EntityKind::Procedural => {
            #[cfg(feature = "terrain")]
            entity.insert(crate::procedural::ProceduralContent::default());
        }
        // Without a clip: it is chosen in the inspector (or a sound is dragged from the
        // Content Browser, which creates the emitter already with the clip).
        EntityKind::AudioEmitter => {
            #[cfg(feature = "audio")]
            entity.insert(oxide_audio::AudioEmitter::default());
        }
        EntityKind::ParticleEffect => {
            #[cfg(feature = "render")]
            entity.insert(oxide_render::vfx::ParticleEffect::default());
        }
        // Without a file: it is chosen in Details (or a `.ply`/`.spz` dragged
        // from the Content Browser creates the splat with its file).
        EntityKind::GaussianSplat => {
            #[cfg(feature = "render")]
            entity.insert(oxide_render::splat::GaussianSplat::default());
        }
        // The level's music, chosen in Level Settings.
        EntityKind::LevelSettings => {
            #[cfg(feature = "audio")]
            entity.insert(oxide_audio::music::LevelMusic::default());
        }
        EntityKind::LargeWorld => {
            entity.insert((crate::mosaic::LargeWorld::default(), Name::new(EntityKind::LevelSettings.label())));
        }
        // Without a document: it is chosen in the inspector (or an `.oxui` is dragged
        // from the Content Browser, which creates the root already with the document).
        EntityKind::UiRoot => {
            #[cfg(feature = "ui")]
            entity.insert(oxide_ui::UiRoot::default());
        }
        // At the origin: it is big, in front of the camera it would be out of place.
        EntityKind::Terrain => {
            #[cfg(feature = "terrain")]
            match entity.world_scope(|world| oxide_terrain::remote::new_asset(world, &Default::default())) {
                Ok(asset) => {
                    entity.insert((oxide_terrain::Terrain::new(asset), Transform::default()));
                }
                Err(err) => error!("terrain: {err}"),
            }
        }
        // Stage devices (Live module): they look along their -Z, like cameras.
        // Fixtures hang, so with no rotation they shine down.
        EntityKind::Fixture => {
            #[cfg(feature = "live")]
            entity.insert(oxide_live::stage::Fixture::default());
        }
        EntityKind::Projector => {
            #[cfg(feature = "live")]
            entity.insert((oxide_live::stage::Projector::default(), transform.with_rotation(LOOK_FORWARD)));
        }
        EntityKind::Screen => {
            // Towards who looks along X.
            #[cfg(feature = "live")]
            entity.insert((oxide_live::stage::Screen::default(), transform.with_rotation(Quat::from_rotation_z(std::f32::consts::PI))));
        }
        EntityKind::Laser => {
            #[cfg(feature = "live")]
            entity.insert((oxide_live::stage::LaserProjector::default(), transform.with_rotation(LOOK_FORWARD)));
        }
        // A box the size of an audience block, to scale.
        EntityKind::LaserZone => {
            #[cfg(feature = "live")]
            {
                entity.insert(oxide_live::stage::LaserZone::default());
                if let Some(mut transform) = entity.get_mut::<Transform>() {
                    transform.scale = Vec3::new(4.0, 6.0, 2.5);
                }
            }
        }
    }
    #[cfg(feature = "physics")]
    add_body(&mut entity, kind, parent);
    let id = entity.id();
    if let Some(parent) = parent {
        world.entity_mut(id).insert(ChildOf(parent));
    }
    with_it.insert(0, id);
    with_it
}

/// How high above the ground an object stands when it is put on it: a shape rests on
/// it, a volume starts from it, and what has no size is where it is of use.
fn rest_height(kind: EntityKind) -> f32 {
    match kind {
        EntityKind::Cube | EntityKind::Sphere | EntityKind::Cylinder | EntityKind::PhysicsCube | EntityKind::PhysicsSphere => 0.5,
        EntityKind::Capsule => 0.9,
        EntityKind::PointLight => 2.0,
        EntityKind::SpotLight | EntityKind::DirectionalLight | EntityKind::Fixture => 3.0,
        EntityKind::Camera | EntityKind::CameraRail | EntityKind::AudioEmitter | EntityKind::Projector | EntityKind::Laser => 1.5,
        EntityKind::Screen => 1.5,
        EntityKind::FogVolume => 3.0,
        EntityKind::ReflectionProbe => 5.0,
        EntityKind::LaserZone => 1.25,
        _ => 0.0,
    }
}

/// From the feet to the middle of the engine's players, where their origin is.
#[cfg(feature = "gameplay")]
const PLAYER_HALF_HEIGHT: f32 = 0.9;

/// A player ready for Play, as in the First Person and Third Person templates: an
/// instance of the engine's actor standing where the view looks, and the camera that
/// follows it, unless the level has one.
#[cfg(feature = "gameplay")]
fn make_player(world: &mut World, kind: EntityKind, in_front: Vec3, parent: Option<Entity>, ground: Option<Vec3>) -> Result<Vec<Entity>, String> {
    use crate::actors::engine::{FIRST_PERSON_PLAYER, THIRD_PERSON_PLAYER};
    let third = kind == EntityKind::ThirdPersonPlayer;
    let actor = if third { THIRD_PERSON_PLAYER } else { FIRST_PERSON_PLAYER };
    if let Some(parent) = parent {
        let asleep = is_asleep(world, parent);
        let player = crate::actors::instance::spawn_as(world, actor, Transform::default(), asleep)?;
        // An open actor adopts it with the rest of what was created.
        if !asleep {
            world.entity_mut(player).insert(ChildOf(parent));
        }
        return Ok(vec![player]);
    }
    let place = ground.or_else(|| crate::instances::surface_in_view(world)).map_or(in_front, |ground| ground + UP * PLAYER_HALF_HEIGHT);
    let player = crate::actors::instance::spawn_actor(world, actor, Transform::from_translation(place))?;
    let mut made = vec![player];
    made.extend(player_camera(world, place, third));
    Ok(made)
}

/// Where the player starts. In a level without a player it makes one, the engine's
/// seen from behind, and has the camera for it: Play works at once, and Details
/// says which actor to use instead.
#[cfg(feature = "gameplay")]
fn make_start(world: &mut World, in_front: Vec3, parent: Option<Entity>, ground: Option<Vec3>) -> Vec<Entity> {
    use oxide_gameplay::prelude::{PlayerPawn, PlayerStart};
    let name = Name::new(EntityKind::PlayerStart.label());
    if let Some(parent) = parent {
        return vec![world.spawn((name, PlayerStart::default(), Transform::default(), Visibility::default(), ChildOf(parent))).id()];
    }
    let place = ground.or_else(|| crate::instances::surface_in_view(world)).map_or(in_front, |ground| ground + UP * PLAYER_HALF_HEIGHT);
    let lonely = world.query_filtered::<(), Or<(With<PlayerPawn>, With<PlayerStart>)>>().iter(world).next().is_none();
    let actor = if lonely { crate::actors::engine::THIRD_PERSON_PLAYER.to_string() } else { String::new() };
    let start = PlayerStart { actor, ..default() };
    let mut made = vec![world.spawn((name, start, Transform::from_translation(place), Visibility::default())).id()];
    if lonely {
        made.extend(player_camera(world, place, true));
    }
    made
}

/// The camera is not a part of the player: the controllers place it in the world.
#[cfg(feature = "gameplay")]
fn player_camera(world: &mut World, feet: Vec3, third: bool) -> Option<Entity> {
    use oxide_gameplay::prelude::{CameraRail, Cameraman, FirstPersonCamera, FirstPersonController};
    let has_camera = if third {
        world.query_filtered::<(), With<Cameraman>>().iter(world).next().is_some()
    } else {
        world.query_filtered::<(), With<FirstPersonCamera>>().iter(world).next().is_some()
    };
    if has_camera {
        return None;
    }
    // The camera of the level, if it has one, already has the look of the level
    // (indirect light, field of view): the player's is a copy.
    let camera = world
        .query_filtered::<Entity, (With<Camera3d>, Without<EditorOnly>, Without<EditorCamera>, Without<CameraRail>, Without<Cameraman>, Without<FirstPersonCamera>)>()
        .iter(world)
        .next()
        .and_then(|model| duplicate(world, &[model]).into_iter().find(|(old, _)| *old == model))
        .map(|(_, copy)| copy)
        .unwrap_or_else(|| world.spawn((Camera3d::default(), Visibility::default())).id());
    let mut entity = world.entity_mut(camera);
    entity.remove::<ChildOf>();
    entity.insert(Name::new("Player Camera"));
    if third {
        let eye = feet + UP * 1.2 - FORWARD * 4.0;
        entity.insert((Cameraman::default(), Transform::from_translation(eye).looking_at(feet + UP * 0.6, UP)));
    } else {
        let eye = feet + UP * FirstPersonController::default().eye_height;
        entity.insert((FirstPersonCamera::default(), Transform::from_translation(eye).with_rotation(LOOK_FORWARD)));
    }
    Some(camera)
}

/// The body of the shapes: a shape placed in the level blocks
/// (a static body with a collider as large as the shape), a physics actor is
/// moved by the simulation. Both can be changed in Details (`RigidBody`) or removed.
/// Below something with a body, a shape is one more piece of that body.
#[cfg(feature = "physics")]
fn add_body(entity: &mut EntityWorldMut, kind: EntityKind, parent: Option<Entity>) {
    use oxide_physics::RigidBody;
    let body = match kind {
        EntityKind::Cube | EntityKind::Sphere | EntityKind::Plane | EntityKind::Cylinder | EntityKind::Capsule => RigidBody::Static,
        EntityKind::PhysicsCube | EntityKind::PhysicsSphere => RigidBody::Dynamic,
        _ => return,
    };
    let Some(shape) = entity.get::<Shape>().copied() else { return };
    entity.insert(shape.collider());
    let world = entity.world();
    let above = std::iter::successors(parent, |above| world.get::<ChildOf>(*above).map(ChildOf::parent));
    let piece = body == RigidBody::Static && above.into_iter().any(|above| world.get::<RigidBody>(above).is_some());
    if !piece {
        entity.insert(body);
    }
}

/// The roots of a set of entities: those without ancestors in the set.
pub(crate) fn roots_of(world: &World, entities: &[Entity]) -> Vec<Entity> {
    let set: EntityHashSet = entities.iter().copied().collect();
    entities
        .iter()
        .copied()
        .filter(|entity| {
            let mut current = world.get::<ChildOf>(*entity).map(ChildOf::parent);
            while let Some(ancestor) = current {
                if set.contains(&ancestor) {
                    return false;
                }
                current = world.get::<ChildOf>(ancestor).map(ChildOf::parent);
            }
            true
        })
        .collect()
}

/// The roots and all their descendants (with `Transform`, not the editor's).
fn with_descendants(world: &World, roots: &[Entity]) -> Vec<Entity> {
    let mut out = Vec::new();
    let mut stack: Vec<Entity> = roots.iter().rev().copied().collect();
    while let Some(entity) = stack.pop() {
        if world.get::<Transform>(entity).is_none()
            || world.get::<EditorOnly>(entity).is_some()
            || world.get::<AssetPart>(entity).is_some()
        {
            continue;
        }
        out.push(entity);
        if let Some(children) = world.get::<Children>(entity) {
            stack.extend(children.iter().rev());
        }
    }
    out
}

/// The new ids of the objects of instances that have been made again: they are told by
/// their place in the actor.
pub(crate) fn new_parts(world: &World, map: &EntityHashMap<Entity>, parts: &[PartInfo]) -> Vec<(u64, u64)> {
    let mut objects = EntityHashMap::default();
    let mut out = Vec::new();
    for part in parts {
        let Some(&new) = Entity::try_from_bits(part.instance).and_then(|old| map.get(&old)) else { continue };
        let objects = objects.entry(new).or_insert_with(|| crate::actors::instance::objects(world, new));
        if let Some(entity) = objects.get(&part.object) {
            out.push((part.entity, entity.to_bits()));
        }
    }
    out
}

/// The objects of the actor instances among `entities`.
pub(crate) fn instance_parts(world: &World, entities: &[Entity]) -> Vec<PartInfo> {
    let instances = entities.iter().filter(|entity| world.get::<crate::actors::ActorState>(**entity).is_some());
    let parts = instances.flat_map(|&instance| {
        let objects = crate::actors::instance::objects(world, instance).into_iter().filter(move |(_, entity)| *entity != instance);
        objects.map(move |(object, entity)| PartInfo { instance: instance.to_bits(), object, entity: entity.to_bits() })
    });
    let mut parts: Vec<PartInfo> = parts.collect();
    parts.sort_by(|a, b| (a.instance, &a.object).cmp(&(b.instance, &b.object)));
    parts
}

/// Serializes the given entities with their descendants.
pub fn serialize(world: &mut World, entities: &[Entity]) -> Result<SerializedEntities, String> {
    let roots = roots_of(world, entities);
    let all = with_descendants(world, &roots);
    let detach: EntityHashSet = roots.iter().copied().collect();
    let parts = instance_parts(world, &all);
    // The objects of an actor open in its window have numbers of another kind.
    let keys = if roots.iter().any(|root| is_asleep(world, *root)) { scene::Keys::Entities } else { scene::Keys::Objects };
    let (data, _) = scene::write_entities(world, all, &detach, keys)?;
    let roots = roots
        .iter()
        .map(|root| RootInfo {
            entity: root.to_bits(),
            parent: world.get::<ChildOf>(*root).map(|child_of| child_of.parent().to_bits()),
        })
        .collect();
    Ok(SerializedEntities { data, roots, parts })
}

fn serialize_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: EntityList = parse_params(params)?;
    let entities = request.entities.iter().map(|bits| entity(*bits, world)).collect::<Result<Vec<_>, _>>()?;
    json(serialize(world, &entities).map_err(internal_error)?)
}

/// Respawns a serialized group, putting each root back under the requested
/// parent (if it still exists) and moving it by `offset`.
pub fn spawn(world: &mut World, request: &SpawnEntities) -> Result<SpawnedEntities, String> {
    let parents = request.roots.iter().filter_map(|info| Entity::try_from_bits(info.parent?)).filter(|parent| world.get_entity(*parent).is_ok());
    let asleep = parents.into_iter().any(|parent| is_asleep(world, parent));
    let objects = scene::deserialize(world, &request.data)?;
    let map = scene::spawn_scene(world, &objects, asleep)?;
    let mut roots = Vec::new();
    for info in &request.roots {
        let Some(old) = Entity::try_from_bits(info.entity) else { continue };
        let Some(&new) = map.get(&old) else { continue };
        if let Some(offset) = request.offset
            && let Some(mut transform) = world.get_mut::<Transform>(new)
        {
            transform.translation += Vec3::from_array(offset);
        }
        let parent = info
            .parent
            .and_then(Entity::try_from_bits)
            .filter(|parent| world.get_entity(*parent).is_ok());
        if let Some(parent) = parent {
            world.entity_mut(new).insert(ChildOf(parent));
        }
        roots.push((info.entity, new.to_bits()));
    }
    let mut all: Vec<(u64, u64)> = map.iter().map(|(old, new)| (old.to_bits(), new.to_bits())).collect();
    all.extend(new_parts(world, &map, &request.parts));
    Ok(SpawnedEntities { roots, all })
}

/// Copies entities (with their descendants) under the same parents, as
/// Duplicate does: the pairs (original, copy) of every entity copied. Used by
/// Alt + gizmo drag in the editor ([`oxide_remote::editor::DuplicateHook`]).
pub fn duplicate(world: &mut World, entities: &[Entity]) -> Vec<(Entity, Entity)> {
    let result = serialize(world, entities).and_then(|group| spawn(world, &SpawnEntities { data: group.data, roots: group.roots, parts: Vec::new(), offset: None }));
    match result {
        Ok(spawned) => spawned
            .all
            .into_iter()
            .filter_map(|(old, new)| Some((Entity::try_from_bits(old)?, Entity::try_from_bits(new)?)))
            .collect(),
        Err(err) => {
            error!("duplicate: {err}");
            Vec::new()
        }
    }
}

fn spawn_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: SpawnEntities = parse_params(params)?;
    json(spawn(world, &request).map_err(internal_error)?)
}

fn despawn_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: EntityList = parse_params(params)?;
    let entities = request.entities.iter().map(|bits| entity(*bits, world)).collect::<Result<Vec<_>, _>>()?;
    // The objects of an actor go with their instance, or in the window of the actor.
    let is_root = |entity: Entity| is_asleep(world, entity) && world.get::<ChildOf>(entity).is_none();
    let entities: Vec<Entity> = entities.into_iter().filter(|entity| world.get::<AssetPart>(*entity).is_none() && !is_root(*entity)).collect();
    let serialized = serialize(world, &entities).map_err(internal_error)?;
    for root in roots_of(world, &entities) {
        if let Ok(entity) = world.get_entity_mut(root) {
            entity.despawn();
        }
    }
    json(serialized)
}

/// Changes parent keeping the world position. An entity cannot
/// become a child of itself or of one of its descendants.
pub fn reparent(world: &mut World, entities: &[Entity], parent: Option<Entity>) -> Vec<Entity> {
    let mut changed = Vec::new();
    let parent = parent.map(|parent| crate::actors::methods::parent_for(world, parent));
    for &entity in entities {
        // The place of a piece is decided by what it is a piece of.
        if world.get::<AssetPart>(entity).is_some() {
            continue;
        }
        // Nothing goes from the window of an actor to the level, or back.
        let top = |entity: Entity| std::iter::successors(Some(entity), |entity| world.get::<ChildOf>(*entity).map(ChildOf::parent)).last();
        if is_asleep(world, entity) && parent.and_then(top) != top(entity) || parent.is_some_and(|parent| is_asleep(world, parent) != is_asleep(world, entity)) {
            continue;
        }
        if Some(entity) == parent || world.get::<ChildOf>(entity).map(ChildOf::parent) == parent {
            continue;
        }
        if let Some(parent) = parent {
            let mut current = Some(parent);
            let mut cycle = false;
            while let Some(ancestor) = current {
                if ancestor == entity {
                    cycle = true;
                    break;
                }
                current = world.get::<ChildOf>(ancestor).map(ChildOf::parent);
            }
            if cycle {
                continue;
            }
        }
        let global = place_of(world, entity);
        let parent_global = parent.map(|parent| place_of(world, parent));
        let local = match parent_global {
            Some(parent_global) => global.reparented_to(&parent_global),
            None => global.compute_transform(),
        };
        let mut entity_mut = world.entity_mut(entity);
        entity_mut.insert(local);
        match parent {
            Some(parent) => {
                entity_mut.insert(ChildOf(parent));
            }
            None => {
                entity_mut.remove::<ChildOf>();
            }
        }
        changed.push(entity);
    }
    changed
}

fn reparent_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: Reparent = parse_params(params)?;
    let entities = request.entities.iter().map(|bits| entity(*bits, world)).collect::<Result<Vec<_>, _>>()?;
    let parent = request.parent.map(|bits| entity(bits, world)).transpose()?;
    let changed = reparent(world, &entities, parent);
    json(EntityList {
        entities: changed.into_iter().map(Entity::to_bits).collect(),
    })
}

/// Inserts a component with its reflected `Default` and returns the
/// inserted value, serialized as BRP serializes it.
fn add_default_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ComponentRef = parse_params(params)?;
    let target = entity(request.entity, world)?;
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let registration = registry
        .get_with_type_path(&request.component)
        .ok_or_else(|| invalid_params(format!("{} is not registered", request.component)))?;
    let default = registration
        .data::<ReflectDefault>()
        .ok_or_else(|| invalid_params(format!("{} has no default value", request.component)))?;
    let component = registration
        .data::<ReflectComponent>()
        .ok_or_else(|| invalid_params(format!("{} is not a component", request.component)))?;
    let value = editor_default(registration.type_id()).unwrap_or_else(|| default.default());
    component.insert(&mut world.entity_mut(target), value.as_partial_reflect(), &registry);
    serde_json::to_value(TypedReflectSerializer::new(value.as_partial_reflect(), &registry))
        .map_err(|err| internal_error(err.to_string()))
}

fn defaults_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ComponentDefaultsRequest = parse_params(params)?;
    json(component_defaults(world, &request.components))
}

/// Lights made in the editor cast shadows; Bevy's own default
/// has them off. A point light's shadow is a cube map: six shadow passes per
/// light, so many shadowed point lights cost more than spot lights.
pub fn point_light() -> PointLight {
    PointLight { shadow_maps_enabled: true, ..default() }
}

/// See [`point_light`]: a spot light's shadow is one shadow pass.
pub fn spot_light() -> SpotLight {
    SpotLight { shadow_maps_enabled: true, ..default() }
}

/// See [`point_light`]: the sun's shadow is the cascades of the view.
pub fn directional_light() -> DirectionalLight {
    DirectionalLight { shadow_maps_enabled: true, ..default() }
}

/// Where the editor's default value of a component is not the type's own
/// `Default` (the lights): what Add Component inserts and Reset to Default
/// goes back to.
fn editor_default(type_id: std::any::TypeId) -> Option<Box<dyn Reflect>> {
    use std::any::TypeId;
    if type_id == TypeId::of::<PointLight>() {
        Some(Box::new(point_light()))
    } else if type_id == TypeId::of::<SpotLight>() {
        Some(Box::new(spot_light()))
    } else if type_id == TypeId::of::<DirectionalLight>() {
        Some(Box::new(directional_light()))
    } else {
        None
    }
}

/// The default value of each component that has `ReflectDefault`, serialized
/// like `world.get_components` serves them (the editor's default where it has
/// its own, see [`editor_default`]).
pub fn component_defaults(world: &World, components: &[String]) -> ComponentDefaults {
    let registry = world.resource::<AppTypeRegistry>().read();
    let mut out = ComponentDefaults::default();
    for name in components {
        let Some(registration) = registry.get_with_type_path(name) else { continue };
        let Some(default) = registration.data::<ReflectDefault>() else { continue };
        let value = editor_default(registration.type_id()).unwrap_or_else(|| default.default());
        if let Ok(json) = serde_json::to_value(TypedReflectSerializer::new(value.as_partial_reflect(), &registry)) {
            out.defaults.insert(name.clone(), json);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_of_components() {
        let app = app();
        let transform = "bevy_transform::components::transform::Transform".to_owned();
        let defaults = component_defaults(app.world(), &[transform.clone(), "not::a::Type".to_owned()]);
        assert_eq!(defaults.defaults.len(), 1);
        assert_eq!(defaults.defaults[&transform]["scale"], serde_json::json!([1.0, 1.0, 1.0]));
    }

    #[test]
    fn lights_made_in_the_editor_cast_shadows() {
        let mut app = app();
        app.register_type::<PointLight>().register_type::<SpotLight>().register_type::<DirectionalLight>();
        let world = app.world_mut();
        let point = create(world, EntityKind::PointLight, None);
        let spot = create(world, EntityKind::SpotLight, None);
        let sun = create(world, EntityKind::DirectionalLight, None);
        assert!(world.get::<PointLight>(point).unwrap().shadow_maps_enabled);
        assert!(world.get::<SpotLight>(spot).unwrap().shadow_maps_enabled);
        assert!(world.get::<DirectionalLight>(sun).unwrap().shadow_maps_enabled);
        // A spot has room for a picture (and the picture is saved with the level).
        #[cfg(feature = "render")]
        assert!(world.entity(spot).contains::<oxide_render::light_patterns::LightPattern>() && !world.entity(point).contains::<oxide_render::light_patterns::LightPattern>());
        // Reset to Default and Add Component agree with the Add menu.
        let names = ["bevy_light::point_light::PointLight", "bevy_light::spot_light::SpotLight", "bevy_light::directional_light::DirectionalLight"].map(String::from);
        let defaults = component_defaults(world, &names);
        for name in &names {
            assert_eq!(defaults.defaults[name]["shadow_maps_enabled"], serde_json::json!(true), "{name}");
        }
    }

    /// What Details, the level file and the control API call the pattern of a light.
    #[cfg(feature = "render")]
    #[test]
    fn the_pattern_of_a_light_is_written_in_the_level() {
        use bevy::reflect::TypePath;
        use bevy::reflect::serde::{TypedReflectDeserializer, TypedReflectSerializer};
        use oxide_render::light_patterns::LightPattern;
        use serde::de::DeserializeSeed;

        let path = oxide_protocol::render::LIGHT_PATTERN;
        assert_eq!(path, LightPattern::type_path());
        assert!(crate::scene::is_authoring(path));
        let mut registry = bevy::reflect::TypeRegistry::new();
        registry.register::<LightPattern>();
        let pattern = LightPattern { image: "lights/road.png".into() };
        let value = serde_json::to_value(TypedReflectSerializer::new(&pattern, &registry)).unwrap();
        assert_eq!(value, serde_json::json!({ "image": "lights/road.png" }));
        let back = TypedReflectDeserializer::new(registry.get(std::any::TypeId::of::<LightPattern>()).unwrap(), &registry).deserialize(value).unwrap();
        assert_eq!(LightPattern::from_reflect(back.as_ref()), Some(pattern));
        // What the engine makes of it is not.
        assert!(!crate::scene::is_authoring("bevy_light::spot_light::SpotLightTexture"));
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(TransformPlugin);
        app.register_type::<Shape>()
            .register_type::<BaseColor>()
            .register_type::<Name>()
            .register_type::<EditorOnly>();
        app
    }

    #[test]
    fn a_group_round_trips_with_its_hierarchy_under_a_new_parent() {
        let mut app = app();
        let world = app.world_mut();
        let holder = world.spawn((Name::new("Holder"), Transform::from_xyz(10.0, 0.0, 0.0))).id();
        let root = world.spawn((Name::new("Root"), Transform::from_xyz(1.0, 0.0, 0.0), ChildOf(holder))).id();
        let child = world.spawn((Name::new("Child"), Transform::from_xyz(0.0, 1.0, 0.0), ChildOf(root))).id();

        // Selecting child and root copies the root only once.
        let serialized = serialize(world, &[child, root]).unwrap();
        assert_eq!(serialized.roots, vec![RootInfo { entity: root.to_bits(), parent: Some(holder.to_bits()) }]);

        let spawned = spawn(
            world,
            &SpawnEntities {
                data: serialized.data,
                parts: Vec::new(),
                roots: vec![RootInfo { entity: root.to_bits(), parent: None }],
                offset: Some([0.0, 0.0, 5.0]),
            },
        )
        .unwrap();
        assert_eq!(spawned.all.len(), 2);
        let new_root = Entity::from_bits(spawned.roots[0].1);
        assert!(world.get::<ChildOf>(new_root).is_none(), "no parent, as requested");
        assert_eq!(world.get::<Transform>(new_root).unwrap().translation, Vec3::new(1.0, 0.0, 5.0));
        let children = world.get::<Children>(new_root).expect("the hierarchy stays");
        assert_eq!(children.len(), 1);
        assert_eq!(world.get::<Name>(children[0]).unwrap().as_str(), "Child");
    }

    #[test]
    fn reparent_keeps_the_world_position_and_refuses_cycles() {
        let mut app = app();
        let world = app.world_mut();
        let parent = world.spawn(Transform::from_xyz(10.0, 0.0, 0.0)).id();
        let entity = world.spawn(Transform::from_xyz(1.0, 2.0, 3.0)).id();
        app.update();

        let world = app.world_mut();
        assert_eq!(reparent(world, &[entity], Some(parent)), vec![entity]);
        assert_eq!(world.get::<Transform>(entity).unwrap().translation, Vec3::new(-9.0, 2.0, 3.0));
        // The parent cannot become a child of its child.
        assert!(reparent(world, &[parent], Some(entity)).is_empty());
        app.update();

        let world = app.world_mut();
        assert_eq!(reparent(world, &[entity], None), vec![entity]);
        assert!(world.get::<ChildOf>(entity).is_none());
        assert_eq!(world.get::<Transform>(entity).unwrap().translation, Vec3::new(1.0, 2.0, 3.0));
    }

    #[cfg(feature = "physics")]
    #[test]
    fn shapes_block_and_physics_actors_are_dynamic() {
        use oxide_physics::{Collider, RigidBody};
        let mut app = app();
        let world = app.world_mut();
        let cube = create(world, EntityKind::Cube, None);
        assert_eq!(world.get::<RigidBody>(cube), Some(&RigidBody::Static));
        assert_eq!(world.get::<Collider>(cube), Some(&Collider::Cuboid { size: Vec3::ONE }));
        let falling = create(world, EntityKind::PhysicsCube, None);
        assert_eq!(world.get::<RigidBody>(falling), Some(&RigidBody::Dynamic));
        assert_eq!(world.get::<Collider>(falling), Some(&Collider::Cuboid { size: Vec3::ONE }));
        assert!(world.get::<Shape>(falling).is_some(), "a physics actor can be seen");
        let ball = create(world, EntityKind::PhysicsSphere, None);
        assert_eq!(world.get::<RigidBody>(ball), Some(&RigidBody::Dynamic));
        assert_eq!(world.get::<Collider>(ball), Some(&Collider::Sphere { radius: 0.5 }));
        // Below something with a body, a shape is a piece of it.
        let handle = create(world, EntityKind::Cube, Some(falling));
        assert!(world.get::<RigidBody>(handle).is_none());
        assert!(world.get::<Collider>(handle).is_some());
        // What is not a shape gets no body.
        let empty = create(world, EntityKind::Empty, None);
        assert!(world.get::<RigidBody>(empty).is_none());
        assert!(world.get::<Collider>(empty).is_none());
    }

    #[cfg(feature = "gameplay")]
    #[test]
    fn a_player_comes_with_a_camera_that_looks_like_the_level() {
        use oxide_gameplay::prelude::{Cameraman, FirstPersonCamera, FirstPersonController, ThirdPersonController};
        use oxide_physics::{CharacterController, RigidBody};
        let mut app = app();
        app.register_type::<Camera3d>().register_type::<Projection>();
        app.add_plugins((bevy::state::app::StatesPlugin, oxide_physics::OxidePhysicsPlugin, oxide_gameplay::OxideGameplayPlugin, crate::actors::plugin));
        let world = app.world_mut();
        let wide = Projection::Perspective(PerspectiveProjection { fov: 1.5, ..default() });
        let plain = world.spawn((Name::new("Camera"), Camera3d::default(), wide, Transform::default())).id();

        let created = create_all(world, EntityKind::ThirdPersonPlayer, None, None);
        let &[player, camera] = created.as_slice() else { panic!("a player and its camera") };
        assert!(world.get::<ThirdPersonController>(player).is_some() && world.get::<CharacterController>(player).is_some());
        assert_eq!(world.get::<RigidBody>(player), Some(&RigidBody::Kinematic));
        assert_eq!(world.get::<crate::actors::Actor>(player).unwrap().actor, "Third Person Player");
        assert!(world.get::<Cameraman>(camera).is_some());
        assert!(matches!(world.get::<Projection>(camera), Some(Projection::Perspective(view)) if view.fov == 1.5), "as the camera of the level");
        assert!(world.get::<Cameraman>(plain).is_none(), "the camera of the level stays as it was");
        // A second player shares the camera.
        assert_eq!(create_all(world, EntityKind::ThirdPersonPlayer, None, None).len(), 1);

        let created = create_all(world, EntityKind::FirstPersonPlayer, None, None);
        assert!(world.get::<FirstPersonController>(created[0]).is_some());
        assert!(world.get::<FirstPersonCamera>(created[1]).is_some() && world.get::<Cameraman>(created[1]).is_none());
    }

    #[cfg(feature = "gameplay")]
    #[test]
    fn a_player_start_makes_the_player_a_level_does_not_have() {
        use oxide_gameplay::prelude::{Cameraman, PlayerPawn, PlayerStart};
        let mut app = app();
        app.register_type::<Camera3d>().register_type::<Projection>();
        let world = app.world_mut();
        let created = create_all(world, EntityKind::PlayerStart, None, None);
        let &[start, camera] = created.as_slice() else { panic!("a start and the camera of its player") };
        assert_eq!(world.get::<PlayerStart>(start).unwrap().actor, "Third Person Player");
        assert!(world.get::<Cameraman>(camera).is_some());
        // Another start is only a place, and so is the first of a level with its player.
        let created = create_all(world, EntityKind::PlayerStart, None, None);
        assert_eq!((created.len(), world.get::<PlayerStart>(created[0]).unwrap().actor.as_str()), (1, ""));
        world.despawn(start);
        world.despawn(created[0]);
        world.spawn(PlayerPawn);
        let created = create_all(world, EntityKind::PlayerStart, None, None);
        assert_eq!((created.len(), world.get::<PlayerStart>(created[0]).unwrap().actor.as_str()), (1, ""));
    }

    #[cfg(feature = "physics")]
    #[test]
    fn colliders_have_the_size_of_their_shape() {
        use oxide_physics::Collider;
        assert_eq!(Shape::Capsule { radius: 0.4, length: 1.0 }.collider(), Collider::Capsule { radius: 0.4, height: 1.8 });
        assert_eq!(Shape::Cylinder { radius: 0.5, height: 2.0 }.collider(), Collider::Cylinder { radius: 0.5, height: 2.0 });
        let Collider::Cuboid { size } = (Shape::Plane { size: Vec2::new(4.0, 3.0) }).collider() else { panic!("a plane is a thin box") };
        assert_eq!((size.x, size.y), (4.0, 3.0));
        assert!(size.z > 0.0 && size.z < 0.1);
    }
}
