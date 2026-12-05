//! I materiali a grafo (`oxide_render::material_graph`) per l'editor: stato
//! di compilazione, grafi dal vivo, anteprima e assegnazione, via BRP.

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
}

pub fn build(app: &mut App) {
    app.init_resource::<PreviewSessions>();
    // Dentro l'editor le modifiche ai valori non devono ricompilare gli shader.
    app.add_systems(Startup, |mut materials: ResMut<GraphMaterials>| {
        materials.live_values = oxide_protocol::LaunchArgs::from_env().parent_hwnd.is_some();
    });
}

/// Che cosa ogni sessione di anteprima ha già mandato: lo stesso grafo non si
/// ricompila a ogni richiesta.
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
    }
}

/// `oxide.material.status`: come sta il materiale e chi lo usa.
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

/// `oxide.material.set_live`: il grafo (o l'istanza) dell'editor al posto del file.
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

/// `oxide.material.preview`: aggiorna ciò che l'anteprima mostra e risponde
/// con le ultime immagini.
fn preview_method(
    In(params): In<Option<Value>>,
    mut state: ResMut<GraphMaterials>,
    mut preview: ResMut<MaterialPreview>,
    mut sessions: ResMut<PreviewSessions>,
    mut cameras: Query<&mut GlobalTransform, With<PreviewCamera>>,
) -> BrpResult {
    let request: protocol::PreviewParams = parse_params(params)?;
    let session: String = request.session.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    let graph_key = format!("{PREVIEW_PREFIX}{session}.oxmat");
    let instance_key = format!("{PREVIEW_PREFIX}{session}.oxmatinst");
    let nodes_key = format!("{PREVIEW_PREFIX}{session}.nodes.oxmat");
    let nodes: Vec<&protocol::PreviewNode> = request.nodes.iter().take(MAX_THUMBNAILS).collect();

    // I grafi cambiano solo quando cambia ciò che l'editor manda.
    let node_text: String = nodes.iter().map(|n| format!("{}:{};", n.node, n.pin)).collect();
    let signature = fnv(&[request.graph.as_deref().unwrap_or(""), request.instance.as_deref().unwrap_or(""), &node_text]);
    // Un'anteprima rimasta senza richieste si è smontata: i suoi grafi non ci sono più.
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
    };
    serde_json::to_value(reply).map_err(BrpError::internal)
}

/// `oxide.material.assign`: il materiale a grafo di un'entità con una mesh,
/// normale o di Facet.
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
    // I parametri cambiati per l'entità restano, se il componente c'è già.
    let mut component = current.cloned().unwrap_or_default();
    component.material = material;
    commands.entity(entity).insert(component);
    Ok(Value::Null)
}
