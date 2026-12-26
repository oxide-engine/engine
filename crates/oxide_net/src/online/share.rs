//! Shared components on the wire: through reflection, so whatever the editor can show can
//! be shared, without more derives.

use bevy::ecs::component::ComponentId;
use bevy::prelude::*;
use bevy::reflect::serde::{TypedReflectDeserializer, TypedReflectSerializer};
use bevy::reflect::{TypeInfo, TypeRegistry};
use bevy_replicon::bytes::Bytes;
use bevy_replicon::postcard_utils::{BufFlavor, ExtendMutFlavor};
use bevy_replicon::prelude::*;
use bevy_replicon::shared::replication::registry::ctx::{SerializeCtx, WriteCtx};
use serde::Serialize;
use serde::de::DeserializeSeed;
use std::fmt::Write as _;

use crate::share::{Shareable, SharedTypes};
use crate::{Made, ObjectId, OnlyHere};

/// An entity with `C` is shared.
pub(crate) fn mark<C: Shareable>(app: &mut App) {
    if let Err(err) = app.try_register_required_components::<C, Replicated>() {
        panic!("{} is shared after some entity has it: {err}. Share it where the game is put together", C::type_path());
    }
}

/// The resources that are shared: every machine has its own, found by the name of the type.
#[derive(Resource, Default)]
pub(crate) struct SharedResources(Vec<(ComponentId, u64)>);

pub(crate) fn mark_resource<C: Shareable>(app: &mut App) {
    let id = app.world_mut().register_component::<C>();
    let name = ObjectId::placed("resource", 0).part(C::type_path()).0;
    app.world_mut().get_resource_or_init::<SharedResources>().0.push((id, name));
}

/// Before anybody is connected: the entities of the shared resources are known by name.
pub(crate) fn name_resources(world: &mut World) {
    let shared: Vec<(ComponentId, u64)> = world.get_resource::<SharedResources>().map(|shared| shared.0.clone()).unwrap_or_default();
    for (id, name) in shared {
        let Some(entity) = world.resource_entities().get(id) else { continue };
        if world.get::<Signature>(entity).is_none() {
            world.entity_mut(entity).insert((Replicated, Signature::from_hash(name)));
        }
    }
}

/// An object with an id is the same one on every machine that has it.
pub(crate) fn sign(named: On<Insert<ObjectId>>, ids: Query<&ObjectId>, mut commands: Commands) {
    if let Ok(id) = ids.get(named.entity) {
        // Taken away first: a signature that is only written over keeps its old name.
        commands.entity(named.entity).try_remove::<Signature>().try_insert(Signature::from_hash(id.0));
    }
}

/// Not for the others, whatever it has.
pub(crate) fn keep_here(marked: On<Insert<OnlyHere>>, mut commands: Commands) {
    commands.entity(marked.entity).try_remove::<Replicated>();
}

/// How `C` travels.
pub(crate) fn rule<C: Shareable>(app: &mut App) {
    app.replicate_with(RuleFns::<C>::new(serialize::<C>, deserialize::<C>));
}

pub(crate) fn rule_of_made<C: Shareable>(app: &mut App) {
    app.replicate_with_filtered::<_, With<Made>>(RuleFns::<C>::new(serialize::<C>, deserialize::<C>));
}

/// Before the plugins of replicon: its `finish` closes the list of the rules.
pub(crate) struct RulesPlugin;

impl Plugin for RulesPlugin {
    fn build(&self, _: &mut App) {}

    fn finish(&self, app: &mut App) {
        // By name, not in the order of the code: a server built without the looks has other
        // plugins, and both sides must number the components in the same way.
        let rules: Vec<fn(&mut App)> = app.world().resource::<SharedTypes>().types.values().map(|(_, rule)| *rule).collect();
        for rule in rules {
            rule(app);
        }
        // Two versions of a game may share components of the same names with other fields in
        // them: what one writes the other cannot read. They have to notice before they play.
        let shape = {
            let registry = app.world().resource::<AppTypeRegistry>().read();
            let names = app.world().resource::<SharedTypes>().types.keys();
            shape_of(names.filter_map(|name| registry.get_with_type_path(name)).map(|known| known.type_info()), &registry)
        };
        app.world_mut().resource_mut::<ProtocolHasher>().add_custom(shape);
    }
}

/// The types with their fields, and the types of those, as one text: the same on every machine
/// and in every build of the same code.
fn shape_of<'a>(types: impl Iterator<Item = &'a TypeInfo>, registry: &'a TypeRegistry) -> String {
    use bevy::reflect::enums::VariantInfo;
    let mut text = String::new();
    let mut seen = std::collections::HashSet::new();
    let mut waiting: Vec<&TypeInfo> = types.collect();
    waiting.reverse();
    while let Some(info) = waiting.pop() {
        if !seen.insert(info.type_path()) {
            continue;
        }
        let mut inside = Vec::new();
        let _ = write!(text, "{}(", info.type_path());
        let mut field = |name: &str, ty: &bevy::reflect::Type| {
            let _ = write!(text, "{name}:{},", ty.path());
            inside.push(ty.id());
        };
        match info {
            TypeInfo::Struct(of) => of.iter().for_each(|of| field(of.name(), of.ty())),
            TypeInfo::TupleStruct(of) => of.iter().for_each(|of| field("", of.ty())),
            TypeInfo::Tuple(of) => of.iter().for_each(|of| field("", of.ty())),
            TypeInfo::List(of) => field("", &of.item_ty()),
            TypeInfo::Array(of) => field("", &of.item_ty()),
            TypeInfo::Set(of) => field("", &of.value_ty()),
            TypeInfo::Map(of) => {
                field("", &of.key_ty());
                field("", &of.value_ty());
            }
            TypeInfo::Enum(of) => {
                for variant in of.iter() {
                    field(variant.name(), of.ty());
                    match variant {
                        VariantInfo::Struct(of) => of.iter().for_each(|of| field(of.name(), of.ty())),
                        VariantInfo::Tuple(of) => of.iter().for_each(|of| field("", of.ty())),
                        VariantInfo::Unit(_) => {}
                    }
                }
            }
            TypeInfo::Opaque(_) => {}
        }
        text.push(')');
        waiting.extend(inside.into_iter().rev().filter_map(|id| registry.get(id)).map(|known| known.type_info()));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    mod before {
        #[derive(bevy::reflect::Reflect)]
        #[type_path = "game"]
        pub struct Health {
            left: f32,
            armour: Option<super::Armour>,
        }
    }

    mod after {
        #[derive(bevy::reflect::Reflect)]
        #[type_path = "game"]
        pub struct Health {
            left: f32,
            armour: Option<super::Armour>,
            shield: f32,
        }
    }

    #[derive(Reflect)]
    struct Armour {
        plates: Vec<u8>,
    }

    #[test]
    fn another_field_is_another_version() {
        use bevy::reflect::Typed;
        let mut registry = TypeRegistry::default();
        registry.register::<before::Health>();
        let old = shape_of([before::Health::type_info()].into_iter(), &registry);
        assert_eq!(old, shape_of([before::Health::type_info()].into_iter(), &registry));
        // Also what is inside what is inside.
        assert!(old.contains("game::Health(left:f32,armour:") && old.contains("Armour(plates:"), "{old}");
        let new = shape_of([after::Health::type_info()].into_iter(), &registry);
        assert_ne!(old, new);
    }
}

fn serialize<C: Shareable>(ctx: &mut SerializeCtx, component: &C, message: &mut Vec<u8>) -> Result<()> {
    let registry = ctx.type_registry.read();
    let mut serializer = bevy_replicon::postcard::Serializer { output: ExtendMutFlavor::new(message) };
    TypedReflectSerializer::new(component.as_partial_reflect(), &registry).serialize(&mut serializer)?;
    Ok(())
}

fn deserialize<C: Shareable>(ctx: &mut WriteCtx, message: &mut Bytes) -> Result<C> {
    let value = {
        let registry = ctx.type_registry.read();
        let mut deserializer = bevy_replicon::postcard::Deserializer::from_flavor(BufFlavor::new(message));
        TypedReflectDeserializer::of::<C>(&registry).deserialize(&mut deserializer)?
    };
    let mut component = C::from_reflect(&*value).ok_or_else(|| format!("{} cannot be made from what arrived", C::type_path()))?;
    C::map_entities(&mut component, ctx);
    Ok(component)
}
