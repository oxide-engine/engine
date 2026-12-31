//! Virtual textures: pages of 128 texels kept in an atlas, only the ones that are seen, at
//! the resolution they are seen at.
//!
//! Two things use it:
//!
//! - the **runtime virtual texture** of the ground ([`crate::ground_pages`]): the GPU draws
//!   the pages from the layers of the terrain, the decals and the roads;
//! - the **streaming virtual textures** ([`stream`]): the pages are the tiles of large
//!   textures, read from the disk.
//!
//! What they share is here: the page table with its pools ([`cache`]), the requests that
//! come back from the GPU without blocking ([`requests`]) and the compression of the pages
//! drawn on the GPU ([`compress`]).

pub mod cache;
pub(crate) mod compress;
pub(crate) mod requests;
pub mod standard;
pub mod stream;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use bevy::asset::{AssetEventSystems, embedded_asset};
use bevy::pbr::{MaterialExtractionSystems, MaterialPlugin};
use bevy::prelude::*;
use bevy::render::extract_resource::ExtractResourcePlugin;
use bevy::render::render_asset::prepare_assets;
use bevy::render::renderer::{RenderDevice, RenderGraph, RenderGraphSystems};
use bevy::render::texture::GpuImage;
use bevy::render::{ExtractSchedule, Render, RenderApp, RenderSystems};
use bevy::shader::load_shader_library;
use oxide_protocol::profiler::VirtualTextureStats;
use oxide_protocol::visualization::Visualization;

use crate::visualize::{ActiveVisualization, VisualizationRegistry, VisualizeLabel, spawn_labels};

pub use cache::{BORDER, PAGE, PoolStats, SLOT};

/// The atlases of this frame, written by the render world: for the Profiler and for the
/// editor. One entry per atlas, by name.
#[derive(Resource, Clone, Default)]
pub struct VirtualTextureShared(Arc<Mutex<BTreeMap<&'static str, VirtualTextureStats>>>);

impl VirtualTextureShared {
    pub fn read(&self) -> Vec<VirtualTextureStats> {
        self.0.lock().map(|atlases| atlases.values().cloned().collect()).unwrap_or_default()
    }

    /// `None`: there is no such atlas any more.
    pub(crate) fn write(&self, name: &'static str, stats: Option<VirtualTextureStats>) {
        let Ok(mut atlases) = self.0.lock() else { return };
        match stats {
            Some(stats) => atlases.insert(name, VirtualTextureStats { name: name.to_owned(), ..stats }),
            None => atlases.remove(name),
        };
    }
}

/// The figures of a pool as the Profiler shows them.
pub(crate) fn stats_of(pool: &PoolStats, bytes: u64) -> VirtualTextureStats {
    VirtualTextureStats {
        name: String::new(),
        bytes,
        pages: pool.slots,
        resident: pool.resident,
        wanted: pool.wanted,
        missing: pool.missing,
        updated: pool.installed,
        outdated: 0,
        bias: pool.bias,
    }
}

/// The number of a view mode in the shaders (`Ground.view`, `vt_view`), 0 for the others.
pub(crate) fn view_number(view: Visualization) -> u32 {
    VIEWS.iter().zip(1..).find(|((id, ..), _)| *id == view).map_or(0, |(_, number)| number)
}

/// A module of ours without its imports and with its conditions chosen, for naga: each
/// condition is on a line of its own, before a declaration of one line.
#[cfg(test)]
pub(crate) fn plain(source: &str, in_material: bool) -> String {
    plain_for(source, in_material, false)
}

/// [`plain`], with or without what draws into the virtual shadow maps (`VIRTUAL_SHADOWS` in
/// the shaders of Facet). Those conditions also stand before a whole function, or before
/// statements in braces that close at the start of a line.
#[cfg(test)]
pub(crate) fn plain_for(source: &str, in_material: bool, virtual_shadows: bool) -> String {
    let mut out = String::new();
    let (mut skip, mut importing) = (false, false);
    // Leaving out what follows a condition on the virtual shadow maps: the next
    // declaration, or everything up to the brace that closes it.
    let (mut item, mut block) = (false, false);
    for line in source.lines() {
        importing |= line.starts_with("import ");
        let condition = |text: &str| match line.strip_suffix(text) {
            Some("@if(VIRTUAL_SHADOWS)") => Some(virtual_shadows),
            Some("@if(!VIRTUAL_SHADOWS)") => Some(!virtual_shadows),
            _ => None,
        };
        let left_out = if block {
            block = line != "}";
            true
        } else if item {
            // An attribute on a line of its own is of the same declaration.
            item = line.starts_with('@') && !line.ends_with(';') && !line.ends_with('{');
            block = line.ends_with('{');
            true
        } else if let Some(holds) = condition("") {
            item = !holds;
            true
        } else if let Some(holds) = condition(" {") {
            if holds {
                out.push('{');
            }
            block = !holds;
            true
        } else {
            false
        };
        if left_out {
            out.push('\n');
            importing &= !line.ends_with(';');
            continue;
        }
        match line.trim() {
            "@if(GROUND_IN_MATERIAL)" | "@if(VIRTUAL_TEXTURE_IN_MATERIAL)" => skip = !in_material,
            "@if(!GROUND_IN_MATERIAL)" | "@if(!VIRTUAL_TEXTURE_IN_MATERIAL)" => skip = in_material,
            // `TILES` in `facet.wesl`: what compiles with them compiles without.
            "@if(VIRTUAL_TEXTURES)" => {}
            "@if(!VIRTUAL_TEXTURES)" => skip = true,
            _ if importing => {}
            _ if std::mem::take(&mut skip) => {}
            // As `bevy_render` completes it (its `OXIDE.md`).
            "@early_depth_test()" => out.push_str("@early_depth_test(force)"),
            _ => out.push_str(&line.replace("constants::MATERIAL_BIND_GROUP", "3")),
        }
        out.push('\n');
        importing &= !line.ends_with(';');
    }
    out
}

/// The group of the view modes in the menu.
const GROUP: &str = "Virtual Texture";

/// The view modes of the virtual textures (`Ground.view` in `ground.wesl`).
const VIEWS: [(Visualization, &str, &str); 3] = [
    (Visualization::VirtualTexturePages, "Pages", "One color per page of the ground and per tile of the virtual textures, with their borders"),
    (Visualization::VirtualTextureLevels, "Levels", "One color per level: how fine the page or the tile that each pixel reads is"),
    (Visualization::VirtualTextureMissing, "Missing", "Green: as sharp as the pixel would like. Red: the page or the tile it needs is not there yet"),
];

/// What the graph materials bind and import when there are no virtual textures at all.
pub(crate) fn absent(app: &mut App) {
    load_shader_library!(app, "virtual_texture.wesl");
}

/// The resources of [`absent`], when the device is there.
pub(crate) fn absent_bindings(render_app: &mut SubApp) {
    let Some(device) = render_app.world().get_resource::<RenderDevice>().cloned() else { return };
    render_app
        .insert_resource(stream::NoVirtualTextures(stream::VirtualTextureBindings::nothing(&device)))
        .insert_resource(stream::VirtualTextureBindings::nothing(&device));
}

pub struct VirtualTexturePlugin;

impl Plugin for VirtualTexturePlugin {
    fn build(&self, app: &mut App) {
        let shared = VirtualTextureShared::default();
        load_shader_library!(app, "virtual_texture.wesl");
        embedded_asset!(app, "standard.wesl");
        app.insert_resource(shared.clone())
            .init_resource::<VisualizationRegistry>()
            .init_resource::<stream::VirtualTextures>()
            .init_resource::<stream::LoadedVirtualTextures>()
            .init_resource::<stream::VirtualInput>()
            .init_resource::<standard::VirtualTwins>()
            .add_plugins((
                ExtractResourcePlugin::<stream::VirtualInput>::default(),
                MaterialPlugin::<standard::VirtualMaterial>::default(),
            ))
            .add_systems(PreUpdate, standard::make_twins)
            .add_systems(Update, update_labels)
            .add_systems(PostUpdate, stream::collect.after(AssetEventSystems));
        oxide_cvar::CommandAppExt::add_console_command(
            app,
            "r.vt.list",
            "[count]",
            "The virtual textures that are loaded and the atlases of their tiles: how many tiles are there, how many are missing.",
            list,
        );
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app.insert_resource(shared).add_systems(ExtractSchedule, standard::draw_the_twins.after(MaterialExtractionSystems));
        }
        let mut registry = app.world_mut().resource_mut::<VisualizationRegistry>();
        for (id, label, description) in VIEWS {
            registry.register(id, GROUP, label, description);
        }
    }

    fn finish(&self, app: &mut App) {
        let generation = app.world().resource::<stream::VirtualTextures>().generation.clone();
        let source = app.world().get_resource::<crate::facet::FacetPageSource>().map(|source| source.0.clone());
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        let Some(device) = render_app.world().get_resource::<RenderDevice>().cloned() else { return };
        let streamer = stream::TileStreamer::new(source, &device, generation);
        render_app
            .insert_resource(stream::NoVirtualTextures(stream::VirtualTextureBindings::nothing(&device)))
            .insert_resource(streamer.bindings(&device))
            .insert_resource(streamer)
            .add_systems(Render, stream::stream.in_set(RenderSystems::PrepareAssets).before(prepare_assets::<GpuImage>))
            .add_systems(
                RenderGraph,
                (
                    stream::clear_requests.in_set(RenderGraphSystems::Begin),
                    stream::copy_requests.after(RenderGraphSystems::Render).before(crate::frame_commands::submit),
                ),
            );
    }
}

/// `r.vt.list`.
fn list(world: &mut World, args: &[String]) -> Result<String, String> {
    let count = match args.first() {
        Some(count) => count.parse().map_err(|_| format!("Not a number: {count}"))?,
        None => 20usize,
    };
    let mib = |bytes: u64| bytes as f64 / f64::from(1 << 20);
    let mut out = String::new();
    for atlas in world.get_resource::<VirtualTextureShared>().map(VirtualTextureShared::read).unwrap_or_default() {
        out += &format!(
            "{}: {:.1} MiB, {} of {} pages in use, {} wanted, {} missing",
            atlas.name,
            mib(atlas.bytes),
            atlas.resident,
            atlas.pages,
            atlas.wanted,
            atlas.missing
        );
        if atlas.bias > 0.0 {
            out += &format!(", {:.1} levels coarser than wanted: the memory is not enough", atlas.bias);
        }
        out.push('\n');
    }
    let mut files: Vec<_> = world.get_resource::<stream::LoadedVirtualTextures>().map(|loaded| loaded.0.values().cloned().collect()).unwrap_or_default();
    files.sort_by(|a, b| b.tiles.memory().cmp(&a.tiles.memory()).then_with(|| a.path.cmp(&b.path)));
    out += &format!("{} virtual textures, {:.0} MiB if they were whole", files.len(), mib(files.iter().map(|file| file.tiles.memory()).sum()));
    for file in files.iter().take(count) {
        let tiles = &file.tiles;
        out += &format!("\n{:7.1} MiB  {}x{}  {}", mib(tiles.memory()), tiles.width, tiles.height, file.path);
        if tiles.columns * tiles.rows > 1 {
            out += &format!(" ({} pictures)", tiles.columns * tiles.rows);
        }
    }
    Ok(out)
}

/// The name of the mode over the picture.
fn update_labels(
    mut commands: Commands,
    active: Option<Res<ActiveVisualization>>,
    labels: Query<(Entity, &VisualizeLabel)>,
    mut shown: Local<Option<Visualization>>,
) {
    let Some(active) = active else { return };
    let current = VIEWS.iter().find(|(id, ..)| active.0 == Some(*id));
    let id = current.map(|(id, ..)| *id);
    if std::mem::replace(&mut *shown, id) != id {
        let title = current.map(|(_, label, _)| format!("{GROUP} / {label}"));
        spawn_labels(&mut commands, GROUP, &labels, title, &[], None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systems_start() {
        IntoSystem::into_system(update_labels).initialize(&mut World::new());
    }

    /// The parser of WESL is stricter than the one of naga: `a << 1 | b` is an error.
    #[test]
    fn the_shaders_are_wesl() {
        for (name, source) in [
            ("virtual_texture", include_str!("virtual_texture.wesl")),
            ("standard", include_str!("standard.wesl")),
            ("compress", include_str!("compress.wesl")),
            ("ground_pages", include_str!("../ground_pages.wesl")),
            ("ground_feedback", include_str!("../ground_feedback.wesl")),
            ("ground_writers", include_str!("../ground_writers.wesl")),
            ("ground", include_str!("../ground.wesl")),
            ("facet", include_str!("../facet/shaders/facet.wesl")),
        ] {
            if let Err(error) = wgsl_parse::parse_str(source) {
                panic!("{name}: {error}");
            }
        }
    }
}
