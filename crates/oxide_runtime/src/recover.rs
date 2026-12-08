//! La copia della scena che tiene l'editor, per rimetterla com'era quando il
//! gioco riparte (dopo un errore o una compilazione).
//!
//! Non è un caricamento da file: il gioco appena ripartito ha già creato la
//! sua scena, con mesh e materiali fatti dal codice che un file non può
//! contenere. Le entità della copia ritrovano quelle nuove per nome, genitore
//! e ordine fra gli omonimi; quelle trovate tengono ciò che il codice ha dato
//! loro e riprendono i componenti di authoring della copia. Le altre si creano
//! o si tolgono. Restituisce la corrispondenza degli id, con cui l'editor
//! rimette selezione e annulla.

use crate::{play, scene};
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;
use bevy::remote::BrpResult;
use bevy::world_serialization::{DynamicEntity, DynamicWorld, WorldAssetRoot};
use oxide_protocol::editing::{SceneCopy, SceneRecovered, methods};
use oxide_remote::{OxideRemotePlugin, internal_error, parse_params};
use serde_json::Value;
use std::collections::HashMap;

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::SCENE_COPY, copy_method)
        .with_method(methods::SCENE_RECOVER, recover_method)
}

fn copy_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let (data, _) = scene::serialize(world).map_err(internal_error)?;
    #[cfg(feature = "terrain")]
    oxide_terrain::remote::keep_copy(world, false);
    serde_json::to_value(SceneCopy { data, level: None }).map_err(|err| internal_error(err.to_string()))
}

fn recover_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: SceneCopy = parse_params(params)?;
    #[cfg(feature = "terrain")]
    oxide_terrain::remote::recover(world);
    let map = recover(world, &request.data).map_err(internal_error)?;
    if let Some(level) = &request.level {
        let level = scene::content_path(world, level);
        world.get_resource_or_init::<oxide_remote::CurrentLevel>().changed_to(Some(level));
    }
    info!("scene recovered ({} entities)", map.len());
    let entities = map.into_iter().map(|(old, new)| (old.to_bits(), new.to_bits())).collect();
    serde_json::to_value(SceneRecovered { entities }).map_err(|err| internal_error(err.to_string()))
}

/// Nome e genitore di un'entità, nella copia o nel mondo.
struct Node {
    entity: Entity,
    parent: Option<Entity>,
    name: String,
}

/// Un nome che vale per entrambi i processi: `Casa#0/Porta#1`.
fn identities(mut nodes: Vec<Node>) -> HashMap<String, Entity> {
    nodes.sort_by_key(|node| node.entity);
    let mut seen: HashMap<(Option<Entity>, &str), usize> = HashMap::new();
    let mut steps: EntityHashMap<(String, Option<Entity>)> = EntityHashMap::default();
    for node in &nodes {
        let count = seen.entry((node.parent, node.name.as_str())).or_default();
        steps.insert(node.entity, (format!("{}#{count}", node.name), node.parent));
        *count += 1;
    }
    nodes
        .iter()
        .map(|node| {
            let mut path = Vec::new();
            let mut current = Some(node.entity);
            while let Some((step, parent)) = current.and_then(|entity| steps.get(&entity)) {
                path.push(step.as_str());
                current = *parent;
                if path.len() > 1000 {
                    break;
                }
            }
            path.reverse();
            (path.join("/"), node.entity)
        })
        .collect()
}

fn recover(world: &mut World, data: &str) -> Result<EntityHashMap<Entity>, String> {
    let copy = scene::deserialize(world, data)?;
    let parents: EntityHashMap<Option<Entity>> = copy.entities.iter().map(|e| (e.entity, play::parent_of(e))).collect();
    let old = identities(
        copy.entities
            .iter()
            .map(|e| Node { entity: e.entity, parent: parents[&e.entity], name: name_of(e) })
            .collect(),
    );
    let existing = scene::scene_entities(world);
    let new = identities(
        existing
            .iter()
            .map(|&entity| Node {
                entity,
                parent: world.get::<ChildOf>(entity).map(ChildOf::parent),
                name: world.get::<Name>(entity).map(|name| name.as_str().to_owned()).unwrap_or_default(),
            })
            .collect(),
    );
    let mut map: EntityHashMap<Entity> =
        old.iter().filter_map(|(identity, entity)| Some((*entity, *new.get(identity)?))).collect();
    let matched: EntityHashSet = map.values().copied().collect();

    // Il contenuto di un glTF (`WorldAssetRoot`) lo ricrea la sua radice, anche
    // più tardi: non si toglie e non si duplica.
    let roots: EntityHashSet =
        map.iter().filter(|(_, new)| world.get::<WorldAssetRoot>(**new).is_some()).map(|(old, _)| *old).collect();
    let new_roots: EntityHashSet = roots.iter().map(|old| map[old]).collect();
    for entity in existing {
        if matched.contains(&entity) || play::inside_scene_instance(world, entity, &new_roots) {
            continue;
        }
        // Una figlia può essere già sparita con il genitore.
        if let Ok(entity) = world.get_entity_mut(entity) {
            entity.despawn();
        }
    }

    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let mut scene = DynamicWorld::default();
    let mut hierarchy = Vec::new();
    for mut entity in copy.entities {
        let target = map.get(&entity.entity).copied().filter(|target| world.get_entity(*target).is_ok());
        match target {
            Some(target) => {
                let had: Vec<String> = entity.components.iter().map(|c| c.reflect_type_path().to_owned()).collect();
                play::remove_added_components(world, target, &had, &registry);
            }
            None if play::below(entity.entity, &roots, &parents) => continue,
            // Era sotto un'entità tolta poco fa: si ricrea.
            None => {
                map.remove(&entity.entity);
            }
        }
        hierarchy.push((entity.entity, parents[&entity.entity]));
        entity.components.retain(|c| !matches!(c.reflect_type_path(), scene::CHILD_OF | scene::CHILDREN));
        scene.entities.push(entity);
    }
    scene.write_to_world_with(world, &mut map, &registry).map_err(|err| err.to_string())?;
    drop(registry);

    // La gerarchia con gli hook, che aggiornano anche i `Children`.
    for (entity, parent) in hierarchy {
        let Some(&entity) = map.get(&entity) else { continue };
        let parent = parent.and_then(|parent| map.get(&parent).copied());
        if world.get::<ChildOf>(entity).map(ChildOf::parent) == parent {
            continue;
        }
        let Ok(mut entity) = world.get_entity_mut(entity) else { continue };
        match parent {
            Some(parent) => entity.insert(ChildOf(parent)),
            None => entity.remove::<ChildOf>(),
        };
    }
    Ok(map)
}

fn name_of(entity: &DynamicEntity) -> String {
    entity
        .components
        .iter()
        .find_map(|c| c.try_downcast_ref::<Name>())
        .map(|name| name.as_str().to_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Component, Reflect, Default, Clone, PartialEq, Debug)]
    #[reflect(Component, Default)]
    struct Health(f32);

    /// Come una mesh creata dal codice: nella copia non c'è.
    #[derive(Component, PartialEq, Debug)]
    struct FromCode(u32);

    fn world() -> World {
        let mut world = World::new();
        let registry = AppTypeRegistry::default();
        {
            let mut r = registry.write();
            r.register::<Health>();
            r.register::<Name>();
            r.register::<Transform>();
            r.register::<ChildOf>();
            r.register::<Children>();
        }
        world.insert_resource(registry);
        let house = world.spawn((Name::new("House"), Transform::default(), FromCode(1))).id();
        world.spawn((Name::new("Door"), Transform::default(), ChildOf(house), FromCode(2)));
        world.spawn((Name::new("Tree"), Transform::default(), FromCode(3)));
        world.spawn((Name::new("Tree"), Transform::default(), FromCode(4)));
        world
    }

    fn find(world: &mut World, name: &str) -> Vec<Entity> {
        world.query::<(Entity, &Name)>().iter(world).filter(|(_, n)| n.as_str() == name).map(|(e, _)| e).collect()
    }

    #[test]
    fn la_scena_modificata_torna_in_un_processo_nuovo() {
        let mut before = world();
        let house = find(&mut before, "House")[0];
        let door = find(&mut before, "Door")[0];
        let trees = find(&mut before, "Tree");
        before.entity_mut(house).insert(Transform::from_xyz(7.0, 0.0, 0.0));
        before.entity_mut(trees[1]).despawn();
        let added = before.spawn((Name::new("Lamp"), Transform::from_xyz(0.0, 2.0, 0.0), Health(9.0), ChildOf(house))).id();
        let (data, _) = scene::serialize(&mut before).unwrap();

        let mut after = world();
        // Gli id del processo nuovo sono diversi.
        let extra = after.spawn((Name::new("Extra"), Transform::default())).id();
        let map = recover(&mut after, &data).unwrap();

        let new_house = map[&house];
        assert_eq!(after.get::<Transform>(new_house).unwrap().translation.x, 7.0);
        assert_eq!(after.get::<FromCode>(new_house), Some(&FromCode(1)), "ciò che crea il codice resta");
        assert_eq!(after.get::<FromCode>(map[&door]), Some(&FromCode(2)));
        assert_eq!(find(&mut after, "Tree").len(), 1);
        assert!(after.get_entity(extra).is_err());
        let lamp = map[&added];
        assert_eq!(after.get::<Health>(lamp), Some(&Health(9.0)));
        assert_eq!(after.get::<ChildOf>(lamp).map(ChildOf::parent), Some(new_house));
        assert_eq!(after.get::<Children>(new_house).unwrap().len(), 2);
    }
}
