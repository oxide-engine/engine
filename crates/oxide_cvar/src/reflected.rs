//! Console variables from the fields of a reflected `Resource`.
//!
//! ```ignore
//! app.register_cvars::<PatinaSettings>("r.patina");
//! // → r.patina.trace_distance_scale, r.patina.radiance_cache, …
//! ```
//!
//! Every field of a supported type ([`CvarKind`]) becomes a variable
//! `prefix.field`; nested structs add a level. Per-field options
//! with reflect attributes: [`CvarRange`], [`CvarFlags`],
//! [`CvarHelp`] (text in English, like the editor UI), [`CvarName`], [`CvarSkip`],
//! [`CvarZeroIsNoLimit`]. The options of a struct field also apply to
//! the fields inside it.

use crate::registry::{CvarAccess, CvarDesc, CvarFlags, CvarHelp, CvarName, CvarSkip, CvarZeroIsNoLimit, register_cvar};
use crate::value::{CvarKind, CvarRange, CvarValue};
use bevy::ecs::component::{Component, Mutable};
use bevy::prelude::*;
use bevy::reflect::{GetPath, ParsedPath, TypeInfo, Typed};
use std::marker::PhantomData;

/// Registering console variables on the `App`.
pub trait CvarAppExt {
    /// Initialises the resource (if missing) and registers a variable for each of its
    /// supported fields, with the name `prefix.field`.
    fn register_cvars<R>(&mut self, prefix: &str) -> &mut Self
    where
        R: Resource + Component<Mutability = Mutable> + Reflect + Typed + FromWorld;
}

impl CvarAppExt for App {
    fn register_cvars<R>(&mut self, prefix: &str) -> &mut Self
    where
        R: Resource + Component<Mutability = Mutable> + Reflect + Typed + FromWorld,
    {
        self.init_resource::<R>();
        register_resource_cvars::<R>(self.world_mut(), prefix);
        self
    }
}

/// Like [`CvarAppExt::register_cvars`], on a `World` (tests, tools).
/// The resource must already exist.
pub fn register_resource_cvars<R>(world: &mut World, prefix: &str)
where
    R: Resource + Component<Mutability = Mutable> + Reflect + Typed,
{
    let TypeInfo::Struct(info) = R::type_info() else {
        warn!("register_cvars::<{}>: only structs can provide console variables", std::any::type_name::<R>());
        return;
    };
    let mut fields = Vec::new();
    collect(info.iter(), "", prefix.trim_end_matches('.'), CvarFlags::NONE, &mut fields);
    if fields.is_empty() {
        warn!("register_cvars::<{}>: no supported fields", std::any::type_name::<R>());
    }
    for field in fields {
        let path = match ParsedPath::parse(&field.path) {
            Ok(path) => path,
            Err(err) => {
                warn!("console variable '{}': invalid path {}: {err}", field.desc.name, field.path);
                continue;
            }
        };
        let access = ResourceField::<R> { path, kind: field.desc.kind.clone(), marker: PhantomData };
        register_cvar(world, field.desc, Box::new(access));
    }
}

struct Field {
    /// Reflect path inside the resource: `quality.probes`.
    path: String,
    desc: CvarDesc,
}

fn collect<'a>(
    fields: impl Iterator<Item = &'a bevy::reflect::NamedField>,
    path: &str,
    name: &str,
    inherited: CvarFlags,
    out: &mut Vec<Field>,
) {
    for field in fields {
        let attributes = field.custom_attributes();
        if attributes.contains::<CvarSkip>() {
            continue;
        }
        let flags = inherited.with(attributes.get::<CvarFlags>().copied().unwrap_or_default());
        let field_path = if path.is_empty() { field.name().to_owned() } else { format!("{path}.{}", field.name()) };
        // The variable may have a name the field cannot (a keyword).
        let field_name = format!("{name}.{}", attributes.get::<CvarName>().map_or(field.name(), |name| name.0));
        let Some(info) = field.type_info() else {
            continue;
        };
        if let Some(kind) = CvarKind::of(info) {
            out.push(Field {
                path: field_path,
                desc: CvarDesc {
                    name: field_name,
                    help: help(field),
                    kind,
                    flags,
                    range: attributes.get::<CvarRange>().copied(),
                    zero_is_no_limit: attributes.contains::<CvarZeroIsNoLimit>(),
                },
            });
        } else if let TypeInfo::Struct(inner) = info {
            collect(inner.iter(), &field_path, &field_name, flags, out);
        }
        // The other types (vectors, lists, Duration…) do not become variables for now.
    }
}

fn help(field: &bevy::reflect::NamedField) -> String {
    if let Some(CvarHelp(text)) = field.custom_attributes().get::<CvarHelp>() {
        return (*text).to_owned();
    }
    String::new()
}

/// A field of a reflected resource.
struct ResourceField<R> {
    path: ParsedPath,
    kind: CvarKind,
    marker: PhantomData<fn() -> R>,
}

impl<R: Resource + Component<Mutability = Mutable> + Reflect> CvarAccess for ResourceField<R> {
    fn read(&self, world: &World) -> Option<CvarValue> {
        let resource = world.get_resource::<R>()?;
        let field = resource.reflect_path(&self.path).ok()?;
        self.kind.read(field)
    }

    fn write(&self, world: &mut World, value: &CvarValue) -> Result<(), String> {
        let mut resource = world.get_resource_mut::<R>().ok_or("the resource does not exist")?;
        let field = resource.reflect_path_mut(&self.path).map_err(|err| err.to_string())?;
        self.kind.write(field, value)
    }
}
