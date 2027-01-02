//! Vertex snap: the mesh vertex nearest on screen to a point
//! of the viewport. The gizmo uses it while V is held during a move (the
//! dragged entity jumps to the vertex, along the dragged axis or plane only),
//! `oxide.pick.vertex` answers it to the editor (Edit Pivot).

use super::gizmo::GizmoDrag;
use super::{AssetPart, EditorCamera, EditorInput, EditorOnly, EditorState};
use bevy::camera::primitives::Aabb;
use bevy::mesh::VertexAttributeValues;
use bevy::prelude::*;
use bevy::remote::BrpResult;
use bevy::window::PrimaryWindow;
use oxide_protocol::editing::{VertexPick, VertexPickRequest};
use serde_json::Value;

/// How far from the cursor a vertex is taken, in logical pixels.
pub const SNAP_RADIUS: f32 = 24.0;

/// The key held to snap a move to vertices.
pub const SNAP_KEY: KeyCode = KeyCode::KeyV;

/// Vertices of meshes that are not a `Mesh3d` (Facet draws its meshes from
/// its own data): each source calls `visit` with an entity, where it is, its
/// box (to skip it quickly when it is far from the cursor) and its positions
/// in its own space.
pub type VertexSource = fn(&World, &mut dyn FnMut(Entity, &GlobalTransform, Option<&Aabb>, &[[f32; 3]]));

#[derive(Resource, Default, Clone)]
pub struct VertexSources(pub Vec<VertexSource>);

/// The vertex found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VertexHit {
    /// The mesh it belongs to.
    pub mesh: Entity,
    pub position: Vec3,
}

/// From the world to the viewport, in logical pixels (as `Window::cursor_position`).
struct Projector {
    clip_from_world: Mat4,
    origin: Vec2,
    size: Vec2,
    eye: Vec3,
}

impl Projector {
    fn new(camera: &Camera, camera_transform: &GlobalTransform) -> Option<Self> {
        let rect = camera.logical_viewport_rect()?;
        let view_from_world = camera_transform.affine().inverse();
        Some(Self {
            clip_from_world: camera.clip_from_view() * Mat4::from(view_from_world),
            origin: rect.min,
            size: rect.size(),
            eye: camera_transform.translation(),
        })
    }

    /// `None` behind the camera.
    fn project(&self, point: Vec3) -> Option<Vec2> {
        let clip = self.clip_from_world * point.extend(1.0);
        if clip.w <= 1e-6 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        Some(self.origin + Vec2::new((ndc.x + 1.0) * 0.5 * self.size.x, (1.0 - ndc.y) * 0.5 * self.size.y))
    }
}

/// The best vertex so far: the nearest on screen, the nearest to the eye
/// among those at the same spot.
struct Search<'a> {
    projector: &'a Projector,
    cursor: Vec2,
    radius: f32,
    best: Option<(VertexHit, f32, f32)>,
}

impl Search<'_> {
    /// Whether the box of a mesh, on screen, comes near the cursor.
    fn near(&self, place: &GlobalTransform, aabb: Option<&Aabb>) -> bool {
        let Some(aabb) = aabb else { return true };
        let (center, half) = (Vec3::from(aabb.center), Vec3::from(aabb.half_extents));
        let mut min = Vec2::splat(f32::INFINITY);
        let mut max = Vec2::splat(f32::NEG_INFINITY);
        for corner in 0..8 {
            let side = Vec3::new(sign(corner, 1), sign(corner, 2), sign(corner, 4));
            // A corner behind the camera: the box may cover the whole screen.
            let Some(point) = self.projector.project(place.transform_point(center + half * side)) else { return true };
            min = min.min(point);
            max = max.max(point);
        }
        let reach = Vec2::splat(self.radius);
        self.cursor.cmpge(min - reach).all() && self.cursor.cmple(max + reach).all()
    }

    fn visit(&mut self, mesh: Entity, place: &GlobalTransform, aabb: Option<&Aabb>, positions: &[[f32; 3]]) {
        if !self.near(place, aabb) {
            return;
        }
        let affine = place.affine();
        for position in positions {
            let world = affine.transform_point3(Vec3::from_array(*position));
            let Some(point) = self.projector.project(world) else { continue };
            let distance = point.distance(self.cursor);
            if distance > self.radius {
                continue;
            }
            let depth = world.distance_squared(self.projector.eye);
            let better = match self.best {
                None => true,
                // Half a pixel apart is the same spot: the nearer one wins.
                Some((_, best, best_depth)) => distance < best - 0.5 || (distance <= best + 0.5 && depth < best_depth),
            };
            if better {
                self.best = Some((VertexHit { mesh, position: world }, distance, depth));
            }
        }
    }
}

fn sign(corner: u32, bit: u32) -> f32 {
    if corner & bit == 0 { -1.0 } else { 1.0 }
}

/// Whether the meshes of `entity` are left out: an editor entity, one of
/// `exclude`, or a child or part of one of them.
fn left_out(world: &World, entity: Entity, exclude: &[Entity]) -> bool {
    let mut current = Some(entity);
    while let Some(entity) = current {
        if exclude.contains(&entity) || world.get::<EditorOnly>(entity).is_some() {
            return true;
        }
        if let Some(part) = world.get::<AssetPart>(entity)
            && exclude.contains(&part.instance)
        {
            return true;
        }
        current = world.get::<ChildOf>(entity).map(ChildOf::parent);
    }
    false
}

/// The vertex of a visible mesh nearest on screen to `cursor` (logical
/// pixels of the viewport), within `radius` pixels.
pub fn nearest_vertex(world: &mut World, cursor: Vec2, radius: f32, exclude: &[Entity]) -> Option<VertexHit> {
    let mut cameras = world.query_filtered::<(&Camera, &GlobalTransform), With<EditorCamera>>();
    let mut meshes = world.query::<(Entity, &Mesh3d, &GlobalTransform, Option<&Aabb>, Option<&InheritedVisibility>)>();
    let world = &*world;
    let (camera, camera_transform) = cameras.single(world).ok()?;
    let projector = Projector::new(camera, camera_transform)?;
    let mut search = Search { projector: &projector, cursor, radius, best: None };
    let assets = world.get_resource::<Assets<Mesh>>()?;
    for (entity, mesh, place, aabb, visibility) in meshes.iter(world) {
        if visibility.is_some_and(|visibility| !visibility.get()) || left_out(world, entity, exclude) {
            continue;
        }
        // `try_`: of a mesh that is only on the graphics card nothing is left here.
        let Some(VertexAttributeValues::Float32x3(positions)) = assets.get(&mesh.0).and_then(|mesh| mesh.try_attribute(Mesh::ATTRIBUTE_POSITION).ok()) else {
            continue;
        };
        search.visit(entity, place, aabb, positions);
    }
    if let Some(sources) = world.get_resource::<VertexSources>() {
        for source in &sources.0 {
            source(world, &mut |entity, place, aabb, positions| {
                let hidden = world.get::<InheritedVisibility>(entity).is_some_and(|visibility| !visibility.get());
                if !hidden && !left_out(world, entity, exclude) {
                    search.visit(entity, place, aabb, positions);
                }
            });
        }
    }
    search.best.map(|(hit, _, _)| hit)
}

/// Where the dragged entity goes for a vertex: the vertex itself from the
/// centre handle, its projection on the dragged axis (`handle` 0..3) or on
/// the dragged plane (`PLANE + n`, across axis `n`).
pub fn constrain(start: Vec3, vertex: Vec3, handle: usize, axes: [Vec3; 3]) -> Vec3 {
    match handle {
        axis @ 0..3 => start + axes[axis] * (vertex - start).dot(axes[axis]),
        super::gizmo::CENTRE => vertex,
        plane => {
            let normal = axes[plane - super::gizmo::PLANE];
            vertex - normal * (vertex - start).dot(normal)
        }
    }
}

/// During a move with V held, the dragged entities jump so that the main one
/// sits on the vertex nearest to the cursor (along the dragged axis or plane
/// only). Runs after the gizmo has placed them by the mouse.
pub fn snap_drag(world: &mut World) {
    let held = world.get_resource::<EditorInput>().is_some_and(|input| input.keys.pressed(SNAP_KEY));
    let Some(drag) = world.get_resource::<GizmoDrag>() else { return };
    let Some(active) = drag.translation_drag().filter(|_| held) else {
        if drag.snapped.is_some() {
            world.resource_mut::<GizmoDrag>().snapped = None;
        }
        return;
    };
    let cursor = world.query_filtered::<&Window, With<PrimaryWindow>>().single(world).ok().and_then(Window::cursor_position);
    let Some(cursor) = cursor else { return };
    let exclude: Vec<Entity> = active.held.iter().map(|(entity, _)| *entity).collect();
    let hit = nearest_vertex(world, cursor, SNAP_RADIUS, &exclude);
    world.resource_mut::<GizmoDrag>().snapped = hit.map(|hit| hit.position);
    let Some(hit) = hit else { return };
    let Some(&(_, primary_start)) = active.held.first() else { return };
    let target = constrain(primary_start, hit.position, active.handle, active.axes);
    let delta = target - primary_start;
    for (entity, start) in active.held {
        let world_target = start + delta;
        let local = match world.get::<ChildOf>(entity).and_then(|child_of| world.get::<GlobalTransform>(child_of.parent())) {
            Some(parent) => parent.affine().inverse().transform_point3(world_target),
            None => world_target,
        };
        if let Some(mut transform) = world.get_mut::<Transform>(entity) {
            transform.translation = local;
        }
    }
}

/// `oxide.pick.vertex`.
pub fn pick_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: VertexPickRequest = crate::parse_params(params)?;
    if !world.contains_resource::<EditorState>() {
        return Err(crate::internal_error("editor tools are not active"));
    }
    let scale = world.query_filtered::<&Window, With<PrimaryWindow>>().single(world).map(Window::scale_factor).unwrap_or(1.0);
    let exclude: Vec<Entity> = request.exclude.iter().filter_map(|bits| Entity::try_from_bits(*bits)).collect();
    let cursor = Vec2::new(request.x, request.y) / scale;
    let hit = nearest_vertex(world, cursor, request.radius.unwrap_or(SNAP_RADIUS), &exclude);
    let reply = hit.map(|hit| VertexPick {
        position: hit.position.to_array(),
        entity: world.get::<AssetPart>(hit.mesh).map_or(hit.mesh, |part| part.instance).to_bits(),
    });
    serde_json::to_value(reply).map_err(|err| crate::internal_error(err.to_string()))
}

/// `oxide.entity.bounds`: the box around the meshes of an entity (children
/// and parts too), in its own axes.
pub fn bounds_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: oxide_protocol::editing::EntityId = crate::parse_params(params)?;
    let root = Entity::try_from_bits(request.entity)
        .filter(|entity| world.get_entity(*entity).is_ok())
        .ok_or_else(|| crate::invalid_params(format!("entity {} does not exist", request.entity)))?;
    let bounds = local_bounds(world, root);
    let reply = bounds.map(|(min, max)| oxide_protocol::editing::EntityBounds { min: min.to_array(), max: max.to_array() });
    serde_json::to_value(reply).map_err(|err| crate::internal_error(err.to_string()))
}

/// The box of the meshes of `root`, its descendants and its parts, in the
/// space of `root`.
pub fn local_bounds(world: &mut World, root: Entity) -> Option<(Vec3, Vec3)> {
    let mut parts = world.query::<(Entity, &AssetPart)>();
    let mut framed = world.query::<(Entity, &super::FramedWith)>();
    let world = &*world;
    let to_root = world.get::<GlobalTransform>(root)?.affine().inverse();
    let mut members: Vec<Entity> = std::iter::once(root).collect();
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        if let Some(children) = world.get::<Children>(entity) {
            for child in children {
                members.push(*child);
                stack.push(*child);
            }
        }
    }
    members.extend(parts.iter(world).filter(|(_, part)| part.instance == root).map(|(entity, _)| entity));
    members.extend(framed.iter(world).filter(|(_, with)| with.0 == root).map(|(entity, _)| entity));
    members.sort();
    members.dedup();
    let mut bounds: Option<(Vec3, Vec3)> = None;
    for entity in members {
        let (Some(place), Some(aabb)) = (world.get::<GlobalTransform>(entity), world.get::<Aabb>(entity)) else { continue };
        let (center, half) = (Vec3::from(aabb.center), Vec3::from(aabb.half_extents));
        for corner in 0..8 {
            let side = Vec3::new(sign(corner, 1), sign(corner, 2), sign(corner, 4));
            let point = to_root.transform_point3(place.transform_point(center + half * side));
            if point.is_finite() {
                let (min, max) = bounds.unwrap_or((point, point));
                bounds = Some((min.min(point), max.max(point)));
            }
        }
    }
    bounds
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::RenderAssetUsages;
    use bevy::camera::CameraProjection as _;
    use bevy::mesh::PrimitiveTopology;

    #[test]
    fn an_axis_keeps_the_other_coordinates() {
        let axes = [Vec3::X, Vec3::Y, Vec3::Z];
        let start = Vec3::new(1.0, 2.0, 3.0);
        let vertex = Vec3::new(5.0, 6.0, 7.0);
        assert_eq!(constrain(start, vertex, 2, axes), Vec3::new(1.0, 2.0, 7.0));
        assert_eq!(constrain(start, vertex, super::super::gizmo::CENTRE, axes), vertex);
        // The square across Z moves in X and Y only.
        assert_eq!(constrain(start, vertex, super::super::gizmo::PLANE + 2, axes), Vec3::new(5.0, 6.0, 3.0));
    }

    fn world_with_camera() -> World {
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        // A camera at the origin looking along -Z (Bevy's own axes are enough here).
        let mut camera = Camera::default();
        let projection = PerspectiveProjection::default();
        camera.computed.clip_from_view = projection.get_clip_from_view();
        camera.computed.target_info = Some(bevy::camera::RenderTargetInfo { physical_size: UVec2::new(800, 600), scale_factor: 1.0 });
        world.spawn((camera, GlobalTransform::IDENTITY, EditorCamera::still()));
        world
    }

    fn triangle(world: &mut World, at: Vec3) -> Entity {
        let mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        let handle = world.resource_mut::<Assets<Mesh>>().add(mesh);
        world.spawn((Mesh3d(handle), GlobalTransform::from_translation(at))).id()
    }

    #[test]
    fn the_vertex_under_the_cursor_is_found() {
        let mut world = world_with_camera();
        let near = triangle(&mut world, Vec3::new(0.0, 0.0, -5.0));
        // The first vertex is on the axis of the camera: the centre of the screen.
        let hit = nearest_vertex(&mut world, Vec2::new(402.0, 299.0), SNAP_RADIUS, &[]).expect("a vertex near the centre");
        assert_eq!(hit.mesh, near);
        assert!(hit.position.distance(Vec3::new(0.0, 0.0, -5.0)) < 1e-5);
        // Far from every vertex: nothing.
        assert_eq!(nearest_vertex(&mut world, Vec2::new(10.0, 10.0), SNAP_RADIUS, &[]), None);
        // The dragged entity does not snap to itself.
        assert_eq!(nearest_vertex(&mut world, Vec2::new(400.0, 300.0), SNAP_RADIUS, &[near]), None);
    }

    #[test]
    fn the_nearer_vertex_wins_at_the_same_spot() {
        let mut world = world_with_camera();
        let _far = triangle(&mut world, Vec3::new(0.0, 0.0, -20.0));
        let near = triangle(&mut world, Vec3::new(0.0, 0.0, -5.0));
        let hit = nearest_vertex(&mut world, Vec2::new(400.0, 300.0), SNAP_RADIUS, &[]).unwrap();
        assert_eq!(hit.mesh, near);
    }

    #[test]
    fn holding_v_snaps_a_move_along_the_dragged_axis() {
        let mut world = world_with_camera();
        triangle(&mut world, Vec3::new(0.0, 0.0, -5.0));
        let mut window = Window { resolution: bevy::window::WindowResolution::new(800, 600), ..default() };
        // On the first vertex of the triangle, in the middle of the screen.
        window.set_cursor_position(Some(Vec2::new(400.0, 300.0)));
        world.spawn((window, PrimaryWindow));
        let mut input = EditorInput::default();
        input.keys.press(SNAP_KEY);
        world.insert_resource(input);
        let start = Transform::from_xyz(2.0, 3.0, -1.0);
        let moved = world.spawn((start, GlobalTransform::from(start))).id();
        // Dragging the Z arrow: only Z takes the vertex's coordinate.
        world.insert_resource(GizmoDrag::moving(moved, start, 2));
        snap_drag(&mut world);
        assert!(world.get::<Transform>(moved).unwrap().translation.distance(Vec3::new(2.0, 3.0, -5.0)) < 1e-4);
        assert!(world.resource::<GizmoDrag>().snapped.is_some(), "the vertex is marked");
        // V released: no snap, no mark.
        world.resource_mut::<EditorInput>().keys.release(SNAP_KEY);
        snap_drag(&mut world);
        assert!(world.resource::<GizmoDrag>().snapped.is_none());
    }

    #[test]
    fn bounds_are_in_the_axes_of_the_entity() {
        let mut world = World::new();
        let root = world.spawn(GlobalTransform::from(Transform::from_xyz(10.0, 0.0, 0.0).with_scale(Vec3::splat(2.0)))).id();
        let child = world
            .spawn((GlobalTransform::from(Transform::from_xyz(12.0, 0.0, 0.0)), Aabb::from_min_max(Vec3::new(-1.0, -1.0, 0.0), Vec3::new(1.0, 1.0, 2.0))))
            .id();
        world.entity_mut(root).add_child(child);
        let (min, max) = local_bounds(&mut world, root).unwrap();
        assert!(min.distance(Vec3::new(0.5, -0.5, 0.0)) < 1e-5, "{min}");
        assert!(max.distance(Vec3::new(1.5, 0.5, 1.0)) < 1e-5, "{max}");
    }

    #[test]
    fn systems_have_valid_access() {
        IntoSystem::into_system(snap_drag).initialize(&mut World::new());
        IntoSystem::into_system(pick_method).initialize(&mut World::new());
        IntoSystem::into_system(bounds_method).initialize(&mut World::new());
    }
}
