//! Single values of components: finding the ones that differ, writing them as
//! text and putting them back.

use bevy::asset::{EphemeralHandleBehavior, HandleDeserializeProcessor, HandleSerializeProcessor, LoadFromPath, ReflectHandle};
use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;
use bevy::reflect::serde::{TypedReflectDeserializer, TypedReflectSerializer};
use bevy::reflect::{PartialReflect, ReflectFromReflect, ReflectMut, ReflectPath, ReflectRef, TypeRegistry};
use serde::de::DeserializeSeed;

/// The entries of this list are compared one by one, by name: an instance that
/// changes a field of a script still follows its actor for the others.
const NAMED: &str = "name";

/// A value that is not the same in the two components.
#[derive(Debug, PartialEq)]
pub struct Difference {
    /// `.speed`, `.overrides{life}`.
    pub field: String,
    /// In RON; `None`: the entry is not there any more.
    pub value: Option<String>,
    /// The value is an entity.
    pub entity: Option<Entity>,
}

/// What `live` has that differs from `base`. `entities` says which entity
/// of the world stands for one of the base.
pub fn differences(base: &dyn PartialReflect, live: &dyn PartialReflect, entities: &EntityHashMap<Entity>, registry: &TypeRegistry) -> Vec<Difference> {
    let mut out = Vec::new();
    walk(base, live, entities, registry, String::new(), &mut out);
    out
}

fn walk(base: &dyn PartialReflect, live: &dyn PartialReflect, entities: &EntityHashMap<Entity>, registry: &TypeRegistry, path: String, out: &mut Vec<Difference>) {
    match (base.reflect_ref(), live.reflect_ref()) {
        (ReflectRef::Struct(base), ReflectRef::Struct(live)) if base.field_len() == live.field_len() => {
            for index in 0..live.field_len() {
                let (Some(name), Some(value)) = (live.name_at(index), live.field_at(index)) else { continue };
                if let Some(before) = base.field(name) {
                    walk(before, value, entities, registry, format!("{path}.{name}"), out);
                }
            }
        }
        (ReflectRef::TupleStruct(base), ReflectRef::TupleStruct(live)) if base.field_len() == live.field_len() => {
            for index in 0..live.field_len() {
                if let (Some(before), Some(value)) = (base.field(index), live.field(index)) {
                    walk(before, value, entities, registry, format!("{path}.{index}"), out);
                }
            }
        }
        (ReflectRef::List(before), ReflectRef::List(after)) if is_named(before) && is_named(after) && before.len() + after.len() > 0 => {
            for entry in after.iter() {
                let Some(name) = name_of(entry) else { continue };
                match before.iter().find(|entry| name_of(*entry).is_some_and(|other| other == name)) {
                    Some(other) if same(other, entry, entities, registry) => {}
                    _ => push(entry, format!("{path}{{{name}}}"), registry, out),
                }
            }
            for name in before.iter().filter_map(name_of) {
                if !after.iter().filter_map(name_of).any(|other| other == name) {
                    out.push(Difference { field: format!("{path}{{{name}}}"), value: None, entity: None });
                }
            }
        }
        _ if same(base, live, entities, registry) => {}
        _ => push(live, path, registry, out),
    }
}

/// Every entry has a different name.
fn is_named(list: &dyn bevy::reflect::list::List) -> bool {
    let names: Vec<String> = list.iter().filter_map(name_of).collect();
    names.len() == list.len() && names.iter().enumerate().all(|(index, name)| !name.is_empty() && !name.contains(['{', '}']) && !names[..index].contains(name))
}

fn name_of(entry: &dyn PartialReflect) -> Option<String> {
    entry.reflect_ref().as_struct().ok()?.field(NAMED)?.try_downcast_ref::<String>().cloned()
}

fn push(value: &dyn PartialReflect, field: String, registry: &TypeRegistry, out: &mut Vec<Difference>) {
    if let Some(entity) = entity_in(value) {
        out.push(Difference { field, value: None, entity: Some(entity) });
        return;
    }
    // What cannot be written cannot be saved in a level either.
    if let Some(text) = to_text(value, registry) {
        out.push(Difference { field, value: Some(text), entity: None });
    }
}

/// The entity in a value that is one, or an `Option` of one.
fn entity_in(value: &dyn PartialReflect) -> Option<Entity> {
    value.try_downcast_ref::<Entity>().copied().or_else(|| value.try_downcast_ref::<Option<Entity>>().copied().flatten())
}

/// The path of a handle, without the version of a reload.
fn handle_path(value: &dyn PartialReflect, registry: &TypeRegistry) -> Option<Option<String>> {
    let value = value.try_as_reflect()?;
    let data = registry.get_type_data::<ReflectHandle>(value.as_any().type_id())?;
    let handle = data.downcast_handle_untyped(value.as_any())?;
    Some(handle.path().map(|path| crate::assets::strip_version(&path.to_string()).to_owned()))
}

/// The two values are the same, for who edits them.
pub fn same(base: &dyn PartialReflect, live: &dyn PartialReflect, entities: &EntityHashMap<Entity>, registry: &TypeRegistry) -> bool {
    if let (Some(before), Some(after)) = (base.try_downcast_ref::<Entity>(), live.try_downcast_ref::<Entity>()) {
        return entities.get(before).unwrap_or(before) == after;
    }
    if let (Some(before), Some(after)) = (handle_path(base, registry), handle_path(live, registry)) {
        // Two handles made by code: nothing to say about them.
        return before == after;
    }
    let pair = |before: Option<&dyn PartialReflect>, after: Option<&dyn PartialReflect>| match (before, after) {
        (Some(before), Some(after)) => same(before, after, entities, registry),
        (None, None) => true,
        _ => false,
    };
    match (base.reflect_ref(), live.reflect_ref()) {
        (ReflectRef::Struct(a), ReflectRef::Struct(b)) => {
            a.field_len() == b.field_len() && (0..a.field_len()).all(|i| a.name_at(i).is_some_and(|name| pair(a.field(name), b.field(name))))
        }
        (ReflectRef::TupleStruct(a), ReflectRef::TupleStruct(b)) => a.field_len() == b.field_len() && (0..a.field_len()).all(|i| pair(a.field(i), b.field(i))),
        (ReflectRef::Tuple(a), ReflectRef::Tuple(b)) => a.field_len() == b.field_len() && (0..a.field_len()).all(|i| pair(a.field(i), b.field(i))),
        (ReflectRef::List(a), ReflectRef::List(b)) => a.len() == b.len() && (0..a.len()).all(|i| pair(a.get(i), b.get(i))),
        (ReflectRef::Array(a), ReflectRef::Array(b)) => a.len() == b.len() && (0..a.len()).all(|i| pair(a.get(i), b.get(i))),
        (ReflectRef::Enum(a), ReflectRef::Enum(b)) => {
            a.variant_name() == b.variant_name() && a.field_len() == b.field_len() && (0..a.field_len()).all(|i| pair(a.field_at(i), b.field_at(i)))
        }
        _ => base.reflect_partial_eq(live).unwrap_or_else(|| match (to_text(base, registry), to_text(live, registry)) {
            (Some(before), Some(after)) => before == after,
            _ => true,
        }),
    }
}

pub fn to_text(value: &dyn PartialReflect, registry: &TypeRegistry) -> Option<String> {
    let processor = HandleSerializeProcessor { ephemeral_handle_behavior: EphemeralHandleBehavior::Error };
    ron::to_string(&TypedReflectSerializer::with_processor(value, registry, &processor)).ok()
}

/// The value written in `text`, of the type of `like`.
fn from_text(text: &str, like: &dyn PartialReflect, registry: &TypeRegistry, assets: &mut dyn LoadFromPath) -> Result<Box<dyn PartialReflect>, String> {
    let info = like.get_represented_type_info().ok_or("a value without a type")?;
    let registration = registry.get(info.type_id()).ok_or_else(|| format!("{} is not registered", info.type_path()))?;
    let mut ron = ron::de::Deserializer::from_str(text).map_err(|err| err.to_string())?;
    let mut processor = HandleDeserializeProcessor { load_from_path: assets };
    let value = TypedReflectDeserializer::with_processor(registration, registry, &mut processor).deserialize(&mut ron).map_err(|err| err.to_string())?;
    Ok(registration
        .data::<ReflectFromReflect>()
        .and_then(|from| from.from_reflect(&*value))
        .map(PartialReflect::into_partial_reflect)
        .unwrap_or(value))
}

/// The path of the list and the name of the entry in `.overrides{life}`.
fn entry_path(field: &str) -> Option<(&str, &str)> {
    field.strip_suffix('}')?.split_once('{')
}

/// Puts in `target` (a component) the value of a [`Difference`].
pub fn write(target: &mut dyn PartialReflect, field: &str, text: Option<&str>, registry: &TypeRegistry, assets: &mut dyn LoadFromPath) -> Result<(), String> {
    if let Some((list, name)) = entry_path(field) {
        let list = element(target, list)?;
        let ReflectMut::List(list) = list.reflect_mut() else { return Err(format!("{field}: not a list")) };
        let place = (0..list.len()).find(|index| list.get(*index).and_then(name_of).is_some_and(|other| other == name));
        let Some(text) = text else {
            if let Some(index) = place {
                list.remove(index);
            }
            return Ok(());
        };
        let item = list.get_represented_list_info().ok_or("a list without a type")?;
        let registration = registry.get(item.item_ty().id()).ok_or_else(|| format!("{} is not registered", item.item_ty().path()))?;
        let mut ron = ron::de::Deserializer::from_str(text).map_err(|err| err.to_string())?;
        let mut processor = HandleDeserializeProcessor { load_from_path: assets };
        let entry = TypedReflectDeserializer::with_processor(registration, registry, &mut processor).deserialize(&mut ron).map_err(|err| err.to_string())?;
        match place {
            Some(index) => list.get_mut(index).expect("just found").try_apply(&*entry).map_err(|err| err.to_string())?,
            None => list.push(entry),
        }
        return Ok(());
    }
    let Some(text) = text else { return Ok(()) };
    let target = element(target, field)?;
    let value = from_text(text, target, registry, assets)?;
    set(target, value)
}

pub fn write_entity(target: &mut dyn PartialReflect, field: &str, entity: Entity) -> Result<(), String> {
    let target = element(target, field)?;
    if let Some(value) = target.try_downcast_mut::<Entity>() {
        *value = entity;
    } else if let Some(value) = target.try_downcast_mut::<Option<Entity>>() {
        *value = Some(entity);
    } else {
        return Err(format!("{field}: not an entity"));
    }
    Ok(())
}

fn element<'a>(target: &'a mut dyn PartialReflect, field: &str) -> Result<&'a mut dyn PartialReflect, String> {
    if field.is_empty() { Ok(target) } else { field.reflect_element_mut(target).map_err(|err| err.to_string()) }
}

/// In place of the old value, not merged with it: a list can get shorter.
fn set(target: &mut dyn PartialReflect, value: Box<dyn PartialReflect>) -> Result<(), String> {
    let value = match (target.try_as_reflect_mut(), value.try_into_reflect()) {
        (Some(target), Ok(value)) => match target.set(value) {
            Ok(()) => return Ok(()),
            Err(value) => value.into_partial_reflect(),
        },
        (_, Ok(value)) => value.into_partial_reflect(),
        (_, Err(value)) => value,
    };
    crate::play::shorten(target, &*value);
    target.try_apply(&*value).map_err(|err| err.to_string())
}

/// Changes the entities named inside `value`, wherever they are.
pub fn map_entities(value: &mut dyn PartialReflect, map: &EntityHashMap<Entity>) {
    each_entity(value, &mut |entity| {
        if let Some(new) = map.get(entity) {
            *entity = *new;
        }
    });
}

/// Calls `change` on every entity named inside `value`, wherever it is.
pub fn each_entity(value: &mut dyn PartialReflect, change: &mut dyn FnMut(&mut Entity)) {
    if let Some(entity) = value.try_downcast_mut::<Entity>() {
        change(entity);
        return;
    }
    match value.reflect_mut() {
        ReflectMut::Struct(value) => (0..value.field_len()).for_each(|i| value.field_at_mut(i).into_iter().for_each(|field| each_entity(field, change))),
        ReflectMut::TupleStruct(value) => (0..value.field_len()).for_each(|i| value.field_mut(i).into_iter().for_each(|field| each_entity(field, change))),
        ReflectMut::Tuple(value) => (0..value.field_len()).for_each(|i| value.field_mut(i).into_iter().for_each(|field| each_entity(field, change))),
        ReflectMut::Enum(value) => (0..value.field_len()).for_each(|i| value.field_at_mut(i).into_iter().for_each(|field| each_entity(field, change))),
        ReflectMut::List(value) => (0..value.len()).for_each(|i| value.get_mut(i).into_iter().for_each(|item| each_entity(item, change))),
        ReflectMut::Array(value) => (0..value.len()).for_each(|i| value.get_mut(i).into_iter().for_each(|item| each_entity(item, change))),
        // A key cannot change where it is.
        ReflectMut::Map(value) => {
            for (mut key, mut item) in value.drain() {
                each_entity(&mut *key, change);
                each_entity(&mut *item, change);
                value.insert_boxed(key, item);
            }
        }
        ReflectMut::Set(value) => {
            for mut item in value.drain() {
                each_entity(&mut *item, change);
                value.insert_boxed(item);
            }
        }
        _ => {}
    }
}

/// Forgets the entities named inside `value` that are not in `map`: what an actor
/// holds cannot point to an object of the level it was made in.
pub fn forget_others(value: &mut dyn PartialReflect, map: &EntityHashMap<Entity>) {
    if let Some(entity) = value.try_downcast_mut::<Option<Entity>>() {
        *entity = entity.filter(|entity| map.contains_key(entity));
        return;
    }
    match value.reflect_mut() {
        ReflectMut::Struct(value) => (0..value.field_len()).for_each(|i| value.field_at_mut(i).into_iter().for_each(|field| forget_others(field, map))),
        ReflectMut::TupleStruct(value) => (0..value.field_len()).for_each(|i| value.field_mut(i).into_iter().for_each(|field| forget_others(field, map))),
        ReflectMut::Tuple(value) => (0..value.field_len()).for_each(|i| value.field_mut(i).into_iter().for_each(|field| forget_others(field, map))),
        ReflectMut::Enum(value) => (0..value.field_len()).for_each(|i| value.field_at_mut(i).into_iter().for_each(|field| forget_others(field, map))),
        ReflectMut::List(value) => (0..value.len()).for_each(|i| value.get_mut(i).into_iter().for_each(|item| forget_others(item, map))),
        ReflectMut::Array(value) => (0..value.len()).for_each(|i| value.get_mut(i).into_iter().for_each(|item| forget_others(item, map))),
        _ => {}
    }
}

/// A copy of a component; `None` for the few that cannot be copied.
pub fn clone_value(value: &dyn PartialReflect, registry: &TypeRegistry) -> Option<Box<dyn PartialReflect>> {
    if let Ok(clone) = value.reflect_clone() {
        return Some(clone.into_partial_reflect());
    }
    let from = value.get_represented_type_info().and_then(|info| registry.get_type_data::<ReflectFromReflect>(info.type_id()));
    from.and_then(|from| from.from_reflect(value)).map(PartialReflect::into_partial_reflect).or_else(|| value.to_dynamic().ok())
}
