//! Decal: immagini proiettate sulle superfici, come componente di dati
//! salvato nella scena ([`Decal`]).
//!
//! Due tipi, quelli di Bevy:
//! - `Forward` (default): un quad orizzontale (piano XZ dell'entità, 1×1 m
//!   scalato dal `Transform`) che proietta lungo Y e si fonde con la
//!   profondità della scena. Si disegna dopo la luce, quindi vale anche sui
//!   pixel di Facet e con Patina. Vuole il depth prepass sulla camera (le
//!   camere deferred lo hanno).
//! - `Clustered`: un cubo 1×1×1 che proietta lungo −Z, applicato nel materiale
//!   delle mesh di Bevy (forward e deferred). Non arriva sui pixel di Facet,
//!   che scrive il G-buffer da sé.
//!
//! L'immagine è un percorso del Content: `decals/crepa.png` si carica come la
//! texture importata (`decals/crepa.ktx2`).

use bevy::light::ClusteredDecal;
use bevy::pbr::decal::{ForwardDecal, ForwardDecalMaterial, ForwardDecalMaterialExt};
use bevy::pbr::ExtendedMaterial;
use bevy::prelude::*;

#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum DecalKind {
    #[default]
    Forward,
    Clustered,
}

#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
#[require(Transform, Visibility)]
pub struct Decal {
    pub kind: DecalKind,
    /// Texture di colore (con alpha), percorso nel Content; vuota = solo colore.
    pub image: String,
    /// Moltiplica l'immagine (forward). L'alpha regola l'opacità.
    pub color: Color,
    /// Forward: distanza dal piano del decal (metri) a cui la superficie non
    /// lo prende più; sfuma linearmente fino a lì. Bevy usa 8 m di default,
    /// troppi per un decal su un muro: qui 0,5.
    pub depth_fade: f32,
}

impl Default for Decal {
    fn default() -> Self {
        Self { kind: DecalKind::Forward, image: String::new(), color: Color::WHITE, depth_fade: 0.5 }
    }
}

/// Il percorso logico di una texture del Content: le immagini LDR importate
/// diventano KTX2 con lo stesso nome.
pub fn content_texture_path(path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    let path = path.trim_start_matches('/').to_owned();
    match path.rsplit_once('.') {
        Some((stem, ext)) if matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg") => format!("{stem}.ktx2"),
        _ => path,
    }
}

pub struct DecalPlugin;

impl Plugin for DecalPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<Decal>().add_systems(PostUpdate, build_decals);
    }
}

type BevyDecal = (ForwardDecal, MeshMaterial3d<ForwardDecalMaterial<StandardMaterial>>, Mesh3d, ClusteredDecal);

/// Costruisce i componenti di Bevy dei decal nuovi o cambiati, e li toglie a
/// quelli che hanno perso il `Decal`. `built` ricorda cosa è stato costruito
/// (una mappa e non un componente: l'editor non lo mostra).
fn build_decals(
    mut commands: Commands,
    decals: Query<(Entity, &Decal)>,
    assets: Res<AssetServer>,
    mut materials: ResMut<Assets<ForwardDecalMaterial<StandardMaterial>>>,
    mut built: Local<bevy::platform::collections::HashMap<Entity, Decal>>,
) {
    let mut seen = Vec::new();
    for (entity, decal) in &decals {
        seen.push(entity);
        if built.get(&entity) == Some(decal) {
            continue;
        }
        let image: Option<Handle<Image>> =
            (!decal.image.trim().is_empty()).then(|| assets.load(content_texture_path(&decal.image)));
        let mut e = commands.entity(entity);
        e.remove::<BevyDecal>();
        match decal.kind {
            DecalKind::Forward => {
                let material = materials.add(ExtendedMaterial {
                    base: StandardMaterial {
                        base_color: decal.color,
                        base_color_texture: image,
                        alpha_mode: AlphaMode::Blend,
                        ..default()
                    },
                    extension: ForwardDecalMaterialExt { depth_fade_factor: decal.depth_fade.max(1e-3) },
                });
                e.insert((ForwardDecal, MeshMaterial3d(material)));
            }
            DecalKind::Clustered => {
                e.insert(ClusteredDecal { base_color_texture: image, ..default() });
            }
        }
        built.insert(entity, decal.clone());
    }
    let gone: Vec<Entity> = built.keys().copied().filter(|e| !seen.contains(e)).collect();
    for entity in gone {
        built.remove(&entity);
        if let Ok(mut e) = commands.get_entity(entity) {
            e.remove::<BevyDecal>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percorsi_delle_texture() {
        assert_eq!(content_texture_path("decals/crepa.png"), "decals/crepa.ktx2");
        assert_eq!(content_texture_path("\\decals\\a.JPG"), "decals/a.ktx2");
        assert_eq!(content_texture_path("probes/x.ktx2"), "probes/x.ktx2");
    }
}
