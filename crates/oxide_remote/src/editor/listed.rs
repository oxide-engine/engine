//! The entities of the level as the Outliner lists them.
//!
//! `world.query` can say it too, but for every entity it writes the whole name of each component
//! it was asked about: a kilobyte. For the few thousand objects around the camera of a large
//! world the game stopped for a tenth of a second, again and again while the camera flew.

use bevy::ecs::archetype::ArchetypeId;
use bevy::ecs::component::ComponentId;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::reflect::{GetPath, ReflectRef};
use bevy::remote::BrpResult;
use oxide_protocol::editing::{ListEntities, ListedEntities, ListedEntity};
use serde_json::Value;

use super::{AssetPart, EditorOnly};

pub(super) fn list(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let asked = crate::parse_params(params)?;
    serde_json::to_value(listed(world, &asked)).map_err(|err| crate::internal_error(err.to_string()))
}

/// A word to read of who has a component.
struct Word {
    id: ComponentId,
    component: ReflectComponent,
    field: String,
}

impl Word {
    fn of<'w>(&self, entity: EntityRef<'w>) -> Option<&'w str> {
        let value = self.component.reflect(entity)?;
        let value = if self.field.is_empty() { value.as_partial_reflect() } else { value.reflect_path(self.field.as_str()).ok()? };
        match value.reflect_ref() {
            ReflectRef::Enum(value) => Some(value.variant_name()),
            _ => value.try_downcast_ref::<String>().map(String::as_str),
        }
    }
}

fn listed(world: &mut World, asked: &ListEntities) -> ListedEntities {
    let mut all = world.query_filtered::<EntityRef, (With<Transform>, Without<EditorOnly>, Without<AssetPart>)>();
    let world = &*world;
    let registry = world.resource::<AppTypeRegistry>().read();
    // A type that nobody has had yet has no number.
    let number = |path: &str| world.components().get_id(registry.get_with_type_path(path)?.type_id());
    let has: Vec<Option<ComponentId>> = asked.has.iter().map(|path| number(path)).collect();
    let read = asked.read.iter().map(|(path, field)| {
        let component = registry.get_with_type_path(path)?.data::<ReflectComponent>()?.clone();
        Some(Word { id: number(path)?, component, field: field.clone() })
    });
    let read: Vec<Option<Word>> = read.collect();

    let mut out = ListedEntities::default();
    // Who has the same components is of the same archetype.
    let mut kinds: HashMap<ArchetypeId, u32> = HashMap::default();
    let mut places: HashMap<&str, u32> = HashMap::default();
    for entity in all.iter(world) {
        let archetype = entity.archetype();
        let kind = *kinds.entry(archetype.id()).or_insert_with(|| {
            let kind: Vec<u32> = (0..).zip(&has).filter(|(_, id)| id.is_some_and(|id| archetype.contains(id))).map(|(place, _)| place).collect();
            let known = out.kinds.iter().position(|other| *other == kind);
            known.unwrap_or_else(|| {
                out.kinds.push(kind);
                out.kinds.len() - 1
            }) as u32
        });
        let mut words: Vec<Option<u32>> = Vec::new();
        for (place, word) in read.iter().enumerate() {
            let Some(word) = word.as_ref().filter(|word| archetype.contains(word.id)).and_then(|word| word.of(entity)) else { continue };
            words.resize(read.len(), None);
            words[place] = Some(*places.entry(word).or_insert_with(|| {
                out.words.push(word.to_owned());
                out.words.len() as u32 - 1
            }));
        }
        out.entities.push(ListedEntity {
            entity: entity.id().to_bits(),
            name: entity.get::<Name>().map(|name| name.as_str().to_owned()),
            parent: entity.get::<ChildOf>().map(|parent| parent.parent().to_bits()),
            kind,
            words,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Component, Reflect, Default)]
    #[reflect(Component)]
    struct Written {
        text: String,
    }

    #[derive(Component, Reflect, Default)]
    #[reflect(Component)]
    enum Form {
        #[default]
        Round,
        Square(f32),
    }

    #[test]
    fn each_entity_says_what_it_has_once() {
        let mut world = World::new();
        world.init_resource::<AppTypeRegistry>();
        {
            let mut registry = world.resource::<AppTypeRegistry>().write();
            registry.register::<Written>();
            registry.register::<Form>();
            registry.register::<Visibility>();
            registry.register::<Camera>();
        }
        let near = Transform::default();
        let house = world.spawn((Name::new("House"), near, Written { text: "a".into() }, Form::Square(2.0), Visibility::Hidden)).id();
        let door = world.spawn((near, Written { text: "a".into() }, ChildOf(house))).id();
        let other = world.spawn((near, Form::Round, Written { text: "b".into() })).id();
        let plain = world.spawn(near).id();
        // Those that the Outliner does not show.
        world.spawn((near, EditorOnly));
        world.spawn((near, AssetPart { instance: house }));
        world.spawn(Name::new("Nowhere"));

        let path = |path: &str| path.to_owned();
        let asked = ListEntities {
            has: vec![path(Visibility::type_path()), path("nobody::Knows"), path(Written::type_path()), path(Camera::type_path())],
            read: vec![(path(Written::type_path()), path("text")), (path(Camera::type_path()), path("none")), (path(Form::type_path()), path(""))],
        };
        let said = listed(&mut world, &asked);
        let of = |entity: Entity| {
            let row = said.entities.iter().find(|row| row.entity == entity.to_bits()).unwrap();
            let words: Vec<Option<&str>> = row.words.iter().map(|place| place.map(|place| said.words[place as usize].as_str())).collect();
            (row.name.as_deref(), row.parent, said.kinds[row.kind as usize].clone(), words)
        };
        assert_eq!(said.entities.len(), 4);
        assert_eq!(of(house), (Some("House"), None, vec![0, 2], vec![Some("a"), None, Some("Square")]));
        assert_eq!(of(door), (None, Some(house.to_bits()), vec![2], vec![Some("a"), None, None]));
        assert_eq!(of(other), (None, None, vec![2], vec![Some("b"), None, Some("Round")]));
        assert_eq!(of(plain), (None, None, vec![], vec![]));
        // The same list and the same word are said once.
        assert_eq!((said.kinds.len(), said.words.len()), (3, 4));
    }
}
