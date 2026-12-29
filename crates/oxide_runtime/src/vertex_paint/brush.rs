//! The brush of the vertex colours in the viewport of the editor.
//!
//! The left button paints the object under the cursor, all its meshes, until it is
//! released: one stroke, one step of the undo. Shift paints the erase colour, `[` and `]`
//! change the size, Esc puts the brush down. The vertices that the brush reaches are
//! drawn as points: a model with few of them has nowhere to hold a small detail.

use std::sync::Arc;

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::{NoFrustumCulling, RenderLayers};
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::mesh::skinning::SkinnedMesh;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures::check_ready};
use bevy::window::PrimaryWindow;
use oxide_protocol::ComponentEdit;
use oxide_protocol::paint::{PaintBrush, PaintTool, PaintView};
use oxide_remote::EditorOnly;
use oxide_remote::editor::{BrushInUse, EDITOR_RENDER_LAYER, EditorGizmos, EditorInput, EditorState, MeshUnderCursor, Picker};
use oxide_remote::editor::component_handles::component_edit;
use oxide_render::facet::{FacetAsset, FacetMesh3d};
use oxide_render::vertex_paint::{MESH_GRID, PaintColors, PaintedVertices, Place, mesh_colors, place_on, point_of, unpainted_mesh};

use super::{VertexPaint, meshes_of, object_of};

/// The smallest and the largest radius, in metres.
const RADIUS: (f32, f32) = (0.01, 100.0);
/// In this time a brush of strength 0.5 goes half of the way to its colour.
const HALF_WAY: f32 = 0.1;
/// More vertices than this under the brush are not drawn: they would be a stain.
const MOST_POINTS: usize = 3000;
/// How many models stay read, for the one the brush comes back to.
const KEPT: usize = 8;

/// The brush and the view chosen in the editor.
#[derive(Resource, Default)]
pub(super) struct Painting {
    pub tool: PaintTool,
    /// There was a brush in the last frame.
    chosen: bool,
    stroke: Option<Stroke>,
    under: Option<MeshUnderCursor>,
}

/// The mesh whose vertices the brush works on.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Source {
    Facet(AssetId<FacetAsset>, u32),
    Mesh(AssetId<Mesh>),
}

/// The vertices of a mesh, one for each place.
#[derive(Default)]
pub(super) struct Vertices {
    grid: i32,
    places: Vec<Place>,
    points: Vec<Vec3>,
    normals: Vec<Vec3>,
    own: Vec<[f32; 4]>,
    triangles: Vec<[u32; 3]>,
    /// Of the box around the points.
    center: Vec3,
    half: Vec3,
}

impl Vertices {
    fn new(grid: i32, places: Vec<Place>, normals: Vec<Vec3>, own: Vec<[f32; 4]>, triangles: Vec<[u32; 3]>) -> Self {
        let points: Vec<Vec3> = places.iter().map(|place| point_of(grid, *place)).collect();
        let low = points.iter().copied().fold(Vec3::INFINITY, Vec3::min);
        let high = points.iter().copied().fold(Vec3::NEG_INFINITY, Vec3::max);
        Self { grid, places, points, normals, own, triangles, center: (low + high) / 2.0, half: (high - low) / 2.0 }
    }

    /// `None` when the vertices are not in memory, or are compressed.
    fn of_mesh(mesh: &Mesh) -> Option<Self> {
        let VertexAttributeValues::Float32x3(positions) = mesh.try_attribute(Mesh::ATTRIBUTE_POSITION).ok()? else { return None };
        if positions.is_empty() || mesh.primitive_topology() != PrimitiveTopology::TriangleList {
            return None;
        }
        let normals = match mesh.try_attribute_option(Mesh::ATTRIBUTE_NORMAL).ok()? {
            Some(VertexAttributeValues::Float32x3(normals)) => Some(normals),
            _ => None,
        };
        let own = mesh_colors(mesh);
        let mut found: HashMap<Place, u32> = HashMap::new();
        let (mut places, mut sums, mut colors) = (Vec::new(), Vec::new(), Vec::new());
        let at: Vec<u32> = positions
            .iter()
            .enumerate()
            .map(|(i, position)| {
                let place = place_on(MESH_GRID, Vec3::from_array(*position));
                let index = *found.entry(place).or_insert_with(|| {
                    places.push(place);
                    sums.push(Vec3::ZERO);
                    colors.push(own.and_then(|own| own.get(i)).copied().unwrap_or([1.0; 4]));
                    places.len() as u32 - 1
                });
                sums[index as usize] += normals.and_then(|normals| normals.get(i)).map_or(Vec3::ZERO, |normal| Vec3::from_array(*normal));
                index
            })
            .collect();
        let corners: Vec<u32> = match mesh.try_indices_option().ok()? {
            Some(indices) => indices.iter().filter_map(|i| at.get(i).copied()).collect(),
            None => at,
        };
        let triangles = corners.chunks_exact(3).map(|corner| [corner[0], corner[1], corner[2]]).collect();
        Some(Self::new(MESH_GRID, places, sums.into_iter().map(Vec3::normalize_or_zero).collect(), colors, triangles))
    }

    fn of_facet(asset: &FacetAsset, mesh: u32) -> std::io::Result<Self> {
        let leaves = asset.leaves(mesh)?;
        let normals = leaves.normals.into_iter().map(Vec3::from_array).collect();
        Ok(Self::new(asset.meshes[mesh as usize].position_precision, leaves.places, normals, leaves.colors, leaves.triangles))
    }

    pub fn len(&self) -> usize {
        self.places.len()
    }

    /// The colour a vertex shows.
    fn color(&self, vertex: usize, painted: Option<&PaintColors>) -> [f32; 4] {
        painted.and_then(|painted| painted.get(self.places[vertex])).map_or(self.own[vertex], |color| color.map(|v| f32::from(v) / 255.0))
    }

    /// Whether a ball of the world can touch the mesh.
    fn near(&self, place: &GlobalTransform, center: Vec3, radius: f32) -> bool {
        let middle = place.transform_point(self.center);
        let scale = place.to_scale_rotation_translation().0.abs().max_element();
        middle.distance(center) <= radius + self.half.length() * scale
    }

    /// The vertices in a ball of the world, with their distance from its centre. With
    /// `facing`, only those that look against that direction.
    fn within(&self, place: &GlobalTransform, center: Vec3, radius: f32, facing: Option<Vec3>) -> Vec<(usize, f32)> {
        if !self.near(place, center, radius) {
            return Vec::new();
        }
        let affine = place.affine();
        // A normal goes with the inverse, also where the scale is not the same on the axes.
        let to_local = affine.inverse().matrix3;
        let mut found = Vec::new();
        for (i, point) in self.points.iter().enumerate() {
            let distance = affine.transform_point3(*point).distance(center);
            if distance > radius {
                continue;
            }
            let seen = facing.is_none_or(|facing| {
                let normal = to_local.transpose() * bevy::math::Vec3A::from(self.normals[i]);
                Vec3::from(normal).normalize_or_zero().dot(facing) < 0.1
            });
            if seen {
                found.push((i, distance));
            }
        }
        found
    }
}

enum Reading {
    Now(Task<Option<Arc<Vertices>>>),
    /// `None`: they cannot be read.
    Done(Option<Arc<Vertices>>),
}

/// The vertices of the models that the brush has been on.
#[derive(Resource, Default)]
pub(super) struct Models {
    read: HashMap<Source, Reading>,
    /// The last ones used come last.
    order: Vec<Source>,
}

impl Models {
    fn forget(&mut self, source: Source) {
        self.read.remove(&source);
        self.order.retain(|other| *other != source);
    }

    fn insert(&mut self, source: Source, reading: Reading) {
        self.read.insert(source, reading);
        self.order.push(source);
        while self.order.len() > KEPT.max(1) {
            let oldest = self.order.remove(0);
            self.read.remove(&oldest);
        }
    }

    /// `None` while they are being read.
    fn ready(&mut self, source: Source, wait: bool) -> Option<Option<Arc<Vertices>>> {
        let reading = self.read.get_mut(&source)?;
        if let Reading::Now(task) = reading {
            let done = if wait { Some(block_on(task)) } else { check_ready(task) };
            *reading = Reading::Done(done?);
        }
        if let Some(at) = self.order.iter().position(|other| *other == source) {
            let last = self.order.remove(at);
            self.order.push(last);
        }
        match reading {
            Reading::Done(vertices) => Some(vertices.clone()),
            Reading::Now(_) => None,
        }
    }
}

/// The mesh an entity was given, before it was painted.
pub(super) fn source_of(world: &World, entity: Entity) -> Option<Source> {
    let entity = world.get_entity(entity).ok()?;
    match entity.get::<FacetMesh3d>() {
        Some(facet) => Some(Source::Facet(facet.asset.id(), facet.mesh)),
        None => Some(Source::Mesh(unpainted_mesh(entity.get()?, entity.get(), entity.get()).id())),
    }
}

/// The vertices of a mesh. `None` while they are read from the disk (never with `wait`);
/// `Some(None)` when they cannot be read.
pub(super) fn vertices_of(world: &mut World, source: Source, wait: bool) -> Option<Option<Arc<Vertices>>> {
    if !world.resource::<Models>().read.contains_key(&source) {
        let reading = match source {
            Source::Mesh(id) => Reading::Done(world.resource::<Assets<Mesh>>().get(id).and_then(Vertices::of_mesh).map(Arc::new)),
            Source::Facet(id, mesh) => match world.get_resource::<Assets<FacetAsset>>().and_then(|assets| assets.get(id)).cloned() {
                None => Reading::Done(None),
                // The pages may be on the disk: hundreds of megabytes for a large scan.
                Some(asset) => Reading::Now(AsyncComputeTaskPool::get().spawn(async move {
                    Vertices::of_facet(&asset, mesh).map(Arc::new).inspect_err(|err| warn!("the vertices of a model cannot be read: {err}")).ok()
                })),
            },
        };
        world.resource_mut::<Models>().insert(source, reading);
    }
    world.resource_mut::<Models>().ready(source, wait)
}

/// A mesh of the object being painted.
struct Target {
    entity: Entity,
    name: String,
    vertices: Arc<Vertices>,
    colors: Arc<PaintColors>,
    /// The colours of the vertices touched, finer than the eight bits they end up in: a
    /// weak brush would stop short.
    fine: HashMap<usize, [f32; 4]>,
    changed: bool,
}

pub(super) struct Stroke {
    object: Entity,
    targets: Vec<Target>,
    last: Option<Vec3>,
}

fn to_bytes(color: [f32; 4]) -> [u8; 4] {
    color.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// How much of the colour a vertex takes in `seconds`, at `distance` from the centre.
fn amount(brush: &PaintBrush, distance: f32, seconds: f32) -> f32 {
    let inner = 1.0 - brush.falloff.clamp(0.0, 1.0);
    let t = distance / brush.radius;
    let fade = if t <= inner { 1.0 } else { 1.0 - ((t - inner) / (1.0 - inner)).clamp(0.0, 1.0) };
    let reach = brush.strength.clamp(0.0, 1.0) * fade * fade * (3.0 - 2.0 * fade);
    1.0 - (1.0 - reach).powf(seconds / HALF_WAY)
}

impl Stroke {
    /// A stroke on an object; `None` while its vertices are read, or when it has none.
    pub fn start(world: &mut World, object: Entity, wait: bool) -> Option<Self> {
        let mut targets = Vec::new();
        for mesh in meshes_of(world, object) {
            // The bones move the vertices of a skinned mesh away from where they are here.
            if world.get::<SkinnedMesh>(mesh.entity).is_some() {
                continue;
            }
            let Some(source) = source_of(world, mesh.entity) else { continue };
            let Some(vertices) = vertices_of(world, source, wait)? else { continue };
            let shown = world.get::<PaintedVertices>(mesh.entity).map(|shown| shown.0.clone());
            let colors = shown.unwrap_or_else(|| Arc::new(PaintColors::new(vertices.grid)));
            targets.push(Target { entity: mesh.entity, name: mesh.name, vertices, colors, fine: HashMap::default(), changed: false });
        }
        (!targets.is_empty()).then_some(Self { object, targets, last: None })
    }

    /// The brush goes to a point of the world in `seconds`.
    pub fn go(&mut self, world: &mut World, brush: &PaintBrush, erase: bool, to: Vec3, facing: Option<Vec3>, seconds: f32) {
        let brush = PaintBrush { radius: brush.radius.clamp(RADIUS.0, RADIUS.1), ..brush.clone() };
        let from = self.last.replace(to).unwrap_or(to);
        // A fast movement must not leave gaps.
        let steps = ((from.distance(to) / (brush.radius * 0.25)).ceil() as u32).clamp(1, 256);
        let color = if erase { brush.erase_color } else { brush.color };
        let facing = facing.filter(|_| !brush.back_faces);
        for target in &mut self.targets {
            let Some(place) = world.get::<GlobalTransform>(target.entity).copied() else { continue };
            let mut touched = false;
            for step in 1..=steps {
                let center = from.lerp(to, step as f32 / steps as f32);
                for (vertex, distance) in target.vertices.within(&place, center, brush.radius, facing) {
                    let part = amount(&brush, distance, seconds / steps as f32);
                    if part <= 0.0 {
                        continue;
                    }
                    let fine = target.fine.entry(vertex).or_insert_with(|| target.vertices.color(vertex, Some(&target.colors)));
                    for channel in (0..4).filter(|channel| brush.channels[*channel]) {
                        fine[channel] += (color[channel] - fine[channel]) * part;
                    }
                    let place = target.vertices.places[vertex];
                    if target.vertices.color(vertex, Some(&target.colors)).map(f32::to_bits) != to_bytes(*fine).map(|v| (f32::from(v) / 255.0).to_bits()) {
                        Arc::make_mut(&mut target.colors).set(place, to_bytes(*fine));
                        touched = true;
                    }
                }
            }
            if touched {
                target.changed = true;
                world.entity_mut(target.entity).insert(PaintedVertices(target.colors.clone()));
            }
        }
    }

    /// The colours enter the component of the object, to be saved and undone.
    pub fn finish(self, world: &mut World, label: &str) -> Option<ComponentEdit> {
        let changed: Vec<(String, Arc<PaintColors>)> = self.targets.into_iter().filter(|target| target.changed).map(|target| (target.name, target.colors)).collect();
        change(world, self.object, label, |paint| changed.iter().for_each(|(name, colors)| paint.set(name, colors)))
    }
}

/// Changes the colours of an object and describes the change for the editor's undo.
pub(super) fn change(world: &mut World, object: Entity, label: &str, change: impl FnOnce(&mut VertexPaint)) -> Option<ComponentEdit> {
    let before = world.get::<VertexPaint>(object).cloned().unwrap_or_default();
    let mut after = before.clone();
    change(&mut after);
    let registry = world.resource::<AppTypeRegistry>().clone();
    let edit = component_edit(&registry, object, label, &before, &after)?;
    world.entity_mut(object).insert(after);
    Some(edit)
}

/// One colour on some channels of every vertex of an object.
pub(super) fn fill(world: &mut World, object: Entity, color: [f32; 4], channels: [bool; 4]) -> Option<ComponentEdit> {
    let mut filled = Vec::new();
    for mesh in meshes_of(world, object) {
        let old = world.get::<PaintedVertices>(mesh.entity).map(|shown| shown.0.clone());
        let mix = |from: [f32; 4]| to_bytes(std::array::from_fn(|i| if channels[i] { color[i] } else { from[i] }));
        if channels == [true; 4] {
            filled.push((mesh.name, PaintColors::filled(mesh.grid, Some(to_bytes(color)))));
            continue;
        }
        let Some(vertices) = source_of(world, mesh.entity).and_then(|source| vertices_of(world, source, true)?) else { continue };
        // The other channels stay as they are: often the same everywhere.
        let of = |vertex: usize| mix(vertices.color(vertex, old.as_deref()));
        let common = of(0);
        let mut colors = PaintColors::filled(vertices.grid, Some(common));
        for vertex in 0..vertices.len() {
            let color = of(vertex);
            if color != common {
                colors.set(vertices.places[vertex], color);
            }
        }
        filled.push((mesh.name, colors));
    }
    change(world, object, "Fill Vertex Colors", |paint| filled.iter().for_each(|(name, colors)| paint.set(name, colors)))
}

/// Two objects with the same meshes: the same model, or shapes of the same size, each
/// with a mesh of its own.
pub(super) fn same_vertices(world: &mut World, a: Entity, b: Entity) -> bool {
    let (a, b) = (meshes_of(world, a), meshes_of(world, b));
    a.len() == b.len()
        && a.iter().zip(&b).all(|(a, b)| {
            let (Some(first), Some(second)) = (source_of(world, a.entity), source_of(world, b.entity)) else { return false };
            let mut places = |source| vertices_of(world, source, true).flatten();
            a.name == b.name && (first == second || places(first).zip(places(second)).is_some_and(|(a, b)| a.grid == b.grid && a.places == b.places))
        })
}

fn under_cursor(In(cursor): In<Vec2>, mut picker: Picker) -> Option<(MeshUnderCursor, Vec3)> {
    let ray = picker.ray(cursor)?;
    Some((picker.hit_mesh(ray)?, *ray.direction))
}

/// `[` and `]` change the size, Esc puts the brush down: the panel reads the brush from
/// the game and follows.
fn shortcuts(tool: &mut PaintTool, keys: &ButtonInput<KeyCode>) {
    if keys.just_pressed(KeyCode::Escape) {
        tool.brush = None;
        return;
    }
    let Some(brush) = &mut tool.brush else { return };
    if keys.just_pressed(KeyCode::BracketLeft) {
        brush.radius = (brush.radius / 1.25).max(RADIUS.0);
    }
    if keys.just_pressed(KeyCode::BracketRight) {
        brush.radius = (brush.radius * 1.25).min(RADIUS.1);
    }
}

fn hold(mut painting: ResMut<Painting>, mut editor: ResMut<EditorState>, input: Res<EditorInput>) {
    let painting = painting.bypass_change_detection();
    let working = painting.tool.brush.is_some() && !editor.playing && !editor.viewing_game();
    if working {
        shortcuts(&mut painting.tool, &input.keys);
    }
    let chosen = painting.tool.brush.is_some();
    let fresh = chosen && !painting.chosen;
    if !BrushInUse::hold(&mut editor, "paint", chosen, fresh, working) {
        painting.tool.brush = None;
    }
    painting.chosen = painting.tool.brush.is_some();
}

/// The brush under the mouse.
fn paint(world: &mut World) {
    let painting = world.resource::<Painting>();
    if painting.tool.brush.is_none() && painting.stroke.is_none() {
        return;
    }
    let brush = painting.tool.brush.clone().filter(|_| world.resource::<EditorState>().brush.is_active());
    let input = world.resource::<EditorInput>();
    let pressed = input.buttons.pressed(MouseButton::Left);
    let start = input.buttons.just_pressed(MouseButton::Left)
        && !input.buttons.pressed(MouseButton::Right)
        && !input.keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    let flying = input.buttons.pressed(MouseButton::Right);
    let shift = input.keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let seconds = world.resource::<Time<Real>>().delta_secs().min(0.1);
    let cursor = world.query_filtered::<&Window, With<PrimaryWindow>>().single(world).ok().and_then(Window::cursor_position).filter(|_| !flying);
    let hit = cursor.filter(|_| brush.is_some()).and_then(|cursor| world.run_system_cached_with(under_cursor, cursor).ok()?);
    let mut painting = world.resource_mut::<Painting>();
    painting.under = hit.map(|(hit, _)| hit);
    let mut stroke = painting.stroke.take();
    // Read the model before the first press: the vertices show, and the stroke starts at once.
    if stroke.is_none()
        && let Some((hit, _)) = hit
    {
        let object = object_of(world, hit.entity);
        let ready = Stroke::start(world, object, false);
        if start {
            stroke = ready.or_else(|| Stroke::start(world, object, true));
            // What is painted is what the panel fills and clears.
            let mut state = world.resource_mut::<EditorState>();
            if stroke.is_some() && !state.selection.contains(&object) {
                state.select(vec![object]);
            }
        }
    }
    let Some(mut stroke) = stroke else { return };
    let alive = world.get_entity(stroke.object).is_ok() && stroke.targets.iter().all(|target| world.get_entity(target.entity).is_ok());
    if let Some(brush) = brush.as_ref().filter(|_| pressed && alive) {
        match hit.filter(|(hit, _)| object_of(world, hit.entity) == stroke.object) {
            Some((hit, direction)) => stroke.go(world, brush, brush.erase != shift, hit.point, Some(direction), seconds),
            // It comes back somewhere else: no line in between.
            None => stroke.last = None,
        }
        world.resource_mut::<Painting>().stroke = Some(stroke);
        return;
    }
    if alive && let Some(edit) = stroke.finish(world, "Paint Vertex Colors") {
        world.resource_mut::<EditorState>().component_edits.push(edit);
    }
}

fn shown_as(color: [f32; 4], view: PaintView) -> [f32; 4] {
    let of = |v: f32| [v, v, v, 1.0];
    match view {
        PaintView::Colors => [color[0], color[1], color[2], 1.0],
        PaintView::Red => of(color[0]),
        PaintView::Green => of(color[1]),
        PaintView::Blue => of(color[2]),
        PaintView::Alpha => of(color[3]),
    }
}

/// The circle of the brush on the surface, and the vertices inside it.
fn preview(world: &mut World) {
    let painting = world.resource::<Painting>();
    let Some((brush, hit)) = painting.tool.brush.clone().zip(painting.under).filter(|_| world.resource::<EditorState>().brush.is_active()) else { return };
    let shift = world.resource::<EditorInput>().keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let mut points = Vec::new();
    let object = object_of(world, hit.entity);
    let camera = world.query_filtered::<&GlobalTransform, With<oxide_remote::editor::EditorCamera>>().single(world).map(GlobalTransform::translation).unwrap_or(hit.point);
    let facing = (!brush.back_faces).then(|| (hit.point - camera).normalize_or_zero());
    for mesh in meshes_of(world, object) {
        if world.get::<SkinnedMesh>(mesh.entity).is_some() {
            continue;
        }
        let Some(Some(Some(vertices))) = source_of(world, mesh.entity).map(|source| vertices_of(world, source, false)) else { continue };
        let Some(place) = world.get::<GlobalTransform>(mesh.entity).copied() else { continue };
        let colors = world.get::<PaintedVertices>(mesh.entity).map(|shown| shown.0.clone());
        let near = vertices.within(&place, hit.point, brush.radius, facing);
        points.extend(near.into_iter().take(MOST_POINTS).map(|(vertex, _)| (place.transform_point(vertices.points[vertex]), vertices.color(vertex, colors.as_deref()))));
    }
    if points.len() >= MOST_POINTS {
        points.clear();
    }
    let color = if brush.erase != shift { brush.erase_color } else { brush.color };
    let _ = world.run_system_cached_with(draw, (brush, hit, color, points));
}

type Drawing = (PaintBrush, MeshUnderCursor, [f32; 4], Vec<(Vec3, [f32; 4])>);

fn draw(In((brush, hit, color, points)): In<Drawing>, mut gizmos: Gizmos<EditorGizmos>, camera: Query<&GlobalTransform, With<oxide_remote::editor::EditorCamera>>) {
    let normal = hit.normal.try_normalize().unwrap_or(oxide_axes::UP);
    let flat = Isometry3d::new(hit.point + normal * brush.radius * 0.01, Quat::from_rotation_arc(Vec3::Z, normal));
    // White and black disappear on a white and on a black wall: the circle is neither.
    let line = Color::srgb(0.45, 0.8, 1.0);
    gizmos.circle(flat, brush.radius, line);
    if brush.falloff > 0.02 && brush.falloff < 0.98 {
        gizmos.circle(flat, brush.radius * (1.0 - brush.falloff), line.with_alpha(0.45));
    }
    gizmos.line(hit.point, hit.point + normal * brush.radius * 0.5, Color::linear_rgb(color[0], color[1], color[2]));
    let Ok(camera) = camera.single() else { return };
    let (right, up) = (camera.right().as_vec3(), camera.up().as_vec3());
    for (point, color) in points {
        // About three pixels, over the surface.
        let to_eye = camera.translation() - point;
        let size = to_eye.length() * 0.0016;
        let at = point + to_eye.normalize_or_zero() * size * 2.0;
        let color = Color::linear_rgb(color[0], color[1], color[2]);
        gizmos.line(at - right * size, at + right * size, color);
        gizmos.line(at - up * size, at + up * size, color);
    }
}

/// The colours of a selected mesh, laid over it.
struct Overlay {
    entity: Entity,
    mesh: Handle<Mesh>,
    vertices: Arc<Vertices>,
    colors: Option<Arc<PaintColors>>,
    view: PaintView,
}

#[derive(Resource, Default)]
struct Overlays {
    shown: HashMap<Entity, Overlay>,
    material: Option<Handle<StandardMaterial>>,
}

fn overlay_colors(vertices: &Vertices, colors: Option<&PaintColors>, view: PaintView) -> Vec<[f32; 4]> {
    (0..vertices.len()).map(|vertex| shown_as(vertices.color(vertex, colors), view)).collect()
}

/// Shows the colours, or a channel, in place of the materials of the selected objects: a
/// mesh over each of theirs, that only the camera of the editor sees.
fn view_colors(world: &mut World) {
    let state = world.resource::<EditorState>();
    let view = world.resource::<Painting>().tool.view.filter(|_| !state.playing);
    if view.is_none() && world.resource::<Overlays>().shown.is_empty() {
        return;
    }
    let selection = state.selection.to_vec();
    let mut wanted = Vec::new();
    if view.is_some() {
        for object in selection {
            wanted.extend(meshes_of(world, object).into_iter().map(|mesh| mesh.entity).filter(|mesh| world.get::<InheritedVisibility>(*mesh).is_some_and(|v| v.get())));
        }
    }
    world.resource_scope(|world, mut overlays: Mut<Overlays>| {
        let gone: Vec<Entity> = overlays.shown.keys().copied().filter(|entity| !wanted.contains(entity)).collect();
        for entity in gone {
            if let Some(overlay) = overlays.shown.remove(&entity) {
                let _ = world.try_despawn(overlay.entity);
            }
        }
        let Some(view) = view else { return };
        for entity in wanted {
            let Some(Some(Some(vertices))) = source_of(world, entity).map(|source| vertices_of(world, source, false)) else { continue };
            let Some(place) = world.get::<GlobalTransform>(entity).copied() else { continue };
            let colors = world.get::<PaintedVertices>(entity).map(|shown| shown.0.clone());
            if let Some(overlay) = overlays.shown.get_mut(&entity).filter(|overlay| Arc::ptr_eq(&overlay.vertices, &vertices)) {
                let same = match (&overlay.colors, &colors) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                };
                if !same || overlay.view != view {
                    (overlay.colors, overlay.view) = (colors.clone(), view);
                    if let Some(mut mesh) = world.resource_mut::<Assets<Mesh>>().get_mut(&overlay.mesh) {
                        mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, overlay_colors(&vertices, colors.as_deref(), view));
                    }
                }
                if let Some(mut transform) = world.get_mut::<Transform>(overlay.entity) {
                    transform.set_if_neq(place.compute_transform());
                }
                continue;
            }
            let mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
                .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vertices.points.iter().map(|point| point.to_array()).collect::<Vec<_>>())
                .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vertices.normals.iter().map(|normal| normal.to_array()).collect::<Vec<_>>())
                .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, overlay_colors(&vertices, colors.as_deref(), view))
                .with_inserted_indices(Indices::U32(vertices.triangles.iter().flatten().copied().collect()));
            let mesh = world.resource_mut::<Assets<Mesh>>().add(mesh);
            let material = overlays.material.get_or_insert_with(|| {
                // Over the mesh it repeats, whose level of detail is up to a pixel away.
                world.resource_mut::<Assets<StandardMaterial>>().add(StandardMaterial { unlit: true, depth_bias: 60_000.0, ..default() })
            });
            let bundle = (
                Name::new("Vertex Colors"),
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material.clone()),
                place.compute_transform(),
                RenderLayers::layer(EDITOR_RENDER_LAYER),
                EditorOnly,
                NotShadowCaster,
                NotShadowReceiver,
                NoFrustumCulling,
            );
            let overlay = Overlay { entity: world.spawn(bundle).id(), mesh, vertices, colors, view };
            if let Some(old) = overlays.shown.insert(entity, overlay) {
                let _ = world.try_despawn(old.entity);
            }
        }
    });
}

/// A model read again from the disk has other vertices.
fn forget_changed(mut models: ResMut<Models>, mut meshes: MessageReader<AssetEvent<Mesh>>, mut facets: MessageReader<AssetEvent<FacetAsset>>) {
    for event in meshes.read() {
        if let AssetEvent::Modified { id } | AssetEvent::Removed { id } = event {
            models.forget(Source::Mesh(*id));
        }
    }
    for event in facets.read() {
        if let AssetEvent::Modified { id } | AssetEvent::Removed { id } = event {
            let of: Vec<Source> = models.order.iter().copied().filter(|source| matches!(source, Source::Facet(asset, _) if asset == id)).collect();
            of.into_iter().for_each(|source| models.forget(source));
        }
    }
}

pub(super) fn plugin(app: &mut App) {
    app.init_resource::<Painting>().init_resource::<Models>().init_resource::<Overlays>().add_message::<AssetEvent<FacetAsset>>();
    // In a finished game there is no editor.
    let in_editor = resource_exists::<EditorState>.and_then(resource_exists::<EditorInput>);
    app.add_systems(Update, (forget_changed, hold, paint, preview, view_colors).chain().run_if(in_editor));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> World {
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Models>();
        world.init_resource::<AppTypeRegistry>();
        world.resource::<AppTypeRegistry>().write().register::<VertexPaint>();
        world
    }

    /// A square of 10 × 10 metres with a vertex every metre, looking up.
    fn ground(world: &mut World, place: Transform) -> Entity {
        let mesh = Mesh::from(Plane3d::new(Vec3::Z, Vec2::splat(5.0)).mesh().subdivisions(9));
        let mesh = world.resource_mut::<Assets<Mesh>>().add(mesh);
        world.spawn((Mesh3d(mesh), place, GlobalTransform::from(place))).id()
    }

    fn shown(world: &World, entity: Entity, at: Vec3) -> Option<[u8; 4]> {
        world.get::<PaintedVertices>(entity)?.0.get(place_on(MESH_GRID, at))
    }

    #[test]
    fn systems_initialize() {
        IntoSystem::into_system(hold).initialize(&mut World::new());
        IntoSystem::into_system(under_cursor).initialize(&mut World::new());
        IntoSystem::into_system(draw).initialize(&mut World::new());
        IntoSystem::into_system(forget_changed).initialize(&mut World::new());
    }

    #[test]
    fn a_stroke_paints_what_it_reaches_and_can_be_undone() {
        let mut world = world();
        // Twice as large, and somewhere else: the brush is in metres of the world.
        let place = Transform::from_xyz(100.0, 0.0, 3.0).with_scale(Vec3::splat(2.0));
        let entity = ground(&mut world, place);
        let brush = PaintBrush { radius: 1.0, strength: 1.0, falloff: 0.0, ..default() };
        let mut stroke = Stroke::start(&mut world, entity, true).unwrap();
        let above = place.transform_point(Vec3::new(0.8, 0.8, 0.0));
        stroke.go(&mut world, &brush, false, above, Some(-Vec3::Z), 0.016);
        let edit = stroke.finish(&mut world, "Paint Vertex Colors").unwrap();
        let painted = world.get::<PaintedVertices>(entity).unwrap().0.clone();
        assert_eq!(painted.len(), 1);
        assert_eq!(painted.iter().next().unwrap().1, [255, 0, 0, 255]);
        assert_eq!(edit.component, oxide_protocol::paint::VERTEX_PAINT);
        assert_eq!(edit.before, serde_json::json!({ "meshes": [] }));
        // What the component says is what is shown.
        assert_eq!(world.get::<VertexPaint>(entity).unwrap().get("").unwrap().read().unwrap(), *painted);

        // Without a change there is nothing to undo.
        let mut again = Stroke::start(&mut world, entity, true).unwrap();
        again.go(&mut world, &brush, false, above, Some(-Vec3::Z), 0.016);
        assert!(again.finish(&mut world, "Paint Vertex Colors").is_none());
    }

    #[test]
    fn the_far_side_and_the_channels_off_stay_as_they_are() {
        let mut world = world();
        let entity = ground(&mut world, Transform::IDENTITY);
        let brush = PaintBrush { radius: 20.0, strength: 1.0, falloff: 0.0, color: [0.0; 4], ..default() };
        // Seen from below, a ground that looks up.
        let mut stroke = Stroke::start(&mut world, entity, true).unwrap();
        stroke.go(&mut world, &brush, false, Vec3::ZERO, Some(Vec3::Z), 0.1);
        assert!(stroke.finish(&mut world, "").is_none());
        let mut stroke = Stroke::start(&mut world, entity, true).unwrap();
        stroke.go(&mut world, &PaintBrush { back_faces: true, ..brush }, false, Vec3::ZERO, Some(Vec3::Z), 0.1);
        assert!(stroke.finish(&mut world, "").is_some());
        assert_eq!(shown(&world, entity, Vec3::new(5.0, 5.0, 0.0)), Some([0, 0, 0, 255]), "the alpha is off");
    }

    /// Eight bits lose the small steps of a weak brush: it gets there all the same.
    #[test]
    fn a_weak_brush_arrives() {
        let mut world = world();
        let entity = ground(&mut world, Transform::IDENTITY);
        let brush = PaintBrush { radius: 20.0, strength: 0.01, falloff: 0.0, color: [0.0; 4], ..default() };
        let mut stroke = Stroke::start(&mut world, entity, true).unwrap();
        (0..6000).for_each(|_| stroke.go(&mut world, &brush, false, Vec3::ZERO, None, 0.016));
        stroke.finish(&mut world, "").unwrap();
        assert_eq!(shown(&world, entity, Vec3::new(5.0, 5.0, 0.0)), Some([0, 0, 0, 255]));
    }

    #[test]
    fn the_strength_is_that_of_half_a_way_and_fades_at_the_edge() {
        let brush = PaintBrush { radius: 2.0, strength: 0.5, falloff: 0.5, ..default() };
        assert!((amount(&brush, 0.0, HALF_WAY) - 0.5).abs() < 1e-6);
        // The same time in more frames gives the same colour.
        let left = (1.0 - amount(&brush, 0.0, HALF_WAY / 4.0)).powi(4);
        assert!((left - 0.5).abs() < 1e-5);
        assert_eq!(amount(&brush, 1.0, HALF_WAY), amount(&brush, 0.0, HALF_WAY));
        assert!(amount(&brush, 1.5, HALF_WAY) < amount(&brush, 1.1, HALF_WAY));
        assert_eq!(amount(&brush, 2.0, HALF_WAY), 0.0);
    }

    #[test]
    fn two_shapes_of_the_same_size_have_the_same_vertices() {
        let mut world = world();
        let [a, b] = [0.0, 20.0].map(|x| ground(&mut world, Transform::from_xyz(x, 0.0, 0.0)));
        let mesh = world.resource_mut::<Assets<Mesh>>().add(Mesh::from(Plane3d::new(Vec3::Z, Vec2::splat(4.0)).mesh().subdivisions(9)));
        let smaller = world.spawn(Mesh3d(mesh)).id();
        assert!(same_vertices(&mut world, a, b));
        assert!(!same_vertices(&mut world, a, smaller));
    }

    #[test]
    fn filling_a_channel_keeps_the_others() {
        let mut world = world();
        let entity = ground(&mut world, Transform::IDENTITY);
        let corner = Vec3::new(5.0, 5.0, 0.0);
        let brush = PaintBrush { radius: 1.05, strength: 1.0, falloff: 0.0, ..default() };
        let mut stroke = Stroke::start(&mut world, entity, true).unwrap();
        stroke.go(&mut world, &brush, false, corner, None, 0.1);
        stroke.finish(&mut world, "").unwrap();
        fill(&mut world, entity, [0.0, 0.0, 1.0, 0.0], [false, false, false, true]).unwrap();
        let saved = world.get::<VertexPaint>(entity).unwrap().get("").unwrap().read().unwrap();
        assert_eq!(saved.get(place_on(MESH_GRID, corner)), Some([255, 0, 0, 0]));
        assert_eq!(saved.fill(), Some([255, 255, 255, 0]), "all the others are the same");
        assert!(saved.len() < 5);
        fill(&mut world, entity, [0.0; 4], [true; 4]).unwrap();
        let saved = world.get::<VertexPaint>(entity).unwrap().get("").unwrap().clone();
        assert_eq!((saved.fill, saved.colors.as_str()), (Some([0; 4]), ""));
    }
}
