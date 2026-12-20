//! The Shader Complexity view (`optimization.shader_complexity`), as Unreal's
//! Optimization Viewmodes: every pixel coloured by the estimated cost of the
//! shaders that draw it, green (cheap) to red to white (very expensive), with
//! the costs of translucent layers added up, so overdraw shows.
//!
//! The cost of each material comes from [`crate::shader_cost`] (an estimate
//! counted on the compiled shader); [`MaterialCosts`] keeps it for every
//! material asset of the types that have an estimate ([`ShaderComplexityAppExt`]).
//!
//! How the view is drawn, while it is the active visualizer:
//!
//! 1. **Materials** (render world only): in the extracted material instances,
//!    each mesh's material is replaced by a [`ComplexityMaterial`] that writes its
//!    cost (a fraction of [`COST_SCALE`]) into the red channel of the view, opaque
//!    or additive (opaque surfaces also write into green how much they face
//!    the camera, a shading that keeps shapes readable); the originals come back when the view is left. Nothing
//!    changes in the main world, so the level is saved as it is. Facet draws
//!    its meshes with the cost of their material (`FacetDebugView::ShaderComplexity`).
//! 2. **Sky**: the atmosphere is not drawn (it would also tint the geometry)
//!    and what is left of the sky is cleared before the translucent pass.
//! 3. **Copy**: after the translucent pass the costs are copied aside, before
//!    particles, splats and post-processing touch the image.
//! 4. **Colours**: after tonemapping the costs become the colours of the scale
//!    ([`crate::shader_cost::cost_color`]); the legend is drawn by the game UI.
//!
//! Particles, splats and the editor grid are not measured. Material types
//! without an estimate get the cost of a plain lit material, except those that
//! opt out ([`ShaderComplexityAppExt::skip_shader_complexity`]: decals,
//! projectors), which stay as they are.

use std::any::TypeId;

use bevy::asset::{UntypedAssetId, embedded_asset, load_embedded_asset};
use bevy::camera::visibility::RenderLayers;
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::{CORE_3D_DEPTH_FORMAT, main_opaque_pass_3d, main_transparent_pass_3d};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::upscaling::upscaling;
use bevy::mesh::MeshVertexBufferLayoutRef;
use bevy::pbr::{
    MaterialExtractionSystems, MaterialPipeline, MaterialPipelineKey, MaterialPlugin, MeshExtractionSystems,
    RenderMaterialInstances, late_sweep_material_instances,
};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::texture_2d;
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::sync_world::MainEntity;
use bevy::render::texture::{CachedTexture, TextureCache};
use bevy::render::view::{Msaa, ViewDepthStencilTexture, ViewTarget};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::material::OpaqueRendererMethod;
use bevy::shader::ShaderRef;
use oxide_protocol::visualization::{MaterialCostRow, MaterialCoverage, ShaderComplexityReport, Visualization};

use crate::facet::{FacetInstances, FacetMesh3d};
use crate::material_graph::{GraphMaterial, GraphMaterialAsset};
use crate::settings::RenderInternal;
use crate::shader_cost::{COST_SCALE, Coverage, Parallax, ShaderCost, StandardFeatures, TEXTURE_SAMPLE_WEIGHT, cost_color};
use crate::visualize::{ActiveVisualization, VisualizationRegistry, VisualizeLabel, spawn_labels};

/// The group of the view in the Visualize menu, and the owner of its labels.
const GROUP: &str = "Optimization";

/// Path of the shader of [`ComplexityMaterial`].
const MATERIAL_SHADER: &str = "embedded://oxide_render/shader_complexity/complexity_material.wesl";

/// The cost of a material and how it covers what is behind it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialCost {
    pub cost: ShaderCost,
    pub coverage: Coverage,
    /// The faces it draws, as its pipeline culls them.
    pub cull_mode: Option<Face>,
    /// `standard`, `graph` or the name its type registered.
    pub kind: &'static str,
}

/// The estimated cost of a `StandardMaterial`, from the features it uses.
pub fn standard_material_cost(material: &StandardMaterial) -> (ShaderCost, Coverage) {
    let coverage = coverage_of(material.alpha_mode);
    let parallax = material.depth_map.as_ref().map(|_| match material.parallax_mapping_method {
        bevy::pbr::ParallaxMappingMethod::Occlusion => Parallax::Occlusion { layers: material.max_parallax_layer_count },
        bevy::pbr::ParallaxMappingMethod::Relief { max_steps } => {
            Parallax::Relief { layers: material.max_parallax_layer_count, steps: max_steps as f32 }
        }
    });
    let features = StandardFeatures {
        unlit: material.unlit,
        coverage,
        base_color_texture: material.base_color_texture.is_some(),
        metallic_roughness_texture: material.metallic_roughness_texture.is_some(),
        normal_map: material.normal_map_texture.is_some(),
        emissive_texture: material.emissive_texture.is_some(),
        occlusion_texture: material.occlusion_texture.is_some(),
        clearcoat: (material.clearcoat > 0.0).then_some(0),
        anisotropy: (material.anisotropy_strength > 0.0).then_some(false),
        specular_transmission: material.specular_transmission > 0.0,
        diffuse_transmission: material.diffuse_transmission > 0.0,
        extra_textures: 0,
        parallax,
    };
    (crate::shader_cost::standard_cost(&features), coverage)
}

/// The estimated cost of a graph material: measured on its shader when it was
/// compiled, or that of its base material while it is not.
pub fn graph_material_cost(material: &GraphMaterialAsset) -> (ShaderCost, Coverage) {
    let coverage = coverage_of(material.base.alpha_mode);
    match material.extension.cost {
        Some(cost) => (cost, coverage),
        None => (standard_material_cost(&material.base).0, coverage),
    }
}

fn coverage_of(mode: AlphaMode) -> Coverage {
    match mode {
        AlphaMode::Opaque => Coverage::Opaque,
        AlphaMode::Mask(_) => Coverage::Masked,
        _ => Coverage::Translucent,
    }
}

fn cull_of(material: &StandardMaterial) -> Option<Face> {
    if material.double_sided { None } else { material.cull_mode }
}

/// The estimated costs of the material assets (main world), by asset.
#[derive(Resource, Default)]
pub struct MaterialCosts {
    costs: HashMap<UntypedAssetId, MaterialCost>,
}

impl MaterialCosts {
    pub fn get(&self, id: impl Into<UntypedAssetId>) -> Option<&MaterialCost> {
        self.costs.get(&id.into())
    }
}

/// Material types the view leaves as they are.
#[derive(Resource, Default, Clone)]
struct SkippedTypes(HashSet<TypeId>);

/// Lists, for the report, the meshes of each material type that has an estimate.
#[derive(Resource, Default)]
struct ReportSources(Vec<fn(&mut World, &mut Vec<MeshUse>)>);

/// A mesh and its material, for the report.
struct MeshUse {
    entity: Entity,
    material: UntypedAssetId,
    /// Facet instances drawn by the entity (1 for a mesh).
    count: usize,
    facet: bool,
    /// The Content file of a graph material.
    graph_path: Option<String>,
}

/// Registers the material types the Shader Complexity view knows.
pub trait ShaderComplexityAppExt {
    /// `M` has an estimated cost: the view draws its meshes with it and the
    /// report lists them. `kind` names the type in the report.
    fn shader_complexity_cost<M: Material>(&mut self, kind: &'static str, cost: fn(&M) -> (ShaderCost, Coverage, Option<Face>)) -> &mut Self;
    /// The view leaves the meshes of `M` as they are (decals, light volumes).
    fn skip_shader_complexity<M: Material>(&mut self) -> &mut Self;
}

impl ShaderComplexityAppExt for App {
    fn shader_complexity_cost<M: Material>(&mut self, kind: &'static str, cost: fn(&M) -> (ShaderCost, Coverage, Option<Face>)) -> &mut Self {
        self.init_resource::<MaterialCosts>();
        self.insert_resource(CostKind::<M> { kind, cost, _marker: std::marker::PhantomData });
        self.init_resource::<ReportSources>();
        self.world_mut().resource_mut::<ReportSources>().0.push(meshes_of::<M>);
        self.add_systems(PostUpdate, collect_costs::<M>.run_if(resource_exists::<Messages<AssetEvent<M>>>))
    }

    fn skip_shader_complexity<M: Material>(&mut self) -> &mut Self {
        self.init_resource::<SkippedTypes>();
        self.world_mut().resource_mut::<SkippedTypes>().0.insert(TypeId::of::<M>());
        self
    }
}

/// The cost function and the kind of a material type, as registered.
#[derive(Resource)]
struct CostKind<M: Material> {
    kind: &'static str,
    cost: fn(&M) -> (ShaderCost, Coverage, Option<Face>),
    _marker: std::marker::PhantomData<M>,
}

/// Keeps [`MaterialCosts`] up to date with the assets of `M`.
fn collect_costs<M: Material>(
    mut events: MessageReader<AssetEvent<M>>,
    assets: Res<Assets<M>>,
    registered: Res<CostKind<M>>,
    mut costs: ResMut<MaterialCosts>,
) {
    for event in events.read() {
        match *event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } | AssetEvent::LoadedWithDependencies { id } => {
                if let Some(material) = assets.get(id) {
                    let (cost, coverage, cull_mode) = (registered.cost)(material);
                    costs.costs.insert(id.untyped(), MaterialCost { cost, coverage, cull_mode, kind: registered.kind });
                }
            }
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                costs.costs.remove(&id.untyped());
            }
        }
    }
}

/// The meshes of `M` for the report: those in view, and Facet's.
fn meshes_of<M: Material>(world: &mut World, out: &mut Vec<MeshUse>) {
    let mut query = world.query_filtered::<(
        Entity,
        &MeshMaterial3d<M>,
        Option<&ViewVisibility>,
        Option<&InheritedVisibility>,
        Has<FacetMesh3d>,
        Option<&GraphMaterial>,
    ), Without<RenderInternal>>();
    for (entity, material, view, inherited, facet, graph) in query.iter(world) {
        // Facet culls its meshes itself: they count when they are visible at all.
        let visible = if facet { inherited.is_none_or(|v| v.get()) } else { view.is_some_and(|v| v.get()) };
        if visible {
            out.push(MeshUse {
                entity,
                material: material.id().untyped(),
                count: 1,
                facet,
                graph_path: graph.map(|g| g.material.clone()),
            });
        }
    }
}

/// A [`MeshUse`] for each set of Facet instances (`FacetInstances`, foliage).
fn facet_instances(world: &mut World, out: &mut Vec<MeshUse>) {
    let mut query = world.query::<(Entity, &FacetInstances, Option<&InheritedVisibility>)>();
    for (entity, instances, inherited) in query.iter(world) {
        if inherited.is_none_or(|v| v.get()) && !instances.instances.is_empty() {
            let material = instances
                .graph_material
                .as_ref()
                .map(|g| g.id().untyped())
                .unwrap_or_else(|| instances.material.id().untyped());
            out.push(MeshUse {
                entity,
                material,
                count: instances.instances.len(),
                facet: true,
                graph_path: None,
            });
        }
    }
}

/// The material the view draws a mesh with: its cost in red, opaque or added
/// to what is behind (translucent).
#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
#[bind_group_data(ComplexityKey)]
pub struct ComplexityMaterial {
    /// x: the cost as a fraction of the scale; y: 1 for opaque meshes (they
    /// write the shading of their shape in green).
    #[uniform(0)]
    pub value: Vec4,
    pub translucent: bool,
    pub cull_mode: Option<Face>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ComplexityKey {
    cull_mode: Option<Face>,
}

impl From<&ComplexityMaterial> for ComplexityKey {
    fn from(material: &ComplexityMaterial) -> Self {
        Self { cull_mode: material.cull_mode }
    }
}

impl Material for ComplexityMaterial {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path(MATERIAL_SHADER.into())
    }

    fn alpha_mode(&self) -> AlphaMode {
        // Premultiplied with alpha 0: the cost is added to what is behind.
        if self.translucent { AlphaMode::Add } else { AlphaMode::Opaque }
    }

    fn opaque_render_method(&self) -> OpaqueRendererMethod {
        // Straight into the view's colour, not into the G-buffer.
        OpaqueRendererMethod::Forward
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.primitive.cull_mode = crate::axes::cull_mode_for(key.mesh_key, key.bind_group_data.cull_mode);
        Ok(())
    }
}

/// The [`ComplexityMaterial`]s of the view (main world), while it is active:
/// one per cost, coverage and culling, shared by the materials that have them.
#[derive(Resource, Default)]
struct ComplexityMaterials {
    active: bool,
    by_key: HashMap<(u32, bool, Option<Face>), Handle<ComplexityMaterial>>,
    /// Material asset → the complexity material that replaces it.
    replacements: HashMap<UntypedAssetId, UntypedAssetId>,
    /// For the material types without an estimate.
    fallback: Option<UntypedAssetId>,
}

impl ComplexityMaterials {
    fn material(&mut self, assets: &mut Assets<ComplexityMaterial>, cost: &MaterialCost) -> UntypedAssetId {
        let fraction = cost.cost.normalized();
        let translucent = cost.coverage == Coverage::Translucent;
        // Steps of 1/1024 of the scale: materials that cost the same share a pipeline batch.
        let key = ((fraction * 1024.0).round() as u32, translucent, cost.cull_mode);
        self.by_key
            .entry(key)
            .or_insert_with(|| {
                assets.add(ComplexityMaterial {
                    value: Vec4::new(key.0 as f32 / 1024.0, if translucent { 0.0 } else { 1.0 }, 0.0, 1.0),
                    translucent,
                    cull_mode: cost.cull_mode,
                })
            })
            .id()
            .untyped()
    }
}

/// Builds the complexity materials when the view is chosen and frees them when
/// it is left. Switching touches every `Mesh3d`, so Bevy extracts the meshes
/// again with their new (or old) material.
fn update_complexity_materials(
    active: Res<ActiveVisualization>,
    costs: Res<MaterialCosts>,
    mut state: ResMut<ComplexityMaterials>,
    mut assets: ResMut<Assets<ComplexityMaterial>>,
    mut meshes: Query<&mut Mesh3d>,
) {
    let on = active.0 == Some(Visualization::ShaderComplexity);
    if on != state.active {
        state.active = on;
        for mut mesh in &mut meshes {
            mesh.set_changed();
        }
        if !on {
            *state = ComplexityMaterials::default();
            return;
        }
    }
    if !on || !(costs.is_changed() || state.fallback.is_none()) {
        return;
    }
    // New costs (materials loaded or edited): the meshes are extracted again,
    // with the replacement of their material's new cost.
    if state.fallback.is_some() {
        for mut mesh in &mut meshes {
            mesh.set_changed();
        }
    }
    let state = state.as_mut();
    let plain = MaterialCost {
        cost: standard_material_cost(&StandardMaterial::default()).0,
        coverage: Coverage::Opaque,
        cull_mode: Some(Face::Back),
        kind: "other",
    };
    state.fallback = Some(state.material(&mut assets, &plain));
    state.replacements.clear();
    for (id, cost) in &costs.costs {
        let replacement = state.material(&mut assets, cost);
        state.replacements.insert(*id, replacement);
    }
}

/// The original materials of the meshes drawn with a complexity material (render world).
#[derive(Resource, Default)]
struct ReplacedMaterials(HashMap<MainEntity, UntypedAssetId>);

/// Replaces the extracted materials of the meshes while the view is active,
/// and puts the originals back when it is left. Only in the render world:
/// the level keeps its materials. Meshes outside the scene layer (previews,
/// thumbnails) keep theirs.
fn replace_materials(
    active: Extract<Res<ActiveVisualization>>,
    state: Extract<Res<ComplexityMaterials>>,
    skipped: Extract<Option<Res<SkippedTypes>>>,
    layered: Extract<Query<(Entity, &RenderLayers), With<Mesh3d>>>,
    mut instances: ResMut<RenderMaterialInstances>,
    mut replaced: ResMut<ReplacedMaterials>,
) {
    let complexity = TypeId::of::<ComplexityMaterial>();
    let on = active.0 == Some(Visualization::ShaderComplexity) && state.active;
    if !on {
        for (entity, original) in replaced.0.drain() {
            if let Some(instance) = instances.instances.get_mut(&entity)
                && instance.asset_id.type_id() == complexity
            {
                instance.asset_id = original;
            }
        }
        return;
    }
    let Some(fallback) = state.fallback else { return };
    let outside: HashSet<MainEntity> =
        layered.iter().filter(|(_, layers)| !layers.intersects(&RenderLayers::default())).map(|(entity, _)| entity.into()).collect();
    let skipped = skipped.as_deref().map(|s| &s.0);
    for (entity, instance) in instances.instances.iter_mut() {
        let current = instance.asset_id.type_id();
        if current == complexity {
            if outside.contains(entity) {
                if let Some(original) = replaced.0.remove(entity) {
                    instance.asset_id = original;
                }
            } else if let Some(original) = replaced.0.get(entity) {
                // The cost of the original may have arrived or changed since.
                instance.asset_id = state.replacements.get(original).copied().unwrap_or(fallback);
            }
            continue;
        }
        if outside.contains(entity) || skipped.is_some_and(|s| s.contains(&current)) {
            continue;
        }
        let replacement = state.replacements.get(&instance.asset_id).copied().unwrap_or(fallback);
        replaced.0.insert(*entity, instance.asset_id);
        instance.asset_id = replacement;
    }
    replaced.0.retain(|entity, _| instances.instances.contains_key(entity));
}

/// The copy of the costs, right after the translucent pass: what draws after
/// it in the main pass (particles, splats) is ordered after this set, so it
/// does not end up in the costs.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CostCopy;

pub struct ShaderComplexityPlugin;

impl Plugin for ShaderComplexityPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "complexity_material.wesl");
        embedded_asset!(app, "shader_complexity.wesl");
        app.add_plugins(MaterialPlugin::<ComplexityMaterial>::default())
            .init_resource::<MaterialCosts>()
            .init_resource::<ComplexityMaterials>()
            .init_resource::<ReportSources>()
            .shader_complexity_cost::<StandardMaterial>("standard", |m| {
                let (cost, coverage) = standard_material_cost(m);
                (cost, coverage, cull_of(m))
            })
            .shader_complexity_cost::<GraphMaterialAsset>("graph", |m| {
                let (cost, coverage) = graph_material_cost(m);
                (cost, coverage, cull_of(&m.base))
            })
            .skip_shader_complexity::<ComplexityMaterial>()
            .add_systems(Startup, keep_shader_loaded)
            .add_systems(PostUpdate, (update_complexity_materials.after(collect_costs::<StandardMaterial>).after(collect_costs::<GraphMaterialAsset>), update_legend));
        app.world_mut().resource_mut::<ReportSources>().0.push(facet_instances);
        app.init_resource::<VisualizationRegistry>();
        app.world_mut().resource_mut::<VisualizationRegistry>().register(
            Visualization::ShaderComplexity,
            GROUP,
            "Shader Complexity",
            "Each pixel coloured by the estimated cost of the shaders that draw it, green to red to white; translucent layers add up",
        );

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<ReplacedMaterials>()
            .add_systems(
                ExtractSchedule,
                replace_materials.after(MaterialExtractionSystems).before(late_sweep_material_instances).before(MeshExtractionSystems),
            )
            .add_systems(RenderStartup, init_pipelines)
            .add_systems(
                Render,
                (
                    prepare_views.in_set(RenderSystems::PrepareResources),
                    hide_atmosphere.in_set(RenderSystems::PrepareBindGroups),
                ),
            )
            .add_systems(
                Core3d,
                (
                    clear_sky.after(main_opaque_pass_3d).before(main_transparent_pass_3d).in_set(Core3dSystems::MainPass),
                    copy_costs.after(main_transparent_pass_3d).in_set(CostCopy).in_set(Core3dSystems::MainPass),
                    // Before the UI pass: the legend stays above the colours.
                    show_costs.after(Core3dSystems::PostProcess).before(bevy::ui_render::ui_pass).before(upscaling),
                ),
            );
    }
}

/// Keeps the material shader loaded: it is asked for by path.
fn keep_shader_loaded(mut commands: Commands, server: Res<AssetServer>) {
    let handle: Handle<Shader> = server.load(MATERIAL_SHADER);
    commands.insert_resource(MaterialShader(handle));
}

#[derive(Resource)]
#[allow(dead_code)]
struct MaterialShader(Handle<Shader>);

// ---------------------------------------------------------------------------
// The legend.

/// The title and the legend of the view (game UI, over the colours).
fn update_legend(
    mut commands: Commands,
    active: Res<ActiveVisualization>,
    labels: Query<(Entity, &VisualizeLabel)>,
    mut shown: Local<bool>,
) {
    let on = active.0 == Some(Visualization::ShaderComplexity);
    if *shown == on {
        return;
    }
    *shown = on;
    let title = on.then(|| format!("{GROUP} / Shader Complexity (estimated)"));
    spawn_labels(&mut commands, GROUP, &labels, title, &[], None);
    if on {
        spawn_legend(&mut commands);
    }
}

/// Where the scale ends: beyond the white of [`COST_SCALE`].
const LEGEND_END: f32 = 1.5;

fn spawn_legend(commands: &mut Commands) {
    let text = |value: String, size: f32| {
        (Text::new(value), TextFont { font_size: FontSize::Px(size), ..default() }, TextColor(Color::WHITE))
    };
    commands
        .spawn((
            VisualizeLabel(GROUP),
            Name::new("Shader Complexity Legend"),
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
        ))
        .with_children(|legend| {
            legend.spawn(text("Cost per pixel: instructions + texture samples x 8".to_owned(), 12.0));
            legend
                .spawn(Node { flex_direction: FlexDirection::Row, height: Val::Px(12.0), width: Val::Px(300.0), ..default() })
                .with_children(|bar| {
                    const STEPS: usize = 60;
                    for step in 0..STEPS {
                        let [r, g, b] = cost_color((step as f32 + 0.5) / STEPS as f32 * LEGEND_END);
                        bar.spawn((Node { flex_grow: 1.0, height: Val::Percent(100.0), ..default() }, BackgroundColor(Color::linear_rgb(r, g, b))));
                    }
                });
            legend
                .spawn(Node { flex_direction: FlexDirection::Row, justify_content: JustifyContent::SpaceBetween, width: Val::Px(300.0), ..default() })
                .with_children(|marks| {
                    for fraction in [0.0, 0.5, 1.0, LEGEND_END] {
                        let value = (fraction * COST_SCALE).round();
                        let label = if fraction >= LEGEND_END { format!("{value}+") } else { format!("{value}") };
                        marks.spawn(text(label, 11.0));
                    }
                });
            legend.spawn(text("Translucent layers add up. An estimate, to compare materials.".to_owned(), 11.0));
        });
}

// ---------------------------------------------------------------------------
// The report for the editor and agents.

/// The materials of the meshes in view, the most expensive first
/// (`oxide.view.shader_complexity`). `exclude` leaves out some entities (the
/// editor's own).
pub fn report(world: &mut World, limit: Option<usize>, exclude: impl Fn(&World, Entity) -> bool) -> ShaderComplexityReport {
    let sources = world.get_resource::<ReportSources>().map(|s| s.0.clone()).unwrap_or_default();
    let mut uses = Vec::new();
    for source in sources {
        source(world, &mut uses);
    }
    uses.retain(|usage| !exclude(world, usage.entity));
    let server = world.get_resource::<AssetServer>().cloned();
    let costs = world.resource::<MaterialCosts>();
    let mut rows: Vec<(UntypedAssetId, MaterialCostRow)> = Vec::new();
    let plain = standard_material_cost(&StandardMaterial::default()).0;
    for usage in &uses {
        let index = match rows.iter().position(|(id, _)| *id == usage.material) {
            Some(index) => index,
            None => {
                let known = costs.get(usage.material).copied();
                let cost = known.map_or(plain, |c| c.cost);
                let asset_path = server.as_ref().and_then(|s| s.get_path(usage.material)).map(|p| p.to_string());
                let path = usage.graph_path.clone().or(asset_path).unwrap_or_default();
                let name = material_name(&path, known.map_or("other", |c| c.kind));
                rows.push((
                    usage.material,
                    MaterialCostRow {
                        path,
                        name,
                        kind: known.map_or("other", |c| c.kind).to_owned(),
                        cost: cost.total().round(),
                        instructions: cost.instructions.round(),
                        texture_samples: cost.texture_samples.round(),
                        fraction: cost.normalized(),
                        coverage: match known.map_or(Coverage::Opaque, |c| c.coverage) {
                            Coverage::Opaque => MaterialCoverage::Opaque,
                            Coverage::Masked => MaterialCoverage::Masked,
                            Coverage::Translucent => MaterialCoverage::Translucent,
                        },
                        meshes: 0,
                        facet: false,
                        entities: Vec::new(),
                    },
                ));
                rows.len() - 1
            }
        };
        let row = &mut rows[index].1;
        row.meshes += usage.count;
        row.facet |= usage.facet;
        if row.entities.len() < 8 {
            row.entities.push(usage.entity.to_bits());
        }
    }
    let mut materials: Vec<MaterialCostRow> = rows.into_iter().map(|(_, row)| row).collect();
    materials.sort_by(|a, b| b.cost.total_cmp(&a.cost).then_with(|| b.meshes.cmp(&a.meshes)));
    if let Some(limit) = limit {
        materials.truncate(limit);
    }
    ShaderComplexityReport { scale: COST_SCALE, texture_sample_weight: TEXTURE_SAMPLE_WEIGHT, materials }
}

/// A readable name: the file of a graph, the label of a glTF material, the kind.
fn material_name(path: &str, kind: &str) -> String {
    if let Some((_, label)) = path.rsplit_once('#') {
        return label.to_owned();
    }
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match file.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_owned(),
        _ if !file.is_empty() => file.to_owned(),
        _ => match kind {
            "standard" => "StandardMaterial (made by code)".to_owned(),
            other => format!("{other} material"),
        },
    }
}

// ---------------------------------------------------------------------------
// Render world: the passes.

#[derive(Resource)]
struct ComplexityPipelines {
    layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

/// The costs of a view, copied aside after the translucent pass.
#[derive(Component)]
pub(crate) struct ComplexityTexture(CachedTexture);

/// The pipelines of a view (they depend on its format and samples).
#[derive(Component)]
struct ComplexityViewPipelines {
    clear_sky: CachedRenderPipelineId,
    copy: CachedRenderPipelineId,
    show: CachedRenderPipelineId,
}

/// Red: the cost; green: the shading of the opaque surface.
const COST_FORMAT: TextureFormat = TextureFormat::Rg16Float;

fn init_pipelines(mut commands: Commands, fullscreen: Res<FullscreenShader>, server: Res<AssetServer>) {
    commands.insert_resource(ComplexityPipelines {
        layout: BindGroupLayoutDescriptor::new(
            "shader_complexity",
            &BindGroupLayoutEntries::single(ShaderStages::FRAGMENT, texture_2d(TextureSampleType::Float { filterable: false })),
        ),
        shader: load_embedded_asset!(server.as_ref(), "shader_complexity.wesl"),
        fullscreen: fullscreen.clone(),
    });
}

/// Whether a view shows the costs.
fn shows_costs(active: &ActiveVisualization, internal: bool) -> bool {
    active.0 == Some(Visualization::ShaderComplexity) && !internal
}

#[allow(clippy::type_complexity)]
fn prepare_views(
    mut commands: Commands,
    active: Res<ActiveVisualization>,
    pipelines: Option<Res<ComplexityPipelines>>,
    cache: Res<PipelineCache>,
    mut textures: ResMut<TextureCache>,
    device: Res<RenderDevice>,
    views: Query<(Entity, &ViewTarget, &Msaa, Has<RenderInternal>), With<Camera3d>>,
    mut known: Local<HashMap<(TextureFormat, u32), (CachedRenderPipelineId, CachedRenderPipelineId, CachedRenderPipelineId)>>,
) {
    let Some(pipelines) = pipelines else { return };
    for (entity, target, msaa, internal) in &views {
        if !shows_costs(&active, internal) {
            commands.entity(entity).remove::<(ComplexityTexture, ComplexityViewPipelines)>();
            continue;
        }
        let format = target.main_texture_format();
        let samples = msaa.samples();
        let (clear_sky, copy, show) = *known.entry((format, samples)).or_insert_with(|| {
            let fragment = |entry: &'static str, format: TextureFormat| FragmentState {
                shader: pipelines.shader.clone(),
                entry_point: Some(entry.into()),
                targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            };
            let clear_sky = cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("shader_complexity_clear_sky".into()),
                vertex: pipelines.fullscreen.to_vertex_state(),
                fragment: Some(fragment("clear_sky", format)),
                // The full-screen triangle is at depth 0, the far plane: only
                // the pixels without geometry pass.
                depth_stencil: Some(DepthStencilState {
                    format: CORE_3D_DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::GreaterEqual),
                    stencil: StencilState::default(),
                    bias: DepthBiasState::default(),
                }),
                multisample: MultisampleState { count: samples, ..default() },
                ..default()
            });
            let copy = cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("shader_complexity_copy".into()),
                layout: vec![pipelines.layout.clone()],
                vertex: pipelines.fullscreen.to_vertex_state(),
                fragment: Some(fragment("copy", COST_FORMAT)),
                ..default()
            });
            let show = cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("shader_complexity_show".into()),
                layout: vec![pipelines.layout.clone()],
                vertex: pipelines.fullscreen.to_vertex_state(),
                fragment: Some(fragment("show", format)),
                ..default()
            });
            (clear_sky, copy, show)
        });
        let size = target.main_texture().size();
        let texture = textures.get(
            &device,
            TextureDescriptor {
                label: Some("shader_complexity_costs"),
                size: Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: COST_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
        );
        commands.entity(entity).insert((ComplexityTexture(texture), ComplexityViewPipelines { clear_sky, copy, show }));
    }
}

/// The atmosphere would draw the sky and tint the geometry with its aerial
/// perspective: without its offset component Bevy skips it for the view.
fn hide_atmosphere(
    mut commands: Commands,
    active: Res<ActiveVisualization>,
    views: Query<(Entity, Has<RenderInternal>), With<bevy::pbr::resources::AtmosphereTransformsOffset>>,
) {
    for (entity, internal) in &views {
        if shows_costs(&active, internal) {
            commands.entity(entity).remove::<bevy::pbr::resources::AtmosphereTransformsOffset>();
        }
    }
}

/// The pixels without geometry (the skybox, the clear colour) become 0 before
/// the translucent pass adds its costs.
fn clear_sky(
    view: ViewQuery<(&ViewTarget, &ViewDepthStencilTexture, &ComplexityViewPipelines)>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, depth, pipelines) = view.into_inner();
    let Some(pipeline) = cache.get_render_pipeline(pipelines.clear_sky) else { return };
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("shader_complexity_clear_sky"),
        color_attachments: &[Some(target.get_color_attachment())],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.draw(0..3, 0..1);
}

/// The costs, written in red by the materials, copied aside.
fn copy_costs(
    view: ViewQuery<(&ViewTarget, &ComplexityTexture, &ComplexityViewPipelines)>,
    layout: Option<Res<ComplexityPipelines>>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, costs, pipelines) = view.into_inner();
    let (Some(layout), Some(pipeline)) = (layout, cache.get_render_pipeline(pipelines.copy)) else { return };
    let bind_group = ctx.render_device().create_bind_group(
        "shader_complexity_copy",
        &cache.get_bind_group_layout(&layout.layout),
        &BindGroupEntries::single(target.main_texture_view()),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("shader_complexity_copy"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: &costs.0.default_view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations { load: LoadOp::Clear(LinearRgba::NONE.into()), store: StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.draw(0..3, 0..1);
}

/// The costs as the colours of the scale, in place of the image.
fn show_costs(
    view: ViewQuery<(&ViewTarget, &ComplexityTexture, &ComplexityViewPipelines)>,
    layout: Option<Res<ComplexityPipelines>>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, costs, pipelines) = view.into_inner();
    let (Some(layout), Some(pipeline)) = (layout, cache.get_render_pipeline(pipelines.show)) else { return };
    let bind_group = ctx.render_device().create_bind_group(
        "shader_complexity_show",
        &cache.get_bind_group_layout(&layout.layout),
        &BindGroupEntries::single(&costs.0.default_view),
    );
    let post_process = target.post_process_write();
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("shader_complexity_show"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: post_process.destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations::default(),
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(update_complexity_materials).initialize(&mut World::new());
        IntoSystem::into_system(update_legend).initialize(&mut World::new());
        IntoSystem::into_system(collect_costs::<StandardMaterial>).initialize(&mut World::new());
        // An extract system reads the main world through `MainWorld`.
        let mut render_world = World::new();
        render_world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(replace_materials).initialize(&mut render_world);
        IntoSystem::into_system(prepare_views).initialize(&mut World::new());
        IntoSystem::into_system(hide_atmosphere).initialize(&mut World::new());
        IntoSystem::into_system(clear_sky).initialize(&mut World::new());
        IntoSystem::into_system(copy_costs).initialize(&mut World::new());
        IntoSystem::into_system(show_costs).initialize(&mut World::new());
    }

    #[test]
    fn standard_materials_cost_more_with_features() {
        let plain = standard_material_cost(&StandardMaterial::default());
        let glass = standard_material_cost(&StandardMaterial {
            alpha_mode: AlphaMode::Blend,
            specular_transmission: 0.9,
            ..default()
        });
        assert_eq!(plain.1, Coverage::Opaque);
        assert_eq!(glass.1, Coverage::Translucent);
        assert!(glass.0.total() > plain.0.total());
    }

    #[test]
    fn names_of_materials() {
        assert_eq!(material_name("materials/chrome.oxmat", "graph"), "chrome");
        assert_eq!(material_name("models/rock.glb#Material0", "standard"), "Material0");
        assert_eq!(material_name("", "standard"), "StandardMaterial (made by code)");
    }
}
