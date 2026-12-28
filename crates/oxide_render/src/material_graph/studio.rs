//! The graph materials by themselves: no level, no Patina, no Facet.

use crate::weather::depth_map::PrecipitationMapGpu;
use bevy::asset::embedded_asset;
use bevy::material::OpaqueRendererMethod;
use bevy::mesh::MeshVertexBufferLayoutRef;
use bevy::pbr::{MaterialPipeline, MaterialPipelineKey, MaterialPlugin};
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, RenderPipelineDescriptor, SpecializedMeshPipelineError};
use bevy::render::renderer::RenderDevice;
use bevy::render::{RenderApp, RenderStartup};
use bevy::shader::ShaderRef;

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
        // The materials bind the weather and the virtual textures even where there are none:
        // without these they wait for them, and nothing is drawn.
        crate::weather::gpu::build(app);
        crate::virtual_texture::absent(app);
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app.add_systems(RenderStartup, no_precipitation);
        }
        // Who looks waits for each shader: the checkers have a small one, and there is no
        // deferred pass, that no mesh here uses.
        embedded_asset!(app, "checkers.wesl");
        app.add_plugins(MaterialPlugin::<Checkers>::default());
        let checkers = app.world_mut().resource_mut::<Assets<Checkers>>().add(Checkers {});
        app.world_mut().resource_mut::<super::preview::MaterialPreview>().alone = Some(checkers);
        // Animated materials move even if nobody plays.
        app.world_mut().resource_mut::<super::clock::MaterialClock>().realtime_when_paused = true;
        // A changed value rewrites the uniform, not the shader.
        app.world_mut().resource_mut::<super::GraphMaterials>().live_values = true;
    }

    fn finish(&self, app: &mut App) {
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            crate::virtual_texture::absent_bindings(render_app);
        }
    }
}

/// The backdrop, without the shader of all the others.
#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
pub struct Checkers {}

impl Material for Checkers {
    fn fragment_shader() -> ShaderRef {
        "embedded://oxide_render/material_graph/checkers.wesl".into()
    }

    fn opaque_render_method(&self) -> OpaqueRendererMethod {
        OpaqueRendererMethod::Forward
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        _: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // The cameras of the engine mirror the picture: without this it is seen from behind.
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

fn no_precipitation(mut commands: Commands, device: Res<RenderDevice>) {
    commands.insert_resource(PrecipitationMapGpu::empty(&device));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(no_precipitation).initialize(&mut World::new());
    }
}
