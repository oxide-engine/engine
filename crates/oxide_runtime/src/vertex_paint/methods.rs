//! The brush of the vertex colours for the panel, the CLI and the agents (`oxide.paint.*`).

use bevy::prelude::*;
use bevy::remote::{BrpError, BrpResult};
use oxide_protocol::ComponentEdit;
use oxide_protocol::paint::{ClearPaint, CopyPaint, FillPaint, PaintState, PaintTool, PaintedObject, StrokePaint, methods};
use oxide_remote::editor::EditorState;
use oxide_remote::{OxideRemotePlugin, internal_error, invalid_params, parse_params};
use oxide_render::vertex_paint::PaintedVertices;
use serde_json::Value;

use super::brush::{Painting, Stroke, change, fill, same_vertices, source_of, vertices_of};
use super::{VertexPaint, meshes_of};

pub fn register(remote: OxideRemotePlugin) -> OxideRemotePlugin {
    remote
        .with_method(methods::STATE, state)
        .with_method(methods::TOOL, tool)
        .with_method(methods::STROKE, stroke)
        .with_method(methods::FILL, fill_method)
        .with_method(methods::COPY, copy)
        .with_method(methods::CLEAR, clear)
}

fn reply<T: serde::Serialize>(value: T) -> BrpResult {
    serde_json::to_value(value).map_err(|err| internal_error(err.to_string()))
}

/// During Play the colours would vanish at Stop.
fn editing(world: &World) -> Result<(), BrpError> {
    match world.get_resource::<EditorState>() {
        Some(state) if state.playing => Err(invalid_params("stop playing to paint")),
        _ => Ok(()),
    }
}

fn name_of(world: &World, entity: Entity) -> String {
    world.get::<Name>(entity).map_or_else(|| entity.to_string(), |name| name.as_str().to_owned())
}

/// The object, if it has a mesh to paint.
fn object(world: &World, bits: u64) -> Result<Entity, BrpError> {
    let entity = Entity::try_from_bits(bits).filter(|entity| world.get_entity(*entity).is_ok()).ok_or_else(|| invalid_params(format!("there is no entity {bits}")))?;
    if meshes_of(world, entity).is_empty() {
        return Err(invalid_params(format!("{} has no mesh to paint", name_of(world, entity))));
    }
    Ok(entity)
}

fn state(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let selection = world.get_resource::<EditorState>().map(|state| state.selection.to_vec()).unwrap_or_default();
    let mut objects = Vec::new();
    for entity in selection {
        let meshes = meshes_of(world, entity);
        if meshes.is_empty() {
            continue;
        }
        let mut vertices = Some(0);
        let mut painted = 0;
        for mesh in &meshes {
            let count = source_of(world, mesh.entity).map_or(Some(0), |source| Some(vertices_of(world, source, false)?.map_or(0, |vertices| vertices.len())));
            vertices = vertices.zip(count).map(|(all, count)| all + count);
            if let Some(shown) = world.get::<PaintedVertices>(mesh.entity) {
                painted += if shown.0.fill().is_some() { count.unwrap_or(0) } else { shown.0.len() };
            }
        }
        objects.push(PaintedObject { entity: entity.to_bits(), name: name_of(world, entity), meshes: meshes.len(), vertices, painted });
    }
    reply(PaintState { tool: world.resource::<Painting>().tool.clone(), objects })
}

fn tool(In(params): In<Option<Value>>, mut painting: ResMut<Painting>) -> BrpResult {
    let tool: PaintTool = parse_params(params)?;
    painting.tool = tool;
    Ok(Value::Null)
}

fn stroke(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: StrokePaint = parse_params(params)?;
    editing(world)?;
    let object = object(world, request.entity)?;
    let mut stroke = Stroke::start(world, object, true).ok_or_else(|| invalid_params("the vertices of this object cannot be painted (a skinned mesh, or not in memory)"))?;
    // Each point lasts `seconds`, in steps like those of the mouse.
    let passes = ((request.seconds.clamp(0.0, 60.0) / 0.05).ceil() as u32).max(1);
    for point in &request.points {
        for _ in 0..passes {
            // From everywhere: a program has no side it looks from.
            stroke.go(world, &request.brush, request.brush.erase, Vec3::from_array(*point), None, request.seconds.clamp(0.0, 60.0) / passes as f32);
        }
    }
    reply(stroke.finish(world, "Paint Vertex Colors").into_iter().collect::<Vec<_>>())
}

fn fill_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: FillPaint = parse_params(params)?;
    editing(world)?;
    let objects = request.entities.iter().map(|bits| object(world, *bits)).collect::<Result<Vec<_>, _>>()?;
    let edits: Vec<ComponentEdit> = objects.into_iter().filter_map(|object| fill(world, object, request.color, request.channels)).collect();
    reply(edits)
}

fn copy(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: CopyPaint = parse_params(params)?;
    editing(world)?;
    let from = object(world, request.from)?;
    let to = request.to.iter().filter(|bits| **bits != request.from).map(|bits| object(world, *bits)).collect::<Result<Vec<_>, _>>()?;
    let paint = world.get::<VertexPaint>(from).cloned().unwrap_or_default();
    if let Some(other) = to.iter().copied().find(|other| !same_vertices(world, from, *other)) {
        return Err(invalid_params(format!("{} is not the same model as {}: its vertices are in other places", name_of(world, other), name_of(world, from))));
    }
    let edits: Vec<ComponentEdit> = to.into_iter().filter_map(|entity| change(world, entity, "Copy Vertex Colors", |other| *other = paint.clone())).collect();
    reply(edits)
}

fn clear(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ClearPaint = parse_params(params)?;
    editing(world)?;
    let objects = request.entities.iter().map(|bits| object(world, *bits)).collect::<Result<Vec<_>, _>>()?;
    let edits: Vec<ComponentEdit> = objects.into_iter().filter_map(|object| change(world, object, "Remove Vertex Colors", |paint| *paint = VertexPaint::default())).collect();
    reply(edits)
}
