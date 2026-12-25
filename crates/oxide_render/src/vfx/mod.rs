//! VFX: particles simulated and drawn on the GPU (see `docs/vfx.md`).
//!
//! - [`EffectDef`] (`crate::effect_model`): an emitter with a stack of
//!   modules. The stack decides the shader (generated WESL, cached by stack);
//!   the values of the modules are a uniform.
//! - [`ParticleEffectAsset`]: a `.oxfx` file of the Content, reloaded when it
//!   changes.
//! - [`ParticleEffect`]: the component saved in the scene. With `effect` it
//!   names a `.oxfx` and `definition` mirrors it (edits from the editor are
//!   written back to the file, see the runtime); with `effect` empty the
//!   definition is the component's own, saved with the scene.
//! - [`ParticleOverrides`]: values written by the Live bindings on one
//!   effect, on top of its definition: they never touch the file nor the
//!   shader.
//! - [`render`]: simulation (compute) and drawing after the transparent pass,
//!   with the depth of the scene (Bevy and Facet) for soft particles and
//!   collisions.
//! - [`preview`]: one effect alone on an image, for the editor.
//! - The light is a `PointLight` child of the effect (internal: neither saved
//!   nor shown in the Outliner), lit by Patina like the others.

pub mod preview;
pub mod render;
mod sources;

pub use crate::effect_model::{EffectDef, Module, ParticleBlend};
pub use sources::{EffectFields, EffectTextures, FieldData, MeshSurfaces, VectorField, VectorFieldLoader, surface_mesh_path};

use bevy::asset::io::Reader;
use bevy::asset::{AssetLoader, LoadContext};
use bevy::camera::visibility::RenderLayers;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::storage::ShaderBuffer;
use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::effect_model::codegen::{self, StackKey};
use crate::settings::RenderInternal;

/// A `.oxfx` file of the Content.
#[derive(Asset, TypePath, Clone, Debug)]
pub struct ParticleEffectAsset(pub EffectDef);

#[derive(Default, TypePath)]
pub struct ParticleEffectLoader;

impl AssetLoader for ParticleEffectLoader {
    type Asset = ParticleEffectAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), _: &mut LoadContext<'_>) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let text = String::from_utf8(bytes).map_err(std::io::Error::other)?;
        EffectDef::from_ron(&text).map(ParticleEffectAsset).map_err(std::io::Error::other)
    }

    fn extensions(&self) -> &[&str] {
        &["oxfx"]
    }
}

/// A particle effect in the scene.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
#[require(Transform, Visibility)]
pub struct ParticleEffect {
    /// `.oxfx` file of the Content; empty = the definition below.
    pub effect: String,
    /// Emits new particles (those alive finish anyway).
    pub playing: bool,
    /// The mirror of the file (or the effect itself, when `effect` is empty).
    pub definition: EffectDef,
}

impl Default for ParticleEffect {
    fn default() -> Self {
        Self { effect: String::new(), playing: true, definition: EffectDef::default() }
    }
}

/// Values of parameters written on one effect by the Live bindings
/// (`ParticleEffect("Sparks").gravity.acceleration`), on top of its definition:
/// the file, the shader and the undo history do not change. Not saved.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct ParticleOverrides {
    /// Full parameter name (`gravity.acceleration`) → numbers and how many.
    pub values: BTreeMap<String, ([f32; 4], usize)>,
}

impl ParticleEffect {
    /// The definition with the Live values applied.
    pub fn effective<'a>(&'a self, overrides: Option<&ParticleOverrides>) -> Cow<'a, EffectDef> {
        match overrides.filter(|o| !o.values.is_empty()) {
            None => Cow::Borrowed(&self.definition),
            Some(overrides) => {
                let mut def = self.definition.clone();
                for (path, (values, count)) in &overrides.values {
                    let _ = def.set_numbers(path, *values, *count);
                }
                Cow::Owned(def)
            }
        }
    }
}

/// Starts the effect again from nothing (the renderer removes it).
#[derive(Component, Default)]
pub struct RestartEffect;

/// An effect with a clock of its own (preview: pause and speed) instead of
/// real time.
#[derive(Component, Clone, Copy, Default)]
pub struct EffectClock {
    pub dt: f32,
    pub elapsed: f32,
}

/// Asks the GPU how many particles of the effect are alive: a `u32` in the buffer.
#[derive(Component, Clone)]
pub struct EffectCounter(pub Handle<ShaderBuffer>);

/// The file of an effect that names one.
pub struct EffectSource {
    pub path: String,
    pub handle: Handle<ParticleEffectAsset>,
    /// The last definition that came from the file (to tell edits from the
    /// editor, to be written back, from those of the file).
    pub from_file: Option<EffectDef>,
}

/// The files of the effects, per entity (a resource and not a component:
/// the editor would not show it readably).
#[derive(Resource, Default)]
pub struct EffectSources(pub HashMap<Entity, EffectSource>);

/// The generated shader of every stack in use: shaders stay in the cache
/// (few and small), so switching a module back costs nothing.
#[derive(Resource, Default)]
pub struct EffectShaders {
    by_stack: HashMap<u64, Handle<Shader>>,
    pub(crate) by_entity: HashMap<Entity, EntityShader>,
}

/// The shader of an effect, and the definition it was made for.
pub(crate) struct EntityShader {
    pub handle: Handle<Shader>,
    stack: StackKey,
    definition: EffectDef,
}

impl EntityShader {
    /// What this shader can draw of `effect`. The definition may have changed after the
    /// shaders were chosen (the editor writes at the end of the frame): with
    /// other modules the entry points are others, so until the next frame it stays as it was.
    pub fn definition(&self, effect: &ParticleEffect, overrides: Option<&ParticleOverrides>) -> EffectDef {
        if StackKey::of(&effect.definition) == self.stack { effect.effective(overrides).into_owned() } else { self.definition.clone() }
    }
}

impl EffectShaders {
    /// The shader of a stack, generated the first time.
    pub fn shader(&mut self, def: &EffectDef, shaders: &mut Assets<Shader>) -> Handle<Shader> {
        let key = StackKey::of(def).hash();
        self.by_stack
            .entry(key)
            .or_insert_with(|| shaders.add(Shader::from_wesl(codegen::wesl(def), format!("oxide_particles/s{key:016x}.wesl"))))
            .clone()
    }
}

/// The internal light of an effect.
#[derive(Component)]
struct EffectLightOf(Entity);

pub struct VfxPlugin;

impl Plugin for VfxPlugin {
    fn build(&self, app: &mut App) {
        app.init_asset::<ParticleEffectAsset>()
            .init_asset_loader::<ParticleEffectLoader>()
            .register_type::<ParticleEffect>()
            .init_resource::<EffectSources>()
            .init_resource::<EffectShaders>()
            .add_systems(Update, (load_sources, sync_from_files, effect_lights).chain())
            .add_systems(PostUpdate, effect_shaders);
        sources::build(app);
        render::build(app);
        preview::build(app);
    }
}

/// Loads (or loads again, if the path changes) the file of every effect.
fn load_sources(effects: Query<(Entity, &ParticleEffect)>, assets: Res<AssetServer>, mut sources: ResMut<EffectSources>) {
    let mut seen = Vec::new();
    for (entity, effect) in &effects {
        let path = effect.effect.trim().replace('\\', "/");
        let path = path.trim_start_matches('/');
        if path.is_empty() {
            continue;
        }
        seen.push(entity);
        if sources.0.get(&entity).is_some_and(|s| s.path == path) {
            continue;
        }
        sources.0.insert(entity, EffectSource { path: path.to_owned(), handle: assets.load(path.to_owned()), from_file: None });
    }
    sources.0.retain(|entity, _| seen.contains(entity));
}

/// When the file arrives or changes (hot reload), the definition of the
/// component follows it.
fn sync_from_files(mut effects: Query<&mut ParticleEffect>, files: Res<Assets<ParticleEffectAsset>>, mut sources: ResMut<EffectSources>) {
    for (entity, source) in sources.0.iter_mut() {
        let Some(file) = files.get(&source.handle) else { continue };
        if source.from_file.as_ref() == Some(&file.0) {
            continue;
        }
        source.from_file = Some(file.0.clone());
        if let Ok(mut effect) = effects.get_mut(*entity)
            && effect.definition != file.0
        {
            effect.definition = file.0.clone();
        }
    }
}

/// The shader of each effect follows its stack.
fn effect_shaders(effects: Query<(Entity, Ref<ParticleEffect>)>, mut cache: ResMut<EffectShaders>, mut shaders: ResMut<Assets<Shader>>) {
    let cache = cache.as_mut();
    cache.by_entity.retain(|entity, _| effects.contains(*entity));
    for (entity, effect) in &effects {
        if effect.is_changed() || !cache.by_entity.contains_key(&entity) {
            let handle = cache.shader(&effect.definition, &mut shaders);
            let definition = effect.definition.clone();
            cache.by_entity.insert(entity, EntityShader { handle, stack: StackKey::of(&definition), definition });
        }
    }
}

/// An image already loaded in place of a texture of the Content (preview: a
/// texture just chosen is not imported yet), by Content path.
#[derive(Component, Default)]
pub(crate) struct EffectPictures(pub HashMap<String, Handle<Image>>);

/// The internal `PointLight` of the effects whose light is on, with the flicker.
fn effect_lights(
    mut commands: Commands,
    effects: Query<(Entity, &ParticleEffect, Option<&ParticleOverrides>, Option<&RenderLayers>, Has<EffectClock>)>,
    mut lights: Query<(Entity, &EffectLightOf, &mut PointLight)>,
    time: Res<Time<Real>>,
) {
    let t = time.elapsed_secs();
    let mut has_light = Vec::new();
    for (light_entity, owner, mut light) in &mut lights {
        let Ok((_, effect, overrides, ..)) = effects.get(owner.0) else {
            commands.entity(light_entity).despawn();
            continue;
        };
        let def = effect.effective(overrides);
        let Some(def) = def.light().filter(|_| effect.playing) else {
            commands.entity(light_entity).despawn();
            continue;
        };
        has_light.push(owner.0);
        // Flicker: a sum of sines at frequencies that are not multiples.
        let wobble = (t * 11.0).sin() * 0.5 + (t * 17.3 + 1.7).sin() * 0.3 + (t * 23.9 + 4.1).sin() * 0.2;
        let intensity = def.intensity * (1.0 + def.flicker.clamp(0.0, 1.0) * 0.5 * wobble).max(0.0);
        let color = Color::linear_rgba(def.color.0[0], def.color.0[1], def.color.0[2], 1.0);
        if light.color != color {
            light.color = color;
        }
        light.intensity = intensity;
        if light.range != def.range {
            light.range = def.range;
        }
        if light.shadow_maps_enabled != def.shadows {
            light.shadow_maps_enabled = def.shadows;
        }
    }
    for (entity, effect, overrides, layers, preview) in &effects {
        if !effect.playing || has_light.contains(&entity) {
            continue;
        }
        let def = effect.effective(overrides);
        let Some(def) = def.light() else { continue };
        let mut spawned = commands.spawn((
            Name::new("Effect Light"),
            RenderInternal,
            EffectLightOf(entity),
            PointLight {
                color: Color::linear_rgba(def.color.0[0], def.color.0[1], def.color.0[2], 1.0),
                intensity: def.intensity,
                range: def.range,
                shadow_maps_enabled: def.shadows,
                ..default()
            },
            // In the preview the emitter is on the floor: from there it would not light it.
            Transform::from_xyz(0.0, if preview { 0.35 } else { 0.0 }, 0.0),
            ChildOf(entity),
        ));
        // An effect on another layer (preview) lights only that one.
        if let Some(layers) = layers {
            spawned.insert(layers.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::material_graph::core::Value;

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(load_sources).initialize(&mut world);
        IntoSystem::into_system(sync_from_files).initialize(&mut world);
        IntoSystem::into_system(effect_shaders).initialize(&mut world);
        IntoSystem::into_system(effect_lights).initialize(&mut world);
    }

    #[test]
    fn overrides_apply_on_top_of_the_definition() {
        let effect = ParticleEffect::default();
        assert!(matches!(effect.effective(None), Cow::Borrowed(_)));
        let mut overrides = ParticleOverrides::default();
        overrides.values.insert("spawn_rate.rate".into(), ([500.0, 0.0, 0.0, 0.0], 1));
        overrides.values.insert("nothing.at_all".into(), ([1.0; 4], 1));
        let def = effect.effective(Some(&overrides));
        assert_eq!(def.get("spawn_rate"), Some(Value::Float(500.0)));
        assert_eq!(effect.definition.get("spawn_rate"), Some(Value::Float(60.0)));
        assert_eq!(StackKey::of(&def), StackKey::of(&effect.definition));
    }

    /// The component as scenes save it (`OXIDE_PRINT_SCENE=1` prints it, to
    /// write a scene by hand).
    #[test]
    fn the_component_round_trips_through_reflection() {
        use bevy::reflect::serde::{TypedReflectDeserializer, TypedReflectSerializer};
        use serde::de::DeserializeSeed;
        let mut registry = bevy::reflect::TypeRegistry::default();
        registry.register::<ParticleEffect>();
        let text = include_str!("../../../../games/live_demo/Content/effects/sparks.oxfx");
        let mut definition = EffectDef::from_ron(text).unwrap();
        definition.modules[1].set_enabled(false);
        let effect = ParticleEffect { effect: "effects/sparks.oxfx".into(), playing: true, definition };
        let pretty = ron::ser::PrettyConfig::default().indentor("  ".to_owned());
        let ron = ron::ser::to_string_pretty(&TypedReflectSerializer::new(&effect, &registry), pretty).unwrap();
        if std::env::var_os("OXIDE_PRINT_SCENE").is_some() {
            println!("{ron}");
        }
        let registration = registry.get(std::any::TypeId::of::<ParticleEffect>()).unwrap();
        let mut deserializer = ron::de::Deserializer::from_str(&ron).unwrap();
        let value = TypedReflectDeserializer::new(registration, &registry).deserialize(&mut deserializer).unwrap();
        assert_eq!(<ParticleEffect as FromReflect>::from_reflect(value.as_partial_reflect()), Some(effect));
    }

    /// A module written by hand, with only the fields that matter.
    #[test]
    fn fields_left_out_of_a_scene_have_their_default() {
        use bevy::reflect::serde::TypedReflectDeserializer;
        use serde::de::DeserializeSeed;
        let mut registry = bevy::reflect::TypeRegistry::default();
        registry.register::<ParticleEffect>();
        let text = r#"(effect: "", playing: true, definition: (capacity: 64, modules: [SpawnRate((rate: 7.0)), Sprite((enabled: true))]))"#;
        let registration = registry.get(std::any::TypeId::of::<ParticleEffect>()).unwrap();
        let mut deserializer = ron::de::Deserializer::from_str(text).unwrap();
        let value = TypedReflectDeserializer::new(registration, &registry).deserialize(&mut deserializer).unwrap();
        let effect = <ParticleEffect as FromReflect>::from_reflect(value.as_partial_reflect()).unwrap();
        assert_eq!(effect.definition.modules.len(), 2, "{:?}", effect.definition);
        assert_eq!(effect.definition.get("spawn_rate"), Some(Value::Float(7.0)));
    }

    /// The editor writes after the shaders are chosen: what is drawn in that frame is what
    /// the shader was made for, or the pipeline has no entry point and the game closes.
    #[test]
    fn a_definition_waits_for_its_shader() {
        let mut app = App::new();
        app.init_resource::<EffectShaders>().insert_resource(Assets::<Shader>::default()).add_systems(Update, effect_shaders);
        let entity = app.world_mut().spawn(ParticleEffect::default()).id();
        app.update();
        let drawn = |app: &App| {
            let effect = app.world().get::<ParticleEffect>(entity).unwrap();
            app.world().resource::<EffectShaders>().by_entity[&entity].definition(effect, None)
        };
        let mut effect = app.world_mut().get_mut::<ParticleEffect>(entity).unwrap();
        effect.definition.set("spawn_rate", &Value::Float(9.0));
        assert_eq!(drawn(&app).get("spawn_rate"), Some(Value::Float(9.0)), "values do not wait");
        let two = codegen::renderers(&drawn(&app)).len() + 1;
        let mut effect = app.world_mut().get_mut::<ParticleEffect>(entity).unwrap();
        let sprite = effect.definition.modules.iter().find(|m| m.info().key == "sprite").unwrap().clone();
        effect.definition.modules.push(sprite);
        assert_eq!(codegen::renderers(&drawn(&app)).len(), two - 1);
        app.update();
        assert_eq!(codegen::renderers(&drawn(&app)).len(), two);
    }

    #[test]
    fn one_shader_per_stack() {
        let mut shaders = Assets::<Shader>::default();
        let mut cache = EffectShaders::default();
        let a = cache.shader(&EffectDef::default(), &mut shaders);
        let mut other_values = EffectDef::default();
        other_values.set("spawn_rate", &Value::Float(3.0));
        assert_eq!(cache.shader(&other_values, &mut shaders), a);
        other_values.add_module("gravity", None);
        assert_ne!(cache.shader(&other_values, &mut shaders), a);
        assert_eq!(shaders.len(), 2);
    }
}
