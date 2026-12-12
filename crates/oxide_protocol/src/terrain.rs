//! Terreno e foliage: il formato `.oxterrain` (RON) e i metodi BRP del gioco
//! (`oxide_terrain`). Vedi `docs/terrain.md`.
//!
//! I tipi stanno qui, e non nel crate del runtime, perché il file lo leggono
//! anche l'editor (pannello Landscape), l'import (ruolo delle texture dei
//! layer) e il database degli asset, che non linkano Bevy.
//!
//! Il file `.oxterrain` descrive il terreno (dimensioni, layer, vegetazione);
//! altezze, pesi dei layer e piante dipinte stanno nel file binario accanto,
//! con lo stesso nome ed estensione [`DATA_EXTENSION`].

use serde::{Deserialize, Serialize};

/// Estensione del file che descrive un terreno.
pub const EXTENSION: &str = "oxterrain";
/// Estensione dei dati binari (altezze, pesi, piante dipinte).
pub const DATA_EXTENSION: &str = "oxterraindata";
/// Percorso del componente con cui un'entità mostra un terreno.
pub const TERRAIN: &str = "oxide_terrain::Terrain";

/// Quadrati per lato di un chunk.
pub const CHUNK_QUADS: u32 = 64;
/// Chunk per lato, al massimo (4096 quadrati per lato).
pub const MAX_CHUNKS: u32 = 64;
/// Layer di materiale, al massimo.
pub const MAX_LAYERS: usize = 8;

/// Il percorso dei dati binari di un `.oxterrain`.
pub fn data_path(path: &str) -> String {
    let stem = path.strip_suffix(EXTENSION).and_then(|s| s.strip_suffix('.')).unwrap_or(path);
    format!("{stem}.{DATA_EXTENSION}")
}

/// Il contenuto di un `.oxterrain`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TerrainDef {
    /// Chunks along X and Y; each has [`CHUNK_QUADS`] squares per side.
    pub chunks: [u32; 2],
    /// Metri tra un campione e l'altro.
    pub spacing: f32,
    /// Quota del campione 0 e del campione 65535, in metri.
    pub min_height: f32,
    pub max_height: f32,
    /// Layer di materiale. Il primo è quello che copre il terreno nuovo.
    pub layers: Vec<TerrainLayer>,
    pub foliage: Vec<FoliageType>,
}

impl Default for TerrainDef {
    fn default() -> Self {
        Self {
            chunks: [8, 8],
            spacing: 1.0,
            min_height: -256.0,
            max_height: 256.0,
            layers: vec![
                TerrainLayer { name: "Grass".into(), color: [0.13, 0.2, 0.06], roughness: 0.95, ..Default::default() },
                TerrainLayer { name: "Dirt".into(), color: [0.22, 0.15, 0.09], roughness: 0.95, ..Default::default() },
                TerrainLayer { name: "Rock".into(), color: [0.25, 0.24, 0.23], roughness: 0.85, triplanar: true, ..Default::default() },
                TerrainLayer { name: "Sand".into(), color: [0.5, 0.42, 0.28], roughness: 0.9, ..Default::default() },
            ],
            foliage: Vec::new(),
        }
    }
}

impl TerrainDef {
    /// Legge un `.oxterrain` e corregge i valori fuori dai limiti.
    pub fn from_ron(text: &str) -> Result<Self, String> {
        let mut def: Self = ron::from_str(text).map_err(|e| e.to_string())?;
        def.sanitize();
        Ok(def)
    }

    pub fn to_ron(&self) -> String {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default().depth_limit(4)).unwrap_or_default()
    }

    /// Vertici (campioni) per lato.
    pub fn size(&self) -> [u32; 2] {
        [self.chunks[0] * CHUNK_QUADS + 1, self.chunks[1] * CHUNK_QUADS + 1]
    }

    /// Sides of the terrain along X and Y, in metres.
    pub fn extent(&self) -> [f32; 2] {
        [(self.chunks[0] * CHUNK_QUADS) as f32 * self.spacing, (self.chunks[1] * CHUNK_QUADS) as f32 * self.spacing]
    }

    /// Porta ogni valore in un intervallo con cui il terreno funziona: un file
    /// scritto a mano male non deve far cadere il gioco.
    pub fn sanitize(&mut self) {
        let finite = |v: &mut f32, default: f32| {
            if !v.is_finite() {
                *v = default;
            }
        };
        for c in &mut self.chunks {
            *c = (*c).clamp(1, MAX_CHUNKS);
        }
        finite(&mut self.spacing, 1.0);
        self.spacing = self.spacing.clamp(0.05, 100.0);
        finite(&mut self.min_height, -256.0);
        finite(&mut self.max_height, 256.0);
        if self.max_height < self.min_height + 1.0 {
            self.max_height = self.min_height + 1.0;
        }
        self.layers.truncate(MAX_LAYERS);
        if self.layers.is_empty() {
            self.layers.push(TerrainLayer { name: "Base".into(), ..Default::default() });
        }
        for layer in &mut self.layers {
            finite(&mut layer.tiling, 4.0);
            layer.tiling = layer.tiling.clamp(0.01, 10_000.0);
            finite(&mut layer.roughness, 1.0);
            finite(&mut layer.metallic, 0.0);
            finite(&mut layer.normal_strength, 1.0);
            for c in &mut layer.color {
                finite(c, 1.0);
            }
        }
        for kind in &mut self.foliage {
            finite(&mut kind.density, 1.0);
            kind.density = kind.density.clamp(0.0, 10_000.0);
            for (range, low) in [(&mut kind.scale, 0.001), (&mut kind.slope, 0.0)] {
                for v in range.iter_mut() {
                    finite(v, 1.0);
                    *v = v.max(low);
                }
            }
            for v in &mut kind.altitude {
                finite(v, 0.0);
            }
            for (v, default) in [
                (&mut kind.align, 0.0),
                (&mut kind.offset, 0.0),
                (&mut kind.draw_distance, 100.0),
                (&mut kind.wind, 0.0),
                (&mut kind.layer_threshold, 0.5),
            ] {
                finite(v, default);
            }
            kind.draw_distance = kind.draw_distance.max(0.0);
        }
    }

    /// I file del Content che il terreno usa (texture dei layer, mesh delle piante).
    pub fn dependencies(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let layers = self.layers.iter().flat_map(|l| [&l.material, &l.albedo, &l.normal, &l.surface]);
        for path in layers.chain(self.foliage.iter().map(|f| &f.mesh)) {
            let path = path.split('#').next().unwrap_or(path).trim().replace('\\', "/");
            if !path.is_empty() && !out.contains(&path) {
                out.push(path);
            }
        }
        out
    }
}

/// Un layer di materiale del terreno. Le texture vuote valgono bianco (o
/// normale piatta): restano colore, rugosità e metallo.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TerrainLayer {
    pub name: String,
    /// Materiale a grafo (`.oxmat`) o istanza (`.oxmatinst`) del Content. Se c'è,
    /// prende il posto di texture, colore, rugosità e metallo.
    pub material: String,
    /// Texture del Content (PNG, JPEG…).
    pub albedo: String,
    pub normal: String,
    /// Rugosità nel canale verde. Con `packed` è una ORM: occlusione nel
    /// rosso, rugosità nel verde, metallo nel blu.
    pub surface: String,
    pub packed: bool,
    /// Colore lineare che moltiplica l'albedo.
    pub color: [f32; 3],
    pub roughness: f32,
    pub metallic: f32,
    /// Metri coperti da una ripetizione della texture.
    pub tiling: f32,
    pub normal_strength: f32,
    /// Proiezione da tre lati sui pendii: le texture non si stirano.
    pub triplanar: bool,
}

impl Default for TerrainLayer {
    fn default() -> Self {
        Self {
            name: "Layer".into(),
            material: String::new(),
            albedo: String::new(),
            normal: String::new(),
            surface: String::new(),
            packed: true,
            color: [1.0, 1.0, 1.0],
            roughness: 1.0,
            metallic: 0.0,
            tiling: 4.0,
            normal_strength: 1.0,
            triplanar: false,
        }
    }
}

/// Un tipo di vegetazione.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct FoliageType {
    pub name: String,
    /// glTF del Content.
    pub mesh: String,
    /// Piante ogni 100 m², per il pennello e per la distribuzione procedurale.
    pub density: f32,
    /// Scala casuale, dalla prima alla seconda.
    pub scale: [f32; 2],
    /// Rotazione casuale attorno alla verticale.
    pub random_yaw: bool,
    /// Quanto la pianta segue la normale del terreno (0 = verticale).
    pub align: f32,
    /// Spostamento verticale in metri, per affondare le radici.
    pub offset: f32,
    /// Pendenza ammessa, in gradi.
    pub slope: [f32; 2],
    /// Quota ammessa, in metri dal terreno a quota 0.
    pub altitude: [f32; 2],
    /// Nome del layer su cui la pianta cresce da sola. Vuoto: solo a pennello.
    pub layer: String,
    /// Peso del layer sotto il quale la pianta non cresce.
    pub layer_threshold: f32,
    /// Distanza oltre la quale la pianta sparisce (0 = mai).
    pub draw_distance: f32,
    pub cast_shadows: bool,
    /// Quanto il vento la piega (0 = ferma).
    pub wind: f32,
}

impl Default for FoliageType {
    fn default() -> Self {
        Self {
            name: "Foliage".into(),
            mesh: String::new(),
            density: 20.0,
            scale: [0.8, 1.2],
            random_yaw: true,
            align: 0.3,
            offset: 0.0,
            slope: [0.0, 40.0],
            altitude: [-10_000.0, 10_000.0],
            layer: String::new(),
            layer_threshold: 0.5,
            draw_distance: 150.0,
            cast_shadows: true,
            wind: 0.3,
        }
    }
}

// ---------------------------------------------------------------------------
// Messaggi tra editor e gioco

/// Metodi BRP del terreno.
pub mod methods {
    /// Nessun parametro. Risponde con [`super::TerrainList`].
    pub const STATE: &str = "oxide.terrain.state";
    /// Parametri: [`super::CreateTerrain`]. Crea i file del terreno e
    /// un'entità che lo mostra; risponde con `EntityId`.
    pub const CREATE: &str = "oxide.terrain.create";
    /// Parametri: [`super::SetTerrain`]. Cambia dimensioni, layer o
    /// vegetazione. Risponde con `Option<`[`super::TerrainEdit`]`>`.
    pub const SET: &str = "oxide.terrain.set";
    /// Parametri: [`super::SeekTerrain`]. Annulla o ripete.
    pub const SEEK: &str = "oxide.terrain.seek";
    /// Parametri: [`super::ToolState`]. Il pennello del viewport.
    pub const TOOL: &str = "oxide.terrain.tool";
    /// Parametri: [`super::StrokeTerrain`]. Una pennellata senza mouse.
    /// Risponde con `Option<`[`super::TerrainEdit`]`>`.
    pub const STROKE: &str = "oxide.terrain.stroke";
    /// Parametri: [`super::ImportHeightmap`]. Risponde con `Option<`[`super::TerrainEdit`]`>`.
    pub const IMPORT: &str = "oxide.terrain.import";
    /// Parametri: [`super::SampleTerrain`]. Risponde con [`super::TerrainSample`].
    pub const SAMPLE: &str = "oxide.terrain.sample";
    /// Parametri: [`super::AreaTerrain`]. Risponde con `Option<`[`super::TerrainArea`]`>`.
    pub const AREA: &str = "oxide.terrain.area";
    /// Parametri: [`super::TerrainScatter`]. Risponde con una lista di
    /// [`super::ScatterPoint`].
    pub const SCATTER: &str = "oxide.terrain.scatter";
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct TerrainList {
    pub terrains: Vec<TerrainInfo>,
    pub tool: ToolState,
}

/// Un terreno della scena.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TerrainInfo {
    pub entity: u64,
    pub name: String,
    /// Il file `.oxterrain`.
    pub asset: String,
    /// `None` se il file si sta caricando o non si legge.
    pub def: Option<TerrainDef>,
    pub failed: bool,
    pub unsaved: bool,
    /// Piante dipinte, per tipo.
    pub painted: std::collections::BTreeMap<String, usize>,
    /// Piante disegnate in questo momento.
    pub visible_plants: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct CreateTerrain {
    /// Dove salvarlo nel Content. Vuoto: un nome libero in `terrains/`.
    pub asset: String,
    /// Come si presenta. `None`: il terreno di partenza.
    pub def: Option<TerrainDef>,
    /// File PNG o RAW a 16 bit da cui prendere altezze e dimensioni.
    pub heightmap: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SetTerrain {
    pub asset: String,
    pub def: TerrainDef,
}

/// Una modifica del terreno, da annullare con [`methods::SEEK`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TerrainEdit {
    pub asset: String,
    /// La vita del terreno a cui appartiene: dopo una ricarica non vale più.
    pub epoch: u64,
    pub before: usize,
    pub after: usize,
    /// Nome inglese, per la storia dell'editor.
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SeekTerrain {
    pub asset: String,
    pub epoch: u64,
    pub position: usize,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    #[default]
    Raise,
    Lower,
    Smooth,
    Flatten,
    Noise,
    Ramp,
    Paint,
    Foliage,
}

impl Tool {
    pub const ALL: [Self; 8] = [Self::Raise, Self::Lower, Self::Smooth, Self::Flatten, Self::Noise, Self::Ramp, Self::Paint, Self::Foliage];

    /// Nome inglese.
    pub fn label(self) -> &'static str {
        match self {
            Self::Raise => "Raise",
            Self::Lower => "Lower",
            Self::Smooth => "Smooth",
            Self::Flatten => "Flatten",
            Self::Noise => "Noise",
            Self::Ramp => "Ramp",
            Self::Paint => "Paint Layer",
            Self::Foliage => "Paint Foliage",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ToolBrush {
    pub tool: Tool,
    /// In metri.
    pub radius: f32,
    /// 0–1.
    pub strength: f32,
    /// Parte del raggio in cui l'effetto sfuma, 0–1.
    pub falloff: f32,
    /// Layer da dipingere.
    pub layer: usize,
    /// Larghezza dei rilievi di Noise, in metri.
    pub noise_size: f32,
    /// Vegetazione da dipingere, per nome.
    pub foliage: Vec<String>,
    /// Toglie invece di mettere (layer e vegetazione).
    pub erase: bool,
}

impl Default for ToolBrush {
    fn default() -> Self {
        Self { tool: Tool::Raise, radius: 12.0, strength: 0.4, falloff: 0.6, layer: 0, noise_size: 15.0, foliage: Vec::new(), erase: false }
    }
}

/// Il pennello attivo nel viewport: `None` quando non si modella il terreno.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ToolState {
    pub brush: Option<ToolBrush>,
    /// Il mouse è sui valori del pennello nel pannello Landscape: i cerchi si
    /// vedono al centro del viewport, finché il cursore non ci torna sopra.
    #[serde(default)]
    pub preview_at_center: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StrokeTerrain {
    /// Vuoto: l'unico terreno della scena.
    #[serde(default)]
    pub asset: String,
    pub brush: ToolBrush,
    /// Points of the world (x, y) the brush goes through.
    pub points: Vec<[f32; 2]>,
    /// Secondi passati su ogni punto.
    #[serde(default = "stroke_seconds")]
    pub seconds: f32,
}

fn stroke_seconds() -> f32 {
    0.5
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImportHeightmap {
    pub asset: String,
    /// File PNG, R16 o RAW.
    pub file: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct SampleTerrain {
    /// Point of the world.
    pub x: f32,
    pub y: f32,
    /// With the height, the answer has the distance from the terrain too.
    pub z: Option<f32>,
    /// Il punto è quello di un'entità.
    pub entity: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct AreaTerrain {
    /// Centre, in the world.
    pub x: f32,
    pub y: f32,
    /// In metri.
    pub radius: f32,
}

/// Com'è fatta una zona del terreno. Quote del mondo, pendenze in gradi.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct TerrainArea {
    pub min_height: f32,
    pub max_height: f32,
    pub mean_height: f32,
    pub mean_slope: f32,
    pub max_slope: f32,
    /// Quanto copre ogni layer, 0–1.
    pub layers: std::collections::BTreeMap<String, f32>,
}

/// Punti da distribuire su una zona del terreno.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TerrainScatter {
    /// Centre (x, y) in the world.
    pub center: [f32; 2],
    pub radius: f32,
    /// Distanza minima fra due punti, in metri.
    pub spacing: f32,
    pub seed: u32,
    /// Pendenza ammessa, in gradi.
    pub slope: [f32; 2],
    /// Quota ammessa, nel mondo.
    pub altitude: [f32; 2],
    /// Solo dove c'è questo layer. Vuoto: ovunque.
    pub layer: String,
    pub layer_threshold: f32,
}

impl Default for TerrainScatter {
    fn default() -> Self {
        Self {
            center: [0.0; 2],
            radius: 50.0,
            spacing: 5.0,
            seed: 0,
            slope: [0.0, 90.0],
            altitude: [-100_000.0, 100_000.0],
            layer: String::new(),
            layer_threshold: 0.5,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct ScatterPoint {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    /// In gradi.
    pub slope: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct TerrainSample {
    /// Quota nel mondo; `None` fuori dai terreni.
    pub height: Option<f32>,
    pub normal: Option<[f32; 3]>,
    /// Pendenza in gradi.
    pub slope: Option<f32>,
    /// Metri sopra il terreno (negativi: sotto), se il punto ha una quota.
    pub distance: Option<f32>,
    /// Peso dei layer, 0–1.
    pub layers: Vec<f32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_file_sits_next_to_the_definition() {
        assert_eq!(data_path("terrains/hills.oxterrain"), "terrains/hills.oxterraindata");
    }

    #[test]
    fn ron_round_trip_and_partial_files() {
        let def = TerrainDef { foliage: vec![FoliageType { mesh: "a/b.gltf".into(), ..Default::default() }], ..Default::default() };
        assert_eq!(TerrainDef::from_ron(&def.to_ron()).unwrap(), def);
        let partial = TerrainDef::from_ron("(chunks: (4, 2), layers: [(name: \"Snow\")])").unwrap();
        assert_eq!(partial.size(), [257, 129]);
        assert_eq!(partial.layers.len(), 1);
    }

    #[test]
    fn bad_values_are_fixed() {
        let def = TerrainDef::from_ron("(chunks: (0, 9000), spacing: -1.0, min_height: 10.0, max_height: 0.0, layers: [])").unwrap();
        assert_eq!(def.chunks, [1, MAX_CHUNKS]);
        assert!(def.spacing > 0.0 && def.max_height > def.min_height);
        assert_eq!(def.layers.len(), 1);
    }

    #[test]
    fn dependencies_are_unique() {
        let layer = TerrainLayer { albedo: "t/a.png".into(), normal: "t/n.png".into(), ..Default::default() };
        let def = TerrainDef { layers: vec![layer.clone(), layer], ..Default::default() };
        assert_eq!(def.dependencies(), ["t/a.png", "t/n.png"]);
    }
}
