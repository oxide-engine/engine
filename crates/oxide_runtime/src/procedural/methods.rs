//! What the editor asks about the procedural content.

use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_protocol::actors::Replaced;
use oxide_protocol::editing::EntityId;
use oxide_protocol::procedural::{ContentState, NodeState, ProblemState, ProceduralState, ShowPoints, methods};
use oxide_remote::{OxideRemotePlugin, internal_error, invalid_params, parse_params};
use oxide_spline::Spline;
use oxide_terrain::TerrainQuery;
use serde_json::Value;

use super::{Procedural, ProceduralContent, objects, report_of};

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin.with_method(methods::STATE, state).with_method(methods::CONVERT, convert).with_method(methods::SHOW, show)
}

fn show(In(params): In<Option<Value>>, procedural: Option<ResMut<Procedural>>) -> BrpResult {
    let asked: ShowPoints = parse_params(params)?;
    if let Some(mut procedural) = procedural {
        procedural.show(asked);
    }
    Ok(Value::Null)
}

fn convert(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: EntityId = parse_params(params)?;
    let content = Entity::try_from_bits(request.entity).filter(|entity| world.get::<ProceduralContent>(*entity).is_some());
    let content = content.ok_or_else(|| invalid_params("the object has no Procedural Content"))?;
    let before = crate::editing::serialize(world, &[content]).map_err(internal_error)?;
    let objects = objects::make(world, content).map_err(invalid_params)?;
    let after = crate::editing::serialize(world, &objects).map_err(internal_error)?;
    world.entity_mut(content).despawn();
    serde_json::to_value(Replaced { before, after }).map_err(|err| internal_error(err.to_string()))
}

fn state(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let mut contents = Vec::new();
    if let Some(procedural) = world.get_resource::<Procedural>() {
        for (entity, content) in &procedural.contents {
            let squares = || content.layers.iter().flat_map(|layer| layer.squares.values());
            contents.push(ContentState {
                entity: entity.to_bits(),
                name: world.get::<Name>(*entity).map(|name| name.as_str().to_owned()).unwrap_or_default(),
                graph: content.source.content.graph.clone(),
                squares: squares().count(),
                waiting: squares().filter(|square| square.asked.is_some() || square.task.is_some() || square.undrawn).count() + usize::from(content.waits),
                models: squares().map(|square| square.placed.len()).sum(),
                problems: procedural.problems_of(content).into_iter().map(|problem| ProblemState { node: problem.node.map(|node| node.0), text: problem.text }).collect(),
                nodes: report_of(content).into_iter().map(|(node, points, ms)| NodeState { node: node.0, points, ms }).collect(),
            });
        }
    }
    contents.sort_by_key(|content| content.entity);
    let mut splines: Vec<String> = world.query_filtered::<&Name, With<Spline>>().iter(world).map(|name| name.as_str().to_owned()).collect();
    splines.sort();
    splines.dedup();
    let layers = world.run_system_cached(|terrain: TerrainQuery| terrain.copy().layers().to_vec()).unwrap_or_default();
    serde_json::to_value(ProceduralState { contents, splines, layers }).map_err(|err| internal_error(err.to_string()))
}
