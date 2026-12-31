//! What the virtual shadow map of the sun is made of, to look at: the views of the group "Virtual
//! Shadow Map" of the editor's Visualize menu, drawn over the picture by `visualize.wesl`.

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::upscaling::upscaling;
use bevy::pbr::{MeshPipelineSystems, MeshPipelineViewLayoutKey, MeshPipelineViewLayouts, MeshViewBindGroup, ViewKeyCache};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::{storage_buffer_read_only_sized, texture_2d, texture_depth_2d, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, ViewQuery};
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::{RenderApp, RenderStartup};
use bevy::shader::ShaderDefVal;
use bytemuck::{Pod, Zeroable};
use oxide_protocol::visualization::Visualization;

use super::{VirtualShadows, VirtualSunLight, clipmap, depth_to_mark};
use crate::settings::RenderInternal;
use crate::visualize::{ActiveVisualization, VisualizationRegistry, VisualizeLabel, spawn_labels};

/// The group of the views in the menu.
const GROUP: &str = "Virtual Shadow Map";

/// The views, in the order of the `VIEW_` constants of `visualize.wesl`.
const VIEWS: [(Visualization, &str, &str); 5] = [
    (Visualization::VirtualShadowMask, "Shadow Mask", "The shadow of the sun by itself: white in the light, black in the shade"),
    (Visualization::VirtualShadowLevels, "Clipmap Level", "How fine the shadow that each pixel reads is, one color per level: blue fine, red coarse"),
    (Visualization::VirtualShadowPages, "Virtual Pages", "One color per page of the shadow map, with their borders"),
    (Visualization::VirtualShadowCache, "Cached Pages", "Which pages are kept from one frame to the next, and which are being drawn"),
    (Visualization::VirtualShadowPool, "Physical Pages", "The memory of the shadow map: every page there is, with what is drawn in it"),
];

/// What the views show when the sun of the level has no virtual shadow map.
const NO_VIRTUAL_SUN: &str = "The sun of this level has no virtual shadow map: nothing to show here.\nIt takes a directional light with shadows, and the Shadows quality at Medium or higher.";

/// What is said of a page, in linear colors, in the order of the shader.
const SAYS: [([f32; 3], &str); 6] = [
    ([0.12, 0.72, 0.25], "Kept from the frames before"),
    ([1.0, 0.45, 0.04], "Drawn a moment ago"),
    ([0.10, 0.38, 1.0], "Kept, with what moves drawn over it at every frame"),
    ([0.95, 0.06, 0.12], "Not ready yet: a coarser page stands in"),
    ([0.34, 0.36, 0.42], "Kept, out of sight"),
    ([0.16, 0.03, 0.16], "The tables that say where each page is"),
];
/// Which of them the legend of each of the two views has.
const SAID_OF_CACHE: [usize; 4] = [0, 1, 2, 3];
const SAID_OF_POOL: [usize; 5] = [0, 1, 2, 4, 5];

/// The color of a level, linear: blue for the finest one, red for those of the horizon, every
/// other one darker.
fn color_of_level(level: usize) -> [f32; 3] {
    let hue = 0.68 * (1.0 - (level as f32 / LAST_HUE as f32).min(1.0));
    let dark = if level % 2 == 1 { 0.62 } else { 1.0 };
    [0.0, 2.0 / 3.0, 1.0 / 3.0].map(|turn: f32| {
        let pure = (((hue + turn).fract() * 6.0 - 3.0).abs() - 1.0).clamp(0.0, 1.0);
        (0.15 + 0.85 * pure) * dark
    })
}

/// The levels from this one on are red.
const LAST_HUE: usize = 12;

/// Which of [`VIEWS`] is active.
fn view_of(active: Option<&ActiveVisualization>) -> Option<usize> {
    let active = active?.0?;
    VIEWS.iter().position(|(id, ..)| *id == active)
}

pub(super) fn build(app: &mut App) {
    embedded_asset!(app, "visualize.wesl");
    app.init_resource::<VisualizationRegistry>().add_systems(Update, update_labels);
    let mut registry = app.world_mut().resource_mut::<VisualizationRegistry>();
    for (id, label, description) in VIEWS {
        registry.register(id, GROUP, label, description);
    }
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<LookPipelines>()
        .add_systems(RenderStartup, init_look.after(MeshPipelineSystems))
        // Before the UI pass: the labels stay above the view.
        .add_systems(Core3d, look_inside.after(Core3dSystems::PostProcess).before(bevy::ui_render::ui_pass).before(upscaling));
}

/// `Look` in `visualize.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuLook {
    view: u32,
    frame: u32,
    pool_pages: u32,
    moving_pages: u32,
    colors: [[f32; 4]; 16],
}

impl GpuLook {
    fn new(view: usize, frame: u32, pool_pages: u32, moving_pages: u32) -> Self {
        let levels = VIEWS[view].0 == Visualization::VirtualShadowLevels;
        let colors = std::array::from_fn(|index| {
            let [r, g, b] = if levels { color_of_level(index) } else { SAYS.get(index).map_or([0.0; 3], |(color, _)| *color) };
            [r, g, b, 1.0]
        });
        Self { view: view as u32, frame, pool_pages, moving_pages, colors }
    }
}

#[derive(Resource)]
struct LookShader {
    mesh_view_layouts: MeshPipelineViewLayouts,
    layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

#[derive(Resource, Default)]
struct LookPipelines(HashMap<(MeshPipelineViewLayoutKey, TextureFormat), CachedRenderPipelineId>);

fn init_look(mut commands: Commands, mesh_view_layouts: Res<MeshPipelineViewLayouts>, fullscreen: Res<FullscreenShader>, asset_server: Res<AssetServer>) {
    let layout = BindGroupLayoutDescriptor::new(
        "virtual_shadow_look",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer_sized(false, None),
                texture_depth_2d(),
                texture_2d(TextureSampleType::Float { filterable: false }),
                storage_buffer_read_only_sized(false, None),
                storage_buffer_read_only_sized(false, None),
                storage_buffer_read_only_sized(false, None),
                storage_buffer_read_only_sized(false, None),
            ),
        ),
    );
    commands.insert_resource(LookShader {
        mesh_view_layouts: mesh_view_layouts.clone(),
        layout,
        shader: load_embedded_asset!(asset_server.as_ref(), "visualize.wesl"),
        fullscreen: fullscreen.clone(),
    });
}

/// The active view, over the picture of a camera whose sun has pages, but not of those the renderer
/// has for itself: what they see is kept (a reflection probe). (The pipeline is made only then:
/// until the mode is on the functions it calls are not in Bevy's shader.)
#[allow(clippy::too_many_arguments)]
fn look_inside(
    view: ViewQuery<(Entity, &ViewTarget, &ExtractedView, &MeshViewBindGroup, &ViewPrepassTextures), Without<RenderInternal>>,
    active: Option<Res<ActiveVisualization>>,
    shadows: Res<VirtualShadows>,
    shader: Option<Res<LookShader>>,
    mut pipelines: ResMut<LookPipelines>,
    cache: Res<PipelineCache>,
    view_keys: Res<ViewKeyCache>,
    mut ctx: RenderContext,
) {
    let (entity, target, extracted, view_bind_group, prepass) = view.into_inner();
    let (Some(number), Some(shader)) = (view_of(active.as_deref()), shader) else { return };
    if shadows.active.is_none() || !shadows.viewers.contains(&entity) {
        return;
    }
    let (Some(buffers), Some(depth), Some(mesh_key)) = (&shadows.buffers, depth_to_mark(prepass), view_keys.get(&extracted.retained_view_entity)) else { return };
    let view_key = MeshPipelineViewLayoutKey::from(*mesh_key);
    let format = target.main_texture_format();
    let id = *pipelines.0.entry((view_key, format)).or_insert_with(|| {
        let mut defs: Vec<ShaderDefVal> = vec!["SHADOW_FILTER_METHOD_HARDWARE_2X2".into()];
        if view_key.contains(MeshPipelineViewLayoutKey::DEFERRED_PREPASS) {
            defs.push("DEFERRED_PREPASS".into());
        }
        cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("virtual_shadow_look".into()),
            layout: vec![shader.mesh_view_layouts.get_view_layout(view_key).main_layout.clone(), shader.layout.clone()],
            vertex: shader.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.shader.clone(),
                shader_defs: defs,
                targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        })
    });
    let Some(pipeline) = cache.get_render_pipeline(id) else { return };
    let device = ctx.render_device().clone();
    let look = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("virtual_shadow_look"),
        contents: bytemuck::bytes_of(&GpuLook::new(number, shadows.serial, buffers.pool_pages, shadows.moving_most)),
        usage: BufferUsages::UNIFORM,
    });
    let post_process = target.post_process_write();
    let bind_group = device.create_bind_group(
        "virtual_shadow_look",
        &cache.get_bind_group_layout(&shader.layout),
        &BindGroupEntries::sequential((
            look.as_entire_binding(),
            depth,
            post_process.source,
            buffers.table.as_entire_binding(),
            buffers.pool.as_entire_binding(),
            buffers.moving.as_entire_binding(),
            buffers.lists.as_entire_binding(),
        )),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("virtual_shadow_look"),
        color_attachments: &[Some(RenderPassColorAttachment { view: post_process.destination, depth_slice: None, resolve_target: None, ops: Operations::default() })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &view_bind_group.main, &view_bind_group.main_offsets);
    pass.set_bind_group(1, &bind_group, &[]);
    pass.draw(0..3, 0..1);
}

/// The name of the view and what its colors say; or, when the sun has no pages, a notice in the
/// place of a picture that would be the normal one.
fn update_labels(
    mut commands: Commands,
    active: Option<Res<ActiveVisualization>>,
    labels: Query<(Entity, &VisualizeLabel)>,
    virtual_suns: Query<(), With<VirtualSunLight>>,
    mut shown: Local<Option<(usize, bool)>>,
) {
    let current = view_of(active.as_deref()).map(|view| (view, !virtual_suns.is_empty()));
    if std::mem::replace(&mut *shown, current) == current {
        return;
    }
    let title = current.map(|(view, _)| format!("{GROUP} / {}", VIEWS[view].1));
    let notice = current.is_some_and(|(_, there)| !there).then_some(NO_VIRTUAL_SUN);
    spawn_labels(&mut commands, GROUP, &labels, title, &[], notice);
    if let Some((view, true)) = current {
        match VIEWS[view].0 {
            Visualization::VirtualShadowLevels => spawn_levels(&mut commands),
            Visualization::VirtualShadowCache => spawn_legend(&mut commands, &SAID_OF_CACHE),
            Visualization::VirtualShadowPool => spawn_legend(&mut commands, &SAID_OF_POOL),
            _ => {}
        }
    }
}

fn text(value: impl Into<String>) -> impl Bundle {
    (Text::new(value), TextFont { font_size: FontSize::Px(12.0), ..default() }, TextColor(Color::WHITE))
}

/// The box of a legend, in the corner of the view.
fn legend() -> impl Bundle {
    (
        VisualizeLabel(GROUP),
        Name::new("Virtual Shadow Map Legend"),
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(6.0),
            bottom: Val::Px(6.0),
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(3.0),
            padding: UiRect::all(Val::Px(6.0)),
            ..default()
        },
        BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.65)),
    )
}

fn swatch([r, g, b]: [f32; 3], width: f32) -> impl Bundle {
    (Node { width: Val::Px(width), height: Val::Px(12.0), ..default() }, BackgroundColor(Color::linear_rgb(r, g, b)))
}

/// A row for each of the [`SAYS`] of a view.
fn spawn_legend(commands: &mut Commands, said: &[usize]) {
    commands.spawn(legend()).with_children(|legend| {
        for (color, what) in said.iter().map(|index| SAYS[*index]) {
            legend.spawn(Node { flex_direction: FlexDirection::Row, column_gap: Val::Px(6.0), align_items: AlignItems::Center, ..default() }).with_children(|row| {
                row.spawn(swatch(color, 18.0));
                row.spawn(text(what));
            });
        }
    });
}

/// The levels side by side, with how wide a texel of some of them is.
fn spawn_levels(commands: &mut Commands) {
    const WIDTH: f32 = 26.0;
    commands.spawn(legend()).with_children(|legend| {
        legend.spawn(text("Size of a texel of the shadow; white stripes: a coarser level stands in"));
        legend.spawn(Node { flex_direction: FlexDirection::Row, ..default() }).with_children(|bar| {
            for level in 0..clipmap::LEVELS {
                bar.spawn(swatch(color_of_level(level), WIDTH));
            }
        });
        legend.spawn(Node { flex_direction: FlexDirection::Row, ..default() }).with_children(|marks| {
            for level in (0..clipmap::LEVELS).step_by(3) {
                marks.spawn(Node { width: Val::Px(WIDTH * 3.0), ..default() }).with_children(|mark| {
                    mark.spawn(text(length(clipmap::texel(level) as f32)));
                });
            }
        });
    });
}

/// A length in metres as one reads it.
fn length(metres: f32) -> String {
    match metres {
        m if m < 0.001 => format!("{:.1} mm", m * 1000.0),
        m if m < 0.01 => format!("{:.0} mm", m * 1000.0),
        m if m < 1.0 => format!("{:.0} cm", m * 100.0),
        m => format!("{m:.0} m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn the_systems_start() {
        IntoSystem::into_system(update_labels).initialize(&mut World::new());
        IntoSystem::into_system(init_look).initialize(&mut World::new());
        IntoSystem::into_system(look_inside).initialize(&mut World::new());
    }

    #[test]
    fn every_view_is_one_the_shader_knows() {
        let shader = include_str!("visualize.wesl");
        for (number, name) in ["MASK", "LEVELS", "PAGES", "CACHE", "POOL"].into_iter().enumerate() {
            assert!(shader.contains(&format!("const VIEW_{name}: u32 = {number}u;")), "{name}");
        }
        for (number, name) in ["ON_SCREEN", "JUST_DRAWN", "MOVES", "STANDS_IN", "OUT_OF_SIGHT", "TABLES"].into_iter().enumerate() {
            assert!(shader.contains(&format!("const {name}: u32 = {number}u;")), "{name}");
        }
        // What the shader reads of the pages is what the passes that write them mean.
        for constant in ["FREE", "PHYSICAL", "VALID", "WHOLE", "RESERVED", "MOVING_PLACED", "WITHOUT"] {
            let line = |text: &str| text.lines().find(|line| line.starts_with(&format!("const {constant}:"))).map(str::to_owned);
            assert_eq!(line(shader), line(include_str!("pages.wesl")), "{constant}");
        }
        assert_eq!(size_of::<GpuLook>(), 16 + 16 * 16);
        assert!(SAYS.len() <= 16 && clipmap::LEVELS <= 16);
    }

    #[test]
    fn the_levels_have_colors_that_can_be_told_apart() {
        let colors: Vec<_> = (0..=LAST_HUE).map(color_of_level).collect();
        assert!(colors[0][2] > 0.9 && colors[0][0] < 0.3, "{:?}", colors[0]);
        assert!(colors[LAST_HUE][0] > 0.9 && colors[LAST_HUE][2] < 0.3, "{:?}", colors[LAST_HUE]);
        for pair in colors.windows(2) {
            let apart: f32 = (0..3).map(|at| (pair[0][at] - pair[1][at]).abs()).sum();
            assert!(apart > 0.3, "{pair:?}");
        }
    }

    #[test]
    fn lengths_are_read_easily() {
        let texels: Vec<String> = (0..clipmap::LEVELS).step_by(3).map(|level| length(clipmap::texel(level) as f32)).collect();
        assert_eq!(texels, ["0.3 mm", "2 mm", "2 cm", "16 cm", "1 m", "10 m"]);
    }

    #[test]
    fn a_view_says_its_name_and_that_there_is_nothing_to_show() {
        let mut world = World::new();
        world.insert_resource(ActiveVisualization(Some(Visualization::VirtualShadowCache)));
        let texts = |world: &mut World| {
            world.run_system_once(update_labels).unwrap();
            world.query::<&Text>().iter(world).map(|text| text.0.clone()).collect::<Vec<_>>()
        };
        let without = texts(&mut world);
        assert!(without.iter().any(|text| text == NO_VIRTUAL_SUN) && !without.iter().any(|text| text == SAYS[0].1), "{without:?}");
        let labels: Vec<Entity> = world.query_filtered::<Entity, With<VisualizeLabel>>().iter(&world).collect();
        labels.into_iter().for_each(|label| world.entity_mut(label).despawn());
        world.spawn(VirtualSunLight);
        let with = texts(&mut world);
        assert!(with.iter().any(|text| text == "Virtual Shadow Map / Cached Pages") && with.iter().any(|text| text == SAYS[0].1), "{with:?}");
        assert!(!with.iter().any(|text| text == NO_VIRTUAL_SUN));
        // The game's font may have nothing but these.
        assert!(NO_VIRTUAL_SUN.is_ascii() && SAYS.iter().all(|(_, what)| what.is_ascii()) && VIEWS.iter().all(|(_, label, _)| label.is_ascii()));
    }

    /// With what it imports put in front of it by hand, as the lighting gets it.
    #[test]
    fn the_shader_is_valid() {
        for deferred in [true, false] {
            let mut source = String::new();
            let mut skip = false;
            let mut importing = false;
            for line in include_str!("visualize.wesl").lines() {
                if std::mem::take(&mut skip) {
                    continue;
                }
                match line.trim() {
                    "@if(DEFERRED_PREPASS)" => skip = !deferred,
                    "@if(!DEFERRED_PREPASS)" => skip = deferred,
                    trimmed => {
                        importing |= trimmed.starts_with("import ");
                        if !importing {
                            source += line;
                            source.push('\n');
                        }
                        importing &= !trimmed.ends_with(';');
                    }
                }
            }
            let source = format!(
                "struct Globals {{ frame_count: u32 }}
                struct View {{ clip_from_view: mat4x4<f32>, world_from_clip: mat4x4<f32>, viewport: vec4<f32>, world_position: vec3<f32>, mip_bias: f32 }}
                struct DirectionalLight {{ direction_to_light: vec3<f32>, soft_shadow_size: f32, shadow_depth_bias: f32 }}
                struct Lights {{ directional_lights: array<DirectionalLight, 4>, n_directional_lights: u32 }}
                struct FullscreenVertexOutput {{ @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32> }}
                @group(0) @binding(0) var directional_shadow_textures: texture_depth_2d_array;
                @group(0) @binding(1) var directional_shadow_textures_comparison_sampler: sampler_comparison;
                @group(0) @binding(2) var<uniform> globals: Globals; @group(0) @binding(3) var<uniform> view: View;
                @group(0) @binding(4) var<uniform> lights: Lights; @group(0) @binding(5) var deferred_prepass_texture: texture_2d<u32>;
                fn unpack_24bit_normal(packed: u32) -> vec2<f32> {{ return unpack2x16unorm(packed); }} fn octahedral_decode(v: vec2<f32>) -> vec3<f32> {{ return vec3(v, 0.0); }}
                const PI_2: f32 = 6.2831855; fn interleaved_gradient_noise(at: vec2<f32>, frame: u32) -> f32 {{ return at.x; }}
                fn sample_shadow_map_castano_thirteen(at: vec2<f32>, depth: f32, layer: i32) -> f32 {{ return depth; }}\n{}\n{}\n{source}",
                include_str!("../shaders/sun_shadow.wesl").replace("view_bindings::", "").replace("utils::", ""),
                super::super::IN_SHADERS.replace("view_bindings::", "").replace("utils::", "")
            );
            let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
        }
    }
}
