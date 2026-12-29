//! The `oxide.mosaic.*` methods: what of a large world is loaded, where and why.

use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_mosaic::Cell;
use oxide_mosaic::plan::{Rules, why};
use oxide_protocol::editing::{EntityId, EntityList};
use oxide_protocol::mosaic::{Brought, CellPhase, CellState, GoTo, KeepLoaded, LoadedAround, LoadedBecause, WhyLoaded, WorldObject, WorldObjects, WorldState, WorldStateParams, methods};
use oxide_remote::editor::{EditorCamera, EditorState, SurfaceRaycasts};
use oxide_remote::{OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::Value;

use super::level::Mosaic;
use super::{Away, stream};
use crate::numbers::LevelObjects;

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::STATE, state_method)
        .with_method(methods::OBJECTS, objects_method)
        .with_method(methods::WHY, why_method)
        .with_method(methods::BRING, bring_method)
        .with_method(methods::GO, go_method)
        .with_method(methods::GROUND, ground_method)
        .with_method(methods::INSIDE, inside_method)
        .with_method(methods::KEEP, keep_method)
}

fn json(value: impl serde::Serialize) -> BrpResult {
    serde_json::to_value(value).map_err(|err| internal_error(err.to_string()))
}

fn state_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: WorldStateParams = if params.is_some() { parse_params(params)? } else { WorldStateParams::default() };
    json(state(world, params.cells))
}

pub(crate) fn state(world: &mut World, cells: bool) -> WorldState {
    let away = world.query_filtered::<(), With<Away>>().iter(world).len();
    #[cfg(feature = "terrain")]
    let ground = grounds(world);
    #[cfg(not(feature = "terrain"))]
    let ground = Vec::new();
    #[cfg(feature = "gameplay")]
    let player_starts = if cells { player_starts(world) } else { Vec::new() };
    #[cfg(not(feature = "gameplay"))]
    let player_starts = Vec::new();
    let Some(mosaic) = world.get_resource::<Mosaic>() else { return WorldState::default() };
    let sight_of = |entity: Entity| {
        let (at, projection) = (world.get::<GlobalTransform>(entity)?, world.get::<Projection>(entity)?);
        Some(sight(at.rotation(), projection))
    };
    let (cells_loaded, cells_arriving, cells_leaving) = mosaic.stream.count();
    let phase = |cell| match mosaic.stream.state(cell) {
        0 => CellPhase::Away,
        1 => CellPhase::Arriving,
        2 => CellPhase::Loaded,
        _ => CellPhase::Leaving,
    };
    let side = mosaic.settings.cell_size;
    let map = if cells {
        mosaic.cells.iter().map(|(cell, roots)| CellState { at: cell.bounds(side).0, side: cell.side(side), phase: phase(*cell), objects: roots.len() }).collect()
    } else {
        Vec::new()
    };
    WorldState {
        large_world: true,
        revision: mosaic.revision,
        objects: mosaic.index.len(),
        loaded: world.resource::<LevelObjects>().len().saturating_sub(away),
        cells: mosaic.cells.len(),
        cells_loaded,
        cells_arriving,
        cells_leaving,
        #[cfg(feature = "render")]
        seen_from_afar: mosaic.stream.far.count(),
        #[cfg(not(feature = "render"))]
        seen_from_afar: 0,
        opening: mosaic.stream.is_opening(),
        range_scale: mosaic.stream.squeeze,
        loading_range: mosaic.settings.loading_range,
        cell_size: side,
        tile_size: mosaic.settings.tile_size,
        around: mosaic
            .stream
            .around
            .iter()
            .map(|around| LoadedAround {
                entity: around.entity.to_bits(),
                name: around.name.clone(),
                at: around.source.at,
                range: around.source.range,
                speed: around.source.velocity[0].hypot(around.source.velocity[1]),
                sight: sight_of(around.entity).unwrap_or_default(),
                kept: around.kept,
            })
            .collect(),
        ground,
        player_starts,
        map,
    }
}

/// Where the landscapes end.
#[cfg(feature = "terrain")]
fn grounds(world: &mut World) -> Vec<[[f32; 2]; 4]> {
    let mut found = world.query::<(&oxide_terrain::Terrain, &GlobalTransform)>();
    let Some(terrains) = world.get_resource::<oxide_terrain::Terrains>() else { return Vec::new() };
    let corners = |(terrain, at): (&oxide_terrain::Terrain, &GlobalTransform)| {
        let half = Vec2::from(terrains.get(&terrain.asset)?.def().extent()) / 2.0;
        let corners = [Vec2::new(-1.0, -1.0), Vec2::new(1.0, -1.0), Vec2::new(1.0, 1.0), Vec2::new(-1.0, 1.0)];
        Some(corners.map(|corner| at.transform_point((corner * half).extend(0.0)).truncate().into()))
    };
    found.iter(world).filter_map(corners).collect()
}

/// In a level without Player Starts, who plays starts where the character was put: that is shown
/// then, as long as nobody plays.
#[cfg(feature = "gameplay")]
fn player_starts(world: &mut World) -> Vec<oxide_protocol::mosaic::PlayerStartAt> {
    let starts = places_of::<oxide_gameplay::flow::PlayerStart>(world);
    if starts.is_empty() && stream::is_edited(world) { places_of::<oxide_gameplay::flow::PlayerPawn>(world) } else { starts }
}

/// The objects with a component: those that are loaded where they are now, the others where their
/// file says.
#[cfg(feature = "gameplay")]
fn places_of<T: Component + bevy::reflect::TypePath>(world: &mut World) -> Vec<oxide_protocol::mosaic::PlayerStartAt> {
    use oxide_protocol::mosaic::PlayerStartAt;
    let start = |entity: Entity, name: Option<&str>, at: Vec3| PlayerStartAt { entity: entity.to_bits(), name: name.unwrap_or("Player Start").to_owned(), at: at.truncate().into() };
    let mut there = world.query_filtered::<(Entity, Option<&Name>, &GlobalTransform), With<T>>();
    let mut found: Vec<PlayerStartAt> = there.iter(world).map(|(entity, name, at)| start(entity, name.map(Name::as_str), at.translation())).collect();
    let (Some(mosaic), Some(known)) = (world.get_resource::<Mosaic>(), world.get_resource::<LevelObjects>()) else { return found };
    let index = mosaic.index();
    let kinds: Vec<bool> = index.kinds().map(|kind| kind.iter().any(|path| **path == *T::type_path())).collect();
    for object in index.objects().filter(|object| kinds.get(object.kind as usize) == Some(&true)) {
        if let Some(entity) = known.entity(object.number).filter(|entity| world.get::<Away>(*entity).is_some()) {
            found.push(start(entity, object.name.as_deref(), index.place(object).translation.into()));
        }
    }
    found
}

/// What a camera sees within a distance of 1, from above ([`LoadedAround::sight`]).
fn sight(rotation: Quat, projection: &Projection) -> Vec<[f32; 2]> {
    /// Points along each side of the picture: what is as far is an arc.
    const STEPS: usize = 8;
    let Projection::Perspective(lens) = projection else { return Vec::new() };
    let up = (lens.fov / 2.0).tan();
    let half = Vec2::new(up * lens.aspect_ratio, up);
    let mut points = vec![Vec2::ZERO];
    for step in 0..STEPS {
        let part = 2.0 * step as f32 / STEPS as f32 - 1.0;
        for corner in [Vec2::new(part, -1.0), Vec2::new(1.0, part), Vec2::new(-part, 1.0), Vec2::new(-1.0, -part)] {
            points.push((rotation * (corner * half).extend(-1.0).normalize()).truncate());
        }
    }
    outline(points).into_iter().map(Into::into).collect()
}

/// The smallest figure without hollows around some points.
fn outline(mut points: Vec<Vec2>) -> Vec<Vec2> {
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    points.dedup_by(|a, b| a.distance_squared(*b) < 1e-10);
    let half = |points: &mut dyn Iterator<Item = Vec2>| {
        let mut line: Vec<Vec2> = Vec::new();
        for point in points {
            while line.len() > 1 && (line[line.len() - 1] - line[line.len() - 2]).perp_dot(point - line[line.len() - 1]) <= 0.0 {
                line.pop();
            }
            line.push(point);
        }
        line.pop();
        line
    };
    let mut around = half(&mut points.iter().copied());
    around.extend(half(&mut points.iter().rev().copied()));
    around
}

/// How far above the ground the camera stops, and how much it looks down.
const GO_HEIGHT: f32 = 40.0;
const GO_PITCH: f32 = -0.45;

fn point_of(params: Option<Value>) -> Result<[f32; 2], bevy::remote::BrpError> {
    let GoTo { at } = parse_params(params)?;
    if at.iter().all(|metres| metres.is_finite()) { Ok(at) } else { Err(invalid_params("the point must be made of two numbers")) }
}

fn ground_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let at = point_of(params)?;
    json(crate::editing::ground_at(world, at.into()).to_array())
}

fn inside_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let at = point_of(params)?;
    json(EntityList { entities: inside(world, at).into_iter().map(Entity::to_bits).collect() })
}

/// The hierarchies of the smallest cell with something in it that a point is in.
pub(crate) fn inside(world: &World, at: [f32; 2]) -> Vec<Entity> {
    let (Some(mosaic), Some(known)) = (world.get_resource::<Mosaic>(), world.get_resource::<LevelObjects>()) else { return Vec::new() };
    // The square as the map draws it, without what sticks out of it.
    let is_in = |cell: &Cell| {
        let (low, high) = cell.bounds(mosaic.settings.cell_size);
        (0..2).all(|axis| (low[axis]..high[axis]).contains(&at[axis]))
    };
    let here = mosaic.cells.iter().filter(|(cell, roots)| !roots.is_empty() && is_in(cell));
    let Some((_, roots)) = here.min_by_key(|(cell, _)| cell.step) else { return Vec::new() };
    roots.iter().filter_map(|root| known.entity(*root)).collect()
}

fn keep_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let KeepLoaded { at, keep } = parse_params(params)?;
    if !at.iter().all(|metres| metres.is_finite()) {
        return Err(invalid_params("the point must be made of two numbers"));
    }
    let Some(mut mosaic) = world.get_resource_mut::<Mosaic>() else { return Err(internal_error("this level is always loaded whole")) };
    let range = mosaic.settings.loading_range;
    if keep {
        mosaic.stream.keep(at).map_err(internal_error)?;
    } else if !mosaic.stream.let_go(at, range) {
        return Err(internal_error("no place there is kept loaded"));
    }
    Ok(Value::Null)
}

/// The editor camera goes above a point of the map, looking where it was looking.
fn go_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let [x, y] = point_of(params)?;
    // Over any mountain, and not farther than a ray against the ground goes.
    const SKY: f32 = 10_000.0;
    let ground = |world: &World, at: Vec2| SurfaceRaycasts::cast(world, Ray3d::new(at.extend(SKY), Dir3::NEG_Z)).map_or(0.0, |(_, distance)| SKY - distance);
    let there = ground(world, Vec2::new(x, y));
    let mut cameras = world.query::<(&mut Transform, &mut EditorCamera)>();
    let yaw = cameras.single(world).map(|(transform, _)| oxide_axes::angles_of(transform.rotation).0).map_err(|_| internal_error("editor tools are not active"))?;
    // What was clicked is in the middle of the view, not under it; and the camera is not in
    // the side of the hill in front of it.
    let back = GO_HEIGHT / GO_PITCH.abs().tan();
    let above = Vec2::new(x, y) - Vec2::from_angle(yaw) * back;
    let place = above.extend(there.max(ground(world, above)) + GO_HEIGHT);
    let (mut transform, mut camera) = cameras.single_mut(world).map_err(|_| internal_error("editor tools are not active"))?;
    camera.look_from(&mut transform, Transform::from_translation(place).with_rotation(oxide_axes::look_angles(yaw, GO_PITCH)));
    Ok(Value::Null)
}

fn objects_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    json(objects(world))
}

fn objects(world: &World) -> WorldObjects {
    let (Some(mosaic), Some(known)) = (world.get_resource::<Mosaic>(), world.get_resource::<LevelObjects>()) else { return WorldObjects::default() };
    let index = mosaic.index();
    let entity = |number: u64| known.entity(number).map(Entity::to_bits);
    let mut objects: Vec<WorldObject> = index
        .objects()
        .filter_map(|object| {
            Some(WorldObject {
                entity: entity(object.number)?,
                name: object.name.as_deref().map(str::to_owned),
                parent: object.parent.and_then(entity),
                kind: object.kind,
                actor: object.actor,
                folder: object.folder,
                at: index.place(object).translation,
            })
        })
        .collect();
    objects.sort_unstable_by_key(|object| object.entity);
    WorldObjects {
        revision: mosaic.revision,
        kinds: index.kinds().map(|kind| kind.iter().map(ToString::to_string).collect()).collect(),
        words: index.words().map(str::to_owned).collect(),
        objects,
    }
}

fn entity_in(world: &World, bits: u64) -> Result<Entity, bevy::remote::BrpError> {
    Entity::try_from_bits(bits).filter(|entity| world.get_entity(*entity).is_ok()).ok_or_else(|| invalid_params(format!("entity {bits} does not exist")))
}

fn why_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: EntityId = parse_params(params)?;
    let entity = entity_in(world, request.entity)?;
    json(why_loaded(world, entity))
}

pub(crate) fn why_loaded(world: &World, entity: Entity) -> WhyLoaded {
    let loaded = world.get::<Away>(entity).is_none();
    let Some(mosaic) = world.get_resource::<Mosaic>() else { return WhyLoaded { loaded, reasons: vec![LoadedBecause::NotLargeWorld] } };
    let index = mosaic.index();
    let Some(root) = stream::owner(world, entity).filter(|number| index.get(*number).is_some()).map(|number| index.root_of(number)) else {
        return WhyLoaded { loaded, reasons: vec![LoadedBecause::NotSaved] };
    };
    if let Some((number, component)) = mosaic.whole_because(root) {
        let object = index.get(number).and_then(|object| object.name.as_deref()).unwrap_or_default().to_owned();
        return WhyLoaded { loaded, reasons: vec![LoadedBecause::OfTheLevel { object, component: component.to_owned() }] };
    }
    let Some(cell) = mosaic.cell_of.get(&root).copied() else { return WhyLoaded { loaded, reasons: Vec::new() } };
    let rules = Rules { side: mosaic.settings.cell_size, ahead: mosaic.settings.look_ahead, ..Rules::default() };
    let mut reasons: Vec<LoadedBecause> = Vec::new();
    let mut nearest: Option<(f32, LoadedBecause)> = None;
    for around in &mosaic.stream.around {
        let (who, range) = (around.name.clone(), around.source.range);
        if let Some(want) = why(cell, &[around.source], &rules) {
            reasons.push(LoadedBecause::Near { who, distance: want.distance, range });
            continue;
        }
        let distance = cell.distance(around.source.at, rules.side);
        if nearest.as_ref().is_none_or(|(other, _)| distance < *other) {
            nearest = Some((distance, LoadedBecause::Far { who, distance, range }));
        }
    }
    let selected = world.get_resource::<EditorState>().is_some_and(|state| {
        !state.playing && state.selection.iter().filter_map(|entity| stream::owner(world, *entity)).any(|number| mosaic.cell_of.get(&index.root_of(number)) == Some(&cell))
    });
    if selected {
        reasons.push(LoadedBecause::Selected);
    }
    if mosaic.stream.is_pinned(cell) {
        reasons.push(LoadedBecause::Asked);
    }
    if reasons.is_empty() {
        reasons.extend(nearest.map(|(_, far)| far));
    }
    WhyLoaded { loaded, reasons }
}

fn bring_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: EntityList = parse_params(params)?;
    let entities: Vec<Entity> = request.entities.iter().filter_map(|bits| entity_in(world, *bits).ok()).collect();
    let objects = stream::bring(world, &entities).map_err(internal_error)?;
    json(Brought { objects })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::PerspectiveProjection;
    use std::f32::consts::{FRAC_PI_2, PI};

    fn seen(yaw: f32, pitch: f32) -> Vec<Vec2> {
        let lens = Projection::Perspective(PerspectiveProjection { fov: 2.0 * 0.5f32.atan(), aspect_ratio: 2.0, ..default() });
        sight(oxide_axes::look_angles(yaw, pitch), &lens).into_iter().map(Vec2::from).collect()
    }

    /// A lens twice as wide as high that sees 45 degrees to each side.
    #[test]
    fn what_a_camera_sees_is_the_angle_of_its_lens() {
        for yaw in [0.0, 1.0, FRAC_PI_2, PI, -2.0] {
            let forward = Vec2::from_angle(yaw);
            let figure = seen(yaw, 0.0);
            assert!(figure.iter().any(|point| point.length() < 1e-5), "it begins at the camera: {figure:?}");
            let widest = figure.iter().filter(|point| point.length() > 0.5).map(|point| forward.angle_to(*point).abs()).fold(0.0, f32::max);
            assert!((widest - FRAC_PI_2 / 2.0).abs() < 1e-3, "{widest}");
            let farthest = figure.iter().map(|point| point.dot(forward)).fold(0.0, f32::max);
            assert!(farthest > 0.85 && farthest <= 1.0, "{farthest}");
        }
    }

    #[test]
    fn who_looks_down_sees_what_is_around() {
        let down = seen(0.0, -FRAC_PI_2 + 0.001);
        assert!(down.iter().any(|point| point.x > 0.3) && down.iter().any(|point| point.x < -0.3), "{down:?}");
        assert!(down.iter().all(|point| point.length() < 0.8));
        assert!(sight(Quat::IDENTITY, &Projection::Orthographic(OrthographicProjection::default_3d())).is_empty());
    }
}
