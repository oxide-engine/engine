//! Data binding: game values read and written with reflection.
//!
//! A path (`MatchState.score`, `self:Health.current`, `#Player:Health.max`)
//! points to a component on an entity (resources, in Bevy 0.20, are
//! components of dedicated entities) and a reflection path inside it.
//! Reading skips the work if the component has not changed since the last
//! time (change tick), so a HUD with many bindings costs little.

use std::any::TypeId;
use std::collections::HashMap;

use bevy::ecs::change_detection::Tick;
use bevy::ecs::component::ComponentId;
use bevy::prelude::*;
use bevy::reflect::enums::{DynamicEnum, DynamicVariant};
use oxide_gameplay::player::{Controls, LocalPlayer, PlayerState};
use bevy::reflect::{GetPath, PartialReflect, ReflectMut, ReflectRef, TypeRegistry};

/// A value as seen by the UI.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum UiValue {
    #[default]
    None,
    Bool(bool),
    Number(f64),
    Text(String),
    /// A list (or an array): its length.
    List(usize),
}

impl UiValue {
    /// True if it is not zero, empty, `false` or `None`.
    pub fn truthy(&self) -> bool {
        match self {
            Self::None => false,
            Self::Bool(b) => *b,
            Self::Number(n) => *n != 0.0,
            Self::Text(t) => !t.is_empty(),
            Self::List(n) => *n > 0,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            Self::Bool(b) => Some(f64::from(u8::from(*b))),
            Self::Text(t) => t.trim().parse().ok(),
            Self::List(n) => Some(*n as f64),
            Self::None => None,
        }
    }

    /// As text; integers without decimals.
    pub fn to_text(&self) -> String {
        self.format(None)
    }

    pub fn format(&self, precision: Option<usize>) -> String {
        match self {
            Self::None => String::new(),
            Self::Bool(b) => b.to_string(),
            Self::Number(n) => match precision {
                Some(p) => format!("{n:.p$}"),
                None if n.fract() == 0.0 && n.abs() < 1e15 => format!("{}", *n as i64),
                None => format!("{:.2}", n).trim_end_matches('0').trim_end_matches('.').to_owned(),
            },
            Self::Text(t) => t.clone(),
            Self::List(n) => n.to_string(),
        }
    }

    /// A value written in a document (`Set { value }`): boolean, number or text.
    pub fn parse(text: &str) -> Self {
        match text.trim() {
            "true" => Self::Bool(true),
            "false" => Self::Bool(false),
            t => t.parse::<f64>().map_or_else(|_| Self::Text(text.to_owned()), Self::Number),
        }
    }
}

/// Where the data is.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Owner {
    /// A resource.
    Resource,
    /// The component on the UI root's entity or on the first ancestor that has it.
    SelfEntity,
    /// The entity with this `Name`.
    Named(String),
    /// Who plays at this machine: their `PlayerState`, or the character they move. In a
    /// divided window, the one the root is for ([`UiPlayer`](crate::root::UiPlayer)).
    LocalPlayer,
}

/// A path that has been read: type, owner and field (reflection syntax).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Source {
    pub owner: Owner,
    pub type_name: String,
    /// `.field.sub` or `[2].x`; empty: the whole value.
    pub field: String,
}

impl Source {
    pub fn parse(path: &str) -> Result<Self, String> {
        let path = path.trim();
        let (owner, rest) = if let Some(rest) = path.strip_prefix("self:") {
            (Owner::SelfEntity, rest)
        } else if let Some(rest) = path.strip_prefix("player:") {
            (Owner::LocalPlayer, rest)
        } else if let Some(rest) = path.strip_prefix('#') {
            let (name, rest) = rest.split_once(':').ok_or_else(|| format!("{path:?}: expected #Name:Type.field"))?;
            (Owner::Named(name.to_owned()), rest)
        } else {
            (Owner::Resource, path)
        };
        // The type name can have `::`: the field starts at the first `.` or
        // `[` after the last `::`.
        let after = rest.rfind("::").map_or(0, |i| i + 2);
        let split = rest[after..].find(['.', '[']).map_or(rest.len(), |i| i + after);
        let (type_name, field) = rest.split_at(split);
        if type_name.is_empty() {
            return Err(format!("{path:?}: missing type name"));
        }
        Ok(Self { owner, type_name: type_name.to_owned(), field: field.to_owned() })
    }
}

/// Types already looked up in the registry (by short or full name).
#[derive(Resource, Default)]
pub struct TypeLookup {
    found: HashMap<String, (TypeId, ComponentId)>,
}

/// The type of a name: registration with `ReflectComponent` (resources too
/// have it) and the component's id in the world.
fn find_type(world: &World, registry: &TypeRegistry, name: &str) -> Option<(TypeId, ComponentId)> {
    let registration = registry.get_with_type_path(name).or_else(|| registry.get_with_short_type_path(name))?;
    registration.data::<ReflectComponent>()?;
    let component = world.components().get_id(registration.type_id())?;
    Some((registration.type_id(), component))
}

fn lookup(world: &mut World, name: &str) -> Option<(TypeId, ComponentId)> {
    if let Some(found) = world.get_resource::<TypeLookup>().and_then(|l| l.found.get(name).copied()) {
        return Some(found);
    }
    let registry = world.resource::<AppTypeRegistry>().clone();
    let found = find_type(world, &registry.read(), name)?;
    world.get_resource_or_init::<TypeLookup>().found.insert(name.to_owned(), found);
    Some(found)
}

/// The entity that holds the data.
fn owner_entity(world: &mut World, source: &Source, component: ComponentId, root: Entity) -> Option<Entity> {
    match &source.owner {
        Owner::Resource => world.resource_entities().get(component),
        Owner::SelfEntity => {
            let mut current = Some(root);
            while let Some(entity) = current {
                let entity_ref = world.get_entity(entity).ok()?;
                if entity_ref.contains_id(component) {
                    return Some(entity);
                }
                current = entity_ref.get::<ChildOf>().map(ChildOf::parent);
            }
            None
        }
        Owner::LocalPlayer => {
            let whose = world.get::<crate::root::UiPlayer>(root).map(|player| player.0);
            let mut players = world.query_filtered::<(Entity, &PlayerState, Option<&Controls>), With<LocalPlayer>>();
            let (player, _, controls) = players.iter(world).min_by_key(|(entity, player, _)| (Some(*entity) != whose, player.number))?;
            std::iter::once(player).chain(controls.into_iter().flat_map(Controls::iter)).find(|entity| world.entity(*entity).contains_id(component))
        }
        Owner::Named(name) => {
            let mut names = world.query::<(Entity, &Name)>();
            names.iter(world).find(|(entity, n)| n.as_str() == name && world.entity(*entity).contains_id(component)).map(|(e, _)| e)
        }
    }
}

/// A resolved datum: entity, component and tick of the last change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Resolved {
    pub entity: Entity,
    pub component: ComponentId,
    pub type_id: TypeId,
    pub changed: Tick,
}

pub fn resolve(world: &mut World, source: &Source, root: Entity) -> Option<Resolved> {
    let (type_id, component) = lookup(world, &source.type_name)?;
    let entity = owner_entity(world, source, component, root)?;
    let changed = world.get_entity(entity).ok()?.get_change_ticks_by_id(component)?.changed;
    Some(Resolved { entity, component, type_id, changed })
}

/// Reads the value (already resolved).
pub fn read_resolved(world: &World, source: &Source, resolved: &Resolved) -> Option<UiValue> {
    let registry = world.resource::<AppTypeRegistry>().read();
    let reflect = registry.get_type_data::<ReflectComponent>(resolved.type_id)?;
    let value = reflect.reflect(world.get_entity(resolved.entity).ok()?)?;
    if source.field.is_empty() {
        return Some(to_value(value.as_partial_reflect()));
    }
    let field = value.reflect_path(source.field.as_str()).ok()?;
    Some(to_value(field))
}

pub fn read(world: &mut World, source: &Source, root: Entity) -> Option<UiValue> {
    let resolved = resolve(world, source, root)?;
    read_resolved(world, source, &resolved)
}

/// Reads a textual path (`"MatchState.score"`).
pub fn read_path(world: &mut World, path: &str, root: Entity) -> Option<UiValue> {
    read(world, &Source::parse(path).ok()?, root)
}

/// Writes a value. Converts to the field's type: numbers, `bool`, text,
/// enums without data (by variant name), `Option` of these.
pub fn write(world: &mut World, source: &Source, root: Entity, value: &UiValue) -> Result<(), String> {
    let resolved = resolve(world, source, root).ok_or_else(|| format!("{}: not found", source.type_name))?;
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let reflect = registry
        .get_type_data::<ReflectComponent>(resolved.type_id)
        .ok_or_else(|| format!("{}: not reflectable", source.type_name))?;
    let mut entity = world.get_entity_mut(resolved.entity).map_err(|err| err.to_string())?;
    let mut target = reflect.reflect_mut(&mut entity).ok_or_else(|| format!("{}: missing", source.type_name))?;
    // No change (and no tick) if the value is already that one.
    {
        let current = if source.field.is_empty() {
            Some(to_value(target.as_partial_reflect()))
        } else {
            target.reflect_path(source.field.as_str()).ok().map(to_value)
        };
        if current.as_ref() == Some(value) {
            return Ok(());
        }
    }
    let field: &mut dyn PartialReflect = if source.field.is_empty() {
        target.as_partial_reflect_mut()
    } else {
        target.reflect_path_mut(source.field.as_str()).map_err(|err| format!("{}{}: {err}", source.type_name, source.field))?
    };
    assign(field, value)
}

macro_rules! read_numbers {
    ($value:ident; $($ty:ty),*) => {
        $( if let Some(v) = $value.try_downcast_ref::<$ty>() { return UiValue::Number(*v as f64); } )*
    };
}

macro_rules! write_numbers {
    ($target:ident, $n:ident; $($ty:ty),*) => {
        $( if let Some(v) = $target.try_downcast_mut::<$ty>() { *v = $n as $ty; return Ok(()); } )*
    };
}

/// A reflected value as [`UiValue`].
pub fn to_value(value: &dyn PartialReflect) -> UiValue {
    read_numbers!(value; f32, f64, i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);
    if let Some(b) = value.try_downcast_ref::<bool>() {
        return UiValue::Bool(*b);
    }
    if let Some(s) = value.try_downcast_ref::<String>() {
        return UiValue::Text(s.clone());
    }
    if let Some(s) = value.try_downcast_ref::<&'static str>() {
        return UiValue::Text((*s).to_owned());
    }
    if let Some(name) = value.try_downcast_ref::<Name>() {
        return UiValue::Text(name.as_str().to_owned());
    }
    match value.reflect_ref() {
        ReflectRef::Enum(e) => {
            let is_option = value.reflect_type_path().starts_with("core::option::Option");
            if is_option {
                return match e.field_at(0) {
                    Some(inner) if e.variant_name() == "Some" => to_value(inner),
                    _ => UiValue::None,
                };
            }
            UiValue::Text(e.variant_name().to_owned())
        }
        ReflectRef::List(list) => UiValue::List(list.len()),
        ReflectRef::Array(array) => UiValue::List(array.len()),
        ReflectRef::TupleStruct(t) if t.field_len() == 1 => to_value(t.field(0).expect("one field")),
        _ => UiValue::Text(format!("{value:?}")),
    }
}

/// Writes `value` into the field, converting to its type.
pub fn assign(target: &mut dyn PartialReflect, value: &UiValue) -> Result<(), String> {
    if let Some(n) = value.as_f64() {
        write_numbers!(target, n; f32, f64, i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);
    }
    if let Some(b) = target.try_downcast_mut::<bool>() {
        *b = value.truthy();
        return Ok(());
    }
    if let Some(s) = target.try_downcast_mut::<String>() {
        *s = value.to_text();
        return Ok(());
    }
    let type_path = target.reflect_type_path().to_owned();
    if let ReflectMut::Enum(e) = target.reflect_mut() {
        if type_path.starts_with("core::option::Option") {
            if matches!(value, UiValue::None) {
                return target.try_apply(&DynamicEnum::new("None", DynamicVariant::Unit)).map_err(|err| err.to_string());
            }
            // `Some(x)`: written inside the current value, if there is one.
            if e.variant_name() == "Some"
                && let Some(inner) = e.field_at_mut(0)
            {
                return assign(inner, value);
            }
            return Err(format!("{type_path}: cannot create Some from the UI"));
        }
        let variant = value.to_text();
        let dynamic = DynamicEnum::new(variant.clone(), DynamicVariant::Unit);
        return target.try_apply(&dynamic).map_err(|err| format!("{type_path}: no unit variant {variant:?} ({err})"));
    }
    if let ReflectMut::TupleStruct(t) = target.reflect_mut()
        && t.field_len() == 1
    {
        return assign(t.field_mut(0).expect("one field"), value);
    }
    Err(format!("{type_path}: unsupported type for UI values"))
}

/// Text with placeholders: `{}` (the value), `{:.1}` (with decimals),
/// `{Type.field}` and `{Type.field:.1}` (other paths), literal `{{`/`}}`.
pub fn format_text(template: &str, value: &UiValue, mut other: impl FnMut(&str) -> Option<UiValue>) -> String {
    let mut out = String::with_capacity(template.len() + 8);
    let mut chars = template.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '{' if chars.peek().map(|(_, c)| *c) == Some('{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek().map(|(_, c)| *c) == Some('}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let Some(end) = template[i..].find('}') else {
                    out.push_str(&template[i..]);
                    break;
                };
                let inner = &template[i + 1..i + end];
                while chars.peek().is_some_and(|(j, _)| *j <= i + end) {
                    chars.next();
                }
                let (path, spec) = inner.split_once(':').map_or((inner, None), |(p, s)| (p, Some(s)));
                let precision = spec.and_then(|s| s.strip_prefix('.')).and_then(|p| p.parse().ok());
                let path = path.trim();
                let shown = if path.is_empty() { Some(value.clone()) } else { other(path) }.unwrap_or_default();
                match spec.map(str::trim) {
                    Some("date") => out.push_str(&format_date(shown.as_f64().unwrap_or(0.0) as u64)),
                    Some("time") => out.push_str(&format_clock(shown.as_f64().unwrap_or(0.0))),
                    _ => out.push_str(&shown.format(precision)),
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// Seconds from Unix to `"YYYY-MM-DD hh:mm"` (UTC).
pub fn format_date(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let secs = unix_secs % 86_400;
    // From days to civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}", secs / 3600, (secs % 3600) / 60)
}

/// Seconds as `"m:ss"`.
pub fn format_clock(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

/// The paths used in the placeholders of a text (`{Type.field}`).
pub fn format_paths(template: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        if rest[start + 1..].starts_with('{') {
            rest = &rest[start + 2..];
            continue;
        }
        let Some(end) = rest[start..].find('}') else { break };
        let inner = &rest[start + 1..start + end];
        let path = inner.split(':').next().unwrap_or("").trim();
        if !path.is_empty() {
            out.push(path.to_owned());
        }
        rest = &rest[start + end + 1..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Resource, Reflect, Default)]
    #[reflect(Resource)]
    struct Settings {
        volume: f32,
        muted: bool,
        name: String,
        quality: Quality,
        slots: Vec<Slot>,
        limit: Option<u32>,
    }

    #[derive(Reflect, Default, Clone, Copy, PartialEq, Debug)]
    enum Quality {
        Low,
        #[default]
        High,
    }

    #[derive(Reflect, Default, Clone)]
    struct Slot {
        slot: String,
    }

    #[derive(Component, Reflect, Default)]
    #[reflect(Component)]
    struct Health(f32);

    fn world() -> World {
        let mut app = App::new();
        app.register_type::<Settings>().register_type::<Health>().register_type::<Name>();
        app.insert_resource(Settings {
            volume: 0.5,
            name: "Ada".into(),
            slots: vec![Slot { slot: "quick".into() }, Slot { slot: "auto".into() }],
            limit: Some(3),
            ..default()
        });
        std::mem::take(app.world_mut())
    }

    #[test]
    fn paths_parse() {
        let s = Source::parse("MatchState.score").unwrap();
        assert_eq!((s.owner, s.type_name.as_str(), s.field.as_str()), (Owner::Resource, "MatchState", ".score"));
        let s = Source::parse("my_game::game::Score.collected").unwrap();
        assert_eq!((s.type_name.as_str(), s.field.as_str()), ("my_game::game::Score", ".collected"));
        let s = Source::parse("self:Health.0").unwrap();
        assert_eq!((s.owner, s.type_name.as_str()), (Owner::SelfEntity, "Health"));
        let s = Source::parse("player:PlayerState.lives_left").unwrap();
        assert_eq!((s.owner, s.type_name.as_str(), s.field.as_str()), (Owner::LocalPlayer, "PlayerState", ".lives_left"));
        let s = Source::parse("#Player:Health").unwrap();
        assert_eq!((s.owner, s.field.as_str()), (Owner::Named("Player".into()), ""));
        let s = Source::parse("SaveStatus.slots[2].slot").unwrap();
        assert_eq!(s.field, ".slots[2].slot");
        assert!(Source::parse("").is_err());
    }

    #[test]
    fn resources_read_and_write_through_reflection() {
        let mut world = world();
        let root = world.spawn_empty().id();
        assert_eq!(read_path(&mut world, "Settings.volume", root), Some(UiValue::Number(0.5)));
        assert_eq!(read_path(&mut world, "Settings.name", root), Some(UiValue::Text("Ada".into())));
        assert_eq!(read_path(&mut world, "Settings.quality", root), Some(UiValue::Text("High".into())));
        assert_eq!(read_path(&mut world, "Settings.slots", root), Some(UiValue::List(2)));
        assert_eq!(read_path(&mut world, "Settings.slots[1].slot", root), Some(UiValue::Text("auto".into())));
        assert_eq!(read_path(&mut world, "Settings.limit", root), Some(UiValue::Number(3.0)));
        assert_eq!(read_path(&mut world, "Missing.value", root), None);

        let src = |p: &str| Source::parse(p).unwrap();
        write(&mut world, &src("Settings.volume"), root, &UiValue::Number(0.8)).unwrap();
        write(&mut world, &src("Settings.muted"), root, &UiValue::Bool(true)).unwrap();
        write(&mut world, &src("Settings.quality"), root, &UiValue::Text("Low".into())).unwrap();
        write(&mut world, &src("Settings.name"), root, &UiValue::Text("Bea".into())).unwrap();
        write(&mut world, &src("Settings.limit"), root, &UiValue::Number(7.0)).unwrap();
        assert!(write(&mut world, &src("Settings.quality"), root, &UiValue::Text("Ultra".into())).is_err());
        let settings = world.resource::<Settings>();
        assert_eq!((settings.volume, settings.muted, settings.quality), (0.8, true, Quality::Low));
        assert_eq!((settings.name.as_str(), settings.limit), ("Bea", Some(7)));
    }

    #[test]
    fn components_on_self_ancestors_and_names() {
        let mut world = world();
        let enemy = world.spawn((Name::new("Boss"), Health(75.0))).id();
        let bar = world.spawn(ChildOf(enemy)).id();
        assert_eq!(read_path(&mut world, "self:Health.0", bar), Some(UiValue::Number(75.0)));
        assert_eq!(read_path(&mut world, "self:Health", bar), Some(UiValue::Number(75.0)));
        assert_eq!(read_path(&mut world, "#Boss:Health.0", bar), Some(UiValue::Number(75.0)));
        write(&mut world, &Source::parse("self:Health.0").unwrap(), bar, &UiValue::Number(10.0)).unwrap();
        assert_eq!(world.get::<Health>(enemy).unwrap().0, 10.0);
    }

    /// Everybody sees their own: what is on the player, and what is on their character.
    #[test]
    fn the_player_of_this_machine() {
        use oxide_gameplay::player::ControlledBy;
        let mut world = world();
        world.resource_mut::<AppTypeRegistry>().write().register::<PlayerState>();
        let root = world.spawn_empty().id();
        assert_eq!(read_path(&mut world, "player:PlayerState.score", root), None);
        world.spawn(PlayerState { number: 1, score: 9, ..default() });
        let here = world.spawn((PlayerState { number: 2, score: 4, ..default() }, LocalPlayer::default())).id();
        world.spawn((Health(75.0), ControlledBy(here)));
        world.spawn(Health(1.0));
        assert_eq!(read_path(&mut world, "player:PlayerState.score", root), Some(UiValue::Number(4.0)));
        assert_eq!(read_path(&mut world, "player:Health.0", root), Some(UiValue::Number(75.0)));
    }

    #[test]
    fn unchanged_data_keeps_its_tick() {
        let mut world = world();
        let root = world.spawn_empty().id();
        let source = Source::parse("Settings.volume").unwrap();
        let before = resolve(&mut world, &source, root).unwrap().changed;
        world.increment_change_tick();
        write(&mut world, &source, root, &UiValue::Number(0.5)).unwrap();
        assert_eq!(resolve(&mut world, &source, root).unwrap().changed, before, "same value: no change");
        write(&mut world, &source, root, &UiValue::Number(0.6)).unwrap();
        assert_ne!(resolve(&mut world, &source, root).unwrap().changed, before);
    }

    #[test]
    fn templates_format_values() {
        let value = UiValue::Number(3.0);
        let other = |p: &str| (p == "Score.total").then_some(UiValue::Number(8.0));
        assert_eq!(format_text("Coins {} / {Score.total}", &value, other), "Coins 3 / 8");
        assert_eq!(format_text("{:.1} m", &UiValue::Number(2.345), |_| None), "2.3 m");
        assert_eq!(format_text("{{literal}} {}", &UiValue::Text("x".into()), |_| None), "{literal} x");
        assert_eq!(format_paths("a {} b {X.y:.2} c {{z}}"), vec!["X.y".to_owned()]);
        assert_eq!(UiValue::Number(0.1 + 0.2).to_text(), "0.3");
        assert_eq!(format_text("{:date}", &UiValue::Number(1_764_684_000.0), |_| None), "2025-12-02 14:00");
        assert_eq!(format_text("{:time}", &UiValue::Number(125.4), |_| None), "2:05");
        assert_eq!(UiValue::parse("true"), UiValue::Bool(true));
        assert_eq!(UiValue::parse("2.5"), UiValue::Number(2.5));
        assert_eq!(UiValue::parse("it"), UiValue::Text("it".into()));
    }
}
