//! What the editor sees of the preview: the request of `oxide.material.preview` and its
//! reply. The game answers it over BRP; in the browser the page asks it directly.

use super::core::codegen::Severity;
use super::core::{self, MaterialGraph, MaterialInstance, PinRef};
use super::preview::{MAX_THUMBNAILS, MaterialPreview, PREVIEW_PREFIX, PreviewCamera, PreviewFrame, PreviewMesh, PreviewRequest};
use super::{GraphMaterials, LiveGraph};
use bevy::ecs::system::SystemParam;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use oxide_protocol::material::{self as protocol, DiagnosticRow, FrameData, MaterialState, PreviewReply};

/// What each preview session has already sent: the same graph is not
/// recompiled on every request.
#[derive(Resource, Default)]
pub(super) struct PreviewSessions {
    signatures: HashMap<String, u64>,
}

/// How a material is doing, for the editor.
pub fn status_of(state: &GraphMaterials, path: &str) -> protocol::MaterialStatus {
    let live = state.is_live(path);
    let Some(status) = state.status(path) else {
        return protocol::MaterialStatus { live, ..Default::default() };
    };
    protocol::MaterialStatus {
        state: match status.state {
            super::MaterialState::Pending => MaterialState::Pending,
            super::MaterialState::Ready => MaterialState::Ready,
            super::MaterialState::Failed => MaterialState::Failed,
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

/// All that a request touches.
#[derive(SystemParam)]
pub struct PreviewDesk<'w, 's> {
    materials: ResMut<'w, GraphMaterials>,
    preview: ResMut<'w, MaterialPreview>,
    sessions: ResMut<'w, PreviewSessions>,
    cameras: Query<'w, 's, &'static mut GlobalTransform, With<PreviewCamera>>,
    subjects: Query<'w, 's, &'static Mesh3d>,
    meshes: Res<'w, Assets<Mesh>>,
}

impl PreviewDesk<'_, '_> {
    /// Whether the studio in the window is kept as it is, without drawing it.
    pub fn still(&self) -> bool {
        self.preview.still
    }

    pub fn set_still(&mut self, still: bool) {
        self.preview.still = still;
    }

    /// Whether the material asked for last is on its mesh, and not only on its way.
    pub fn drawn(&self) -> bool {
        self.preview.material().is_some_and(|material| self.materials.is_drawn(material))
    }

    /// Updates what the preview shows and replies with the latest images.
    pub fn answer(&mut self, request: &protocol::PreviewParams) -> Result<PreviewReply, String> {
        let session: String = request.session.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
        let graph_key = format!("{PREVIEW_PREFIX}{session}.oxmat");
        let instance_key = format!("{PREVIEW_PREFIX}{session}.oxmatinst");
        let nodes_key = format!("{PREVIEW_PREFIX}{session}.nodes.oxmat");
        let nodes: Vec<&protocol::PreviewNode> = request.nodes.iter().take(MAX_THUMBNAILS).collect();

        // Graphs change only when what the editor sends changes.
        let node_text: String = nodes.iter().map(|n| format!("{}:{};", n.node, n.pin)).collect();
        let signature = fnv(&[request.graph.as_deref().unwrap_or(""), request.instance.as_deref().unwrap_or(""), &node_text]);
        // A preview left without requests was torn down: its graphs are gone.
        let lost = (request.graph.is_some() && !self.materials.is_live(&graph_key)) || (request.instance.is_some() && !self.materials.is_live(&instance_key));
        if self.sessions.signatures.get(&session) != Some(&signature) || lost {
            self.sessions.signatures.insert(session.clone(), signature);
            match &request.graph {
                Some(text) => {
                    let graph = MaterialGraph::from_ron(text).map_err(|e| e.to_string())?;
                    let previews: Vec<PinRef> = nodes.iter().map(|node| PinRef::new(core::NodeId(node.node), &node.pin)).collect();
                    self.materials.set_live(&nodes_key, (!previews.is_empty()).then(|| LiveGraph { graph: graph.clone(), previews }));
                    self.materials.set_live(&graph_key, Some(LiveGraph { graph, previews: Vec::new() }));
                }
                None => {
                    self.materials.set_live(&nodes_key, None);
                    self.materials.set_live(&graph_key, None);
                }
            }
            match &request.instance {
                Some(text) => {
                    let instance = MaterialInstance::from_ron(text).map_err(|e| e.to_string())?;
                    self.materials.set_live_instance(&instance_key, Some(instance));
                }
                None => self.materials.set_live_instance(&instance_key, None),
            }
        }

        let material = if request.instance.is_some() {
            instance_key
        } else if request.graph.is_some() {
            graph_key
        } else {
            request.material.clone().unwrap_or_default()
        };
        self.materials.set_preview_unlit(request.unlit);
        self.preview.request(PreviewRequest {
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

        if let Some((camera, pose)) = self.preview.camera()
            && let Ok(mut current) = self.cameras.get_mut(camera)
        {
            *current = pose;
        }

        let reply = PreviewReply {
            status: status_of(&self.materials, &material),
            frame: self.preview.frame.as_ref().filter(|f| f.serial != request.have_frame).map(frame_data),
            thumbnails: self
                .preview
                .thumbnails
                .as_ref()
                .filter(|f| !request.skip_thumbnails && f.serial != request.have_thumbnails)
                .map(frame_data),
            thumbnail_columns: self.preview.thumbnail_columns,
            frame_serial: self.preview.frame.as_ref().map_or(0, |f| f.serial),
            thumbnails_serial: self.preview.thumbnails.as_ref().map_or(0, |f| f.serial),
            triangles: self
                .preview
                .subject()
                .and_then(|subject| self.subjects.get(subject).ok())
                .and_then(|mesh| self.meshes.get(mesh)?.try_indices().ok())
                .map(|indices| (indices.len() / 3) as u64),
        };
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desk_has_no_access_conflicts() {
        IntoSystem::into_system(|_: PreviewDesk| {}).initialize(&mut World::new());
    }
}
