//! Editing the points of a spline in the viewport and from the control API.
//!
//! The points of the selected spline are handles (`oxide_remote::editor::component_handles`):
//! a drag moves a point over the ground (with Shift, up and down), Alt+drag
//! pulls a copy out of it, Ctrl+click on the curve adds a point there, a
//! click selects a point and puts the transform gizmo on it, Delete removes
//! it. A point that goes its own way (`Tangent::Free`) has a second handle
//! for its tangent. Every finished change goes to the editor's command log.

use bevy::prelude::*;
use bevy::remote::{BrpError, BrpResult};
use oxide_protocol::spline::{EditParams, EditResult, PointRow, SplineChange, SplineParams, SplineState};
use oxide_remote::EditorOnly;
use oxide_remote::editor::component_handles::{component_edit, pixel_at};
use oxide_remote::editor::{Combine, EditorCamera, EditorGizmos, EditorState, GizmoDrag, Handle, HandleId, HandleSystems, Handles, Motion, Navigation};
use oxide_render::zones::spline::{Spline, SplinePoint, Tangent};
use serde_json::Value;

/// Straight pieces per segment, for drawing and for finding the curve under the cursor.
const STEPS: usize = 16;
/// Pixels around the curve where Ctrl+click still adds a point.
const CURVE_TOLERANCE: f32 = 8.0;
/// The handle of a tangent: the index of its point plus this.
const TANGENT: u32 = 1 << 16;
/// The tangent handle sits this share of the tangent away from its point.
const TANGENT_REACH: f32 = 1.0 / 3.0;
const POINT_COLOR: Color = Color::srgb(0.95, 0.95, 0.95);
const TANGENT_COLOR: Color = Color::srgb(0.55, 0.8, 1.0);

/// The stand-in the gizmo sits on while a point is selected.
#[derive(Component)]
struct PointGizmo;

/// The change in progress: the spline as it was at the grab.
#[derive(Resource, Default)]
struct SplineEdit {
    before: Option<(Entity, Spline)>,
    /// The handle being dragged, after a copy was pulled out of it.
    dragged: Option<u32>,
    /// The gizmo was moving the selected point at the last frame.
    gizmo_active: bool,
    label: &'static str,
}

pub fn plugin(app: &mut App) {
    app.init_resource::<SplineEdit>().add_systems(
        Update,
        (
            offer_points.in_set(HandleSystems::Offer),
            (apply_handles, add_point_on_click, follow_gizmo).chain().in_set(HandleSystems::Apply),
            draw_selected_splines,
        ),
    );
}

/// The least points a spline keeps: a line, or a triangle when closed.
fn least_points(spline: &Spline) -> usize {
    if spline.closed { 3 } else { 2 }
}

/// A point of the world in the space of the spline's entity.
fn to_local(transform: &GlobalTransform, world: Vec3) -> Vec3 {
    transform.affine().inverse().transform_point3(world)
}

fn offer_points(editor: Option<Res<EditorState>>, handles: Option<ResMut<Handles>>, splines: Query<(&Spline, &GlobalTransform)>) {
    let (Some(editor), Some(mut handles)) = (editor, handles) else { return };
    let Some(entity) = editor.primary().filter(|_| !editor.playing) else { return };
    let Ok((spline, transform)) = splines.get(entity) else { return };
    for (index, point) in spline.points.iter().enumerate() {
        let index = index as u32;
        handles.offer(Handle {
            id: HandleId { entity, index },
            position: transform.transform_point(point.position),
            motion: Motion::Free,
            color: POINT_COLOR,
            selectable: true,
            label: None,
        });
        if point.mode == Tangent::Free {
            handles.offer(Handle {
                id: HandleId { entity, index: TANGENT + index },
                position: transform.transform_point(point.position + point.tangent * TANGENT_REACH),
                motion: Motion::Free,
                color: TANGENT_COLOR,
                selectable: false,
                label: None,
            });
        }
    }
}

/// Follows the drag of a point or of a tangent, and removes the point Delete was pressed on.
fn apply_handles(
    editor: Option<ResMut<EditorState>>,
    handles: Option<ResMut<Handles>>,
    mut edit: ResMut<SplineEdit>,
    registry: Res<AppTypeRegistry>,
    mut splines: Query<(&mut Spline, &GlobalTransform)>,
) {
    let (Some(mut editor), Some(mut handles)) = (editor, handles) else { return };

    if let Some(id) = handles.deleted()
        && let Ok((mut spline, _)) = splines.get_mut(id.entity)
        && (id.index as usize) < spline.points.len()
        && spline.points.len() > least_points(&spline)
    {
        let before = spline.clone();
        spline.points.remove(id.index as usize);
        editor.component_edits.extend(component_edit(&registry, id.entity, "Delete Spline Point", &before, &spline));
    }

    if let Some(drag) = handles.drag()
        && let Ok((mut spline, transform)) = splines.get_mut(drag.id.entity)
    {
        if drag.started {
            edit.before = Some((drag.id.entity, spline.clone()));
            edit.dragged = Some(drag.id.index);
            edit.label = if drag.id.index >= TANGENT { "Move Spline Tangent" } else { "Move Spline Point" };
            // Alt: a copy comes out of the point, towards the next one, and it is the copy that moves.
            let index = drag.id.index as usize;
            if drag.copy && index < spline.points.len() {
                let copy = spline.points[index];
                spline.points.insert(index + 1, copy);
                edit.dragged = Some(drag.id.index + 1);
                edit.label = "Add Spline Point";
                handles.select(Some(HandleId { entity: drag.id.entity, index: drag.id.index + 1 }));
            }
        }
        let local = to_local(transform, drag.position);
        match edit.dragged {
            Some(tangent) if tangent >= TANGENT => {
                if let Some(point) = spline.points.get_mut((tangent - TANGENT) as usize) {
                    let pulled = (local - point.position) / TANGENT_REACH;
                    if point.tangent != pulled {
                        point.tangent = pulled;
                    }
                }
            }
            Some(index) => {
                if let Some(point) = spline.points.get_mut(index as usize)
                    && point.position != local
                {
                    point.position = local;
                }
            }
            None => {}
        }
    }

    if let Some(finished) = handles.finished()
        && let Some((entity, before)) = edit.before.take()
        && let Ok((mut spline, _)) = splines.get_mut(entity)
    {
        edit.dragged = None;
        if finished.cancelled {
            *spline = before;
        } else {
            editor.component_edits.extend(component_edit(&registry, entity, edit.label, &before, &spline));
        }
    }
}

/// The place on the curve under a viewport point: its `t`, when the curve
/// passes within [`CURVE_TOLERANCE`] pixels.
fn curve_under(spline: &Spline, transform: &GlobalTransform, camera: &Camera, camera_transform: &GlobalTransform, cursor: Vec2) -> Option<f32> {
    let segments = spline.segments();
    let pieces = segments * STEPS;
    let on_screen = |t: f32| camera.world_to_viewport(camera_transform, transform.transform_point(spline.position(t))).ok();
    let mut best: Option<(f32, f32)> = None;
    for piece in 0..pieces {
        let (t0, t1) = (piece as f32 / STEPS as f32, (piece + 1) as f32 / STEPS as f32);
        // The very end of a path: `position` would wrap a closed curve, a path stops there.
        let (Some(a), Some(b)) = (on_screen(t0), on_screen(if piece + 1 == pieces && !spline.closed { segments as f32 } else { t1 })) else { continue };
        let along = b - a;
        let u = if along.length_squared() > 0.0 { ((cursor - a).dot(along) / along.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
        let distance = (a + along * u).distance(cursor);
        if distance <= CURVE_TOLERANCE && best.is_none_or(|(_, nearest)| distance < nearest) {
            best = Some((t0 + (t1 - t0) * u, distance));
        }
    }
    best.map(|(t, _)| t)
}

/// Ctrl+click on the curve of the selected spline: a new point there.
fn add_point_on_click(
    editor: Option<ResMut<EditorState>>,
    handles: Option<ResMut<Handles>>,
    navigation: Option<ResMut<Navigation>>,
    registry: Res<AppTypeRegistry>,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    mut splines: Query<(&mut Spline, &GlobalTransform)>,
) {
    let (Some(mut editor), Some(mut handles), Some(mut navigation)) = (editor, handles, navigation) else { return };
    let Some(click) = navigation.click.filter(|click| click.combine == Combine::Toggle) else { return };
    let (Some(entity), Ok((camera, camera_transform))) = (editor.primary().filter(|_| !editor.viewing_game()), camera.single()) else { return };
    let Ok((mut spline, transform)) = splines.get_mut(entity) else { return };
    let Some(t) = curve_under(&spline, transform, camera, camera_transform, click.at) else { return };
    // The click is used: it does not change the selection.
    navigation.click = None;
    let before = spline.clone();
    if let Some(index) = spline.insert(t) {
        handles.select(Some(HandleId { entity, index: index as u32 }));
        editor.component_edits.extend(component_edit(&registry, entity, "Add Spline Point", &before, &spline));
    }
}

/// The transform gizmo on the selected point: a stand-in entity sits on the
/// point, the gizmo moves it and the point follows.
#[allow(clippy::too_many_arguments)]
fn follow_gizmo(
    editor: Option<ResMut<EditorState>>,
    handles: Option<Res<Handles>>,
    gizmo: Option<Res<GizmoDrag>>,
    mut edit: ResMut<SplineEdit>,
    registry: Res<AppTypeRegistry>,
    mut splines: Query<(&mut Spline, &GlobalTransform), Without<PointGizmo>>,
    mut stand_in: Query<(Entity, &mut Transform), With<PointGizmo>>,
    mut commands: Commands,
) {
    let (Some(mut editor), Some(handles), Some(gizmo)) = (editor, handles, gizmo) else { return };
    let stand_in_entity = stand_in.single().ok().map(|(entity, _)| entity);
    let selected = handles.selected().filter(|id| id.index < TANGENT && !editor.playing);
    let point = selected.and_then(|id| {
        let (spline, transform) = splines.get(id.entity).ok()?;
        Some(transform.transform_point(spline.points.get(id.index as usize)?.position))
    });
    let (Some(id), Some(world)) = (selected, point) else {
        // No point selected: the gizmo goes back to the entity.
        if editor.gizmo_target.is_some() && editor.gizmo_target == stand_in_entity {
            editor.gizmo_target = None;
        }
        edit.gizmo_active = false;
        return;
    };
    let Ok((stand_in_entity, mut place)) = stand_in.single_mut() else {
        let entity = commands.spawn((PointGizmo, EditorOnly, Transform::from_translation(world))).id();
        editor.gizmo_target = Some(entity);
        return;
    };
    editor.gizmo_target = Some(stand_in_entity);
    let active = gizmo.is_active();
    let Ok((mut spline, transform)) = splines.get_mut(id.entity) else { return };
    if active {
        if !edit.gizmo_active {
            edit.before = Some((id.entity, spline.clone()));
        }
        let local = to_local(transform, place.translation);
        if let Some(point) = spline.points.get_mut(id.index as usize)
            && point.position != local
        {
            point.position = local;
        }
    } else {
        if edit.gizmo_active
            && let Some((entity, before)) = edit.before.take()
        {
            // Esc put the stand-in back where it was: the point follows it there.
            let local = to_local(transform, place.translation);
            if let Some(point) = spline.points.get_mut(id.index as usize) {
                point.position = local;
            }
            editor.component_edits.extend(component_edit(&registry, entity, "Move Spline Point", &before, &spline));
        }
        // At rest the stand-in sits on the point, upright and unscaled.
        let rest = Transform::from_translation(transform.transform_point(spline.points[id.index as usize].position));
        if *place != rest {
            *place = rest;
        }
    }
    edit.gizmo_active = active;
}

/// The curve of every selected spline, on the editor's gizmo layer, with the
/// tangents of the points that go their own way.
fn draw_selected_splines(
    editor: Option<Res<EditorState>>,
    // The region of a zone draws its own outline, in its own colour.
    splines: Query<(&Spline, &GlobalTransform), Without<oxide_render::zones::ZoneRegion>>,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    // Optional: the gizmo group exists only with the editor plugins.
    gizmos: Option<Gizmos<EditorGizmos>>,
) {
    let (Some(editor), Some(mut gizmos)) = (editor, gizmos) else { return };
    if editor.playing {
        return;
    }
    let view = camera.single().ok();
    for entity in &editor.selection {
        let Ok((spline, transform)) = splines.get(*entity) else { continue };
        let line: Vec<Vec3> = spline.polyline(STEPS).into_iter().map(|point| transform.transform_point(point)).collect();
        if line.len() < 2 {
            continue;
        }
        let closing = line.first().copied().filter(|_| spline.closed);
        gizmos.linestrip(line.iter().copied().chain(closing), POINT_COLOR.with_alpha(0.9));
        for point in spline.points.iter().filter(|point| point.mode == Tangent::Free) {
            let (at, end) = (transform.transform_point(point.position), transform.transform_point(point.position + point.tangent * TANGENT_REACH));
            gizmos.line(at, end, TANGENT_COLOR);
        }
        // Which way the curve goes: an arrowhead halfway along each segment.
        let Some((camera, camera_transform)) = view else { continue };
        for segment in 0..spline.segments() {
            let t = segment as f32 + 0.5;
            let at = transform.transform_point(spline.position(t));
            let Some(along) = transform.affine().transform_vector3(spline.velocity(t)).try_normalize() else { continue };
            let size = pixel_at(camera, camera_transform, at) * 9.0;
            let across = along.cross(camera_transform.forward().as_vec3()).normalize_or_zero();
            for side in [across, -across] {
                gizmos.line(at, at - along * size + side * size * 0.6, POINT_COLOR.with_alpha(0.9));
            }
        }
    }
}

fn mode_name(mode: Tangent) -> &'static str {
    match mode {
        Tangent::Auto => "Auto",
        Tangent::Linear => "Linear",
        Tangent::Free => "Free",
    }
}

fn mode_from(name: &str) -> Result<Tangent, BrpError> {
    match name {
        "Auto" => Ok(Tangent::Auto),
        "Linear" => Ok(Tangent::Linear),
        "Free" => Ok(Tangent::Free),
        other => Err(oxide_remote::invalid_params(format!("mode `{other}`: Auto, Linear or Free"))),
    }
}

fn state_of(entity: Entity, spline: &Spline, transform: &GlobalTransform, selected: Option<u32>) -> SplineState {
    SplineState {
        entity: entity.to_bits(),
        closed: spline.closed,
        length: spline.polyline(STEPS).windows(2).map(|pair| transform.transform_point(pair[0]).distance(transform.transform_point(pair[1]))).sum::<f32>()
            + match (spline.closed, spline.points.first(), spline.polyline(STEPS).last()) {
                (true, Some(first), Some(last)) => transform.transform_point(*last).distance(transform.transform_point(first.position)),
                _ => 0.0,
            },
        points: spline
            .points
            .iter()
            .map(|point| PointRow {
                position: point.position.to_array(),
                world: transform.transform_point(point.position).to_array(),
                mode: mode_name(point.mode).to_owned(),
                tangent: point.tangent.to_array(),
                width: point.width,
                roll: point.roll,
            })
            .collect(),
        selected: selected.filter(|index| *index < TANGENT).map(|index| index as usize),
    }
}

fn spline_entity(bits: u64) -> Result<Entity, BrpError> {
    Entity::try_from_bits(bits).ok_or_else(|| oxide_remote::invalid_params("entity is not valid"))
}

/// `oxide.spline.get`: the points of a spline.
pub fn get_method(In(params): In<Option<Value>>, handles: Option<Res<Handles>>, splines: Query<(&Spline, &GlobalTransform)>) -> BrpResult {
    let request: SplineParams = oxide_remote::parse_params(params)?;
    let entity = spline_entity(request.entity)?;
    let (spline, transform) = splines.get(entity).map_err(|_| oxide_remote::invalid_params("the entity has no Spline"))?;
    let selected = handles.and_then(|handles| handles.selected_of(entity));
    serde_json::to_value(state_of(entity, spline, transform, selected)).map_err(BrpError::internal)
}

/// Applies a change to a spline (selecting a point changes nothing in it).
fn change(spline: &mut Spline, transform: &GlobalTransform, change: &SplineChange) -> Result<(), BrpError> {
    let out_of_range = |index: usize, count: usize| oxide_remote::invalid_params(format!("point {index}: the spline has {count}"));
    let count = spline.points.len();
    match change {
        SplineChange::SetPoint { index, position, world, mode, tangent, width, roll } => {
            let mode = mode.as_deref().map(mode_from).transpose()?;
            let point = spline.points.get_mut(*index).ok_or_else(|| out_of_range(*index, count))?;
            if let Some(position) = position {
                let position = Vec3::from(*position);
                point.position = if *world { to_local(transform, position) } else { position };
            }
            if let Some(mode) = mode {
                // A point set free keeps the direction it had.
                point.mode = mode;
            }
            if let Some(tangent) = tangent {
                point.tangent = Vec3::from(*tangent);
            }
            if let Some(width) = width {
                point.width = *width;
            }
            if let Some(roll) = roll {
                point.roll = *roll;
            }
        }
        SplineChange::InsertPoint { t: Some(t), .. } => {
            spline.insert(*t).ok_or_else(|| oxide_remote::invalid_params("a spline needs two points before one is added on its curve"))?;
        }
        SplineChange::InsertPoint { t: None, position: Some(position) } => spline.points.push(SplinePoint::at(Vec3::from(*position))),
        SplineChange::InsertPoint { t: None, position: None } => return Err(oxide_remote::invalid_params("give `t` (on the curve) or `position` (at the end)")),
        SplineChange::RemovePoint { index } => {
            if *index >= count {
                return Err(out_of_range(*index, count));
            }
            if count <= least_points(spline) {
                return Err(oxide_remote::invalid_params(format!("a {} keeps at least {} points", if spline.closed { "closed spline" } else { "spline" }, least_points(spline))));
            }
            spline.points.remove(*index);
        }
        SplineChange::SetClosed { closed } => spline.closed = *closed,
        SplineChange::SelectPoint { .. } => {}
    }
    Ok(())
}

/// `oxide.spline.edit`: one change to a spline. The editor records the
/// answer in its command log.
pub fn edit_method(
    In(params): In<Option<Value>>,
    registry: Res<AppTypeRegistry>,
    handles: Option<ResMut<Handles>>,
    mut splines: Query<(&mut Spline, &GlobalTransform)>,
) -> BrpResult {
    let request: EditParams = oxide_remote::parse_params(params)?;
    let entity = spline_entity(request.entity)?;
    let (mut spline, transform) = splines.get_mut(entity).map_err(|_| oxide_remote::invalid_params("the entity has no Spline"))?;
    let before = spline.clone();
    let mut after = before.clone();
    change(&mut after, transform, &request.change)?;
    let mut handles = handles;
    if let (SplineChange::SelectPoint { index }, Some(handles)) = (&request.change, handles.as_mut()) {
        if index.is_some_and(|index| index >= after.points.len()) {
            return Err(oxide_remote::invalid_params(format!("point {}: the spline has {}", index.unwrap_or_default(), after.points.len())));
        }
        handles.select(index.map(|index| HandleId { entity, index: index as u32 }));
    }
    let label = match request.change {
        SplineChange::SetPoint { .. } => "Change Spline Point",
        SplineChange::InsertPoint { .. } => "Add Spline Point",
        SplineChange::RemovePoint { .. } => "Delete Spline Point",
        SplineChange::SetClosed { .. } => "Close Spline",
        SplineChange::SelectPoint { .. } => "",
    };
    let edit = component_edit(&registry, entity, label, &before, &after);
    if edit.is_some() {
        *spline = after;
        // A point that is gone cannot stay selected.
        if let Some(handles) = handles.as_mut()
            && handles.selected_of(entity).is_some_and(|index| index as usize >= spline.points.len())
        {
            handles.select(None);
        }
    }
    let selected = handles.as_ref().and_then(|handles| handles.selected_of(entity));
    serde_json::to_value(EditResult { edit, state: state_of(entity, &spline, transform, selected) }).map_err(BrpError::internal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn systems_initialize() {
        IntoSystem::into_system(offer_points).initialize(&mut World::new());
        IntoSystem::into_system(apply_handles).initialize(&mut World::new());
        IntoSystem::into_system(add_point_on_click).initialize(&mut World::new());
        IntoSystem::into_system(follow_gizmo).initialize(&mut World::new());
        IntoSystem::into_system(draw_selected_splines).initialize(&mut World::new());
        IntoSystem::into_system(get_method).initialize(&mut World::new());
        IntoSystem::into_system(edit_method).initialize(&mut World::new());
    }

    fn world_with_square() -> (World, Entity) {
        let mut world = World::new();
        let registry = AppTypeRegistry::default();
        registry.write().register::<Spline>();
        world.insert_resource(registry);
        world.init_resource::<SplineEdit>();
        world.init_resource::<EditorState>();
        let square = Spline::outline([Vec3::ZERO, Vec3::new(10.0, 0.0, 0.0), Vec3::new(10.0, 10.0, 0.0), Vec3::new(0.0, 10.0, 0.0)]);
        // The entity is moved: handles are in the world, points in its space.
        let place = Transform::from_xyz(100.0, 0.0, 5.0);
        let entity = world.spawn((square, place, GlobalTransform::from(place))).id();
        world.resource_mut::<EditorState>().selection = vec![entity].into();
        (world, entity)
    }

    #[test]
    fn every_point_is_offered_as_a_handle_in_the_world() {
        let (mut world, entity) = world_with_square();
        world.init_resource::<Handles>();
        world.entity_mut(entity).get_mut::<Spline>().unwrap().points[1].mode = Tangent::Free;
        world.run_system_once(offer_points).unwrap();
        let handles = world.resource::<Handles>();
        // Four points and the tangent of the free one.
        assert_eq!(handles.offered().len(), 5);
        assert_eq!(handles.offered()[1].position, Vec3::new(110.0, 0.0, 5.0));
        assert!(handles.offered()[1].selectable && !handles.offered()[2].selectable);
        assert_eq!(handles.offered()[2].id.index, TANGENT + 1);
    }

    #[test]
    fn a_drag_moves_the_point_and_is_recorded_once_it_ends() {
        let (mut world, entity) = world_with_square();
        let id = HandleId { entity, index: 1 };
        world.insert_resource(Handles::dragging(id, Vec3::new(110.0, 0.0, 5.0), Vec3::new(120.0, 4.0, 5.0), false));
        world.run_system_once(apply_handles).unwrap();
        assert_eq!(world.get::<Spline>(entity).unwrap().points[1].position, Vec3::new(20.0, 4.0, 0.0));
        assert!(world.resource::<EditorState>().component_edits.is_empty(), "nothing is recorded while dragging");
        world.resource_mut::<Handles>().finish(false);
        world.run_system_once(apply_handles).unwrap();
        let edits = &world.resource::<EditorState>().component_edits;
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].label, "Move Spline Point");
        assert_eq!(edits[0].component, "oxide_spline::Spline");
        assert_ne!(edits[0].before, edits[0].after);
    }

    #[test]
    fn esc_puts_the_point_back() {
        let (mut world, entity) = world_with_square();
        let before = world.get::<Spline>(entity).unwrap().clone();
        world.insert_resource(Handles::dragging(HandleId { entity, index: 2 }, Vec3::new(110.0, 10.0, 5.0), Vec3::new(90.0, 30.0, 5.0), false));
        world.run_system_once(apply_handles).unwrap();
        assert_ne!(*world.get::<Spline>(entity).unwrap(), before);
        world.resource_mut::<Handles>().finish(true);
        world.run_system_once(apply_handles).unwrap();
        assert_eq!(*world.get::<Spline>(entity).unwrap(), before);
        assert!(world.resource::<EditorState>().component_edits.is_empty());
    }

    #[test]
    fn alt_pulls_a_copy_out_of_the_point() {
        let (mut world, entity) = world_with_square();
        world.insert_resource(Handles::dragging(HandleId { entity, index: 1 }, Vec3::new(110.0, 0.0, 5.0), Vec3::new(115.0, 5.0, 5.0), true));
        world.run_system_once(apply_handles).unwrap();
        let spline = world.get::<Spline>(entity).unwrap();
        assert_eq!(spline.points.len(), 5);
        assert_eq!(spline.points[1].position, Vec3::new(10.0, 0.0, 0.0), "the original stays");
        assert_eq!(spline.points[2].position, Vec3::new(15.0, 5.0, 0.0), "the copy follows the cursor");
        assert_eq!(world.resource::<Handles>().selected_of(entity), Some(2));
        world.resource_mut::<Handles>().finish(false);
        world.run_system_once(apply_handles).unwrap();
        assert_eq!(world.resource::<EditorState>().component_edits[0].label, "Add Spline Point");
    }

    #[test]
    fn changes_from_the_control_api() {
        let mut spline = Spline::outline([Vec3::ZERO, Vec3::X, Vec3::Y]);
        let place = GlobalTransform::from(Transform::from_xyz(10.0, 0.0, 0.0));
        let set = SplineChange::SetPoint { index: 1, position: Some([14.0, 0.0, 0.0]), world: true, mode: Some("Linear".into()), tangent: None, width: Some(3.0), roll: None };
        change(&mut spline, &place, &set).unwrap();
        assert_eq!(spline.points[1], SplinePoint { position: Vec3::new(4.0, 0.0, 0.0), mode: Tangent::Linear, width: 3.0, ..default() });
        // A triangle keeps its three points.
        assert!(change(&mut spline, &place, &SplineChange::RemovePoint { index: 0 }).is_err());
        change(&mut spline, &place, &SplineChange::InsertPoint { t: Some(0.5), position: None }).unwrap();
        assert_eq!(spline.points.len(), 4);
        change(&mut spline, &place, &SplineChange::RemovePoint { index: 1 }).unwrap();
        assert_eq!(spline.points.len(), 3);
        assert!(change(&mut spline, &place, &SplineChange::RemovePoint { index: 9 }).is_err());
        assert!(change(&mut spline, &place, &SplineChange::SetPoint { index: 0, position: None, world: false, mode: Some("Wavy".into()), tangent: None, width: None, roll: None }).is_err());
    }

    #[test]
    fn the_state_lists_the_points_in_both_spaces() {
        let spline = Spline::path([Vec3::ZERO, Vec3::new(3.0, 4.0, 0.0)]);
        let place = GlobalTransform::from(Transform::from_xyz(1.0, 1.0, 1.0));
        let state = state_of(Entity::PLACEHOLDER, &spline, &place, Some(1));
        assert_eq!(state.points[1].position, [3.0, 4.0, 0.0]);
        assert_eq!(state.points[1].world, [4.0, 5.0, 1.0]);
        assert!((state.length - 5.0).abs() < 1e-3, "{}", state.length);
        assert_eq!(state.selected, Some(1));
        assert!(!state.closed);
    }
}
