//! L'asset `.oxanim`: il RON della macchina a stati, letto dall'`AssetServer`
//! (quindi ricaricato a caldo quando l'editor reimporta il file).

use bevy::asset::io::Reader;
use bevy::asset::{AssetLoader, LoadContext};
use bevy::prelude::*;
use oxide_protocol::animation::AnimGraphDef;

#[derive(Asset, TypePath, Debug, Clone)]
pub struct AnimGraphAsset {
    pub text: String,
    /// La definizione, o l'errore di lettura del RON.
    pub def: Result<AnimGraphDef, String>,
}

impl AnimGraphAsset {
    pub fn parse(text: String) -> Self {
        let def = ron::from_str::<AnimGraphDef>(&text).map_err(|err| err.to_string());
        Self { text, def }
    }
}

/// Scrive una definizione come la vogliamo nei file: RON leggibile, con i nomi
/// delle strutture e delle varianti.
pub fn to_ron(def: &AnimGraphDef) -> Result<String, String> {
    let config = ron::ser::PrettyConfig::new().indentor("    ".to_owned()).struct_names(false);
    let mut text = ron::ser::to_string_pretty(def, config).map_err(|err| err.to_string())?;
    text.push('\n');
    Ok(text)
}

#[derive(Default, TypePath)]
pub struct AnimGraphLoader;

impl AssetLoader for AnimGraphLoader {
    type Asset = AnimGraphAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _settings: &(), _context: &mut LoadContext<'_>) -> Result<AnimGraphAsset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        // Un file non valido si carica lo stesso: l'errore lo mostra l'editor e
        // le entità tengono la versione buona di prima.
        Ok(AnimGraphAsset::parse(String::from_utf8_lossy(&bytes).into_owned()))
    }

    fn extensions(&self) -> &[&str] {
        &[oxide_protocol::animation::GRAPH_EXTENSION]
    }
}
