//! VFX: particelle simulate e disegnate sulla GPU (vedi `docs/vfx.md`).
//!
//! - [`EffectDef`]: la definizione di un effetto, a campi fissi (spawn,
//!   forma dell'emettitore, velocità, forze, colore e dimensione nel tempo,
//!   lifetime, texture e flipbook, blend, soft particles, luce emessa).
//! - [`ParticleEffectAsset`]: un file `.oxfx` (RON di un `EffectDef`) del
//!   Content, ricaricato a caldo quando cambia.
//! - [`ParticleEffect`]: il componente salvato nella scena. Con `effect`
//!   indica un `.oxfx` e `definition` ne è lo specchio (le modifiche
//!   dall'editor si riscrivono nel file, vedi il runtime); con `effect` vuoto
//!   la definizione è quella del componente, salvata con la scena.
//! - [`render`]: simulazione (compute) e disegno (quad orientati alla camera)
//!   dopo la passata trasparente, con la profondità della scena (Bevy e Facet)
//!   e soft particles dalla depth del prepass.
//! - [`preview`]: un effetto da solo su un'immagine, per l'editor.
//! - La luce emessa è una `PointLight` figlia dell'effetto (interna: non si
//!   salva né si vede nell'Outliner), che Patina illumina come le altre.

pub mod preview;
pub mod render;

use bevy::asset::io::Reader;
use bevy::asset::{AssetLoader, LoadContext};
use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;
use bevy::render::storage::ShaderBuffer;
use serde::{Deserialize, Serialize};

use crate::settings::RenderInternal;

/// Forma dell'emettitore, nello spazio dell'entità.
#[derive(Reflect, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum EmitterShape {
    #[default]
    Point,
    Sphere,
    Hemisphere,
    /// Cono intorno a `direction`, apertura `cone_angle`.
    Cone,
    /// Scatola di lati `box_size`.
    Box,
}

#[derive(Reflect, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum ParticleBlend {
    /// Somma: fuoco, scintille, magia (l'ordine non conta).
    #[default]
    Additive,
    /// Trasparenza: fumo, polvere (senza ordinamento per profondità).
    Alpha,
}

/// La luce emessa dall'effetto (una `PointLight` al centro dell'emettitore).
#[derive(Reflect, Serialize, Deserialize, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
#[serde(default)]
pub struct EffectLight {
    pub enabled: bool,
    pub color: Color,
    /// Lumen.
    pub intensity: f32,
    pub range: f32,
    /// 0 = costante; 1 = tremolio forte (fuoco).
    pub flicker: f32,
    pub shadows: bool,
}

impl Default for EffectLight {
    fn default() -> Self {
        Self { enabled: false, color: Color::srgb(1.0, 0.6, 0.25), intensity: 20_000.0, range: 8.0, flicker: 0.0, shadows: false }
    }
}

/// Un effetto di particelle. I campi sono quelli del pannello Particles.
#[derive(Reflect, Serialize, Deserialize, Clone, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
#[serde(default)]
pub struct EffectDef {
    /// Particelle vive al più (dimensione del buffer GPU).
    pub capacity: u32,
    /// Particelle al secondo.
    pub spawn_rate: f32,
    /// Particelle per raffica, ogni `burst_interval` secondi (0 = una sola
    /// raffica alla partenza).
    pub burst_count: u32,
    pub burst_interval: f32,
    /// Durata minima e massima di una particella, in secondi.
    pub lifetime: Vec2,
    pub shape: EmitterShape,
    /// Raggio di sfera, emisfero e base del cono, in metri.
    pub shape_radius: f32,
    /// Apertura del cono, in gradi.
    pub cone_angle: f32,
    pub box_size: Vec3,
    /// Direzione principale (spazio dell'entità).
    pub direction: Vec3,
    /// Velocità iniziale minima e massima, m/s.
    pub speed: Vec2,
    /// Accelerazione costante, m/s² (mondo).
    pub gravity: Vec3,
    /// Attrito con l'aria: frazione di velocità persa al secondo.
    pub drag: f32,
    /// Forza di un rumore che fa ondeggiare le particelle.
    pub turbulence: f32,
    /// Colore all'inizio, a `color_mid_time` (0..1 della vita) e alla fine;
    /// l'alpha è l'opacità.
    pub color_start: Color,
    pub color_mid: Color,
    pub color_end: Color,
    pub color_mid_time: f32,
    /// Moltiplica il colore (oltre 1 per fuoco e scintille in HDR).
    pub intensity: f32,
    /// Dimensione (lato del quad, metri) all'inizio e alla fine della vita.
    pub size_start: f32,
    pub size_end: f32,
    /// Variazione casuale della dimensione (0..1).
    pub size_random: f32,
    /// Allungamento lungo la velocità (scintille): 0 = quad quadrato.
    pub stretch: f32,
    /// Rotazione in gradi al secondo, minima e massima.
    pub spin: Vec2,
    /// Texture del Content (vuota = disco morbido).
    pub texture: String,
    /// Flipbook: colonne e righe della texture; `flipbook_fps` 0 = tutti i
    /// fotogrammi lungo la vita.
    pub flipbook_columns: u32,
    pub flipbook_rows: u32,
    pub flipbook_fps: f32,
    pub blend: ParticleBlend,
    /// Distanza (metri) entro cui la particella sfuma contro la scena
    /// (soft particles); 0 = spento.
    pub soft_distance: f32,
    pub light: EffectLight,
}

impl Default for EffectDef {
    fn default() -> Self {
        Self {
            capacity: 2048,
            spawn_rate: 60.0,
            burst_count: 0,
            burst_interval: 0.0,
            lifetime: Vec2::new(1.0, 2.0),
            shape: EmitterShape::Cone,
            shape_radius: 0.1,
            cone_angle: 20.0,
            box_size: Vec3::ONE,
            direction: Vec3::Y,
            speed: Vec2::new(1.0, 2.0),
            gravity: Vec3::ZERO,
            drag: 0.0,
            turbulence: 0.0,
            color_start: Color::WHITE,
            color_mid: Color::WHITE,
            color_end: Color::srgba(1.0, 1.0, 1.0, 0.0),
            color_mid_time: 0.5,
            intensity: 1.0,
            size_start: 0.2,
            size_end: 0.4,
            size_random: 0.2,
            stretch: 0.0,
            spin: Vec2::ZERO,
            texture: String::new(),
            flipbook_columns: 1,
            flipbook_rows: 1,
            flipbook_fps: 0.0,
            blend: ParticleBlend::Additive,
            soft_distance: 0.3,
            light: EffectLight::default(),
        }
    }
}

impl EffectDef {
    pub fn from_ron(text: &str) -> Result<Self, ron::error::SpannedError> {
        ron::from_str(text)
    }

    pub fn to_ron(&self) -> String {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default().struct_names(false)).unwrap_or_default()
    }

    /// Particelle vive a regime: quante il buffer deve tenere almeno.
    pub fn steady_count(&self) -> f32 {
        crate::effect_model::steady_count(self.lifetime.to_array(), self.spawn_rate, self.burst_count, self.burst_interval)
    }
}

/// Un file `.oxfx` del Content.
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

/// Un effetto di particelle nella scena.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
#[require(Transform, Visibility)]
pub struct ParticleEffect {
    /// File `.oxfx` del Content; vuoto = la definizione è quella qui sotto.
    pub effect: String,
    /// Emette nuove particelle (quelle già vive finiscono comunque).
    pub playing: bool,
    /// Lo specchio del file (o l'effetto stesso, se `effect` è vuoto).
    pub definition: EffectDef,
}

impl Default for ParticleEffect {
    fn default() -> Self {
        Self { effect: String::new(), playing: true, definition: EffectDef::default() }
    }
}

/// Fa ripartire l'effetto da zero (lo toglie il renderer).
#[derive(Component, Default)]
pub struct RestartEffect;

/// Un effetto con un orologio suo (anteprima: pausa e velocità) al posto del
/// tempo reale.
#[derive(Component, Clone, Copy, Default)]
pub struct EffectClock {
    pub dt: f32,
    pub elapsed: f32,
}

/// Chiede alla GPU quante particelle dell'effetto sono vive: un `u32` nel buffer.
#[derive(Component, Clone)]
pub struct EffectCounter(pub Handle<ShaderBuffer>);

/// Il file di un effetto che ne indica uno.
pub struct EffectSource {
    pub path: String,
    pub handle: Handle<ParticleEffectAsset>,
    /// L'ultima definizione arrivata dal file (per distinguere le modifiche
    /// dall'editor, da riscrivere, da quelle del file).
    pub from_file: Option<EffectDef>,
}

/// I file degli effetti, per entità (una risorsa e non un componente:
/// l'editor non lo mostrerebbe leggibile).
#[derive(Resource, Default)]
pub struct EffectSources(pub bevy::platform::collections::HashMap<Entity, EffectSource>);

/// La luce interna di un effetto.
#[derive(Component)]
struct EffectLightOf(Entity);

pub struct VfxPlugin;

impl Plugin for VfxPlugin {
    fn build(&self, app: &mut App) {
        app.init_asset::<ParticleEffectAsset>()
            .init_asset_loader::<ParticleEffectLoader>()
            .register_type::<ParticleEffect>()
            .init_resource::<EffectSources>()
            .add_systems(Update, (load_sources, sync_from_files, effect_lights).chain());
        render::build(app);
        preview::build(app);
    }
}

/// Carica (o ricarica, se cambia il percorso) il file di ogni effetto.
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

/// Quando il file arriva o cambia (hot reload), la definizione del
/// componente lo segue.
fn sync_from_files(
    mut effects: Query<&mut ParticleEffect>,
    files: Res<Assets<ParticleEffectAsset>>,
    mut sources: ResMut<EffectSources>,
) {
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

/// Un'immagine già pronta al posto della texture del Content (anteprima).
#[derive(Component)]
pub(crate) struct EffectPicture(pub Handle<Image>);

/// La `PointLight` interna degli effetti con la luce accesa, con il tremolio.
fn effect_lights(
    mut commands: Commands,
    effects: Query<(Entity, &ParticleEffect, Option<&RenderLayers>, Has<EffectClock>)>,
    mut lights: Query<(Entity, &EffectLightOf, &mut PointLight)>,
    time: Res<Time<Real>>,
) {
    let t = time.elapsed_secs();
    let mut has_light = Vec::new();
    for (light_entity, owner, mut light) in &mut lights {
        let Ok((_, effect, ..)) = effects.get(owner.0) else {
            commands.entity(light_entity).despawn();
            continue;
        };
        let def = &effect.definition.light;
        if !def.enabled || !effect.playing {
            commands.entity(light_entity).despawn();
            continue;
        }
        has_light.push(owner.0);
        // Tremolio: somma di sinusoidi a frequenze non multiple.
        let wobble = (t * 11.0).sin() * 0.5 + (t * 17.3 + 1.7).sin() * 0.3 + (t * 23.9 + 4.1).sin() * 0.2;
        let intensity = def.intensity * (1.0 + def.flicker.clamp(0.0, 1.0) * 0.5 * wobble).max(0.0);
        light.color = def.color;
        light.intensity = intensity;
        light.range = def.range;
        light.shadow_maps_enabled = def.shadows;
    }
    for (entity, effect, layers, preview) in &effects {
        if effect.definition.light.enabled && effect.playing && !has_light.contains(&entity) {
            let def = &effect.definition.light;
            let mut spawned = commands.spawn((
                Name::new("Effect Light"),
                RenderInternal,
                EffectLightOf(entity),
                PointLight {
                    color: def.color,
                    intensity: def.intensity,
                    range: def.range,
                    shadow_maps_enabled: def.shadows,
                    ..default()
                },
                // Nell'anteprima l'emettitore sta sul pavimento: da lì non lo illuminerebbe.
                Transform::from_xyz(0.0, if preview { 0.35 } else { 0.0 }, 0.0),
                ChildOf(entity),
            ));
            // Un effetto su un altro layer (anteprima) illumina solo quello.
            if let Some(layers) = layers {
                spawned.insert(layers.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ron_andata_e_ritorno() {
        let mut def = EffectDef::default();
        def.light.enabled = true;
        def.texture = "effects/fumo.png".into();
        let text = def.to_ron();
        assert_eq!(EffectDef::from_ron(&text).unwrap(), def);
        // Campi mancanti: i default.
        let partial = EffectDef::from_ron("(spawn_rate: 10.0)").unwrap();
        assert_eq!(partial.spawn_rate, 10.0);
        assert_eq!(partial.capacity, EffectDef::default().capacity);
    }

    #[test]
    fn effetti_del_template() {
        for (name, text) in [
            ("fire", include_str!("../../../../templates/game/Content/effects/fire.oxfx")),
            ("smoke", include_str!("../../../../templates/game/Content/effects/smoke.oxfx")),
            ("sparks", include_str!("../../../../templates/game/Content/effects/sparks.oxfx")),
        ] {
            let def = EffectDef::from_ron(text).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(def.steady_count() <= def.capacity as f32, "{name}: capacità troppo piccola per il regime");
        }
    }
}
