//! Where the binds of a patch write (`docs/live.md`, "Destinations").
//!
//! A destination is written by name (`Light("Stage Wash").intensity`) and
//! resolved again every frame, so a patch follows the level that is open:
//! a missing destination just stays still. Behind the name there is a GUID,
//! like for assets: the first time a name resolves to an entity, the entity
//! gets a [`LiveGuid`] (saved with the level) and the pair goes into
//! `Content/live/destinations.ron`. If the entity is renamed later, the bind
//! finds it through the GUID.
//!
//! Supported fields:
//!
//! - fields of reflected components (`Entity("Ball").Transform.scale`,
//!   `RenderSettings.height_fog.density`), with shortcuts for lights
//!   (`intensity` on point, spot and directional lights) and transforms
//!   (`scale`, `position`);
//! - parameters of the modules of particle effects
//!   (`ParticleEffect("Sparks").gravity.acceleration`, or a module alone for
//!   its first parameter: `ParticleEffect("Sparks").spawn_rate`): they go into
//!   [`ParticleOverrides`], so the `.oxfx` is not rewritten and the shader is
//!   not compiled again; `playing` is the field of the component;
//! - fields of the standard material of a mesh (`Entity("Ball").material.emissive`);
//! - parameters of graph materials (`Material("Screen").param("hue")`), per entity;
//! - fields of Tarsia components (`Entity("Guard").Hunter.sight`);
//! - console variables (`Cvar("r.exposure")`);
//! - buses of the audio mixer (`Bus("Music").volume_db`, `.muted`, and the
//!   parameters of the first effect of a kind: `.low_pass.cutoff_hz`,
//!   `.high_pass.resonance`, `.reverb.mix`);
//! - attributes of stage devices (`Fixture("Wash 1").dimmer`,
//!   `Laser("Main").shape`): they go into [`crate::stage::StageOverrides`],
//!   see [`crate::stage::device_attributes`].
//!
//! Graph materials are found by file, stem or entity name, or by the asset
//! GUID of the material (`Material("3f2a…")`); a name that resolves is
//! remembered with the GUID of its file, so a renamed material is still found.
//!
//! Writes are not scene edits: they do not dirty the level and are not in
//! undo. The first write remembers the value it replaced, and when the bind
//! stops (patch disabled, Play stopped, destination gone) the value goes back.

use std::any::TypeId;
use std::collections::HashMap;
use std::path::PathBuf;

use bevy::asset::{ReflectAsset, UntypedAssetId};
use bevy::prelude::*;
use bevy::reflect::{GetPath, PartialReflect, ReflectFromReflect, ReflectPath, TypeRegistry};
use oxide_audio::{AudioMixer, BusConfig, BusEffect};
use oxide_render::effect_model::Widget;
use oxide_render::vfx::{ParticleEffect, ParticleOverrides};
use oxide_cvar::CvarSource;
use oxide_tarsia::bevy_runtime::{TarsiaRuntime, TarsiaScript};
use oxide_tarsia::live::{Destination, Selector, Sig};
use oxide_tarsia::vm::Value;
use serde::{Deserialize, Serialize};

/// Stable identity of an entity driven by a patch.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default)]
pub struct LiveGuid(pub String);

/// Saved next to the patches.
pub const DESTINATIONS_FILE: &str = "live/destinations.ron";

#[derive(Serialize, Deserialize, Default)]
struct DestinationsFile {
    entities: Vec<(String, String)>,
}

/// Name → GUID of the entities found by the binds.
#[derive(Resource, Default)]
pub struct DestinationTable {
    pub guids: HashMap<String, String>,
    pub content_dir: Option<PathBuf>,
    dirty: bool,
    counter: u64,
    /// Asset GUID of material files (from the asset registry), by Content path.
    asset_guids: HashMap<String, Option<String>>,
}

impl DestinationTable {
    pub fn load(&mut self) {
        let Some(dir) = &self.content_dir else { return };
        let Ok(text) = std::fs::read_to_string(dir.join(DESTINATIONS_FILE)) else { return };
        if let Ok(file) = ron::from_str::<DestinationsFile>(&text) {
            self.guids = file.entities.into_iter().collect();
        }
    }

    pub fn save_if_dirty(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let Some(dir) = &self.content_dir else { return };
        let mut entities: Vec<(String, String)> = self.guids.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        entities.sort();
        let text = ron::ser::to_string_pretty(&DestinationsFile { entities }, ron::ser::PrettyConfig::default()).unwrap_or_default();
        let path = dir.join(DESTINATIONS_FILE);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(err) = std::fs::write(&path, text) {
            warn!("{}: {err}", path.display());
        }
    }

    /// The asset GUID of a Content file, read from the asset registry.
    pub fn asset_guid(&mut self, path: &str) -> Option<String> {
        let key = path.replace('\\', "/").to_ascii_lowercase();
        if let Some(guid) = self.asset_guids.get(&key) {
            return guid.clone();
        }
        let guid = self.content_dir.as_ref().and_then(|dir| {
            let registry = oxide_project::AssetRegistry::load(dir).ok()?;
            let path = path.replace('\\', "/");
            let meta = registry.get(&path).or_else(|| registry.assets.iter().find(|(known, _)| known.eq_ignore_ascii_case(&path)).map(|(_, meta)| meta))?;
            Some(meta.guid.to_string())
        });
        self.asset_guids.insert(key, guid.clone());
        guid
    }

    fn new_guid(&mut self) -> String {
        self.counter += 1;
        let nanos = oxide_platform::time::SystemTime::now().duration_since(oxide_platform::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let mixed = nanos ^ (u128::from(self.counter) << 64) ^ (u128::from(std::process::id()) << 96);
        format!("{mixed:032x}")
    }
}

/// One field a bind writes this frame.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Component { entity: Entity, component: TypeId, path: String, label: String },
    StandardMaterial { entity: Entity, asset: UntypedAssetId, path: String },
    GraphParameter { entity: Entity, name: String },
    Tarsia { entity: Entity, field: String, label: String },
    Cvar { name: String },
    /// `volume_db`, `muted` or `<effect kind>.<parameter>` of a mixer bus.
    Bus { bus: String, field: String },
    /// An attribute of a stage device (`kind` is `Fixture`, `Laser`, …).
    Device { entity: Entity, kind: String, attribute: String },
    /// A parameter of a module of a particle effect (`gravity.acceleration`).
    Particle { entity: Entity, param: String },
}

impl Target {
    pub fn entity(&self) -> Option<Entity> {
        match self {
            Self::Component { entity, .. } | Self::StandardMaterial { entity, .. } | Self::GraphParameter { entity, .. } | Self::Tarsia { entity, .. } => {
                Some(*entity)
            }
            Self::Device { entity, .. } | Self::Particle { entity, .. } => Some(*entity),
            Self::Cvar { .. } | Self::Bus { .. } => None,
        }
    }

    /// The field, for the Details panel.
    pub fn label(&self) -> String {
        match self {
            Self::Component { label, .. } | Self::Tarsia { label, .. } => label.clone(),
            Self::StandardMaterial { path, .. } => format!("StandardMaterial.{path}"),
            Self::GraphParameter { name, .. } => format!("GraphMaterial.{name}"),
            Self::Cvar { name } => name.clone(),
            Self::Bus { bus, field } => format!("Bus {bus}.{field}"),
            Self::Device { kind, attribute, .. } => format!("{kind}.{attribute}"),
            Self::Particle { param, .. } => format!("ParticleEffect.{param}"),
        }
    }

    /// Key of the remembered original value.
    pub fn key(&self) -> String {
        match self {
            Self::Component { entity, component, path, .. } => format!("c:{}:{component:?}:{path}", entity.to_bits()),
            Self::StandardMaterial { asset, path, .. } => format!("m:{asset:?}:{path}"),
            Self::GraphParameter { entity, name } => format!("g:{}:{name}", entity.to_bits()),
            Self::Tarsia { entity, field, .. } => format!("t:{}:{field}", entity.to_bits()),
            Self::Cvar { name } => format!("v:{name}"),
            Self::Bus { bus, field } => format!("b:{bus}:{field}"),
            Self::Device { entity, attribute, .. } => format!("d:{}:{attribute}", entity.to_bits()),
            Self::Particle { entity, param } => format!("p:{}:{param}", entity.to_bits()),
        }
    }
}

/// The value a write replaced, to put back.
pub enum Original {
    Reflect(Target, Box<dyn PartialReflect>),
    /// The parameter was not on the entity: remove it.
    GraphParameter(Target, Option<Vec4>),
    Tarsia(Target, Value),
    Cvar(Target),
    Bus(Target, f32),
    /// A device attribute: the override goes away.
    Device(Target),
    /// A parameter of a particle effect: the override goes away.
    Particle(Target),
}

/// Names of the entities of the world, once a frame.
#[derive(Default)]
pub struct NameIndex {
    by_name: HashMap<String, Vec<Entity>>,
    by_guid: HashMap<String, Entity>,
}

impl NameIndex {
    pub fn build(world: &mut World) -> Self {
        let mut index = Self::default();
        let mut query = world.query::<(Entity, Option<&Name>, Option<&LiveGuid>)>();
        for (entity, name, guid) in query.iter(world) {
            if let Some(name) = name {
                index.by_name.entry(name.as_str().to_owned()).or_default().push(entity);
            }
            if let Some(guid) = guid {
                index.by_guid.insert(guid.0.clone(), entity);
            }
        }
        for entities in index.by_name.values_mut() {
            entities.sort();
        }
        index
    }
}

fn short_name(registry: &TypeRegistry, name: &str) -> Option<TypeId> {
    registry
        .get_with_short_type_path(name)
        .filter(|registration| registration.data::<ReflectComponent>().is_some())
        .map(|registration| registration.type_id())
}

/// The entities a selector names: by name, or by the GUID remembered for it.
fn entities_named(world: &mut World, name: &str, key: &str, index: &NameIndex, table: &mut DestinationTable, assign_guid: bool) -> Vec<Entity> {
    if let Some(entities) = index.by_name.get(name) {
        // Remember the first one by GUID (only outside Play: a GUID added
        // while playing would be dropped at Stop).
        if let Some(&first) = entities.first() {
            let guid = world.get::<LiveGuid>(first).map(|g| g.0.clone());
            match guid {
                Some(guid) => {
                    if table.guids.get(key) != Some(&guid) {
                        table.guids.insert(key.to_owned(), guid);
                        table.dirty = true;
                    }
                }
                None if assign_guid => {
                    let guid = table.new_guid();
                    world.entity_mut(first).insert(LiveGuid(guid.clone()));
                    table.guids.insert(key.to_owned(), guid);
                    table.dirty = true;
                }
                None => {}
            }
        }
        return entities.clone();
    }
    table.guids.get(key).and_then(|guid| index.by_guid.get(guid)).map(|e| vec![*e]).unwrap_or_default()
}

/// Resolves a destination to the fields it writes now.
pub fn resolve(
    world: &mut World,
    destination: &Destination,
    index: &NameIndex,
    table: &mut DestinationTable,
    registry: &TypeRegistry,
    assign_guid: bool,
) -> Result<Vec<Target>, String> {
    let key = format!("{:?}", destination.selector);
    let entities = match &destination.selector {
        Selector::Cvar(name) => return Ok(vec![Target::Cvar { name: name.clone() }]),
        Selector::Entity(name) | Selector::Light(name) | Selector::Particles(name) => entities_named(world, name, &key, index, table, assign_guid),
        Selector::Bus(name) => {
            let mixer = world.get_resource::<AudioMixer>().ok_or("this game has no audio mixer")?;
            let bus = mixer
                .config
                .buses
                .iter()
                .find(|b| b.name.eq_ignore_ascii_case(name))
                .ok_or_else(|| format!("no bus {name:?} in the mixer"))?;
            let field = bus_field(&destination.path)?;
            if bus_get(bus, &field).is_none() {
                let kind = field.split('.').next().unwrap_or_default();
                return Err(format!("the bus {:?} has no {kind} effect", bus.name));
            }
            return Ok(vec![Target::Bus { bus: bus.name.clone(), field }]);
        }
        Selector::Device(kind, name) => {
            let attribute = destination.path.join(".");
            let allowed = crate::stage::device_attributes(kind);
            if !allowed.contains(&attribute.as_str()) {
                return Err(format!("{kind} has no `{attribute}`: {}", allowed.join(", ")));
            }
            let named = entities_named(world, name, &key, index, table, assign_guid);
            let devices: Vec<Target> = named
                .iter()
                .filter(|e| crate::stage::is_device(world, **e, kind))
                .map(|&entity| Target::Device { entity, kind: kind.clone(), attribute: attribute.clone() })
                .collect();
            if devices.is_empty() && !named.is_empty() {
                return Err(format!("{name:?} is not a {kind}"));
            }
            return Ok(devices);
        }
        Selector::Material(name) => {
            let param = destination.path.join(".");
            let wanted = name.to_ascii_lowercase();
            let by_guid = uuid_like(name).then(|| wanted.clone());
            let Some(graph) = short_name(registry, "GraphMaterial") else { return Err("graph materials are not available in this game".into()) };
            // Every graph material of the level: entity, file, entity name matches.
            let mut candidates: Vec<(Entity, String, bool)> = Vec::new();
            let mut query = world.query::<(Entity, EntityRef, Option<&Name>)>();
            for (entity, entity_ref, entity_name) in query.iter(world) {
                let Some(component) = registry.get(graph).and_then(|r| r.data::<ReflectComponent>()).and_then(|c| c.reflect(entity_ref)) else { continue };
                let material = component.reflect_path("material").ok().and_then(|m| m.try_downcast_ref::<String>()).cloned().unwrap_or_default();
                let by_entity = entity_name.is_some_and(|n| n.as_str().eq_ignore_ascii_case(name));
                candidates.push((entity, material, by_entity));
            }
            let named = |material: &str| {
                let path = material.replace('\\', "/").to_ascii_lowercase();
                let stem = path.rsplit('/').next().unwrap_or(&path).split('.').next().unwrap_or("").to_owned();
                path == wanted || stem == wanted
            };
            let mut matched: Vec<Entity> = Vec::new();
            let mut remembered_file = None;
            for (entity, material, by_entity) in &candidates {
                let hit = match &by_guid {
                    Some(guid) => table.asset_guid(material).is_some_and(|g| g.eq_ignore_ascii_case(guid)),
                    None => *by_entity || named(material),
                };
                if hit {
                    matched.push(*entity);
                    if remembered_file.is_none() && !material.is_empty() && !*by_entity {
                        remembered_file = Some(material.clone());
                    }
                }
            }
            if by_guid.is_none() {
                match (matched.is_empty(), remembered_file) {
                    // Found by name: remember the GUID of its file.
                    (false, Some(file)) => {
                        if let Some(guid) = table.asset_guid(&file) {
                            let value = format!("asset:{guid}");
                            if table.guids.get(&key) != Some(&value) {
                                table.guids.insert(key.clone(), value);
                                table.dirty = true;
                            }
                        }
                    }
                    // Not found: the file may have been renamed.
                    (true, _) => {
                        if let Some(guid) = table.guids.get(&key).and_then(|v| v.strip_prefix("asset:")).map(str::to_owned) {
                            for (entity, material, _) in &candidates {
                                if table.asset_guid(material).is_some_and(|g| g.eq_ignore_ascii_case(&guid)) {
                                    matched.push(*entity);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            let mut out: Vec<Target> = matched.into_iter().map(|entity| Target::GraphParameter { entity, name: param.clone() }).collect();
            out.sort_by_key(|t| t.entity().map(Entity::to_bits));
            return Ok(out);
        }
        Selector::Singleton(component) => {
            let type_id = short_name(registry, component).ok_or_else(|| format!("no component `{component}` in this game"))?;
            let reflect = registry.get(type_id).and_then(|r| r.data::<ReflectComponent>()).cloned().expect("checked");
            let mut query = world.query::<(Entity, EntityRef)>();
            let mut found: Vec<Entity> = query.iter(world).filter(|(_, e)| reflect.contains(*e)).map(|(entity, _)| entity).collect();
            found.sort();
            // The scene-wide one first: an entity of the level without a camera.
            let first = found.iter().copied().find(|e| world.get::<Camera>(*e).is_none()).or(found.first().copied());
            return Ok(first
                .map(|entity| {
                    vec![Target::Component { entity, component: type_id, path: destination.path.join("."), label: format!("{component}.{}", destination.path.join(".")) }]
                })
                .unwrap_or_default());
        }
    };
    let mut targets = Vec::new();
    let mut last_error = None;
    for entity in entities {
        match field_of(world, entity, destination, registry) {
            Ok(target) => targets.push(target),
            Err(err) => last_error = Some(err),
        }
    }
    match (targets.is_empty(), last_error) {
        (true, Some(err)) => Err(err),
        _ => Ok(targets),
    }
}

/// `8-4-4-4-12` hexadecimal: an asset GUID.
fn uuid_like(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    parts.len() == 5
        && parts.iter().zip([8, 4, 4, 4, 12]).all(|(part, len)| part.len() == len && part.chars().all(|c| c.is_ascii_hexdigit()))
}

/// The field of a bus a destination names: `volume_db`, `muted`,
/// `low_pass.cutoff_hz`, `reverb.mix`…
fn bus_field(path: &[String]) -> Result<String, String> {
    let lower: Vec<String> = path.iter().map(|p| p.to_ascii_lowercase()).collect();
    let field = match lower.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["volume_db"] | ["volume"] => "volume_db".to_owned(),
        ["muted"] | ["mute"] => "muted".to_owned(),
        [kind, param] => {
            let kind = match *kind {
                "low_pass" | "lowpass" => "low_pass",
                "high_pass" | "highpass" => "high_pass",
                "reverb" => "reverb",
                other => return Err(format!("`{other}` is not an effect of a bus (low_pass, high_pass, reverb)")),
            };
            let param = match *param {
                "cutoff" | "cutoff_hz" => "cutoff_hz",
                "width" | "stereo_width" => "stereo_width",
                other => other,
            };
            format!("{kind}.{param}")
        }
        _ => return Err("a bus drives `volume_db`, `muted` or an effect parameter such as `reverb.mix`".into()),
    };
    Ok(field)
}

fn effect_param<'a>(effect: &'a mut BusEffect, param: &str) -> Option<&'a mut f32> {
    let field: &mut f32 = match (effect, param) {
        (BusEffect::LowPass { cutoff_hz, .. } | BusEffect::HighPass { cutoff_hz, .. }, "cutoff_hz") => cutoff_hz,
        (BusEffect::LowPass { resonance, .. } | BusEffect::HighPass { resonance, .. }, "resonance") => resonance,
        (BusEffect::LowPass { mix, .. } | BusEffect::HighPass { mix, .. } | BusEffect::Reverb { mix, .. }, "mix") => mix,
        (BusEffect::Reverb { feedback, .. }, "feedback") => feedback,
        (BusEffect::Reverb { damping, .. }, "damping") => damping,
        (BusEffect::Reverb { stereo_width, .. }, "stereo_width") => stereo_width,
        _ => return None,
    };
    Some(field)
}

/// The value of a field of a bus, if it has it.
pub fn bus_get(bus: &BusConfig, field: &str) -> Option<f32> {
    let mut copy = bus.clone();
    bus_slot(&mut copy, field, |value| *value)
}

/// Runs `f` on the field of a bus (`muted` as 0/1).
fn bus_slot<R>(bus: &mut BusConfig, field: &str, f: impl FnOnce(&mut f32) -> R) -> Option<R> {
    match field {
        "volume_db" => Some(f(&mut bus.volume_db)),
        "muted" => {
            let mut value = if bus.muted { 1.0 } else { 0.0 };
            let out = f(&mut value);
            bus.muted = value > 0.5;
            Some(out)
        }
        _ => {
            let (kind, param) = field.split_once('.')?;
            let effect = bus.effects.iter_mut().find(|e| e.kind() == kind)?;
            effect_param(effect, param).map(f)
        }
    }
}

/// Writes a field of a bus: the mixer applies it the next frame. Not an
/// edit: the mixer file is not marked to save.
fn bus_set(world: &mut World, bus: &str, field: &str, value: f32) -> Result<f32, String> {
    let mut mixer = world.get_resource_mut::<AudioMixer>().ok_or("this game has no audio mixer")?;
    let config = mixer.bypass_change_detection();
    let bus_config = config.config.bus_mut(bus).ok_or_else(|| format!("no bus {bus:?}"))?;
    let value = if field == "volume_db" { value.clamp(-60.0, 12.0) } else { value };
    let mut old = 0.0;
    bus_slot(bus_config, field, |slot| {
        old = *slot;
        *slot = value;
    })
    .ok_or_else(|| format!("no field {field} on the bus"))?;
    if (old - value).abs() > f32::EPSILON {
        mixer.set_changed();
    }
    Ok(old)
}

fn has(world: &World, entity: Entity, registry: &TypeRegistry, type_id: TypeId) -> bool {
    let Ok(entity_ref) = world.get_entity(entity) else { return false };
    registry.get(type_id).and_then(|r| r.data::<ReflectComponent>()).is_some_and(|c| c.contains(entity_ref))
}

fn field_of(world: &World, entity: Entity, destination: &Destination, registry: &TypeRegistry) -> Result<Target, String> {
    let path = &destination.path;
    let first = path.first().map(String::as_str).unwrap_or("");
    let rest = |from: usize| path[from.min(path.len())..].join(".");
    let component = |name: &str, path: String| -> Option<Target> {
        let type_id = short_name(registry, name)?;
        has(world, entity, registry, type_id).then(|| {
            let path = if name == "Transform" { path.replace("position", "translation") } else { path };
            let label = if path.is_empty() { name.to_owned() } else { format!("{name}.{path}") };
            Target::Component { entity, component: type_id, path, label }
        })
    };
    match &destination.selector {
        Selector::Light(_) => {
            for light in ["PointLight", "SpotLight", "DirectionalLight"] {
                let field = if light == "DirectionalLight" && first == "intensity" { "illuminance".to_owned() } else { path.join(".") };
                if let Some(target) = component(light, field) {
                    return Ok(target);
                }
            }
            if let Some(target) = component(first, rest(1)) {
                return Ok(target);
            }
            return Err(format!("{:?} is not a light", world.get::<Name>(entity).map(|n| n.as_str().to_owned()).unwrap_or_default()));
        }
        Selector::Particles(_) => {
            if matches!(first, "playing" | "effect") {
                return component("ParticleEffect", path.join(".")).ok_or_else(|| "not a particle effect".into());
            }
            let effect = world.get::<ParticleEffect>(entity).ok_or("not a particle effect")?;
            return particle_param(&effect.definition, &path.join(".")).map(|param| Target::Particle { entity, param });
        }
        _ => {}
    }
    // `Entity("x").Component.field`
    if let Some(target) = component(first, rest(1)) {
        return Ok(target);
    }
    // `Entity("x").material.emissive`: the standard material of the mesh.
    if first == "material" {
        let asset = world
            .get::<MeshMaterial3d<StandardMaterial>>(entity)
            .map(|m| m.0.id().untyped())
            .ok_or_else(|| "the entity has no standard material".to_owned())?;
        return Ok(Target::StandardMaterial { entity, asset, path: rest(1) });
    }
    // A Tarsia component of the entity.
    if let Some(script) = world.get::<TarsiaScript>(entity)
        && let Some(runtime) = world.get_resource::<TarsiaRuntime>()
        && let Some(unit) = runtime.resolve_unit(&script.script, &script.component)
        && unit.name == first
    {
        let field = rest(1);
        if unit.fields.iter().any(|f| f.name == field) {
            return Ok(Target::Tarsia { entity, field: field.clone(), label: format!("{first}.{field}") });
        }
        return Err(format!("`{first}` has no field `{field}`"));
    }
    // Shortcuts.
    match first {
        "position" | "translation" | "scale" | "rotation" => {
            if let Some(target) = component("Transform", path.join(".")) {
                return Ok(target);
            }
        }
        "intensity" | "color" | "range" | "illuminance" => {
            for light in ["PointLight", "SpotLight", "DirectionalLight"] {
                let field = if light == "DirectionalLight" && first == "intensity" { "illuminance".to_owned() } else { path.join(".") };
                if let Some(target) = component(light, field) {
                    return Ok(target);
                }
            }
        }
        _ => {}
    }
    Err(format!("no component or field `{first}` on the entity"))
}

/// Writes a signal into a reflected field. Numbers fill vectors and colours;
/// colours are linear RGBA.
pub fn write_value(field: &mut dyn PartialReflect, value: Sig) -> Result<(), String> {
    let x = value.x();
    let rgba = |value: Sig| match value.n {
        1 => [value.v[0], value.v[0], value.v[0], 1.0],
        3 => [value.v[0], value.v[1], value.v[2], 1.0],
        _ => value.v,
    };
    if let Some(v) = field.try_downcast_mut::<f32>() {
        *v = x;
    } else if let Some(v) = field.try_downcast_mut::<f64>() {
        *v = f64::from(x);
    } else if let Some(v) = field.try_downcast_mut::<u32>() {
        *v = x.round().max(0.0) as u32;
    } else if let Some(v) = field.try_downcast_mut::<i32>() {
        *v = x.round() as i32;
    } else if let Some(v) = field.try_downcast_mut::<usize>() {
        *v = x.round().max(0.0) as usize;
    } else if let Some(v) = field.try_downcast_mut::<u8>() {
        *v = x.round().clamp(0.0, 255.0) as u8;
    } else if let Some(v) = field.try_downcast_mut::<bool>() {
        *v = x > 0.5;
    } else if let Some(v) = field.try_downcast_mut::<Vec2>() {
        *v = Vec2::new(value.get(0), value.get(1));
    } else if let Some(v) = field.try_downcast_mut::<Vec3>() {
        *v = Vec3::new(value.get(0), value.get(1), value.get(2));
    } else if let Some(v) = field.try_downcast_mut::<Vec4>() {
        *v = Vec4::new(value.get(0), value.get(1), value.get(2), value.get(3));
    } else if let Some(v) = field.try_downcast_mut::<Color>() {
        let [r, g, b, a] = rgba(value);
        *v = Color::linear_rgba(r, g, b, a);
    } else if let Some(v) = field.try_downcast_mut::<LinearRgba>() {
        let [r, g, b, a] = rgba(value);
        *v = LinearRgba::new(r, g, b, a);
    } else if let Some(v) = field.try_downcast_mut::<Quat>() {
        // A vector is roll, pitch and yaw in radians (around X, Y and Z); a
        // number is the yaw.
        *v = if value.n >= 3 { Quat::from_euler(oxide_render::axes::EULER, value.v[2], value.v[1], value.v[0]) } else { Quat::from_rotation_z(x) };
    } else {
        return Err(format!("cannot write a number into `{}`", field.reflect_type_path()));
    }
    Ok(())
}

fn sig_to_value(value: Sig, template: &Value) -> Value {
    match template {
        Value::Int(_) => Value::Int(value.x().round() as i64),
        Value::Bool(_) => Value::Bool(value.x() > 0.5),
        Value::Duration(_) => Value::Duration(value.x()),
        Value::Angle(_) => Value::Angle(value.x()),
        Value::Vec3(_) => Value::Vec3([value.get(0), value.get(1), value.get(2)]),
        Value::Color(_) => Value::Color([value.get(0), value.get(1), value.get(2), if value.n == 4 { value.v[3] } else { 1.0 }]),
        _ => match value.n {
            3 => Value::Vec3([value.v[0], value.v[1], value.v[2]]),
            4 => Value::Color(value.v),
            _ => Value::Float(value.x()),
        },
    }
}

/// The full name of a parameter of an effect (`spawn_rate` is
/// `spawn_rate.rate`), if a signal can drive it.
fn particle_param(def: &oxide_render::effect_model::EffectDef, wanted: &str) -> Result<String, String> {
    if wanted == "capacity" {
        return Err("capacity cannot follow a signal: every change starts the effect again".into());
    }
    let param = def.resolve(wanted).ok_or_else(|| format!("no `{wanted}` in the effect: its modules are {}", def.module_ids().join(", ")))?;
    match def.param(&param).map(|p| p.widget) {
        Some(Widget::Asset(_)) => Err(format!("`{param}` is a file, not a number")),
        _ => Ok(param),
    }
}

/// Writes a value, remembering the original the first time.
pub fn write(world: &mut World, target: &Target, value: Sig, registry: &TypeRegistry, originals: &mut HashMap<String, Original>) -> Result<(), String> {
    let key = target.key();
    match target {
        Target::Component { entity, component, path, .. } => {
            let reflect = registry.get(*component).and_then(|r| r.data::<ReflectComponent>()).cloned().ok_or("not reflected")?;
            let mut entity_mut = world.get_entity_mut(*entity).map_err(|err| err.to_string())?;
            let mut reflected = reflect.reflect_mut(&mut entity_mut).ok_or("component gone")?;
            let root: &mut dyn PartialReflect = reflected.as_partial_reflect_mut();
            let field = if path.is_empty() {
                // A tuple struct like `BaseColor(Color)`: its only field.
                match ".0".reflect_element_mut(root) {
                    Ok(field) => field,
                    Err(_) => root,
                }
            } else {
                path.as_str().reflect_element_mut(root).map_err(|err| format!("{path}: {err}"))?
            };
            if !originals.contains_key(&key) {
                let original = field.reflect_clone().map_err(|err| err.to_string())?;
                originals.insert(key, Original::Reflect(target.clone(), original.into_partial_reflect()));
            }
            write_value(field, value)
        }
        Target::StandardMaterial { asset, path, .. } => {
            let reflect_asset = registry.get(TypeId::of::<StandardMaterial>()).and_then(|r| r.data::<ReflectAsset>()).cloned().ok_or("materials are not reflected")?;
            let material = reflect_asset.get_mut(world, *asset).ok_or("material gone")?;
            let field = material.reflect_path_mut(path.as_str()).map_err(|err| format!("{path}: {err}"))?;
            if !originals.contains_key(&key) {
                let original = field.reflect_clone().map_err(|err| err.to_string())?;
                originals.insert(key, Original::Reflect(target.clone(), original.into_partial_reflect()));
            }
            write_value(field, value)
        }
        Target::GraphParameter { entity, name } => {
            let graph = short_name(registry, "GraphMaterial").ok_or("graph materials are not available")?;
            let reflect = registry.get(graph).and_then(|r| r.data::<ReflectComponent>()).cloned().ok_or("not reflected")?;
            let mut entity_mut = world.get_entity_mut(*entity).map_err(|err| err.to_string())?;
            let mut reflected = reflect.reflect_mut(&mut entity_mut).ok_or("component gone")?;
            let parameters = reflected.reflect_path_mut("parameters").map_err(|err| err.to_string())?;
            let bevy::reflect::ReflectMut::List(list) = parameters.reflect_mut() else { return Err("unexpected GraphMaterial".into()) };
            let vector = Vec4::new(value.get(0), value.get(1), value.get(2), value.get(3));
            let existing = (0..list.len()).find(|i| {
                list.get(*i).and_then(|p| "name".reflect_element(p).ok()).and_then(|n| n.try_downcast_ref::<String>()).is_some_and(|n| n == name)
            });
            match existing {
                Some(i) => {
                    let element = list.get_mut(i).expect("index found");
                    let field = "value".reflect_element_mut(element).map_err(|err| err.to_string())?;
                    if !originals.contains_key(&key) {
                        let old = field.try_downcast_ref::<Vec4>().copied();
                        originals.insert(key, Original::GraphParameter(target.clone(), old));
                    }
                    write_value(field, Sig::color(vector.x, vector.y, vector.z, vector.w))?;
                }
                None => {
                    // A new per-entity parameter, built through reflection.
                    let element_type = list.get_represented_list_info().and_then(|info| info.item_info()).map(|info| info.type_id());
                    let mut dynamic = bevy::reflect::structs::DynamicStruct::default();
                    dynamic.insert("name", name.clone());
                    dynamic.insert("value", vector);
                    let element: Box<dyn PartialReflect> = match element_type.and_then(|t| registry.get_type_data::<ReflectFromReflect>(t)) {
                        Some(from) => from.from_reflect(&dynamic).map(|r| r.into_partial_reflect()).ok_or("cannot build a parameter")?,
                        None => Box::new(dynamic),
                    };
                    list.push(element);
                    originals.entry(key).or_insert(Original::GraphParameter(target.clone(), None));
                }
            }
            Ok(())
        }
        Target::Tarsia { entity, field, .. } => {
            let mut runtime = world.get_resource_mut::<TarsiaRuntime>().ok_or("Tarsia is not running")?;
            let instance = runtime.instances.get_mut(entity).ok_or("the script has not started yet")?;
            let current = instance.fields.get_mut(field).ok_or("no such field")?;
            if !originals.contains_key(&key) {
                originals.insert(key, Original::Tarsia(target.clone(), current.clone()));
            }
            *current = sig_to_value(value, current);
            Ok(())
        }
        Target::Bus { bus, field } => {
            let old = bus_set(world, bus, field, value.x())?;
            originals.entry(key).or_insert(Original::Bus(target.clone(), old));
            Ok(())
        }
        Target::Cvar { name } => {
            let text = if value.n > 1 {
                value.components().iter().map(|v| format!("{v:.4}")).collect::<Vec<_>>().join(",")
            } else {
                format!("{:.4}", value.x())
            };
            let current = oxide_cvar::cvar_info(world, name).map_err(|err| err.to_string())?;
            let numeric = |s: &str| s.trim().parse::<f32>().ok();
            let unchanged = current.value.as_deref().and_then(numeric).zip(numeric(&text)).is_some_and(|(a, b)| (a - b).abs() < 1e-4);
            originals.entry(key).or_insert(Original::Cvar(target.clone()));
            if unchanged {
                return Ok(());
            }
            let text = match current.kind {
                oxide_cvar::CvarKind::Bool => (value.x() > 0.5).to_string(),
                oxide_cvar::CvarKind::Int { .. } => format!("{}", value.x().round() as i64),
                _ => text,
            };
            oxide_cvar::set_cvar(world, name, &text, CvarSource::Runtime).map(|_| ()).map_err(|err| err.to_string())
        }
        Target::Device { entity, attribute, .. } => {
            let mut entity_mut = world.get_entity_mut(*entity).map_err(|err| err.to_string())?;
            originals.entry(key).or_insert(Original::Device(target.clone()));
            match entity_mut.get_mut::<crate::stage::StageOverrides>() {
                Some(mut overrides) => {
                    if overrides.values.get(attribute) != Some(&value) {
                        overrides.values.insert(attribute.clone(), value);
                    }
                }
                None => {
                    let mut overrides = crate::stage::StageOverrides::default();
                    overrides.values.insert(attribute.clone(), value);
                    entity_mut.insert(overrides);
                }
            }
            Ok(())
        }
        Target::Particle { entity, param } => {
            let mut entity_mut = world.get_entity_mut(*entity).map_err(|err| err.to_string())?;
            originals.entry(key).or_insert(Original::Particle(target.clone()));
            let numbers = (value.v, value.n as usize);
            match entity_mut.get_mut::<ParticleOverrides>() {
                Some(mut overrides) => {
                    if overrides.values.get(param) != Some(&numbers) {
                        overrides.values.insert(param.clone(), numbers);
                    }
                }
                None => {
                    let mut overrides = ParticleOverrides::default();
                    overrides.values.insert(param.clone(), numbers);
                    entity_mut.insert(overrides);
                }
            }
            Ok(())
        }
    }
}

/// Puts a remembered value back.
pub fn restore(world: &mut World, original: Original, registry: &TypeRegistry) {
    match original {
        Original::Reflect(Target::Component { entity, component, path, .. }, value) => {
            let Some(reflect) = registry.get(component).and_then(|r| r.data::<ReflectComponent>()).cloned() else { return };
            let Ok(mut entity_mut) = world.get_entity_mut(entity) else { return };
            let Some(mut reflected) = reflect.reflect_mut(&mut entity_mut) else { return };
            let root: &mut dyn PartialReflect = reflected.as_partial_reflect_mut();
            let field = if path.is_empty() {
                match ".0".reflect_element_mut(root) {
                    Ok(field) => field,
                    Err(_) => root,
                }
            } else {
                match path.as_str().reflect_element_mut(root) {
                    Ok(field) => field,
                    Err(_) => return,
                }
            };
            let _ = field.try_apply(value.as_ref());
        }
        Original::Reflect(Target::StandardMaterial { asset, path, .. }, value) => {
            let Some(reflect_asset) = registry.get(TypeId::of::<StandardMaterial>()).and_then(|r| r.data::<ReflectAsset>()).cloned() else { return };
            let Some(material) = reflect_asset.get_mut(world, asset) else { return };
            if let Ok(field) = material.reflect_path_mut(path.as_str()) {
                let _ = field.try_apply(value.as_ref());
            }
        }
        Original::Reflect(..) => {}
        Original::GraphParameter(Target::GraphParameter { entity, name }, old) => {
            let Some(graph) = short_name(registry, "GraphMaterial") else { return };
            let Some(reflect) = registry.get(graph).and_then(|r| r.data::<ReflectComponent>()).cloned() else { return };
            let Ok(mut entity_mut) = world.get_entity_mut(entity) else { return };
            let Some(mut reflected) = reflect.reflect_mut(&mut entity_mut) else { return };
            let Ok(parameters) = reflected.reflect_path_mut("parameters") else { return };
            let bevy::reflect::ReflectMut::List(list) = parameters.reflect_mut() else { return };
            let Some(i) = (0..list.len()).find(|i| {
                list.get(*i).and_then(|p| "name".reflect_element(p).ok()).and_then(|n| n.try_downcast_ref::<String>()).is_some_and(|n| *n == name)
            }) else {
                return;
            };
            match old {
                Some(old) => {
                    if let Some(field) = list.get_mut(i).and_then(|p| "value".reflect_element_mut(p).ok()) {
                        let _ = field.try_apply(&old);
                    }
                }
                None => {
                    list.remove(i);
                }
            }
        }
        Original::GraphParameter(..) => {}
        Original::Tarsia(Target::Tarsia { entity, field, .. }, value) => {
            if let Some(mut runtime) = world.get_resource_mut::<TarsiaRuntime>()
                && let Some(current) = runtime.instances.get_mut(&entity).and_then(|i| i.fields.get_mut(&field))
            {
                *current = value;
            }
        }
        Original::Tarsia(..) => {}
        Original::Cvar(Target::Cvar { name }) => {
            let _ = oxide_cvar::reset_cvar(world, &name, CvarSource::Runtime);
        }
        Original::Cvar(..) => {}
        Original::Bus(Target::Bus { bus, field }, value) => {
            let _ = bus_set(world, &bus, &field, value);
        }
        Original::Bus(..) => {}
        Original::Device(Target::Device { entity, attribute, .. }) => {
            if let Some(mut overrides) = world.get_mut::<crate::stage::StageOverrides>(entity) {
                overrides.values.remove(&attribute);
            }
        }
        Original::Device(..) => {}
        Original::Particle(Target::Particle { entity, param }) => {
            let Ok(mut entity_mut) = world.get_entity_mut(entity) else { return };
            let empty = entity_mut.get_mut::<ParticleOverrides>().is_some_and(|mut overrides| {
                overrides.values.remove(&param);
                overrides.values.is_empty()
            });
            if empty {
                entity_mut.remove::<ParticleOverrides>();
            }
        }
        Original::Particle(..) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_fill_fields() {
        let mut number = 0.0f32;
        write_value(&mut number, Sig::scalar(2.5)).unwrap();
        assert_eq!(number, 2.5);
        let mut scale = Vec3::ONE;
        write_value(&mut scale, Sig::scalar(3.0)).unwrap();
        assert_eq!(scale, Vec3::splat(3.0));
        let mut color = Color::WHITE;
        write_value(&mut color, Sig::color(1.0, 0.5, 0.0, 1.0)).unwrap();
        assert_eq!(color, Color::linear_rgba(1.0, 0.5, 0.0, 1.0));
        let mut emissive = LinearRgba::BLACK;
        write_value(&mut emissive, Sig::vec3(4.0, 0.0, 1.0)).unwrap();
        assert_eq!(emissive, LinearRgba::new(4.0, 0.0, 1.0, 1.0));
        let mut on = false;
        write_value(&mut on, Sig::scalar(0.9)).unwrap();
        assert!(on);
        let mut text = String::new();
        assert!(write_value(&mut text, Sig::scalar(1.0)).is_err());
    }

    #[test]
    fn particle_parameters_go_to_the_overrides_and_back() {
        let mut world = World::new();
        let registry = TypeRegistry::default();
        let mut def = oxide_render::effect_model::EffectDef::default();
        def.add_module("gravity", None);
        let entity = world.spawn(ParticleEffect { definition: def.clone(), ..default() }).id();
        assert_eq!(particle_param(&def, "spawn_rate").unwrap(), "spawn_rate.rate");
        assert_eq!(particle_param(&def, "gravity.acceleration").unwrap(), "gravity.acceleration");
        assert!(particle_param(&def, "sprite.texture").unwrap_err().contains("file"));
        assert!(particle_param(&def, "capacity").is_err());
        assert!(particle_param(&def, "vortex").unwrap_err().contains("gravity"));

        let mut originals = HashMap::new();
        let target = Target::Particle { entity, param: "spawn_rate.rate".into() };
        write(&mut world, &target, Sig::scalar(400.0), &registry, &mut originals).unwrap();
        let effect = world.get::<ParticleEffect>(entity).unwrap();
        let overrides = world.get::<ParticleOverrides>(entity);
        assert_eq!(effect.effective(overrides).spawn_rate(), 400.0);
        // The definition (and so the file) does not change.
        assert_eq!(effect.definition, def);
        for (_, original) in originals.drain() {
            restore(&mut world, original, &registry);
        }
        assert!(world.get::<ParticleOverrides>(entity).is_none());
    }
}
