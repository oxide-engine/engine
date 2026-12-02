//! Plugin Bevy di Facet.

use bevy::prelude::*;
use bevy::render::renderer::{RenderAdapterInfo, RenderDevice};
use bevy::render::settings::WgpuFeatures;
use bevy::render::{RenderApp, RenderStartup};

/// Geometria virtualizzata. Se la GPU non ha le feature richieste Facet si
/// disattiva con un errore nel log e le mesh restano normali.
#[derive(Default)]
pub struct FacetPlugin;

impl FacetPlugin {
    /// Feature wgpu richieste: atomici a 64 bit sul visibility buffer,
    /// subgroup, immediates (push constant) e depth clip control.
    pub fn required_features() -> WgpuFeatures {
        WgpuFeatures::TEXTURE_INT64_ATOMIC
            | WgpuFeatures::TEXTURE_ATOMIC
            | WgpuFeatures::SHADER_INT64
            | WgpuFeatures::SUBGROUP
            | WgpuFeatures::DEPTH_CLIP_CONTROL
            | WgpuFeatures::IMMEDIATES
    }
}

/// Cosa offre la GPU, deciso all'avvio del renderer.
#[derive(Resource, Clone, Debug)]
pub struct FacetSupport {
    pub adapter: String,
    pub missing: WgpuFeatures,
    pub max_buffer_size: u64,
    pub max_storage_buffer_binding_size: u64,
    pub max_compute_workgroups_per_dimension: u32,
}

impl FacetSupport {
    pub fn supported(&self) -> bool {
        self.missing.is_empty()
    }
}

impl Plugin for FacetPlugin {
    fn build(&self, app: &mut App) {
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app.add_systems(RenderStartup, probe_support);
    }
}

fn probe_support(mut commands: Commands, device: Res<RenderDevice>, adapter: Res<RenderAdapterInfo>) {
    let limits = device.limits();
    let support = FacetSupport {
        adapter: format!("{} ({:?}, {})", adapter.name, adapter.backend, adapter.driver_info),
        missing: FacetPlugin::required_features().difference(device.features()),
        max_buffer_size: limits.max_buffer_size,
        max_storage_buffer_binding_size: limits.max_storage_buffer_binding_size as u64,
        max_compute_workgroups_per_dimension: limits.max_compute_workgroups_per_dimension,
    };
    if support.supported() {
        info!(
            "Facet: {} — buffer max {} MiB, binding storage max {} MiB, workgroup per dimensione {}",
            support.adapter,
            support.max_buffer_size >> 20,
            support.max_storage_buffer_binding_size >> 20,
            support.max_compute_workgroups_per_dimension
        );
    } else {
        error!("Facet disattivato su {}: mancano le feature {:?}", support.adapter, support.missing);
    }
    commands.insert_resource(support);
}
