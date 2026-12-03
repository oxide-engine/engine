//! Profiler, lato renderer: tempi GPU per passata, tempi di CPU del mondo di
//! render, memoria della GPU e contatori di Facet.
//!
//! I tempi GPU vengono dai diagnostici di render di Bevy
//! (`RenderDiagnosticsPlugin`): ogni passata che apre uno span
//! (`diagnostics.pass_span` / `time_span`) ha una timestamp query prima e
//! dopo. Bevy li registra per le sue passate (shadow, opache, trasparenti,
//! post-processing…); Facet, Patina e VFX aprono i loro. Qui si raccolgono in
//! [`GpuTimings`], nel mondo principale, che `oxide_runtime` espone via BRP
//! (`oxide.profiler.*`) all'editor.
//!
//! Il mondo di render gira un frame dietro a quello principale e su un altro
//! thread: le sue misure passano per [`RenderProfileShared`], una copia per
//! mondo dello stesso `Arc`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bevy::diagnostic::DiagnosticsStore;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::renderer::RenderDevice;
use bevy::render::texture::GpuImage;
use bevy::render::{Render, RenderApp, RenderSystems};
use oxide_protocol::profiler::{MemoryGroup, PassTiming};

/// Accende le timestamp query delle passate (una volta sola, chiunque la
/// chiami). Con `log`, anche la stampa dei diagnostici nel log una volta al
/// secondo (`--oxide-timing`).
pub fn enable_gpu_timings(app: &mut App, log: bool) {
    if !app.is_plugin_added::<bevy::render::diagnostic::RenderDiagnosticsPlugin>() {
        app.add_plugins(bevy::render::diagnostic::RenderDiagnosticsPlugin);
    }
    if log && !app.is_plugin_added::<bevy::diagnostic::LogDiagnosticsPlugin>() {
        app.add_plugins(bevy::diagnostic::LogDiagnosticsPlugin::default());
    }
}

/// Le fasi del mondo di render misurate, nell'ordine.
pub const RENDER_PHASES: [&str; 5] = ["Extract commands & views", "Queue", "Prepare", "Render graph", "Cleanup"];

/// Le misure del mondo di render, lette dal mondo principale.
#[derive(Debug, Clone, Default)]
pub struct RenderProfileData {
    /// Millisecondi di ogni fase di [`RENDER_PHASES`] nell'ultimo frame.
    pub phases: [f32; 5],
    /// Frame del mondo di render misurati (cresce a ogni frame).
    pub frames: u64,
    pub vram_allocated: Option<u64>,
    pub vram_reserved: Option<u64>,
    pub vram_groups: Vec<MemoryGroup>,
    pub textures: u32,
    pub texture_bytes: u64,
    pub facet_clusters: Option<u64>,
    pub gpu_timestamps: bool,
}

#[derive(Resource, Clone, Default)]
pub struct RenderProfileShared(pub Arc<Mutex<RenderProfileData>>);

impl RenderProfileShared {
    pub fn read(&self) -> RenderProfileData {
        self.0.lock().map(|data| data.clone()).unwrap_or_default()
    }
}

/// I tempi delle passate GPU, nel mondo principale: l'ultimo valore e la
/// media dei diagnostici di Bevy.
#[derive(Resource, Debug, Clone, Default)]
pub struct GpuTimings {
    /// Dalla più costosa (GPU, altrimenti CPU).
    pub passes: Vec<PassTiming>,
    /// Le stesse passate con il valore dell'ultimo frame (per la cattura).
    pub last: Vec<PassTiming>,
    /// Somma delle passate di primo livello (media), ms.
    pub total_ms: Option<f64>,
    /// Somma delle passate di primo livello nell'ultimo frame, ms.
    pub last_total_ms: Option<f64>,
}

/// Raccoglie tempi GPU, fasi del render, memoria e contatori. `oxide_runtime`
/// lo aggiunge quando il gioco gira nell'editor o con `--oxide-profiler`.
pub struct RenderProfilerPlugin;

impl Plugin for RenderProfilerPlugin {
    fn build(&self, app: &mut App) {
        // Senza renderer (test, server) non c'è niente da misurare.
        if app.get_sub_app(RenderApp).is_none() {
            return;
        }
        enable_gpu_timings(app, std::env::args().any(|arg| arg == "--oxide-timing"));
        let shared = RenderProfileShared::default();
        app.insert_resource(shared.clone())
            .init_resource::<GpuTimings>()
            .add_systems(Last, collect_gpu_timings);
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .insert_resource(shared)
            .init_resource::<RenderClock>()
            .add_systems(
                Render,
                (
                    mark::<0>.before(RenderSystems::ExtractCommands),
                    mark::<1>.after(RenderSystems::PrepareViews).before(RenderSystems::Queue),
                    mark::<2>.after(RenderSystems::Queue).before(RenderSystems::PhaseSort),
                    mark::<3>.after(RenderSystems::Prepare).after(RenderSystems::PhaseSort).before(RenderSystems::Render),
                    mark::<4>.after(RenderSystems::Render).before(RenderSystems::Cleanup),
                    (mark::<5>, publish).chain().after(RenderSystems::PostCleanup),
                ),
            );
    }
}

/// Gli istanti ai confini delle fasi del frame di render in corso.
#[derive(Resource, Default)]
struct RenderClock {
    marks: [Option<Instant>; 6],
    /// Ultima lettura della VRAM (il report di wgpu elenca ogni allocazione:
    /// una volta al secondo basta).
    last_memory: Option<Instant>,
}

fn mark<const I: usize>(mut clock: ResMut<RenderClock>) {
    clock.marks[I] = Some(Instant::now());
}

fn publish(
    mut clock: ResMut<RenderClock>,
    shared: Res<RenderProfileShared>,
    device: Res<RenderDevice>,
    images: Option<Res<RenderAssets<GpuImage>>>,
    facet: Option<Res<crate::facet::FacetCounters>>,
) {
    let marks = std::mem::take(&mut clock.marks);
    let mut phases = [0.0f32; 5];
    for (i, phase) in phases.iter_mut().enumerate() {
        if let (Some(start), Some(end)) = (marks[i], marks[i + 1]) {
            *phase = end.saturating_duration_since(start).as_secs_f32() * 1000.0;
        }
    }
    let read_memory = clock.last_memory.is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
    let memory = read_memory.then(|| {
        clock.last_memory = Some(Instant::now());
        let report = device.wgpu_device().generate_allocator_report();
        let (textures, texture_bytes) = images.as_deref().map(texture_memory).unwrap_or_default();
        (report, textures, texture_bytes)
    });
    let Ok(mut data) = shared.0.lock() else { return };
    data.phases = phases;
    data.frames += 1;
    data.gpu_timestamps = device.features().contains(bevy::render::render_resource::WgpuFeatures::TIMESTAMP_QUERY);
    data.facet_clusters = facet.map(|c| u64::from(c.software[0] + c.software[1] + c.hardware[0] + c.hardware[1]));
    if let Some((report, textures, texture_bytes)) = memory {
        data.textures = textures;
        data.texture_bytes = texture_bytes;
        match report {
            Some(report) => {
                data.vram_allocated = Some(report.total_allocated_bytes);
                data.vram_reserved = Some(report.total_reserved_bytes);
                data.vram_groups = group_allocations(report.allocations.iter().map(|a| (a.name.as_str(), a.size)));
            }
            None => {
                data.vram_allocated = None;
                data.vram_reserved = None;
                data.vram_groups.clear();
            }
        }
    }
}

/// Byte stimati delle immagini caricate (asset e render target di Bevy):
/// dimensioni, formato, mip e layer.
fn texture_memory(images: &RenderAssets<GpuImage>) -> (u32, u64) {
    let mut count = 0u32;
    let mut bytes = 0u64;
    for (_, image) in images.iter() {
        count += 1;
        bytes += texture_bytes(&image.texture_descriptor);
    }
    (count, bytes)
}

fn texture_bytes(descriptor: &bevy::render::render_resource::TextureDescriptor<'static>) -> u64 {
    let format = descriptor.format;
    let (block_w, block_h) = format.block_dimensions();
    let block_bytes = u64::from(format.block_copy_size(None).unwrap_or(4));
    let layers = u64::from(descriptor.size.depth_or_array_layers.max(1));
    let samples = u64::from(descriptor.sample_count.max(1));
    let mut total = 0u64;
    for mip in 0..descriptor.mip_level_count.max(1) {
        let w = (descriptor.size.width >> mip).max(1);
        let h = (descriptor.size.height >> mip).max(1);
        total += u64::from(w.div_ceil(block_w)) * u64::from(h.div_ceil(block_h)) * block_bytes;
    }
    total * layers * samples
}

/// Il gruppo di un'allocazione dalla sua etichetta: i sottosistemi di Oxide
/// danno nomi con il loro prefisso (`facet_…`, `patina_…`, `particle…`).
pub fn allocation_group(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| lower.starts_with(p));
    if starts(&["facet"]) {
        "Facet"
    } else if starts(&["patina", "surface_cache", "radiance_cache", "sdf"]) {
        "Patina"
    } else if starts(&["particle", "vfx"]) {
        "VFX"
    } else if lower.contains("mesh") || lower.contains("vertex") || lower.contains("index") || lower.contains("slab") {
        "Meshes"
    } else if lower.contains("shadow") {
        "Shadows"
    } else if lower.contains("texture") || lower.contains("image") || lower.contains("view_target") || lower.contains("prepass") {
        "Textures & targets"
    } else if lower.contains("uniform") || lower.contains("storage") || lower.contains("buffer") || lower.contains("instance") {
        "Buffers"
    } else if lower.is_empty() {
        "Unlabeled"
    } else {
        "Other"
    }
}

/// Le allocazioni sommate per gruppo, dal gruppo più grande.
pub fn group_allocations<'a>(allocations: impl Iterator<Item = (&'a str, u64)>) -> Vec<MemoryGroup> {
    let mut groups: Vec<MemoryGroup> = Vec::new();
    for (name, size) in allocations {
        let group = allocation_group(name);
        match groups.iter_mut().find(|g| g.name == group) {
            Some(existing) => {
                existing.bytes += size;
                existing.allocations += 1;
            }
            None => groups.push(MemoryGroup { name: group.to_owned(), bytes: size, allocations: 1 }),
        }
    }
    groups.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    groups
}

/// Le passate dai diagnostici: `render/<span…>/elapsed_gpu` e `elapsed_cpu`.
fn collect_gpu_timings(store: Res<DiagnosticsStore>, mut timings: ResMut<GpuTimings>) {
    let mut average: Vec<PassTiming> = Vec::new();
    let mut last: Vec<PassTiming> = Vec::new();
    for diagnostic in store.iter() {
        let path = diagnostic.path().as_str();
        let Some(rest) = path.strip_prefix("render/") else { continue };
        let (name, gpu) = if let Some(name) = rest.strip_suffix("/elapsed_gpu") {
            (name, true)
        } else if let Some(name) = rest.strip_suffix("/elapsed_cpu") {
            (name, false)
        } else {
            continue;
        };
        // Una passata che non gira più (vista chiusa, effetto spento) tiene
        // l'ultimo valore nei diagnostici: dopo un secondo senza misure si
        // toglie.
        let fresh = diagnostic.measurement().is_some_and(|m| m.time.elapsed() < Duration::from_secs(1));
        if !fresh {
            continue;
        }
        let (Some(avg), Some(value)) = (diagnostic.average(), diagnostic.value()) else { continue };
        for (list, v) in [(&mut average, avg), (&mut last, value)] {
            let entry = match list.iter_mut().position(|p| p.name == name) {
                Some(i) => &mut list[i],
                None => {
                    list.push(PassTiming { name: name.to_owned(), gpu_ms: None, cpu_ms: None });
                    list.last_mut().expect("appena aggiunta")
                }
            };
            if gpu {
                entry.gpu_ms = Some(v);
            } else {
                entry.cpu_ms = Some(v);
            }
        }
    }
    let key = |p: &PassTiming| p.gpu_ms.or(p.cpu_ms).unwrap_or(0.0);
    average.sort_by(|a, b| key(b).total_cmp(&key(a)));
    let total = |list: &[PassTiming]| {
        let top: Vec<f64> = list.iter().filter(|p| !p.name.contains('/')).filter_map(|p| p.gpu_ms).collect();
        (!top.is_empty()).then(|| top.iter().sum())
    };
    timings.total_ms = total(&average);
    timings.last_total_ms = total(&last);
    timings.passes = average;
    timings.last = last;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocations_are_grouped_by_subsystem() {
        let groups = group_allocations(
            [
                ("facet_pages", 100),
                ("patina_surface_cache_atlas", 50),
                ("facet_hzb", 20),
                ("particles_buffer", 5),
                ("", 7),
                ("mesh_allocator_slab", 30),
            ]
            .into_iter(),
        );
        assert_eq!(groups[0], MemoryGroup { name: "Facet".into(), bytes: 120, allocations: 2 });
        assert_eq!(groups[1].name, "Patina");
        assert!(groups.iter().any(|g| g.name == "VFX" && g.bytes == 5));
        assert!(groups.iter().any(|g| g.name == "Meshes" && g.bytes == 30));
        assert!(groups.iter().any(|g| g.name == "Unlabeled" && g.bytes == 7));
    }

    #[test]
    fn texture_bytes_count_mips_and_blocks() {
        use bevy::render::render_resource::{Extent3d, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages};
        let mut descriptor = TextureDescriptor {
            label: None,
            size: Extent3d { width: 4, height: 4, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        };
        assert_eq!(texture_bytes(&descriptor), 64);
        descriptor.mip_level_count = 3; // 4x4 + 2x2 + 1x1
        assert_eq!(texture_bytes(&descriptor), (16 + 4 + 1) * 4);
        descriptor.format = TextureFormat::Bc1RgbaUnorm; // blocchi 4x4 da 8 byte
        descriptor.mip_level_count = 1;
        assert_eq!(texture_bytes(&descriptor), 8);
    }
}
