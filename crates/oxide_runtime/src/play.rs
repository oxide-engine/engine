//! Play-In-Editor: Play starts the simulation from the game's
//! cameras; Stop halts it and puts the scene back exactly as it was before
//! Play (entities created or destroyed while playing included). Pause stays
//! `oxide.simulation.set`.
//!
//! The snapshot is in memory, not in the saved scene format: a
//! `DynamicWorld` with all the reflected components of the scene's entities,
//! asset handles included. When saving to disk many things are lost
//! (meshes and materials created by the game, glTF scenes spawned by `WorldAssetRoot`,
//! the meshes that Facet has taken over): for this reason Stop does not reload the
//! scene from scratch but restores it in place.
//!
//! On Stop:
//! - the entities that existed at Play and are still there keep their id, their
//!   children and internal state (glTF instances, Facet, Patina RT proxies); the
//!   authoring components are put back (those a scene saves: ours
//!   and Bevy's in [`scene::is_authoring`]) and the parent, and the
//!   authoring ones added while playing are removed;
//! - the entities created while playing are deleted, except the content that a glTF
//!   scene still loading at Play spawned afterwards (it belongs to the scene);
//! - the entities destroyed while playing are recreated with all their components (not
//!   the pieces of a destroyed glTF: its root respawns them).
//!
//! The editor knows from `play_revision` that the scene changed; Stop returns
//! the ids of the recreated entities, with which it updates undo and selection.

use crate::scene;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;
use bevy::reflect::{PartialReflect, ReflectMut, ReflectRef};
use bevy::remote::BrpResult;
use bevy::world_serialization::{DynamicEntity, DynamicWorld, DynamicWorldBuilder, WorldAssetRoot};
use oxide_protocol::editing::{PlayStart, PlayStarted, SceneRecovered, methods};
use oxide_remote::editor::EditorState;
use oxide_remote::{CurrentLevel, OxideRemotePlugin, internal_error};
use serde_json::Value;

/// The scene as it was at Play, what was selected, and the level that was
/// open (a `level.open` during Play changes it; Stop puts it back).
#[derive(Resource)]
struct PlaySnapshot(DynamicWorld, Vec<Entity>, Option<String>);

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::PLAY_START, start_method)
        .with_method(methods::PLAY_STOP, stop_method)
}

pub fn start(world: &mut World) -> Result<(), String> {
    if world.get_resource::<EditorState>().is_none() {
        return Err("Play-In-Editor needs the editor".to_owned());
    }
    if world.contains_resource::<PlaySnapshot>() {
        return Err("already playing".to_owned());
    }
    crate::actors::instance::spawn_waiting(world);
    crate::mosaic::level::play_started(world)?;
    let snapshot = snapshot(world);
    #[cfg(feature = "terrain")]
    oxide_terrain::remote::play_started(world);
    restart_scripts(world);
    let selection = world.resource::<EditorState>().selection.to_vec();
    let level = world.get_resource::<CurrentLevel>().and_then(|level| level.path.clone());
    world.insert_resource(PlaySnapshot(snapshot, selection, level));
    let mut state = world.resource_mut::<EditorState>();
    state.playing = true;
    state.play_revision += 1;
    state.select(Vec::new());
    world.resource_mut::<Time<Virtual>>().unpause();
    info!("play in editor: started");
    Ok(())
}

/// As [`start`], without a player: the level runs under the editor's camera, which
/// stays where it is, until the user possesses the player.
pub fn simulate(world: &mut World) -> Result<(), String> {
    start(world)?;
    let mut state = world.resource_mut::<EditorState>();
    state.ejected = true;
    state.simulating = true;
    Ok(())
}

/// Returns the new ids of the entities destroyed while playing and recreated.
pub fn stop(world: &mut World) -> Result<SceneRecovered, String> {
    let Some(PlaySnapshot(mut snapshot, selection, level)) = world.remove_resource::<PlaySnapshot>() else {
        return Err("not playing".to_owned());
    };
    world.resource_mut::<Time<Virtual>>().pause();
    #[cfg(feature = "gameplay")]
    world.remove_resource::<oxide_gameplay::flow::PlayFrom>();
    let (restored, entities) = match crate::mosaic::level::reopen(world)? {
        Some(entities) => (Restored { recreated: entities.len(), ..default() }, entities),
        None => {
            crate::mosaic::stream::play_stopped(world, &mut snapshot);
            let restored = restore(world, snapshot)?;
            crate::mosaic::stream::is_as_before_play(world);
            restored
        }
    };
    #[cfg(feature = "net")]
    crate::net::close_play(world);
    // A level changed during Play: the scene is the editor's level again, so
    // is the current level (level-scoped patches restart with it).
    let mut current = world.get_resource_or_init::<CurrentLevel>();
    if current.path != level {
        current.changed_to(level);
    }
    #[cfg(feature = "terrain")]
    oxide_terrain::remote::play_stopped(world);
    #[cfg(feature = "physics")]
    oxide_physics::play_stopped(world);
    restart_scripts(world);
    if let Some(mut state) = world.get_resource_mut::<EditorState>() {
        state.playing = false;
        state.play_revision += 1;
        state.select(selection.into_iter().map(|entity| entities.iter().find(|(old, _)| *old == entity.to_bits()).map_or(entity, |(_, new)| Entity::from_bits(*new))).collect());
    }
    info!(
        "play in editor: stopped, scene restored ({} entities, {} removed, {} recreated)",
        restored.kept, restored.removed, restored.recreated
    );
    crate::actors::instance::changed_while_playing(world);
    #[cfg(feature = "tarsia")]
    crate::tarsia::follow_actors(world);
    Ok(SceneRecovered { entities })
}

/// The state of the scripts is not in the level: it lives beside it, by entity,
/// and the entities outlive a Play.
fn restart_scripts(_world: &mut World) {
    #[cfg(feature = "tarsia")]
    if let Some(mut scripts) = _world.get_resource_mut::<oxide_tarsia::bevy_runtime::TarsiaRuntime>() {
        scripts.restart();
    }
}

fn start_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: PlayStart = params.map(|params| oxide_remote::parse_params(Some(params))).transpose()?.unwrap_or_default();
    #[allow(unused_mut)]
    let mut started = PlayStarted::default();
    if request.players > 1 && !request.simulate {
        #[cfg(not(feature = "net"))]
        return Err(internal_error("this game is built without the feature `net` of oxide_runtime: only one can play"));
        // Before Play begins: the others start from the level as it is in the editor.
        #[cfg(feature = "net")]
        {
            if world.contains_resource::<PlaySnapshot>() {
                return Err(internal_error("already playing"));
            }
            crate::actors::instance::spawn_waiting(world);
            started.join = Some(crate::net::open_play(world, request.players).map_err(internal_error)?);
        }
    }
    #[cfg(feature = "gameplay")]
    if let Some(at) = request.at {
        if !at.iter().all(|metres| metres.is_finite()) {
            return Err(oxide_remote::invalid_params("the point must be made of two numbers"));
        }
        let from = crate::editing::player_at(world, at.into());
        world.insert_resource(oxide_gameplay::flow::PlayFrom(from));
    }
    if let Err(err) = if request.simulate { simulate(world) } else { start(world) } {
        #[cfg(feature = "gameplay")]
        world.remove_resource::<oxide_gameplay::flow::PlayFrom>();
        #[cfg(feature = "net")]
        crate::net::close_play(world);
        return Err(internal_error(err));
    }
    // What changes from here on is of the match.
    #[cfg(feature = "gameplay")]
    oxide_gameplay::save::level_opened(world, true);
    serde_json::to_value(started).map_err(|err| internal_error(err.to_string()))
}

fn stop_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let recovered = stop(world).map_err(internal_error)?;
    serde_json::to_value(recovered).map_err(|err| internal_error(err.to_string()))
}

/// Assets renamed while playing: the level that Stop puts back names the new
/// paths too.
pub(crate) fn follow_moves(world: &mut World, moved: &[(String, String)]) {
    let Some(mut snapshot) = world.remove_resource::<PlaySnapshot>() else { return };
    if let Some(level) = &mut snapshot.2
        && let Some((_, to)) = moved.iter().find(|(from, _)| from == level)
    {
        *level = to.clone();
    }
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let server = world.get_resource::<AssetServer>().cloned();
    for component in snapshot.0.entities.iter_mut().flat_map(|entity| &mut entity.components) {
        crate::used_assets::rename(&mut **component, &registry, server.as_ref(), 0, moved);
    }
    world.insert_resource(snapshot);
}

/// All the entities of the scene with all their reflected components, and the
/// objects of the actor instances, which a script may move or take away.
fn snapshot(world: &mut World) -> DynamicWorld {
    let mut entities = scene::scene_entities(world);
    entities.extend(world.query_filtered::<Entity, (With<crate::actors::ActorPart>, With<Transform>)>().iter(world));
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    DynamicWorldBuilder::from_world(world, &registry)
        .deny_all_resources()
        .extract_entities(entities.into_iter())
        .build()
}

#[derive(Debug, Default, PartialEq)]
struct Restored {
    kept: usize,
    removed: usize,
    recreated: usize,
}

fn restore(world: &mut World, snapshot: DynamicWorld) -> Result<(Restored, Vec<(u64, u64)>), String> {
    let before: EntityHashSet = snapshot.entities.iter().map(|e| e.entity).collect();
    let alive = |world: &World, entity: Entity| world.get_entity(entity).is_ok();

    // 1. The entities born while playing. The content spawned late by a glTF
    //    scene that was already there at Play stays: it belongs to the scene, not to the game.
    let spawned: Vec<Entity> = scene::scene_entities(world).into_iter().filter(|e| !before.contains(e)).collect();
    let mut removed = 0;
    for entity in spawned {
        if !alive(world, entity) || inside_scene_instance(world, entity, &before) {
            continue;
        }
        world.entity_mut(entity).despawn();
        removed += 1;
    }

    // 2. Separates the entities that remained from those destroyed while playing.
    let has_root = |entity: &DynamicEntity| entity.components.iter().any(|c| c.represents::<WorldAssetRoot>());
    let mut kept = Vec::new();
    let mut dead = Vec::new();
    let parents: EntityHashMap<Option<Entity>> = snapshot.entities.iter().map(|e| (e.entity, parent_of(e))).collect();
    let dead_roots: EntityHashSet = snapshot
        .entities
        .iter()
        .filter(|e| !alive(world, e.entity) && has_root(e))
        .map(|e| e.entity)
        .collect();
    for entity in snapshot.entities {
        if alive(world, entity.entity) {
            kept.push(entity);
        } else if !below(entity.entity, &dead_roots, &parents) {
            dead.push(entity);
        }
    }

    // 3. The entities that remained: authoring components put back in place, those
    //    added while playing removed, parent put back with Bevy's hooks.
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let mut identity: EntityHashMap<Entity> = kept.iter().map(|e| (e.entity, e.entity)).collect();
    // Who is named is somebody: also an object of a large world that is not loaded, and one
    // that was destroyed and is about to be there again.
    identity.extend(world.get_resource::<crate::numbers::LevelObjects>().into_iter().flat_map(|objects| objects.iter()).map(|(_, entity)| (entity, entity)));
    identity.extend(dead.iter().map(|e| (e.entity, world.spawn_empty().id())));
    let mut hierarchy = Vec::new();
    let mut kept_world = DynamicWorld::default();
    for mut entity in kept {
        hierarchy.push((entity.entity, parents.get(&entity.entity).copied().flatten()));
        let had: Vec<String> = entity.components.iter().map(|c| c.reflect_type_path().to_owned()).collect();
        remove_added_components(world, entity.entity, &had, &registry);
        shorten_lists(world, entity.entity, &entity.components, &registry);
        entity.components.retain(|c| {
            let path = c.reflect_type_path();
            scene::is_authoring(path) && path != scene::CHILD_OF && path != scene::CHILDREN
        });
        kept_world.entities.push(entity);
    }
    let kept_count = kept_world.entities.len();
    kept_world.write_to_world_with(world, &mut identity, &registry).map_err(|err| err.to_string())?;

    // 4. The destroyed entities: they are recreated with everything. `Children` stays out and
    //    is rebuilt from `ChildOf` with the hooks (writing a Bevy `DynamicWorld`
    //    skips them).
    let mut dead_world = DynamicWorld::default();
    for mut entity in dead {
        hierarchy.push((entity.entity, parents.get(&entity.entity).copied().flatten()));
        entity.components.retain(|c| {
            let path = c.reflect_type_path();
            path != scene::CHILD_OF && path != scene::CHILDREN
        });
        dead_world.entities.push(entity);
    }
    let recreated = dead_world.entities.len();
    let mut map = identity;
    dead_world.write_to_world_with(world, &mut map, &registry).map_err(|err| err.to_string())?;
    drop(registry);

    // 5. The hierarchy, with the hooks: it also updates the `Children` of the parents.
    for (entity, parent) in hierarchy {
        let entity = map.get(&entity).copied().unwrap_or(entity);
        let parent = parent.map(|p| map.get(&p).copied().unwrap_or(p)).filter(|p| alive(world, *p));
        let Ok(mut entity) = world.get_entity_mut(entity) else { continue };
        let current = entity.get::<ChildOf>().map(ChildOf::parent);
        if current == parent {
            continue;
        }
        match parent {
            Some(parent) => {
                entity.insert(ChildOf(parent));
            }
            None => {
                entity.remove::<ChildOf>();
            }
        }
    }
    let renamed = map.into_iter().filter(|(old, new)| old != new).map(|(old, new)| (old.to_bits(), new.to_bits())).collect();
    Ok((Restored { kept: kept_count, removed, recreated }, renamed))
}

/// The parent of a serialized entity.
pub(crate) fn parent_of(entity: &DynamicEntity) -> Option<Entity> {
    entity.components.iter().find(|c| c.reflect_type_path() == scene::CHILD_OF).and_then(|c| {
        c.try_downcast_ref::<ChildOf>().map(|c| c.parent()).or_else(|| {
            // Dynamic component: field 0 is the parent.
            c.reflect_ref().as_tuple_struct().ok()?.field(0)?.try_downcast_ref::<Entity>().copied()
        })
    })
}

/// The entity is under a glTF scene root (`WorldAssetRoot`) that already existed
/// at Play: it is the scene content loaded afterwards.
pub(crate) fn inside_scene_instance(world: &World, entity: Entity, before: &EntityHashSet) -> bool {
    let mut current = entity;
    while let Some(parent) = world.get::<ChildOf>(current).map(ChildOf::parent) {
        if before.contains(&parent) && world.get::<WorldAssetRoot>(parent).is_some() {
            return true;
        }
        current = parent;
    }
    false
}

/// `entity` descends from one of the `roots` (snapshot hierarchy).
pub(crate) fn below(entity: Entity, roots: &EntityHashSet, parents: &EntityHashMap<Option<Entity>>) -> bool {
    let mut current = parents.get(&entity).copied().flatten();
    let mut steps = 0;
    while let Some(parent) = current {
        if roots.contains(&parent) {
            return true;
        }
        current = parents.get(&parent).copied().flatten();
        steps += 1;
        if steps > 10_000 {
            break;
        }
    }
    false
}

/// Removes from `entity` the authoring components it did not have at Play.
pub(crate) fn remove_added_components(world: &mut World, entity: Entity, had: &[String], registry: &bevy::reflect::TypeRegistry) {
    let Ok(entity_ref) = world.get_entity(entity) else { return };
    let mut to_remove = Vec::new();
    for component in entity_ref.archetype().iter_components() {
        let Some(type_id) = world.components().get_info(component).and_then(|info| info.type_id()) else { continue };
        let Some(registration) = registry.get(type_id) else { continue };
        let path = registration.type_info().type_path();
        if !scene::is_authoring(path) || path == scene::CHILD_OF || path == scene::CHILDREN || had.iter().any(|h| h == path) {
            continue;
        }
        if let Some(reflect) = registration.data::<ReflectComponent>() {
            to_remove.push(reflect.clone());
        }
    }
    let mut entity = world.entity_mut(entity);
    for reflect in to_remove {
        reflect.remove(&mut entity);
    }
}

/// Takes from the lists of `entity` what they have more than in `like`: writing a value over another with reflection makes
/// lists longer but never shorter, and what an inventory or a score table gained would stay.
pub(crate) fn shorten_lists(world: &mut World, entity: Entity, like: &[Box<dyn PartialReflect>], registry: &bevy::reflect::TypeRegistry) {
    for value in like {
        let Some(registration) = registry.get_with_type_path(value.reflect_type_path()) else { continue };
        let Some(reflect) = registration.data::<ReflectComponent>() else { continue };
        let mutable = world.components().get_id(registration.type_id()).and_then(|id| world.components().get_info(id)).is_some_and(|info| info.mutable());
        if !mutable || !scene::is_authoring(value.reflect_type_path()) {
            continue;
        }
        let Ok(mut entity) = world.get_entity_mut(entity) else { return };
        if let Some(mut component) = reflect.reflect_mut(&mut entity) {
            shorten(component.bypass_change_detection().as_partial_reflect_mut(), value.as_ref());
        }
    }
}

/// Cuts the lists inside `target`, at any depth, to the length they have in `like`.
pub(crate) fn shorten(target: &mut dyn PartialReflect, like: &dyn PartialReflect) {
    match (target.reflect_mut(), like.reflect_ref()) {
        (ReflectMut::List(list), ReflectRef::List(like)) => {
            while list.len() > like.len() {
                list.pop();
            }
            for i in 0..list.len() {
                if let (Some(item), Some(like)) = (list.get_mut(i), like.get(i)) {
                    shorten(item, like);
                }
            }
        }
        (ReflectMut::Array(array), ReflectRef::Array(like)) => {
            for i in 0..array.len() {
                if let (Some(item), Some(like)) = (array.get_mut(i), like.get(i)) {
                    shorten(item, like);
                }
            }
        }
        (ReflectMut::Struct(value), ReflectRef::Struct(like)) => {
            for i in 0..value.field_len() {
                let Some(name) = value.name_at(i).map(str::to_owned) else { continue };
                if let (Some(field), Some(like)) = (value.field_at_mut(i), like.field(&name)) {
                    shorten(field, like);
                }
            }
        }
        (ReflectMut::TupleStruct(value), ReflectRef::TupleStruct(like)) => {
            for i in 0..value.field_len() {
                if let (Some(field), Some(like)) = (value.field_mut(i), like.field(i)) {
                    shorten(field, like);
                }
            }
        }
        (ReflectMut::Tuple(value), ReflectRef::Tuple(like)) => {
            for i in 0..value.field_len() {
                if let (Some(field), Some(like)) = (value.field_mut(i), like.field(i)) {
                    shorten(field, like);
                }
            }
        }
        (ReflectMut::Map(value), ReflectRef::Map(like)) => {
            for (key, like) in like.iter() {
                if let Some(item) = value.get_mut(key) {
                    shorten(item, like);
                }
            }
        }
        // Another variant is written whole.
        (ReflectMut::Enum(value), ReflectRef::Enum(like)) if value.variant_name() == like.variant_name() => {
            for i in 0..value.field_len() {
                if let (Some(field), Some(like)) = (value.field_at_mut(i), like.field_at(i)) {
                    shorten(field, like);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Reflect, Default, Clone, PartialEq, Debug)]
    #[reflect(Default)]
    struct Bag {
        name: String,
        contents: Vec<String>,
    }

    #[derive(Component, Reflect, Default, Clone, PartialEq, Debug)]
    #[reflect(Component, Default)]
    struct Bags {
        bags: Vec<Bag>,
        last: Option<Vec<u32>>,
    }

    /// Lists that grew while playing are as long as before, also inside other values.
    #[test]
    fn stop_shortens_the_lists_that_grew() {
        let mut world = world();
        world.resource::<AppTypeRegistry>().write().register::<Bags>();
        let before = Bags { bags: vec![Bag { name: "left".into(), contents: vec!["key".into()] }], last: Some(vec![1]) };
        let player = world.spawn((Name::new("Player"), Transform::default(), before.clone())).id();
        let empty = world.spawn((Name::new("Chest"), Transform::default(), Bags::default())).id();
        let snapshot = snapshot(&mut world);
        let mut bags = world.get_mut::<Bags>(player).unwrap();
        bags.bags[0].contents.push("coin".into());
        bags.bags.push(Bag::default());
        bags.last = Some(vec![4, 5, 6]);
        world.get_mut::<Bags>(empty).unwrap().bags.push(Bag::default());
        restore(&mut world, snapshot).unwrap();
        assert_eq!(world.get::<Bags>(player), Some(&before));
        assert_eq!(world.get::<Bags>(empty), Some(&Bags::default()));
    }

    #[derive(Component, Reflect, Default, Clone, PartialEq, Debug)]
    #[reflect(Component, Default)]
    struct Health(f32);

    #[derive(Component, Reflect, Default, Clone, PartialEq, Debug)]
    #[reflect(Component, Default)]
    struct PowerUp;

    /// Component that is not saved in scenes (like a handle created at
    /// runtime): with the in-memory snapshot it must stay.
    #[derive(Component, Default)]
    struct RuntimeOnly;

    fn world() -> World {
        let mut world = World::new();
        let registry = AppTypeRegistry::default();
        {
            let mut r = registry.write();
            r.register::<Health>();
            r.register::<PowerUp>();
            r.register::<Name>();
            r.register::<Transform>();
            r.register::<ChildOf>();
            r.register::<Children>();
        }
        world.insert_resource(registry);
        world
    }

    /// A script that counts, on an entity and as a system: every Play counts from the start.
    #[cfg(feature = "tarsia")]
    #[test]
    fn scripts_start_again_at_every_play() {
        use oxide_tarsia::bevy_runtime::{TarsiaPlugin, TarsiaRuntime, TarsiaScript};
        use oxide_tarsia::vm::Value;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TarsiaPlugin)).init_resource::<EditorState>();
        app.finish();
        app.world_mut().resource_mut::<Time<Virtual>>().pause();
        let source = r#"
component Counter {
    private ticks: int = 0

    initial state Run {
        loop {
            ticks += 1
            wait tick
        }
    }
}

system Referee {
    rounds: int = 0

    initial state Run {
        loop {
            rounds += 1
            wait tick
        }
    }
}
"#;
        app.world_mut().resource_mut::<TarsiaRuntime>().reload_source("scripts/counter.ox", source).expect("it compiles");
        let entity = app
            .world_mut()
            .spawn((Name::new("Counter"), Transform::default(), TarsiaScript { script: "scripts/counter.ox".into(), component: "Counter".into(), ..default() }))
            .id();
        let count = |app: &App| {
            let scripts = app.world().resource::<TarsiaRuntime>();
            (scripts.instances.get(&entity).map(|i| i.fields["ticks"].clone()), scripts.system_instances.get("Referee").map(|i| i.fields["rounds"].clone()))
        };
        for play in 0..3 {
            start(app.world_mut()).unwrap();
            for _ in 0..5 {
                app.world_mut().run_schedule(FixedUpdate);
            }
            assert_eq!(count(&app), (Some(Value::Int(5)), Some(Value::Int(5))), "play {play}");
            // New code while playing keeps the count.
            app.world_mut().resource_mut::<TarsiaRuntime>().reload_source("scripts/counter.ox", &source.replace("wait tick", "wait tick // again")).expect("it compiles");
            app.world_mut().run_schedule(FixedUpdate);
            assert_eq!(count(&app).0, Some(Value::Int(6)), "play {play}: after a reload");
            stop(app.world_mut()).unwrap();
            assert_eq!(count(&app), (None, Some(Value::Int(0))), "play {play}: nothing is left after Stop");
            assert!(app.world().resource::<TarsiaRuntime>().history.is_empty());
        }
    }

    #[test]
    fn stop_puts_the_scene_back_in_place() {
        let mut world = world();
        let player = world.spawn((Name::new("Player"), Transform::default(), Health(100.0), RuntimeOnly)).id();
        let crate_ = world.spawn((Name::new("Crate"), Transform::from_xyz(1.0, 0.0, 0.0), Health(5.0))).id();
        let child = world.spawn((Name::new("Hat"), Transform::default(), ChildOf(player))).id();
        let snapshot = snapshot(&mut world);

        // We play: the player moves and gets hurt, takes a power-up,
        // the crate is destroyed, a projectile is born.
        world.entity_mut(player).insert((Transform::from_xyz(9.0, 0.0, 0.0), Health(10.0), PowerUp));
        world.entity_mut(crate_).despawn();
        let bullet = world.spawn((Name::new("Bullet"), Transform::default())).id();

        let (restored, _) = restore(&mut world, snapshot).unwrap();
        assert_eq!(restored, Restored { kept: 2, removed: 1, recreated: 1 });
        let p = world.entity(player);
        assert_eq!(p.get::<Transform>().unwrap().translation, Vec3::ZERO);
        assert_eq!(p.get::<Health>(), Some(&Health(100.0)));
        assert!(p.get::<PowerUp>().is_none(), "the power-up picked up while playing is removed");
        assert!(p.get::<RuntimeOnly>().is_some(), "the internal state stays");
        assert_eq!(p.get::<Children>().map(|c| c.to_vec()), Some(vec![child]));
        assert!(world.get_entity(bullet).is_err());
        let mut crates = world.query::<(&Name, &Health, &Transform)>();
        let found: Vec<_> = crates.iter(&world).filter(|(n, ..)| n.as_str() == "Crate").collect();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, &Health(5.0));
        assert_eq!(found[0].2.translation.x, 1.0);
    }

    #[test]
    fn moved_children_return_to_the_parent() {
        let mut world = world();
        let a = world.spawn((Name::new("A"), Transform::default())).id();
        let b = world.spawn((Name::new("B"), Transform::default())).id();
        let child = world.spawn((Name::new("C"), Transform::default(), ChildOf(a))).id();
        let snapshot = snapshot(&mut world);
        world.entity_mut(child).insert(ChildOf(b));
        restore(&mut world, snapshot).unwrap();
        assert_eq!(world.get::<ChildOf>(child).map(ChildOf::parent), Some(a));
        assert_eq!(world.get::<Children>(a).map(|c| c.to_vec()), Some(vec![child]));
        assert!(world.get::<Children>(b).is_none_or(|c| c.is_empty()));
    }

    #[test]
    fn stop_puts_back_the_level_changed_during_play() {
        let mut world = world();
        world.insert_resource(EditorState::default());
        world.init_resource::<Time<Virtual>>();
        world.insert_resource(CurrentLevel { path: Some("levels/club.scn.ron".into()), generation: 1 });

        // No level change: Stop leaves the level (and the patches) alone.
        start(&mut world).unwrap();
        stop(&mut world).unwrap();
        assert_eq!(world.resource::<CurrentLevel>().generation, 1);

        // `level.open` during Play: Stop goes back to the editor's level.
        start(&mut world).unwrap();
        world.resource_mut::<CurrentLevel>().changed_to(Some("levels/club_2.scn.ron".into()));
        stop(&mut world).unwrap();
        let level = world.resource::<CurrentLevel>();
        assert_eq!(level.path.as_deref(), Some("levels/club.scn.ron"));
        assert_eq!(level.generation, 3);
    }
}
