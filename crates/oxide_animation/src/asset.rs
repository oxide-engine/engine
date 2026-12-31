//! The `.oxanim` asset: the RON of the graph, read by the `AssetServer`
//! (so hot-reloaded when the editor reimports the file).

use bevy::asset::io::Reader;
use bevy::asset::{AssetLoader, LoadContext};
use bevy::prelude::*;
use oxide_protocol::animation::AnimGraphDef;

#[derive(Asset, TypePath, Debug, Clone)]
pub struct AnimGraphAsset {
    pub text: String,
    /// The definition, or the RON read error.
    pub def: Result<AnimGraphDef, String>,
}

impl AnimGraphAsset {
    pub fn parse(text: String) -> Self {
        let def = AnimGraphDef::from_ron(&text);
        Self { text, def }
    }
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
        // An invalid file still loads: the editor shows the error and
        // the entities keep the previous good version.
        Ok(AnimGraphAsset::parse(String::from_utf8_lossy(&bytes).into_owned()))
    }

    fn extensions(&self) -> &[&str] {
        &[oxide_protocol::animation::GRAPH_EXTENSION]
    }
}
