//! Graph materials (`oxide_render::material_graph`) for the editor: compile
//! state, live graphs, preview and assignment, over BRP.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::remote::{BrpError, BrpResult};
use oxide_protocol::material::{self as protocol, DiagnosticRow, FrameData, MaterialState, PreviewReply};
use oxide_remote::{EditorOnly, OxideRemotePlugin, invalid_params, parse_params};
use oxide_render::material_graph::core::codegen::Severity;
use oxide_render::material_graph::core::{MaterialGraph, MaterialInstance, PinRef};
use oxide_render::material_graph::preview::{MAX_THUMBNAILS, MaterialPreview, PREVIEW_PREFIX, PreviewCamera, PreviewFrame, PreviewMesh, PreviewRequest};
use oxide_render::material_graph::{self, GraphMaterial, GraphMaterials, LiveGraph};
use serde_json::Value;

pub fn register(remote: OxideRemotePlugin) -> OxideRemotePlugin {
    remote
        .with_method(protocol::methods::STATUS, status_method)
        .with_method(protocol::methods::SET_LIVE, set_live_method)
        .with_method(protocol::methods::PREVIEW, preview_method)
        .with_method(protocol::methods::ASSIGN, assign_method)
        .with_method(protocol::methods::SLOTS, slots_method)
}

pub fn build(app: &mut App) {
    app.init_resource::<PreviewSessions>();
    app.register_type::<ModelMaterials>().add_systems(PostUpdate, apply_model_materials);
    // Inside the editor, value changes must not recompile the shaders.
    // Animated materials keep moving there while the level is paused outside Play.
    app.add_systems(Startup, |mut materials: ResMut<GraphMaterials>, mut clock: ResMut<material_graph::clock::MaterialClock>| {
        let in_editor = oxide_protocol::LaunchArgs::from_env().parent_hwnd.is_some();
        materials.live_values = in_editor;
        clock.realtime_when_paused = in_editor;
    });
}

/// What each preview session has already sent: the same graph is not
/// recompiled on every request.
#[derive(Resource, Default)]
struct PreviewSessions {
    signatures: HashMap<String, u64>,
}

fn status_of(state: &GraphMaterials, path: &str) -> protocol::MaterialStatus {
    let live = state.is_live(path);
    let Some(status) = state.status(path) else {
        return protocol::MaterialStatus { live, ..Default::default() };
    };
    protocol::MaterialStatus {
        state: match status.state {
            material_graph::MaterialState::Pending => MaterialState::Pending,
            material_graph::MaterialState::Ready => MaterialState::Ready,
            material_graph::MaterialState::Failed => MaterialState::Failed,
        },
        error: status.error.clone(),
        diagnostics: status
            .diagnostics
            .iter()
            .map(|d| DiagnosticRow { node: d.node.map(|n| n.0), pin: d.pin.clone(), error: d.severity == Severity::Error, message: d.message.clone() })
            .collect(),
        shader: status.shader_hash.map(|hash| format!("{hash:016x}")),
        parameters: status.parameters,
        textures: status.textures,
        uses_world_position_offset: status.uses_wpo,
        users: Vec::new(),
        live,
        cost: status.cost.map(|cost| protocol::ShaderCost {
            total: cost.total(),
            instructions: cost.instructions,
            texture_samples: cost.texture_samples,
            fraction: cost.normalized(),
        }),
    }
}

/// `oxide.material.status`: how the material is doing and who uses it.
fn status_method(
    In(params): In<Option<Value>>,
    state: Res<GraphMaterials>,
    users: Query<(Entity, &GraphMaterial), Without<EditorOnly>>,
) -> BrpResult {
    let request: protocol::StatusParams = parse_params(params)?;
    let wanted = request.path.trim().replace('\\', "/");
    let mut status = status_of(&state, &wanted);
    status.users = users
        .iter()
        .filter(|(_, material)| material.material.trim().replace('\\', "/").trim_start_matches('/') == wanted.trim_start_matches('/'))
        .map(|(entity, _)| entity.to_bits())
        .collect();
    status.users.sort_unstable();
    serde_json::to_value(status).map_err(BrpError::internal)
}

/// `oxide.material.set_live`: the editor's graph (or instance) in place of the file.
fn set_live_method(In(params): In<Option<Value>>, mut state: ResMut<GraphMaterials>) -> BrpResult {
    let request: protocol::SetLive = parse_params(params)?;
    match (&request.graph, &request.instance) {
        (Some(text), _) => {
            let graph = MaterialGraph::from_ron(text).map_err(|e| invalid_params(e.to_string()))?;
            state.set_live(&request.path, Some(LiveGraph { graph, previews: Vec::new() }));
        }
        (None, Some(text)) => {
            let instance = MaterialInstance::from_ron(text).map_err(|e| invalid_params(e.to_string()))?;
            state.set_live_instance(&request.path, Some(instance));
        }
        (None, None) => {
            state.set_live(&request.path, None);
            state.set_live_instance(&request.path, None);
        }
    }
    Ok(Value::Null)
}

fn fnv(parts: &[&str]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for part in parts {
        for byte in part.as_bytes().iter().chain(&[0u8]) {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn frame_data(frame: &PreviewFrame) -> FrameData {
    FrameData { width: frame.width, height: frame.height, serial: frame.serial, data: protocol::base64::encode(&frame.data) }
}

/// `oxide.material.preview`: updates what the preview shows and replies
/// with the latest images.
fn preview_method(
    In(params): In<Option<Value>>,
    mut state: ResMut<GraphMaterials>,
    mut preview: ResMut<MaterialPreview>,
    mut sessions: ResMut<PreviewSessions>,
    mut cameras: Query<&mut GlobalTransform, With<PreviewCamera>>,
    subjects: Query<&Mesh3d>,
    meshes: Res<Assets<Mesh>>,
) -> BrpResult {
    let request: protocol::PreviewParams = parse_params(params)?;
    let session: String = request.session.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    let graph_key = format!("{PREVIEW_PREFIX}{session}.oxmat");
    let instance_key = format!("{PREVIEW_PREFIX}{session}.oxmatinst");
    let nodes_key = format!("{PREVIEW_PREFIX}{session}.nodes.oxmat");
    let nodes: Vec<&protocol::PreviewNode> = request.nodes.iter().take(MAX_THUMBNAILS).collect();

    // Graphs change only when what the editor sends changes.
    let node_text: String = nodes.iter().map(|n| format!("{}:{};", n.node, n.pin)).collect();
    let signature = fnv(&[request.graph.as_deref().unwrap_or(""), request.instance.as_deref().unwrap_or(""), &node_text]);
    // A preview left without requests was torn down: its graphs are gone.
    let lost = (request.graph.is_some() && !state.is_live(&graph_key)) || (request.instance.is_some() && !state.is_live(&instance_key));
    if sessions.signatures.get(&session) != Some(&signature) || lost {
        sessions.signatures.insert(session.clone(), signature);
        match &request.graph {
            Some(text) => {
                let graph = MaterialGraph::from_ron(text).map_err(|e| invalid_params(e.to_string()))?;
                let previews: Vec<PinRef> = nodes.iter().map(|node| PinRef::new(material_graph::core::NodeId(node.node), &node.pin)).collect();
                state.set_live(&nodes_key, (!previews.is_empty()).then(|| LiveGraph { graph: graph.clone(), previews }));
                state.set_live(&graph_key, Some(LiveGraph { graph, previews: Vec::new() }));
            }
            None => {
                state.set_live(&nodes_key, None);
                state.set_live(&graph_key, None);
            }
        }
        match &request.instance {
            Some(text) => {
                let instance = MaterialInstance::from_ron(text).map_err(|e| invalid_params(e.to_string()))?;
                state.set_live_instance(&instance_key, Some(instance));
            }
            None => state.set_live_instance(&instance_key, None),
        }
    }

    let material = if request.instance.is_some() {
        instance_key
    } else if request.graph.is_some() {
        graph_key
    } else {
        request.material.clone().unwrap_or_default()
    };
    state.set_preview_unlit(request.unlit);
    preview.request(PreviewRequest {
        unlit: request.unlit,
        material: material.clone(),
        mesh: PreviewMesh::from_name(&request.mesh),
        size: request.size,
        yaw: request.yaw,
        pitch: request.pitch,
        distance: request.distance,
        thumbnails: nodes_key,
        thumbnail_count: if request.graph.is_some() { nodes.len() } else { 0 },
        thumbnail_size: request.thumbnail_size,
    });

    if let Some((camera, pose)) = preview.camera()
        && let Ok(mut current) = cameras.get_mut(camera)
    {
        *current = pose;
    }

    let reply = PreviewReply {
        status: status_of(&state, &material),
        frame: preview.frame.as_ref().filter(|f| f.serial != request.have_frame).map(frame_data),
        thumbnails: preview
            .thumbnails
            .as_ref()
            .filter(|f| !request.skip_thumbnails && f.serial != request.have_thumbnails)
            .map(frame_data),
        thumbnail_columns: preview.thumbnail_columns,
        frame_serial: preview.frame.as_ref().map_or(0, |f| f.serial),
        thumbnails_serial: preview.thumbnails.as_ref().map_or(0, |f| f.serial),
        triangles: preview
            .subject()
            .and_then(|subject| subjects.get(subject).ok())
            .and_then(|mesh| meshes.get(mesh)?.indices())
            .map(|indices| (indices.len() / 3) as u64),
    };
    serde_json::to_value(reply).map_err(BrpError::internal)
}

/// `oxide.material.assign`: the graph material of an entity with a mesh,
/// normal or Facet.
fn assign_method(
    In(params): In<Option<Value>>,
    mut commands: Commands,
    entities: Query<(Has<Mesh3d>, Has<oxide_render::facet::FacetMesh3d>, Option<&GraphMaterial>)>,
) -> BrpResult {
    let request: protocol::Assign = parse_params(params)?;
    let entity = Entity::try_from_bits(request.entity).ok_or_else(|| invalid_params("invalid entity"))?;
    let (mesh, facet, current) = entities.get(entity).map_err(|_| invalid_params("the entity does not exist"))?;
    let has_mesh = mesh || facet;
    let material = request.material.trim().replace('\\', "/");
    if material.is_empty() {
        commands.entity(entity).remove::<GraphMaterial>();
        return Ok(Value::Null);
    }
    if !has_mesh {
        return Err(invalid_params("the entity has no mesh (Mesh3d)"));
    }
    // Parameters changed for the entity stay, if the component is already there.
    let mut component = current.cloned().unwrap_or_default();
    component.material = material;
    commands.entity(entity).insert(component);
    Ok(Value::Null)
}

/// The materials chosen for a model placed in the level, by the name of the
/// glTF material each one replaces. It sits on the instance and is saved with
/// the level: the meshes of the glTF are not, the game creates them again.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct ModelMaterials {
    pub slots: Vec<MaterialSlot>,
}

#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub struct MaterialSlot {
    /// The name of the glTF material.
    pub slot: String,
    /// `.oxmat` or `.oxmatinst` in the Content.
    pub material: String,
}

impl ModelMaterials {
    pub fn get(&self, slot: &str) -> Option<&str> {
        self.slots.iter().find(|s| s.slot == slot).map(|s| s.material.as_str()).filter(|m| !m.is_empty())
    }
}

/// On the meshes that took their material from a slot.
#[derive(Component)]
struct FromSlot;

type PartMaterial<'a> = (Option<&'a bevy::gltf::GltfMaterialName>, Option<&'a MeshMaterial3d<StandardMaterial>>, Option<&'a material_graph::OriginalMaterial>);

/// The slot of a mesh of a glTF: the name of its material, or its label
/// (`Material0`) when it has none.
fn slot_name((name, standard, original): PartMaterial) -> String {
    if let Some(name) = name {
        return name.0.clone();
    }
    let handle = original.map(|o| &o.0).or(standard.map(|s| &s.0));
    handle.and_then(|h| h.path()).and_then(|p| p.label().map(str::to_owned)).unwrap_or_else(|| "Default".to_owned())
}

#[allow(clippy::type_complexity)]
fn apply_model_materials(
    mut commands: Commands,
    models: Query<Ref<ModelMaterials>>,
    added: Query<&oxide_remote::AssetPart, Added<oxide_remote::AssetPart>>,
    mut removed: RemovedComponents<ModelMaterials>,
    parts: Query<
        (Entity, &oxide_remote::AssetPart, PartMaterial, Option<&GraphMaterial>, Has<FromSlot>, Option<&bevy::gltf::GltfMaterialExtras>),
        Or<(With<Mesh3d>, With<oxide_render::facet::FacetMesh3d>)>,
    >,
) {
    let mut dirty: Vec<Entity> = added.iter().map(|part| part.instance).collect();
    dirty.extend(removed.read());
    if dirty.is_empty() && !models.iter().any(|m| m.is_changed()) {
        return;
    }
    for (entity, part, material, graph, from_slot, extras) in &parts {
        let model = models.get(part.instance).ok();
        if !dirty.contains(&part.instance) && !model.as_ref().is_some_and(|m| m.is_changed()) {
            continue;
        }
        // The slot's choice, else the graph the import made for the glTF material
        // (Blender's displacement, `oxide_import::displacement`).
        let imported = extras.and_then(|extras| imported_graph(&extras.value));
        match model.as_ref().and_then(|m| m.get(&slot_name(material))).or(imported.as_deref()) {
            Some(chosen) => {
                if graph.is_none_or(|g| g.material != chosen) {
                    commands.entity(entity).insert((GraphMaterial::new(chosen), FromSlot));
                }
            }
            None if from_slot => {
                commands.entity(entity).remove::<(GraphMaterial, FromSlot)>();
            }
            None => {}
        }
    }
}

/// The material graph the import made for a glTF material: `oxide_material`
/// in its extras.
fn imported_graph(extras: &str) -> Option<String> {
    let extras: Value = serde_json::from_str(extras).ok()?;
    extras.get("oxide_material")?.as_str().filter(|path| !path.is_empty()).map(str::to_owned)
}

/// The material the glTF gave a mesh, before any slot replaced it.
fn imported_material((_, standard, original): PartMaterial, materials: &Assets<StandardMaterial>) -> Option<protocol::ImportedMaterial> {
    let handle = original.map(|o| &o.0).or(standard.map(|s| &s.0))?;
    let material = materials.get(handle)?;
    Some(protocol::ImportedMaterial {
        base_color: material.base_color.to_srgba().to_f32_array(),
        textured: material.base_color_texture.is_some(),
    })
}

/// `oxide.material.slots`: the material slots of an asset instance.
fn slots_method(
    In(params): In<Option<Value>>,
    models: Query<&ModelMaterials>,
    parts: Query<(Entity, &oxide_remote::AssetPart, PartMaterial), Or<(With<Mesh3d>, With<oxide_render::facet::FacetMesh3d>)>>,
    materials: Res<Assets<StandardMaterial>>,
    windows: Option<Res<crate::actors::window::ActorWindows>>,
) -> BrpResult {
    let request: protocol::SlotsParams = parse_params(params)?;
    let entity = Entity::try_from_bits(request.entity).ok_or_else(|| invalid_params("invalid entity"))?;
    // The model of an object of an actor's window is on what the window shows.
    let entity = windows.and_then(|windows| windows.copy_of(entity)).unwrap_or(entity);
    let model = models.get(entity).ok();
    let mut reply = protocol::Slots::default();
    for (part, owner, material) in &parts {
        if owner.instance != entity {
            continue;
        }
        let name = slot_name(material);
        if request.part == Some(part.to_bits()) {
            reply.part_slot = Some(name.clone());
        }
        match reply.slots.iter_mut().find(|slot| slot.name == name) {
            Some(slot) => slot.meshes += 1,
            None => reply.slots.push(protocol::Slot {
                material: model.and_then(|m| m.get(&name)).unwrap_or_default().to_owned(),
                imported: imported_material(material, &materials),
                name,
                meshes: 1,
            }),
        }
    }
    reply.slots.sort_by(|a, b| a.name.cmp(&b.name));
    serde_json::to_value(reply).map_err(BrpError::internal)
}

#[cfg(test)]
mod slot_tests {
    use super::*;

    #[test]
    fn the_slot_systems_have_no_access_conflicts() {
        IntoSystem::into_system(apply_model_materials).initialize(&mut World::new());
        IntoSystem::into_system(slots_method).initialize(&mut World::new());
    }

    #[test]
    fn the_imported_graph_comes_from_the_material_extras() {
        assert_eq!(super::imported_graph(r#"{"oxide_material": "models/wall.gltf.1.oxmat", "x": 1}"#).as_deref(), Some("models/wall.gltf.1.oxmat"));
        assert_eq!(super::imported_graph(r#"{"x": 1}"#), None);
        assert_eq!(super::imported_graph("not json"), None);
    }

    #[test]
    fn an_empty_slot_has_no_material() {
        let model = ModelMaterials { slots: vec![MaterialSlot { slot: "Bark".into(), material: "materials/bark.oxmat".into() }, MaterialSlot { slot: "Leaf".into(), material: String::new() }] };
        assert_eq!(model.get("Bark"), Some("materials/bark.oxmat"));
        assert_eq!(model.get("Leaf"), None);
        assert_eq!(model.get("Other"), None);
    }
}
