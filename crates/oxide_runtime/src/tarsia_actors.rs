//! The actors of the game for its scripts: `spawn Orc { position: here, speed: 3 }`
//! makes an instance, whose values are changes of its actor (`docs/actors.md`), and
//! the scripts are checked against what the actors have.

use bevy::prelude::*;
use bevy::reflect::enums::VariantInfo;
use bevy::reflect::{PartialReflect, ReflectPath, TypeInfo, TypeRegistry};
use oxide_tarsia::actors::{ActorRoot, ActorSchema, ActorScript, is_file, named};
use oxide_tarsia::bevy_runtime::{GameActors, ScriptActors, TarsiaRuntime, TarsiaScript, TarsiaFieldOverride, field_value_text, parse_field_value, type_of_value};
use oxide_tarsia::bytecode::CompiledField;
use oxide_tarsia::checker::takes;
use oxide_tarsia::types::{ComponentSchema, FieldSchema, RustLocation, Type};
use oxide_tarsia::vm::Value;
use std::any::TypeId;
use std::collections::{BTreeSet, HashMap};

use crate::actors::definition::{self, Definition};
use crate::actors::{Actor, ActorChange, ActorLibrary, instance, value};
use crate::assets::ProjectAssets;

pub(crate) struct EngineActors;

impl ScriptActors for EngineActors {
    fn describe(&self, world: &mut World, spawned: &[String]) -> GameActors {
        let mut actors = Vec::new();
        for actor in names(world) {
            let wanted = spawned.iter().any(|name| !named(name, std::iter::once(actor.as_str())).is_empty());
            // Opening all of them would read every file: only what is spawned is checked.
            let definition = if wanted { definition::get(world, &actor).ok() } else { None };
            let code = world.resource::<ActorLibrary>().code.get(&actor);
            let doc = code.map(|code| code.info.description.clone()).filter(|text| !text.is_empty());
            let source = code.map(|code| RustLocation { file: code.source.file.clone(), line: code.source.line });
            let doc = doc.or_else(|| definition.as_ref().map(|definition| definition.class.description.clone())).filter(|text| !text.is_empty());
            let registry = world.resource::<AppTypeRegistry>().read();
            let root = definition.map(|definition| root_of(&definition, &registry));
            actors.push(ActorSchema { actor, doc, root, source });
        }
        let registry = world.resource::<AppTypeRegistry>().read();
        let mut components: HashMap<String, ComponentSchema> = HashMap::new();
        for registration in registry.iter().filter(|registration| registration.data::<ReflectComponent>().is_some()) {
            let info = registration.type_info();
            // A script writes its own place and its own script in other words.
            if [TypeId::of::<Transform>(), TypeId::of::<TarsiaScript>()].contains(&info.type_id()) {
                continue;
            }
            let schema = schema_of(info, &registry);
            // Two components can have the same short name: the fields of either are good.
            components.entry(schema.name.clone()).and_modify(|other| other.fields.extend(schema.fields.clone())).or_insert(schema);
        }
        GameActors { actors, components }
    }

    fn spawn(&self, world: &mut World, entity: Entity, actor: &str, fields: Vec<(String, Value)>) -> Result<Vec<String>, String> {
        let actor = resolve(world, actor)?;
        let definition = definition::get(world, &actor)?;
        let script = definition::find::<TarsiaScript>(definition.components(0));
        let unit = script.and_then(|script| world.resource::<TarsiaRuntime>().resolve_unit(&script.script, &script.component));
        let (script, exported) = unit.map(|unit| (unit.name.clone(), unit.fields.clone())).unzip();
        let exported: Vec<CompiledField> = exported.unwrap_or_default().into_iter().filter(|field| !field.is_private).collect();

        let mut problems = Vec::new();
        let mut place = Transform::default();
        let mut changes: Vec<ActorChange> = Vec::new();
        // The components that the actor does not have.
        let mut others: Vec<(String, Vec<(String, Value)>)> = Vec::new();
        for (path, value) in fields {
            let (component, field) = match path.split_once('.') {
                Some((component, field)) => (Some(component), field),
                None => (None, path.as_str()),
            };
            let of_script = component.is_none() || component == script.as_deref();
            if of_script && let Some(known) = exported.iter().find(|known| known.name == field) {
                match script_value(known, &value) {
                    Ok(Some(text)) => changes.push(ActorChange {
                        component: TarsiaScript::type_path().to_owned(),
                        field: format!(".overrides{{{field}}}"),
                        value: ron::to_string(&TarsiaFieldOverride { name: field.to_owned(), value: text }).unwrap_or_default(),
                        ..default()
                    }),
                    Ok(None) => world.resource_mut::<TarsiaRuntime>().give(entity, field, value),
                    Err(err) => problems.push(err),
                }
                continue;
            }
            match (component.unwrap_or("Transform"), field, &value) {
                ("Transform", "position", Value::Vec3(at)) => place.translation = Vec3::from_array(*at),
                ("Transform", "rotation", Value::Quat(rotation)) => place.rotation = Quat::from_array(*rotation),
                ("Transform", "scale", Value::Vec3(scale)) => {
                    place.scale = Vec3::from_array(*scale);
                    // By itself 1 means the scale of the actor.
                    if place.scale == Vec3::ONE {
                        changes.push(ActorChange {
                            component: Transform::type_path().to_owned(),
                            field: ".scale".into(),
                            value: "(1.0, 1.0, 1.0)".into(),
                            ..default()
                        });
                    }
                }
                ("Transform", "position" | "rotation" | "scale", _) => problems.push(wrong(field, &value)),
                ("Transform", ..) => problems.push(format!("it has no field `{field}`")),
                (component, ..) if script.as_deref() == Some(component) => problems.push(format!("`{component}` has no field `{field}`")),
                (component, ..) => match change_of_component(world, &definition, component, field, &value) {
                    Some(Ok(change)) => changes.push(change),
                    Some(Err(err)) => problems.push(err),
                    None => match others.iter_mut().find(|(name, _)| name == component) {
                        Some((_, fields)) => fields.push((field.to_owned(), value)),
                        None => others.push((component.to_owned(), vec![(field.to_owned(), value)])),
                    },
                },
            }
        }

        world.get_entity_mut(entity).map_err(|err| err.to_string())?.insert((place, Actor { actor, changes }));
        for (component, fields) in others {
            problems.extend(self.insert(world, entity, &component, fields).err());
        }
        instance::make(world, entity)?;
        Ok(problems)
    }

    fn insert(&self, world: &mut World, entity: Entity, component: &str, fields: Vec<(String, Value)>) -> Result<(), String> {
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let mut found = registry
            .iter()
            .filter(|registration| registration.data::<ReflectComponent>().is_some() && registration.type_info().type_path_table().short_path() == component);
        let registration = found.next().ok_or_else(|| format!("there is no component `{component}`"))?;
        if let Some(other) = found.next() {
            let (one, two) = (registration.type_info().type_path(), other.type_info().type_path());
            return Err(format!("there are two components `{component}`, {one} and {two}: spawn an actor that has the one to use"));
        }
        let default = registration.data::<ReflectDefault>().ok_or_else(|| format!("`{component}` has no `#[reflect(Default)]`: a script cannot make one"))?;
        let mut made = default.default();
        let mut problems = Vec::new();
        for (field, value) in fields {
            problems.extend(write(world, made.as_partial_reflect_mut(), component, &field, &value, &registry).err());
        }
        let reflect = registration.data::<ReflectComponent>().expect("just filtered");
        let mut entity = world.get_entity_mut(entity).map_err(|err| err.to_string())?;
        reflect.insert(&mut entity, made.as_partial_reflect(), &registry);
        if problems.is_empty() { Ok(()) } else { Err(problems.join("; ")) }
    }
}

/// All the actors, without opening them.
fn names(world: &mut World) -> BTreeSet<String> {
    let library = world.get_resource_or_init::<ActorLibrary>();
    let mut names: BTreeSet<String> = library.code.keys().chain(library.texts.keys()).cloned().collect();
    if let Some(assets) = world.get_resource::<ProjectAssets>() {
        names.extend(assets.list("").into_iter().filter(|path| is_file(path)));
    }
    names
}

/// The actor that a script calls `name`. A path is left as it is; the compiler
/// has already replaced the names it knew.
fn resolve(world: &mut World, name: &str) -> Result<String, String> {
    if is_file(name) {
        return Ok(name.replace('\\', "/"));
    }
    let names = names(world);
    match named(name, names.iter().map(String::as_str))[..] {
        [actor] => Ok(actor.to_owned()),
        [] => Err(format!("there is no actor `{name}`")),
        ref many => Err(format!("`{name}` can be {}: say which one by its path", many.join(", "))),
    }
}

fn short(component: &dyn PartialReflect) -> &str {
    component.get_represented_type_info().map_or("", |info| info.type_path_table().short_path())
}

fn root_of(definition: &Definition, registry: &TypeRegistry) -> ActorRoot {
    let components = definition.components(0);
    ActorRoot {
        script: definition::find::<TarsiaScript>(components).map(|script| ActorScript { script: script.script, component: script.component }),
        components: components
            .iter()
            .filter(|component| !component.represents::<Transform>() && !component.represents::<TarsiaScript>())
            .filter_map(|component| Some(schema_of(component.get_represented_type_info()?, registry)))
            .collect(),
    }
}

fn schema_of(info: &TypeInfo, registry: &TypeRegistry) -> ComponentSchema {
    let fields = match info {
        TypeInfo::Struct(info) => info
            .iter()
            .map(|field| FieldSchema { name: field.name().to_owned(), ty: type_of(field.type_id(), registry), doc: None, unit: None, range: None, cvar: None })
            .collect(),
        _ => Vec::new(),
    };
    ComponentSchema { name: info.type_path_table().short_path().to_owned(), doc: None, fields, methods: Vec::new(), rust_source: None }
}

const FLOATS: fn() -> [TypeId; 2] = || [TypeId::of::<f32>(), TypeId::of::<f64>()];
const INTEGERS: fn() -> [TypeId; 10] = || {
    [
        TypeId::of::<i8>(),
        TypeId::of::<i16>(),
        TypeId::of::<i32>(),
        TypeId::of::<i64>(),
        TypeId::of::<isize>(),
        TypeId::of::<u8>(),
        TypeId::of::<u16>(),
        TypeId::of::<u32>(),
        TypeId::of::<u64>(),
        TypeId::of::<usize>(),
    ]
};

/// The type inside an `Option`.
fn optional(info: &TypeInfo) -> Option<TypeId> {
    let TypeInfo::Enum(info) = info else { return None };
    if info.type_path_table().module_path() != Some("core::option") {
        return None;
    }
    match info.variant("Some")? {
        VariantInfo::Tuple(some) => some.field_at(0).map(|field| field.type_id()),
        _ => None,
    }
}

/// What a Rust type is for a script; [`Type::Unknown`] when its values are read as they are written.
fn type_of(id: TypeId, registry: &TypeRegistry) -> Type {
    let of = |types: &[TypeId]| types.contains(&id);
    match registry.get_type_info(id) {
        _ if FLOATS().contains(&id) => Type::Float,
        _ if INTEGERS().contains(&id) => Type::Int,
        _ if of(&[TypeId::of::<bool>()]) => Type::Bool,
        _ if of(&[TypeId::of::<String>()]) => Type::String,
        _ if of(&[TypeId::of::<Vec2>()]) => Type::Vec2,
        _ if of(&[TypeId::of::<Vec3>()]) => Type::Vec3,
        _ if of(&[TypeId::of::<Quat>()]) => Type::Quat,
        _ if of(&[TypeId::of::<Color>(), TypeId::of::<LinearRgba>(), TypeId::of::<Srgba>()]) => Type::Color,
        _ if of(&[TypeId::of::<std::time::Duration>()]) => Type::Duration,
        _ if of(&[TypeId::of::<Entity>()]) => Type::Entity(Vec::new()),
        Some(TypeInfo::List(list)) => Type::List(Box::new(type_of(list.item_ty().id(), registry))),
        Some(info @ TypeInfo::Enum(variants)) => match optional(info) {
            Some(inner) => Type::Optional(Box::new(type_of(inner, registry))),
            None => Type::Named(variants.type_path_table().short_path().to_owned()),
        },
        _ => Type::Unknown,
    }
}

fn wrong(field: &str, value: &Value) -> String {
    format!("`{field}` cannot be {}", described(value))
}

fn described(value: &Value) -> String {
    match (value, type_of_value(value)) {
        (Value::None, _) => "`none`".to_owned(),
        (Value::String(text), _) => format!("{text:?}"),
        (_, ty) => format!("of type `{ty}`"),
    }
}

/// The text of a value for an exported field, or `None` if it has to be given as it is: an
/// entity, a list.
fn script_value(field: &CompiledField, value: &Value) -> Result<Option<String>, String> {
    let fits = if *value == Value::None { field.ty.is_optional() } else { takes(&field.ty, &type_of_value(value)) };
    if !fits {
        return Err(format!("`{}` is `{}`: it cannot be {}", field.name, field.ty, described(value)));
    }
    match field_value_text(value) {
        Some(text) if parse_field_value(&text, field).is_some() => Ok(Some(text)),
        Some(_) if field.default != Value::None => Err(format!("`{}` is `{}`: it cannot be {}", field.name, field.ty, described(value))),
        _ => Ok(None),
    }
}

/// The change that writes a field of a Rust component of the actor's root; `None` if it does
/// not have that component.
fn change_of_component(world: &World, definition: &Definition, component: &str, field: &str, given: &Value) -> Option<Result<ActorChange, String>> {
    let base = definition.components(0).iter().find(|base| short(&***base) == component)?;
    let registry = world.resource::<AppTypeRegistry>().read();
    let mut copy = value::clone_value(&**base, &registry)?;
    let written = write(world, &mut *copy, component, field, given, &registry);
    Some(written.map(|(value, entity)| ActorChange { component: base.reflect_type_path().to_owned(), field: format!(".{field}"), value, entity, ..default() }))
}

/// Puts a value of a script in a field of a component. Returns it as an [`ActorChange`]
/// holds it: the text, or the entity.
fn write(world: &World, component: &mut dyn PartialReflect, name: &str, field: &str, given: &Value, registry: &TypeRegistry) -> Result<(String, Option<Entity>), String> {
    let path = format!(".{field}");
    let info = path
        .as_str()
        .reflect_element(&*component)
        .map_err(|_| format!("`{name}` has no field `{field}`"))?
        .get_represented_type_info()
        .ok_or_else(|| format!("`{name}.{field}` cannot be written"))?;
    let refused = |_| format!("`{name}.{field}` is `{}`: it cannot be {}", info.type_path_table().short_path(), described(given));
    if let Value::Entity(bits) = given {
        let entity = Entity::try_from_bits(*bits).ok_or_else(|| refused(String::new()))?;
        value::write_entity(component, &path, entity).map_err(refused)?;
        return Ok((String::new(), Some(entity)));
    }
    let text = text_of(given, info, registry).ok_or_else(|| refused(String::new()))?;
    definition::with_assets(world, |assets| value::write(component, &path, Some(&text), registry, assets)).map_err(refused)?;
    Ok((text, None))
}

/// `value` in RON, as a value of the type `info`; `None` if it cannot be one.
fn text_of(given: &Value, info: &TypeInfo, registry: &TypeRegistry) -> Option<String> {
    let id = info.type_id();
    if let Some(inner) = optional(info) {
        return match given {
            Value::None => Some("None".to_owned()),
            given => Some(format!("Some({})", text_of(given, registry.get_type_info(inner)?, registry)?)),
        };
    }
    if FLOATS().contains(&id) || INTEGERS().contains(&id) {
        return match given {
            Value::Int(number) => Some(number.to_string()),
            Value::Float(number) | Value::Duration(number) | Value::Angle(number) if FLOATS().contains(&id) => ron::to_string(number).ok(),
            // The arithmetic of a script gives decimal numbers.
            Value::Float(number) if number.fract() == 0.0 => Some((*number as i64).to_string()),
            _ => None,
        };
    }
    let write = |value: &dyn PartialReflect| value::to_text(value, registry);
    match given {
        Value::Bool(on) => (id == TypeId::of::<bool>()).then(|| on.to_string()),
        Value::Duration(seconds) if id == TypeId::of::<std::time::Duration>() => write(&std::time::Duration::from_secs_f32(seconds.max(0.0))),
        Value::Vec2(v) => (id == TypeId::of::<Vec2>()).then(|| write(&Vec2::from_array(*v)))?,
        Value::Vec3(v) if id == TypeId::of::<Vec3>() => write(&Vec3::from_array(*v)),
        Value::Quat(q) => (id == TypeId::of::<Quat>()).then(|| write(&Quat::from_array(*q)))?,
        Value::Color([r, g, b, a]) => {
            let color = LinearRgba::new(*r, *g, *b, *a);
            match id {
                _ if id == TypeId::of::<Color>() => write(&Color::LinearRgba(color)),
                _ if id == TypeId::of::<LinearRgba>() => write(&color),
                _ if id == TypeId::of::<Srgba>() => write(&Srgba::from(color)),
                _ => None,
            }
        }
        Value::String(text) => match info {
            // `RigidBody.kind: "Dynamic"`
            TypeInfo::Enum(variants) => matches!(variants.variant(text), Some(VariantInfo::Unit(_))).then(|| text.clone()),
            _ => ron::to_string(text).ok(),
        },
        Value::List(items) => {
            let TypeInfo::List(list) = info else { return None };
            let item = registry.get_type_info(list.item_ty().id())?;
            let items: Option<Vec<String>> = items.iter().map(|given| text_of(given, item, registry)).collect();
            Some(format!("[{}]", items?.join(",")))
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "tarsia_actors_tests.rs"]
mod tests;
