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
    /// Parametri: [`super::ComponentRef`]. Inserisce il componente con il suo
    /// valore di default e risponde con il valore inserito (JSON).
    pub const COMPONENT_ADD_DEFAULT: &str = "oxide.component.add_default";
    /// Parametri: [`super::Snap`].
    pub const GIZMO_SET_SNAP: &str = "oxide.gizmo.set_snap";
    /// Parametri: [`super::ViewMode`].
    pub const VIEW_SET_MODE: &str = "oxide.view.set_mode";
    /// Nessun parametro. Risponde con [`super::Stats`].
    pub const STATS: &str = "oxide.stats";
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
}

impl EntityKind {
    pub const ALL: [EntityKind; 10] = [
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
