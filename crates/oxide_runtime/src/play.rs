//! Play-In-Editor, come in Unreal: Play fa partire la simulazione dalle camere
//! del gioco; Stop la ferma e rimette la scena esattamente com'era prima del
//! Play (entità create o distrutte giocando comprese). Pausa resta
//! `oxide.simulation.set`.
//!
//! Lo snapshot è in memoria, non nel formato delle scene salvate: un
//! `DynamicWorld` con tutti i componenti riflessi delle entità della scena,
//! handle di asset compresi. Al salvataggio su disco molte cose si perdono
//! (mesh e materiali creati dal gioco, scene glTF spawnate da `WorldAssetRoot`,
//! le mesh che Facet ha preso in carico): per questo lo Stop non ricarica la
//! scena da capo ma la ripristina sul posto.
//!
//! Allo Stop:
//! - le entità che esistevano al Play e ci sono ancora tengono il loro id, i
//!   figli e lo stato interno (istanze glTF, Facet, proxy RT di Patina); si
//!   rimettono i componenti di authoring (quelli che una scena salva: i
//!   nostri e quelli di Bevy in [`scene::is_authoring`]) e il genitore, e si
//!   tolgono quelli di authoring aggiunti giocando;
//! - le entità create giocando si eliminano, tranne il contenuto che una scena
//!   glTF ancora in caricamento al Play ha spawnato dopo (è della scena);
//! - le entità distrutte giocando si ricreano con tutti i loro componenti (non
//!   i pezzi di un glTF distrutto: li rispawna la sua radice).
//!
//! L'editor sa da `play_revision` che la scena è cambiata; lo Stop restituisce
//! gli id delle entità ricreate, con cui aggiorna annulla e selezione.

use crate::scene;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;
use bevy::remote::BrpResult;
use bevy::world_serialization::{DynamicEntity, DynamicWorld, DynamicWorldBuilder, WorldAssetRoot};
use oxide_protocol::editing::{SceneRecovered, methods};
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
    let snapshot = snapshot(world);
    #[cfg(feature = "terrain")]
    oxide_terrain::remote::play_started(world);
    let selection = world.resource::<EditorState>().selection.clone();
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

/// Restituisce i nuovi id delle entità distrutte giocando e ricreate.
pub fn stop(world: &mut World) -> Result<SceneRecovered, String> {
    let Some(PlaySnapshot(snapshot, selection, level)) = world.remove_resource::<PlaySnapshot>() else {
        return Err("not playing".to_owned());
    };
    world.resource_mut::<Time<Virtual>>().pause();
    let (restored, entities) = restore(world, snapshot)?;
    // A level changed during Play: the scene is the editor's level again, so
    // is the current level (level-scoped patches restart with it).
    let mut current = world.get_resource_or_init::<CurrentLevel>();
    if current.path != level {
        current.changed_to(level);
    }
    #[cfg(feature = "terrain")]
    oxide_terrain::remote::play_stopped(world);
    if let Some(mut state) = world.get_resource_mut::<EditorState>() {
        state.playing = false;
        state.play_revision += 1;
        state.select(selection.into_iter().map(|entity| entities.iter().find(|(old, _)| *old == entity.to_bits()).map_or(entity, |(_, new)| Entity::from_bits(*new))).collect());
    }
    info!(
        "play in editor: stopped, scene restored ({} entities, {} removed, {} recreated)",
        restored.kept, restored.removed, restored.recreated
    );
    Ok(SceneRecovered { entities })
}

fn start_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    start(world).map_err(internal_error)?;
    Ok(Value::Null)
}

fn stop_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let recovered = stop(world).map_err(internal_error)?;
    serde_json::to_value(recovered).map_err(|err| internal_error(err.to_string()))
}

/// Tutte le entità della scena con tutti i componenti riflessi.
fn snapshot(world: &mut World) -> DynamicWorld {
    let entities = scene::scene_entities(world);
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

    // 1. Le entità nate giocando. Il contenuto spawnato tardi da una scena
    //    glTF che c'era già al Play resta: è della scena, non del gioco.
    let spawned: Vec<Entity> = scene::scene_entities(world).into_iter().filter(|e| !before.contains(e)).collect();
    let mut removed = 0;
    for entity in spawned {
        if !alive(world, entity) || inside_scene_instance(world, entity, &before) {
            continue;
        }
        world.entity_mut(entity).despawn();
        removed += 1;
    }

    // 2. Separa le entità rimaste da quelle distrutte giocando.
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

    // 3. Le entità rimaste: componenti di authoring rimessi sul posto, quelli
    //    aggiunti giocando tolti, genitore rimesso con gli hook di Bevy.
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let mut identity: EntityHashMap<Entity> = kept.iter().map(|e| (e.entity, e.entity)).collect();
    let mut hierarchy = Vec::new();
    let mut kept_world = DynamicWorld::default();
    for mut entity in kept {
        hierarchy.push((entity.entity, parents.get(&entity.entity).copied().flatten()));
        let had: Vec<String> = entity.components.iter().map(|c| c.reflect_type_path().to_owned()).collect();
        remove_added_components(world, entity.entity, &had, &registry);
        entity.components.retain(|c| {
            let path = c.reflect_type_path();
            scene::is_authoring(path) && path != scene::CHILD_OF && path != scene::CHILDREN
        });
        kept_world.entities.push(entity);
    }
    let kept_count = kept_world.entities.len();
    kept_world.write_to_world_with(world, &mut identity, &registry).map_err(|err| err.to_string())?;

    // 4. Le entità distrutte: si ricreano con tutto. `Children` resta fuori e
    //    si ricostruisce da `ChildOf` con gli hook (scrivendo un `DynamicWorld`
    //    Bevy li salta).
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

    // 5. La gerarchia, con gli hook: aggiorna anche i `Children` dei genitori.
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

/// Il genitore di un'entità serializzata.
pub(crate) fn parent_of(entity: &DynamicEntity) -> Option<Entity> {
    entity.components.iter().find(|c| c.reflect_type_path() == scene::CHILD_OF).and_then(|c| {
        c.try_downcast_ref::<ChildOf>().map(|c| c.parent()).or_else(|| {
            // Componente dinamico: il campo 0 è il genitore.
            c.reflect_ref().as_tuple_struct().ok()?.field(0)?.try_downcast_ref::<Entity>().copied()
        })
    })
}

/// L'entità sta sotto una radice di scena glTF (`WorldAssetRoot`) che esisteva
/// già al Play: è il contenuto della scena caricato dopo.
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

/// `entity` discende da una delle `roots` (gerarchia dello snapshot).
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

/// Toglie da `entity` i componenti di authoring che al Play non aveva.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Component, Reflect, Default, Clone, PartialEq, Debug)]
    #[reflect(Component, Default)]
    struct Health(f32);

    #[derive(Component, Reflect, Default, Clone, PartialEq, Debug)]
    #[reflect(Component, Default)]
    struct PowerUp;

    /// Componente che non si salva nelle scene (come un handle creato a
    /// runtime): con lo snapshot in memoria deve restare.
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

    #[test]
    fn stop_rimette_la_scena_sul_posto() {
        let mut world = world();
        let player = world.spawn((Name::new("Player"), Transform::default(), Health(100.0), RuntimeOnly)).id();
        let crate_ = world.spawn((Name::new("Crate"), Transform::from_xyz(1.0, 0.0, 0.0), Health(5.0))).id();
        let child = world.spawn((Name::new("Hat"), Transform::default(), ChildOf(player))).id();
        let snapshot = snapshot(&mut world);

        // Si gioca: il giocatore si muove e si fa male, prende un potenziamento,
        // la cassa viene distrutta, nasce un proiettile.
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
    fn i_figli_spostati_tornano_al_genitore() {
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
