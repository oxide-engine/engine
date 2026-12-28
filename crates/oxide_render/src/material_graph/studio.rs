//! The graph materials by themselves: no level, no Patina, no Facet.

use bevy::prelude::*;

/// What a program needs to show a graph material and nothing else, as the page of
/// `materia.oxideengine.com` does (`oxide_materia_preview`). A game has
/// [`crate::OxideRenderPlugin`], which has all of this.
pub struct MaterialStudioPlugin;

impl Plugin for MaterialStudioPlugin {
    fn build(&self, app: &mut App) {
        // Facet draws nothing here, but the materials ask for its meshes.
        app.init_asset::<crate::facet::FacetAsset>()
            .add_plugins((crate::axes::AxesPlugin, crate::ground::GroundPlugin, super::MaterialGraphPlugin));
        crate::materials::watch(app);
        // Animated materials move even if nobody plays.
        app.world_mut().resource_mut::<super::clock::MaterialClock>().realtime_when_paused = true;
        // A changed value rewrites the uniform, not the shader.
        app.world_mut().resource_mut::<super::GraphMaterials>().live_values = true;
    }
}
