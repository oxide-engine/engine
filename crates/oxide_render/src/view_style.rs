//! Lo stile con cui una camera mostra la scena: [`ViewStyle`].
//!
//! È un componente della camera, quindi ogni vista ha il suo: il viewport
//! dell'editor può essere in Wireframe mentre l'anteprima dei materiali resta
//! Lit. Basta metterlo su una `Camera3d` (con `OxideRenderPlugin` nel gioco):
//!
//! ```ignore
//! commands.entity(camera).insert(ViewStyle::Unlit);
//! ```
//!
//! - **Unlit**: il colore base più l'emissione, letti dal G-buffer, al posto
//!   della luce. Gli oggetti trasparenti non stanno nel G-buffer e restano illuminati.
//! - **Wireframe**: i triangoli di tutto, Facet compreso, su una scena scura.
//!   I fili delle mesh normali li disegna il `WireframePlugin` di Bevy: chi
//!   vuole questo stile lo aggiunge al gioco (lo fa già l'editor).

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::core_3d::{main_opaque_pass_3d, main_transparent_pass_3d};
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::FullscreenShader;
use bevy::pbr::wireframe::{Wireframe3d, WireframeConfig, WireframePlugin};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::render_phase::{BinnedRenderPhase, ViewBinnedRenderPhases};
use bevy::render::render_resource::binding_types::{texture_2d, texture_depth_2d, uniform_buffer};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, ViewQuery};
use bevy::render::view::{ExtractedView, RetainedViewEntity, ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};

/// Come una camera 3D mostra la scena. Senza il componente vale [`ViewStyle::Lit`].
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq, ExtractComponent)]
#[reflect(Component, Default, Clone, PartialEq)]
#[extract_app(RenderApp)]
pub enum ViewStyle {
    /// L'immagine finale.
    #[default]
    Lit,
    /// Solo i colori dei materiali, senza luce.
    Unlit,
    /// I bordi dei triangoli.
    Wireframe,
}

pub struct ViewStylePlugin;

impl Plugin for ViewStylePlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "view_style.wesl");
        app.register_type::<ViewStyle>()
            .add_plugins(ExtractComponentPlugin::<ViewStyle>::default())
            .add_systems(PostUpdate, wires_on_demand.run_if(resource_exists::<WireframeConfig>));
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<StylePipelines>()
            .init_resource::<HiddenWires>()
            .add_systems(RenderStartup, init_layout)
            .add_systems(
                Core3d,
                // Prima dei trasparenti: griglia e gizmo dell'editor sono lì, e restano in vista.
                (unlit_pass, wireframe_base_pass)
                    .after(main_opaque_pass_3d)
                    .before(main_transparent_pass_3d)
                    .in_set(Core3dSystems::MainPass),
            );
    }

    fn finish(&self, app: &mut App) {
        // Il `WireframePlugin` lo aggiunge chi lo vuole, anche dopo questo plugin.
        if !app.is_plugin_added::<WireframePlugin>() {
            return;
        }
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app.add_systems(
            Render,
            (
                hide_wires.after(RenderSystems::PrepareBindGroups).before(RenderSystems::Render),
                restore_wires.in_set(RenderSystems::Cleanup),
            )
                .run_if(resource_exists::<ViewBinnedRenderPhases<Wireframe3d>>),
        );
    }
}

/// Bevy prepara i fili di tutte le mesh solo se una camera accesa li vuole.
fn wires_on_demand(cameras: Query<(&Camera, &ViewStyle)>, mut config: ResMut<WireframeConfig>) {
    let wanted = cameras.iter().any(|(camera, style)| camera.is_active && *style == ViewStyle::Wireframe);
    if config.global != wanted {
        config.global = wanted;
    }
}

/// I fili delle viste che non li vogliono, messi da parte per la durata del disegno.
#[derive(Resource, Default)]
struct HiddenWires(Vec<(RetainedViewEntity, BinnedRenderPhase<Wireframe3d>)>);

/// Bevy disegna i fili su tutte le camere 3D. Le fasi si tolgono solo per il
/// disegno: Bevy le aggiorna un pezzo per volta, e buttarle via lo confonderebbe.
fn hide_wires(
    views: Query<(&ExtractedView, Option<&ViewStyle>)>,
    mut phases: ResMut<ViewBinnedRenderPhases<Wireframe3d>>,
    mut hidden: ResMut<HiddenWires>,
) {
    for (view, style) in &views {
        if style != Some(&ViewStyle::Wireframe)
            && let Some(phase) = phases.remove(&view.retained_view_entity)
        {
            hidden.0.push((view.retained_view_entity, phase));
        }
    }
}

fn restore_wires(mut phases: ResMut<ViewBinnedRenderPhases<Wireframe3d>>, mut hidden: ResMut<HiddenWires>) {
    for (view, phase) in hidden.0.drain(..) {
        phases.insert(view, phase);
    }
}

#[derive(Resource)]
pub(crate) struct StyleLayout {
    layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

#[derive(Resource, Default)]
pub(crate) struct StylePipelines(HashMap<(TextureFormat, &'static str), CachedRenderPipelineId>);

fn init_layout(mut commands: Commands, fullscreen: Res<FullscreenShader>, asset_server: Res<AssetServer>) {
    commands.insert_resource(StyleLayout {
        layout: BindGroupLayoutDescriptor::new(
            "view_style",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (uniform_buffer::<ViewUniform>(true), texture_2d(TextureSampleType::Uint), texture_depth_2d()),
            ),
        ),
        shader: load_embedded_asset!(asset_server.as_ref(), "view_style.wesl"),
        fullscreen: fullscreen.clone(),
    });
}

type StyledView = (
    &'static ViewTarget,
    &'static ViewPrepassTextures,
    &'static ViewUniformOffset,
    &'static ViewStyle,
);

/// Unlit: il colore dei materiali al posto della luce, prima dei trasparenti.
fn unlit_pass(
    view: ViewQuery<StyledView>,
    layout: Option<Res<StyleLayout>>,
    pipelines: ResMut<StylePipelines>,
    cache: Res<PipelineCache>,
    uniforms: Res<ViewUniforms>,
    mut ctx: RenderContext,
) {
    let view = view.into_inner();
    if *view.3 == ViewStyle::Unlit {
        draw(view, "unlit", layout, pipelines, &cache, &uniforms, &mut ctx);
    }
}

/// Wireframe: tutta la scena diventa una sagoma scura, su cui spiccano i fili
/// (quelli di Facet e poi quelli di Bevy, subito dopo).
pub(crate) fn wireframe_base_pass(
    view: ViewQuery<StyledView>,
    layout: Option<Res<StyleLayout>>,
    pipelines: ResMut<StylePipelines>,
    cache: Res<PipelineCache>,
    uniforms: Res<ViewUniforms>,
    mut ctx: RenderContext,
) {
    let view = view.into_inner();
    if *view.3 == ViewStyle::Wireframe {
        draw(view, "wireframe_base", layout, pipelines, &cache, &uniforms, &mut ctx);
    }
}

fn draw(
    (target, prepass, view_offset, _): (&ViewTarget, &ViewPrepassTextures, &ViewUniformOffset, &ViewStyle),
    entry: &'static str,
    layout: Option<Res<StyleLayout>>,
    mut pipelines: ResMut<StylePipelines>,
    cache: &PipelineCache,
    uniforms: &ViewUniforms,
    ctx: &mut RenderContext,
) {
    let Some(layout) = layout else { return };
    let format = target.main_texture_format();
    let id = *pipelines.0.entry((format, entry)).or_insert_with(|| {
        cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("view_style".into()),
            layout: vec![layout.layout.clone()],
            vertex: layout.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: layout.shader.clone(),
                entry_point: Some(entry.into()),
                targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        })
    });
    let (Some(pipeline), Some(view_binding), Some(depth), Some(gbuffer)) =
        (cache.get_render_pipeline(id), uniforms.uniforms.binding(), prepass.depth_only_view(), prepass.deferred_view())
    else {
        return;
    };
    let bind_group = ctx.render_device().create_bind_group(
        "view_style",
        &cache.get_bind_group_layout(&layout.layout),
        &BindGroupEntries::sequential((view_binding, gbuffer, depth)),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("view_style"),
        color_attachments: &[Some(target.get_color_attachment())],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &bind_group, &[view_offset.offset]);
    pass.draw(0..3, 0..1);
}
