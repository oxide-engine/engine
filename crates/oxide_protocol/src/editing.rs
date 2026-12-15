//! Messaggi per le operazioni di editing sul mondo di gioco: Play-In-Editor,
//! creazione, copia, eliminazione e gerarchia delle entità, componenti di
//! default, snapping, modi di vista e statistiche.
//!
//! Le entità viaggiano come id `u64` (i bit di `Entity`). Un gruppo di entità
//! copiato o eliminato viaggia come testo opaco (`data`): il formato lo
//! conosce solo il runtime, che lo sa rileggere.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// Nessun parametro. Salva la scena e avvia la simulazione (Play).
    pub const PLAY_START: &str = "oxide.play.start";
    /// Nessun parametro. Ferma la simulazione e rimette la scena com'era al Play.
    pub const PLAY_STOP: &str = "oxide.play.stop";
    /// Parametri: [`super::PlayView`]. In Play: si stacca dalla camera del gioco
    /// o libera il mouse. Risponde con lo stato nuovo.
    pub const PLAY_VIEW: &str = "oxide.play.view";
    /// Nessun parametro. Risponde con [`super::SceneCopy`]: la scena com'è,
    /// per rimetterla in un processo nuovo.
    pub const SCENE_COPY: &str = "oxide.scene.copy";
    /// Parametri: [`super::SceneCopy`]. Rimette la scena della copia sopra
    /// quella appena creata dal gioco; risponde con [`super::SceneRecovered`].
    pub const SCENE_RECOVER: &str = "oxide.scene.recover";
    /// Parametri: [`super::CameraPose`]. Mette lì la camera dell'editor.
    pub const VIEW_CAMERA: &str = "oxide.view.camera";
    /// Parametri: [`super::CameraSpeed`]. Quanto va veloce la camera dell'editor.
    pub const VIEW_CAMERA_SPEED: &str = "oxide.view.camera_speed";
    /// Nessun parametro. La camera dell'editor inquadra la selezione.
    pub const VIEW_FRAME: &str = "oxide.view.frame";
    /// Parametri: [`super::ViewHint`]. Una scritta nel viewport che sparisce da sola.
    pub const VIEW_HINT: &str = "oxide.view.hint";
    /// Parametri: [`super::CreateEntity`]. Risponde con [`super::EntityId`].
    pub const ENTITY_CREATE: &str = "oxide.entity.create";
    /// Parametri: [`super::EntityList`]. Risponde con [`super::SerializedEntities`]:
    /// le entità e i loro discendenti, da copiare o da rigenerare dopo un'eliminazione.
    pub const ENTITY_SERIALIZE: &str = "oxide.entity.serialize";
    /// Parametri: [`super::SpawnEntities`]. Risponde con [`super::SpawnedEntities`].
    pub const ENTITY_SPAWN: &str = "oxide.entity.spawn";
    /// Parametri: [`super::EntityList`]. Elimina le entità con i discendenti e
    /// risponde con [`super::SerializedEntities`] (per annullare).
    pub const ENTITY_DESPAWN: &str = "oxide.entity.despawn";
    /// Parametri: [`super::Reparent`]. Risponde con [`super::EntityList`]: le
    /// entità che hanno davvero cambiato genitore.
    pub const ENTITY_REPARENT: &str = "oxide.entity.reparent";
    /// Parametri: [`super::EntityId`]. Risponde con [`super::EntityAssets`].
    pub const ENTITY_ASSETS: &str = "oxide.entity.assets";
    /// Nessun parametro. Risponde con [`super::LevelAssets`]: per ogni entità
    /// del livello gli asset che usa (per il Reference Viewer).
    pub const LEVEL_ASSETS: &str = "oxide.level.assets";
    /// `{ "entity" }`: the editable fields of the entity's Tarsia script
    /// (`{ script, component, fields: [{ name, kind, doc, unit, range, default,
    /// value, overridden }] }`), for the Details panel.
    pub const TARSIA_FIELDS: &str = "oxide.tarsia.fields";
    /// Parametri: [`super::ComponentRef`]. Inserisce il componente con il suo
    /// valore di default e risponde con il valore inserito (JSON).
    pub const COMPONENT_ADD_DEFAULT: &str = "oxide.component.add_default";
    /// Parametri: [`super::Snap`].
    pub const GIZMO_SET_SNAP: &str = "oxide.gizmo.set_snap";
    /// Parametri: [`super::ViewMode`].
    pub const VIEW_SET_MODE: &str = "oxide.view.set_mode";
    /// Parametri: [`super::ViewQuality`]. Come si disegna la vista dell'editor.
    pub const VIEW_QUALITY: &str = "oxide.view.quality";
    /// Parametri: [`super::ShowFlags`]. Aiuti visivi dell'editor nel viewport.
    pub const VIEW_SET_SHOW: &str = "oxide.view.set_show";
    /// Nessun parametro. Risponde con [`super::Stats`].
    pub const STATS: &str = "oxide.stats";
    /// Parametri: [`super::SpawnAsset`]. Crea un'istanza di un asset del
    /// progetto (la scena di un glTF) e risponde con [`super::EntityId`].
    pub const ASSET_SPAWN: &str = "oxide.asset.spawn";
    /// Parametri: [`super::ReloadAssets`]. Rilegge il manifest dei processati
    /// e ricarica gli asset indicati; risponde con [`super::ReloadedAssets`].
    pub const ASSET_RELOAD: &str = "oxide.asset.reload";
}

/// Chi guarda e chi riceve l'input durante il Play; i campi assenti restano
/// com'erano.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PlayView {
    /// Camera dell'editor, con la simulazione che continua.
    pub ejected: Option<bool>,
    /// Mouse libero: la camera resta quella del gioco.
    pub mouse_released: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SceneCopy {
    /// Formato del runtime, da rimandargli così com'è.
    pub data: String,
    /// The file of the level the copy belongs to, when the editor knows it:
    /// a game restored after a restart knows which level is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct SceneRecovered {
    /// Coppie `(id nella copia, id nuovo)`.
    pub entities: Vec<(u64, u64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CameraPose {
    pub translation: [f32; 3],
    /// Quaternione xyzw.
    pub rotation: [f32; 4],
}

/// Antialiasing della vista dell'editor.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ViewAntiAliasing {
    /// Quello della scena: la vista somiglia al gioco.
    #[default]
    Scene,
    Off,
    Fxaa,
    Smaa,
    Taa,
}

/// Quanto la vista dell'editor rinuncia rispetto alla scena.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum QualityLevel {
    Low,
    Medium,
    /// Come nel gioco.
    #[default]
    High,
}

/// Come si disegna la vista dell'editor, per lavorare più fluidi: non cambia
/// la scena, e durante il Play si vede il gioco com'è.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ViewQuality {
    pub anti_aliasing: ViewAntiAliasing,
    pub textures: QualityLevel,
    pub shadows: QualityLevel,
    /// Illuminazione globale, riflessioni, occlusione ambientale, nebbia volumetrica.
    pub effects: QualityLevel,
    /// Risoluzione interna, in percentuale per lato.
    pub resolution: u32,
}

impl ViewQuality {
    pub const RESOLUTIONS: [u32; 3] = [50, 75, 100];

    /// Una risoluzione non prevista torna al 100%.
    pub fn sanitized(mut self) -> Self {
        if !Self::RESOLUTIONS.contains(&self.resolution) {
            self.resolution = 100;
        }
        self
    }
}

impl Default for ViewQuality {
    fn default() -> Self {
        Self {
            anti_aliasing: ViewAntiAliasing::default(),
            textures: QualityLevel::default(),
            shadows: QualityLevel::default(),
            effects: QualityLevel::default(),
            resolution: 100,
        }
    }
}

/// Velocità della camera dell'editor, in metri al secondo.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CameraSpeed {
    pub speed: f32,
}

impl CameraSpeed {
    pub const MIN: f32 = 0.5;
    pub const MAX: f32 = 200.0;
    pub const DEFAULT: f32 = 5.0;

    /// Dentro i limiti; un valore che non è un numero torna al predefinito.
    pub fn clamp(speed: f32) -> f32 {
        if speed.is_finite() { speed.clamp(Self::MIN, Self::MAX) } else { Self::DEFAULT }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ViewHint {
    pub text: String,
}

/// Cosa disegna l'editor sopra la scena (menu Show del viewport).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ShowFlags {
    pub grid: bool,
    /// Il gizmo di trasformazione sulla selezione.
    pub gizmos: bool,
    /// Lo scheletro delle entità animate.
    pub skeletons: bool,
}

impl Default for ShowFlags {
    fn default() -> Self {
        Self { grid: true, gizmos: true, skeletons: false }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum EntityKind {
    Empty,
    Cube,
    Sphere,
    Plane,
    Cylinder,
    Capsule,
    DirectionalLight,
    PointLight,
    SpotLight,
    Camera,
    /// Impostazioni di rendering globali (post-processing, cielo, nebbia).
    RenderSettings,
    /// Scatola di nebbia volumetrica.
    FogVolume,
    /// Reflection probe (volume con cubemap, da bake).
    ReflectionProbe,
    /// Decal proiettato sulle superfici.
    Decal,
    /// Sorgente sonora (`AudioEmitter`), spaziale.
    AudioEmitter,
    /// Effetto di particelle.
    ParticleEffect,
    /// Radice della UI di gioco (`UiRoot`): un documento `.oxui` nella scena.
    UiRoot,
    /// Terreno da modellare (`Terrain`), con il suo `.oxterrain`.
    Terrain,
    /// Il cielo del livello (`Sky`): ora del giorno, sole e meteo.
    Sky,
    /// Live stage: a DMX light (`Fixture`) with its channel profile.
    Fixture,
    /// Live stage: a video projector that projects a texture on the stage.
    Projector,
    /// Live stage: a surface that shows a texture (LED wall, monitor).
    Screen,
    /// Live stage: a simulated laser projector (`LaserProjector`).
    Laser,
    /// Live stage: a zone where laser beams are cut or limited (`LaserZone`).
    LaserZone,
    /// A Gaussian splat (`GaussianSplat`), from a `.ply` or `.spz`.
    GaussianSplat,
    /// The settings of the level (`LevelMusic`, and the level patches of
    /// the Live module): shown as Level Settings, not in the Outliner.
    LevelSettings,
}

impl EntityKind {
    pub const ALL: [EntityKind; 26] = [
        Self::Empty,
        Self::Cube,
        Self::Sphere,
        Self::Plane,
        Self::Cylinder,
        Self::Capsule,
        Self::DirectionalLight,
        Self::PointLight,
        Self::SpotLight,
        Self::Camera,
        Self::RenderSettings,
        Self::FogVolume,
        Self::ReflectionProbe,
        Self::Decal,
        Self::AudioEmitter,
        Self::ParticleEffect,
        Self::UiRoot,
        Self::Terrain,
        Self::Sky,
        Self::Fixture,
        Self::Projector,
        Self::Screen,
        Self::Laser,
        Self::LaserZone,
        Self::GaussianSplat,
        Self::LevelSettings,
    ];

    /// Il nome inglese, usato anche come nome della nuova entità.
    pub fn label(self) -> &'static str {
        match self {
            Self::Empty => "Empty Actor",
            Self::Cube => "Cube",
            Self::Sphere => "Sphere",
            Self::Plane => "Plane",
            Self::Cylinder => "Cylinder",
            Self::Capsule => "Capsule",
            Self::DirectionalLight => "Directional Light",
            Self::PointLight => "Point Light",
            Self::SpotLight => "Spot Light",
            Self::Camera => "Camera",
            Self::RenderSettings => "Render Settings",
            Self::FogVolume => "Fog Volume",
            Self::ReflectionProbe => "Reflection Probe",
            Self::Decal => "Decal",
            Self::AudioEmitter => "Audio Emitter",
            Self::ParticleEffect => "Particle Effect",
            Self::UiRoot => "UI Root",
            Self::Terrain => "Terrain",
            Self::Sky => "Sky",
            Self::Fixture => "Fixture",
            Self::Projector => "Projector",
            Self::Screen => "Screen",
            Self::Laser => "Laser",
            Self::LaserZone => "Laser Zone",
            Self::GaussianSplat => "Gaussian Splat",
            Self::LevelSettings => "Level Settings",
        }
    }

    /// Nome breve per la riga di comando (`cube`, `point_light`...).
    pub fn key(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Cube => "cube",
            Self::Sphere => "sphere",
            Self::Plane => "plane",
            Self::Cylinder => "cylinder",
            Self::Capsule => "capsule",
            Self::DirectionalLight => "directional_light",
            Self::PointLight => "point_light",
            Self::SpotLight => "spot_light",
            Self::Camera => "camera",
            Self::RenderSettings => "render_settings",
            Self::FogVolume => "fog_volume",
            Self::ReflectionProbe => "reflection_probe",
            Self::Decal => "decal",
            Self::AudioEmitter => "audio_emitter",
            Self::ParticleEffect => "particle_effect",
            Self::UiRoot => "ui_root",
            Self::Terrain => "terrain",
            Self::Sky => "sky",
            Self::Fixture => "fixture",
            Self::Projector => "projector",
            Self::Screen => "screen",
            Self::Laser => "laser",
            Self::LaserZone => "laser_zone",
            Self::GaussianSplat => "gaussian_splat",
            Self::LevelSettings => "level_settings",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.key() == key)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateEntity {
    pub kind: EntityKind,
    /// Genitore; senza, l'entità è una radice davanti alla camera dell'editor.
    #[serde(default)]
    pub parent: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct EntityId {
    pub entity: u64,
}

/// Gli asset del Content che un'entità usa (modello, materiali, texture).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct EntityAssets {
    pub assets: Vec<String>,
}

/// Gli asset usati dalle entità del livello. Oltre agli handle ci sono i
/// testi dei componenti che hanno la forma di un percorso (`ai/hunter.ox`):
/// l'editor tiene solo quelli che sono davvero asset del progetto.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct LevelAssets {
    pub entities: Vec<LevelEntityAssets>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct LevelEntityAssets {
    pub entity: u64,
    pub name: String,
    pub assets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct EntityList {
    pub entities: Vec<u64>,
}

/// Una radice di un gruppo serializzato e il genitore che aveva.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct RootInfo {
    pub entity: u64,
    pub parent: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SerializedEntities {
    /// Formato del runtime, da rimandargli così com'è.
    pub data: String,
    /// Le radici, nell'ordine dei dati, con il loro genitore.
    pub roots: Vec<RootInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpawnEntities {
    pub data: String,
    /// Per ogni radice (id dei dati) il genitore da darle; una radice non
    /// elencata o con un genitore che non esiste più resta senza genitore.
    #[serde(default)]
    pub roots: Vec<RootInfo>,
    /// Spostamento delle radici nel mondo (per incollare accanto all'originale).
    #[serde(default)]
    pub offset: Option<[f32; 3]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct SpawnedEntities {
    /// Coppie `(id nei dati, id nuovo)` per le radici, nell'ordine dei dati.
    pub roots: Vec<(u64, u64)>,
    /// Le stesse coppie per tutte le entità create (radici e discendenti).
    pub all: Vec<(u64, u64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Reparent {
    pub entities: Vec<u64>,
    /// `None` per renderle radici.
    pub parent: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ComponentRef {
    pub entity: u64,
    /// Nome completo del tipo.
    pub component: String,
}

/// Passi dello snapping; `None` lo disattiva.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct Snap {
    /// Metri.
    pub translate: Option<f32>,
    /// Gradi.
    pub rotate: Option<f32>,
    /// Passo della scala.
    pub scale: Option<f32>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum ViewMode {
    #[default]
    Lit,
    Unlit,
    Wireframe,
    /// Un visualizer del renderer (buffer intermedi di Patina, Facet, …).
    Visualize(crate::visualization::Visualization),
}

impl ViewMode {
    /// Il nome usato dalla control API: `lit`, `unlit`, `wireframe` o l'id del visualizer.
    pub fn name(self) -> &'static str {
        match self {
            ViewMode::Lit => "lit",
            ViewMode::Unlit => "unlit",
            ViewMode::Wireframe => "wireframe",
            ViewMode::Visualize(mode) => mode.id(),
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "lit" => Some(ViewMode::Lit),
            "unlit" => Some(ViewMode::Unlit),
            "wireframe" => Some(ViewMode::Wireframe),
            other => crate::visualization::Visualization::from_id(other).map(ViewMode::Visualize),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct Stats {
    pub fps: Option<f64>,
    /// Millisecondi.
    pub frame_time: Option<f64>,
    pub entities: u64,
    /// Draw call dell'ultimo frame, se il renderer le espone.
    pub draw_calls: Option<u64>,
}

/// Un asset del progetto da mettere nella scena.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpawnAsset {
    /// Percorso logico in `Content` (`props/sedia.gltf`).
    pub path: String,
    /// Punto del viewport su cui è stato rilasciato, da 0 a 1 (alto a
    /// sinistra = 0, 0): l'istanza va dove il raggio dalla camera dell'editor
    /// incontra la scena o il piano a quota 0.
    #[serde(default)]
    pub viewport: Option<[f32; 2]>,
    /// Posizione nel mondo; prevale su `viewport`. Senza nessuno dei due,
    /// davanti alla camera dell'editor.
    #[serde(default)]
    pub position: Option<[f32; 3]>,
    /// Nome dell'entità; di default il nome del file senza estensione.
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ReloadAssets {
    /// Percorsi logici cambiati.
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ReloadedAssets {
    /// Percorsi che il gioco aveva caricato e che ha ricaricato.
    pub reloaded: Vec<String>,
    /// `true` se il manifest dei processati è stato riletto (sviluppo).
    pub manifest: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_kinds_have_unique_keys() {
        for kind in EntityKind::ALL {
            assert_eq!(EntityKind::from_key(kind.key()), Some(kind));
        }
    }

    #[test]
    fn spawn_defaults() {
        let spawn: SpawnEntities = serde_json::from_str(r#"{ "data": "x" }"#).unwrap();
        assert!(spawn.roots.is_empty());
        assert_eq!(spawn.offset, None);
    }
}
