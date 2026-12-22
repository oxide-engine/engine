//! The collision of a model (docs/physics.md): the shapes drawn in the file,
//! named with the usual prefixes, and the ones made from the model itself.
//!
//! The nodes of the shapes never reach the game: [`extract`] takes them out of
//! the converted model and leaves their description in the extras of its
//! `asset`, so that changing the collision settings does not convert the model
//! again. [`build`] puts the file `<model>.collision` together from those and
//! from the settings.

use std::collections::BTreeSet;

use anyhow::Context;
use oxide_axes::glam::{Mat3, Mat4, Quat, Vec3};
use oxide_project::collision::{AddedShape, CollisionAsset, CollisionGeometry, CollisionMode, CollisionSettings, CollisionShape, SimpleShape};
use parry3d::transformation::vhacd::{VHACD, VHACDParameters};
use serde_json::{Value, json};

use crate::axes::{Document, array, index};
use crate::objects;

/// Changes with what [`build`] makes: invalidates the collision files.
pub const COLLISION_PIPELINE_VERSION: u32 = 1;

/// The shapes of the file, in `asset.extras` of the converted model.
const EXTRAS: &str = "oxide_collision";

/// With automatic collision, a model longer than this collides with its exact
/// triangles: it is a building or a piece of the level, not a prop.
pub const AUTO_MESH_SIZE: f32 = 4.0;

/// Corners of a hull made from the model: more only cost time in the game.
const HULL_POINTS: usize = 48;

/// Pieces closer to one solid than this part of the whole volume are merged.
const MERGE_TOLERANCE: f32 = 0.015;

/// What a prefix says about a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prefix {
    Convex,
    Box,
    Sphere,
    Capsule,
}

/// `UCX_Crate_01` is a convex shape of `Crate_01`: the usual prefixes, any case.
pub fn prefix(name: &str) -> Option<(Prefix, &str)> {
    let (start, rest) = name.split_at_checked(4)?;
    let kind = [("UCX_", Prefix::Convex), ("UBX_", Prefix::Box), ("USP_", Prefix::Sphere), ("UCP_", Prefix::Capsule)]
        .into_iter()
        .find(|(prefix, _)| start.eq_ignore_ascii_case(prefix))?
        .1;
    Some((kind, rest))
}

/// The prefix of a node, or of its mesh: some exporters keep only one name.
fn node_prefix(doc: &Value, node: usize) -> Option<Prefix> {
    let entry = &doc["nodes"][node];
    let mesh = index(&entry["mesh"]);
    let named = |name: &Value| name.as_str().and_then(prefix).map(|(kind, _)| kind);
    named(&entry["name"]).or_else(|| named(&doc["meshes"][mesh?]["name"]))
}

/// Takes the collision nodes out of a converted model and notes their shapes in
/// its extras. Answers how many there were.
pub(crate) fn extract(doc: &mut Value, bin: &[u8]) -> anyhow::Result<usize> {
    let nodes = objects::scene_nodes(doc);
    let marked: Vec<(usize, Mat4, Prefix)> = nodes.iter().filter_map(|(node, world)| Some((*node, *world, node_prefix(doc, *node)?))).collect();
    if marked.is_empty() {
        return Ok(0);
    }
    let mut shapes = Vec::new();
    for (node, world, kind) in &marked {
        // Below a node with the prefix there may be the meshes of the shape.
        for (part, place) in objects::placed(doc, &[(*node, *world * objects::local(&doc["nodes"][*node]).inverse())]) {
            if part != *node && node_prefix(doc, part).is_some() {
                continue;
            }
            let points = mesh_points(doc, bin, part)?;
            if points.is_empty() {
                continue;
            }
            let name = unique(objects::node_name(doc, *node), &shapes);
            if let Some((place, geometry)) = drawn_shape(*kind, &points, place) {
                shapes.push(shape(name, place, geometry, false));
            }
        }
    }
    let mut gone = BTreeSet::new();
    for (node, ..) in &marked {
        objects::subtree(doc, *node, &mut gone);
    }
    // A bone below a shape is still a bone.
    for joint in array(&doc["skins"]).iter().flat_map(|skin| array(&skin["joints"])).filter_map(index) {
        gone.remove(&joint);
    }
    let kept = (0..array(&doc["nodes"]).len()).filter(|node| !gone.contains(node)).collect();
    objects::keep_nodes(doc, &kept);
    if !doc["asset"]["extras"].is_object() {
        doc["asset"]["extras"] = json!({});
    }
    let count = shapes.len();
    doc["asset"]["extras"][EXTRAS] = Value::Array(shapes.iter().map(to_json).collect());
    Ok(count)
}

/// The model has moved by `by` (its pivot): so do the shapes of the file.
pub(crate) fn shift(doc: &mut Value, by: Vec3) {
    let Some(shapes) = doc.pointer_mut(&format!("/asset/extras/{EXTRAS}")).and_then(Value::as_array_mut) else { return };
    for shape in shapes {
        if let Some(position) = crate::axes::floats::<3>(&shape["position"]) {
            shape["position"] = json!((Vec3::from_array(position) + by).to_array());
        }
    }
}

/// Whether [`extract`] found shapes in the file.
pub(crate) fn has_shapes(doc: &Value) -> bool {
    doc.pointer(&format!("/asset/extras/{EXTRAS}")).is_some()
}

fn to_json(shape: &CollisionShape) -> Value {
    let (key, value) = match &shape.geometry {
        CollisionGeometry::Box { half } => ("box", json!(half)),
        CollisionGeometry::Sphere { radius } => ("sphere", json!(radius)),
        CollisionGeometry::Capsule { half_height, radius } => ("capsule", json!([half_height, radius])),
        CollisionGeometry::Hull { points } => ("hull", json!(points)),
        CollisionGeometry::Mesh { .. } => unreachable!("a drawn shape is never a mesh"),
    };
    json!({ "name": shape.name, "position": shape.position, "rotation": shape.rotation, key: value })
}

fn from_json(value: &Value) -> Option<CollisionShape> {
    use crate::axes::floats;
    let number = |value: &Value| value.as_f64().map(|v| v as f32);
    let geometry = if let Some(half) = floats(&value["box"]) {
        CollisionGeometry::Box { half }
    } else if let Some(radius) = number(&value["sphere"]) {
        CollisionGeometry::Sphere { radius }
    } else if let Some([half_height, radius]) = floats(&value["capsule"]) {
        CollisionGeometry::Capsule { half_height, radius }
    } else {
        CollisionGeometry::Hull { points: value["hull"].as_array()?.iter().filter_map(floats).collect() }
    };
    Some(CollisionShape {
        name: value["name"].as_str()?.to_owned(),
        position: floats(&value["position"])?,
        rotation: floats(&value["rotation"])?,
        geometry,
        added: false,
    })
}

fn unique(name: &str, taken: &[CollisionShape]) -> String {
    (1..).map(|n| if n == 1 { name.to_owned() } else { format!("{name}_{n}") }).find(|name| taken.iter().all(|shape| shape.name != *name)).unwrap()
}

fn shape(name: String, place: Mat4, geometry: CollisionGeometry, added: bool) -> CollisionShape {
    let (_, rotation, position) = place.to_scale_rotation_translation();
    CollisionShape { name, position: position.to_array(), rotation: rotation.to_array(), geometry, added }
}

/// The vertices a node draws, in its own space, each once.
fn mesh_points(doc: &mut Value, bin: &[u8], node: usize) -> anyhow::Result<Vec<Vec3>> {
    let Some(mesh) = index(&doc["nodes"][node]["mesh"]) else { return Ok(Vec::new()) };
    let accessors: Vec<usize> = array(&doc["meshes"][mesh]["primitives"]).iter().filter_map(|p| index(&p["attributes"]["POSITION"])).collect();
    let document = Document::open(doc, bin);
    let mut points = Vec::new();
    for accessor in accessors {
        points.extend(document.read(accessor, 3)?.chunks_exact(3).map(Vec3::from_slice));
    }
    Ok(distinct(points))
}

fn distinct(points: Vec<Vec3>) -> Vec<Vec3> {
    let mut seen = std::collections::HashSet::new();
    points.into_iter().filter(|p| p.is_finite() && seen.insert(p.to_array().map(|v| (v + 0.0).to_bits()))).collect()
}

fn bounds(points: &[Vec3]) -> (Vec3, Vec3) {
    points.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(low, high), p| (low.min(*p), high.max(*p)))
}

/// The shape a prefixed node stands for: where it goes in the model and its form.
fn drawn_shape(kind: Prefix, points: &[Vec3], world: Mat4) -> Option<(Mat4, CollisionGeometry)> {
    if kind == Prefix::Convex {
        let points: Vec<Vec3> = points.iter().map(|p| world.transform_point3(*p)).collect();
        let hull = Hull::of(&points)?;
        return Some((Mat4::IDENTITY, hull.geometry()));
    }
    // The box around the points, in the space of the node: a box whose mesh is
    // itself turned (FBX files often are) is measured along its own edges.
    let (turn, low, high) = match corners_of_a_box(points) {
        Some(turn) => {
            let local: Vec<Vec3> = points.iter().map(|p| turn.inverse() * *p).collect();
            let (low, high) = bounds(&local);
            (turn, low, high)
        }
        None => {
            let (low, high) = bounds(points);
            (Quat::IDENTITY, low, high)
        }
    };
    let frame = world * Mat4::from_quat(turn);
    let scale = Vec3::new(frame.x_axis.truncate().length(), frame.y_axis.truncate().length(), frame.z_axis.truncate().length());
    let axes = [frame.x_axis, frame.y_axis, frame.z_axis].map(|axis| axis.truncate().normalize_or_zero());
    // A right-handed frame, whatever mirror the node has: the shapes are symmetric.
    let rotation = Quat::from_mat3(&Mat3::from_cols(axes[0], axes[1], axes[0].cross(axes[1]))).normalize();
    let position = frame.transform_point3((low + high) / 2.0);
    let half = (high - low) / 2.0 * scale;
    let place = |rotation: Quat| Mat4::from_rotation_translation(rotation, position);
    Some(match kind {
        Prefix::Box => (place(rotation), CollisionGeometry::Box { half: half.max(Vec3::splat(0.0005)).to_array() }),
        Prefix::Sphere => (place(Quat::IDENTITY), CollisionGeometry::Sphere { radius: half.max_element() }),
        _ => {
            let (turn, geometry) = capsule_in(half);
            (place(rotation * turn), geometry)
        }
    })
}

/// The turn of a box given by its eight corners, when that is what the points
/// are and the box does not already lie along the axes.
fn corners_of_a_box(points: &[Vec3]) -> Option<Quat> {
    if points.len() != 8 {
        return None;
    }
    let size = points.iter().map(|p| p.distance(points[0])).fold(0.0, f32::max);
    let near = |a: Vec3, b: Vec3| a.distance(b) < size * 1e-3;
    let from: Vec<Vec3> = points[1..].iter().map(|p| *p - points[0]).collect();
    for (i, a) in from.iter().enumerate() {
        for (j, b) in from.iter().enumerate().skip(i + 1) {
            for c in &from[j + 1..] {
                let square = |a: &Vec3, b: &Vec3| a.normalize().dot(b.normalize()).abs() < 1e-3;
                if square(a, b) && square(b, c) && square(a, c) && from.iter().any(|p| near(*p, *a + *b + *c)) {
                    let axes = [a, b, c].map(|axis| axis.normalize());
                    // Along the axes already: keep the names of its sides.
                    if axes.iter().all(|axis| axis.abs().max_element() > 0.9999) {
                        return None;
                    }
                    return Some(Quat::from_mat3(&Mat3::from_cols(axes[0], axes[1], axes[0].cross(axes[1]))).normalize());
                }
            }
        }
    }
    None
}

/// The capsule along the longest side of a box, and the turn that takes the Z
/// of the engine's capsules there.
fn capsule_in(half: Vec3) -> (Quat, CollisionGeometry) {
    let (turn, long, a, b) = if half.z >= half.x && half.z >= half.y {
        (Quat::IDENTITY, half.z, half.x, half.y)
    } else if half.x >= half.y {
        (Quat::from_rotation_arc(Vec3::Z, Vec3::X), half.x, half.y, half.z)
    } else {
        (Quat::from_rotation_arc(Vec3::Z, Vec3::Y), half.y, half.x, half.z)
    };
    let radius = a.max(b).max(0.0005);
    (turn, CollisionGeometry::Capsule { half_height: (long - radius).max(0.0), radius })
}

/// The triangles of a model that things bump into, in its own space.
#[derive(Default)]
struct Solid {
    points: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
    /// The model has a skeleton: its shape is not the one of the file.
    skinned: bool,
}

/// `everything` also takes the leaves (cut-out and transparent materials).
fn solid(doc: &mut Value, bin: &[u8], everything: bool) -> anyhow::Result<Solid> {
    let mut solid = Solid::default();
    let lower = crate::lods::lower_levels(doc);
    let nodes = objects::scene_nodes(doc);
    let mut parts = Vec::new();
    for (node, world) in nodes {
        let entry = &doc["nodes"][node];
        let Some(mesh) = index(&entry["mesh"]).filter(|_| !lower.contains(&node)) else { continue };
        if entry.get("skin").is_some() {
            solid.skinned = true;
            continue;
        }
        let instances = entry.pointer("/extensions/EXT_mesh_gpu_instancing/attributes").cloned();
        for primitive in array(&doc["meshes"][mesh]["primitives"]) {
            let mode = index(&primitive["material"]).map(|material| doc["materials"][material]["alphaMode"].as_str().unwrap_or("OPAQUE"));
            if !everything && matches!(mode, Some("MASK" | "BLEND")) || primitive["mode"].as_u64().unwrap_or(4) != 4 {
                continue;
            }
            if let Some(positions) = index(&primitive["attributes"]["POSITION"]) {
                parts.push((world, positions, index(&primitive["indices"]), instances.clone()));
            }
        }
    }
    let document = Document::open(doc, bin);
    let mut known = std::collections::HashMap::new();
    for (world, positions, indices, instances) in parts {
        let positions: Vec<Vec3> = document.read(positions, 3)?.chunks_exact(3).map(Vec3::from_slice).collect();
        let indices = match indices {
            Some(indices) => document.read_indices(indices)?,
            None => (0..positions.len() as u32).collect(),
        };
        let places = match instances {
            Some(instances) => instance_places(&document, &instances)?,
            None => vec![Mat4::IDENTITY],
        };
        for place in places {
            let place = world * place;
            for triangle in indices.chunks_exact(3) {
                let mut corners = [0u32; 3];
                for (corner, index) in corners.iter_mut().zip(triangle) {
                    let point = place.transform_point3(*positions.get(*index as usize).context("a triangle out of range")?);
                    *corner = *known.entry(point.to_array().map(|v| (v + 0.0).to_bits())).or_insert_with(|| {
                        solid.points.push(point);
                        solid.points.len() as u32 - 1
                    });
                }
                let [a, b, c] = corners.map(|corner| solid.points[corner as usize]);
                if (b - a).cross(c - a).length_squared() > 0.0 {
                    solid.triangles.push(corners);
                }
            }
        }
    }
    Ok(solid)
}

fn instance_places(document: &Document, attributes: &Value) -> anyhow::Result<Vec<Mat4>> {
    let read = |name: &str, components: usize| index(&attributes[name]).map(|accessor| document.read(accessor, components)).transpose();
    let (translations, rotations, scales) = (read("TRANSLATION", 3)?, read("ROTATION", 4)?, read("SCALE", 3)?);
    let count = [&translations, &scales].into_iter().flatten().map(|v| v.len() / 3).chain(rotations.iter().map(|v| v.len() / 4)).max().unwrap_or(0);
    let vector = |values: &Option<Vec<f32>>, at: usize, default: Vec3| values.as_ref().and_then(|v| v.get(at * 3..at * 3 + 3)).map_or(default, Vec3::from_slice);
    Ok((0..count)
        .map(|at| {
            let rotation = rotations.as_ref().and_then(|v| v.get(at * 4..at * 4 + 4)).map_or(Quat::IDENTITY, Quat::from_slice);
            Mat4::from_scale_rotation_translation(vector(&scales, at, Vec3::ONE), rotation, vector(&translations, at, Vec3::ZERO))
        })
        .collect())
}

/// The collision of a converted model, with these settings.
pub(crate) fn build(doc: &mut Value, bin: &[u8], settings: &CollisionSettings) -> anyhow::Result<CollisionAsset> {
    let drawn: Vec<CollisionShape> = doc.pointer(&format!("/asset/extras/{EXTRAS}")).map(array).unwrap_or(&[]).iter().filter_map(from_json).collect();
    let mode = settings.mode.unwrap_or_default();
    let mut shapes = match mode {
        CollisionMode::None => Vec::new(),
        CollisionMode::File => drawn,
        CollisionMode::Auto if !drawn.is_empty() => drawn,
        CollisionMode::Auto => {
            let solid = solid(doc, bin, false)?;
            if solid.skinned { Vec::new() } else { automatic(&solid, settings.max_hulls()) }
        }
        _ => {
            let mut solid = solid(doc, bin, false)?;
            if solid.triangles.is_empty() {
                solid = self::solid(doc, bin, true)?;
            }
            made(mode, &solid, settings.max_hulls())
        }
    };
    shapes.retain(|shape| !settings.removed.contains(&shape.name));
    if mode != CollisionMode::None && !settings.added.is_empty() {
        let mut solid = solid(doc, bin, false)?;
        if solid.points.is_empty() {
            solid = self::solid(doc, bin, true)?;
        }
        let bounds = if solid.points.is_empty() { (Vec3::splat(-0.5), Vec3::splat(0.5)) } else { bounds(&solid.points) };
        shapes.extend(settings.added.iter().map(|added| by_hand(added, bounds)));
    }
    Ok(CollisionAsset { shapes })
}

/// A shape added by hand; what it does not say fits the bounds of the model.
fn by_hand(added: &AddedShape, (low, high): (Vec3, Vec3)) -> CollisionShape {
    let half = added.size.map_or((high - low) / 2.0, |size| Vec3::from_array(size) / 2.0).abs().max(Vec3::splat(0.0005));
    let position = added.position.map_or((low + high) / 2.0, Vec3::from_array);
    let rotation = added.rotation.map(|[roll, pitch, yaw]| {
        Quat::from_euler(oxide_axes::EULER, yaw.to_radians(), pitch.to_radians(), roll.to_radians())
    });
    let (fit, geometry) = match added.shape {
        SimpleShape::Box => (Quat::IDENTITY, CollisionGeometry::Box { half: half.to_array() }),
        SimpleShape::Sphere => (Quat::IDENTITY, CollisionGeometry::Sphere { radius: half.max_element() }),
        // A size given by hand means an upright capsule.
        SimpleShape::Capsule if added.size.is_some() => {
            let radius = half.x.max(half.y);
            (Quat::IDENTITY, CollisionGeometry::Capsule { half_height: (half.z - radius).max(0.0), radius })
        }
        SimpleShape::Capsule => capsule_in(half),
    };
    shape(added.name.clone(), Mat4::from_rotation_translation(rotation.unwrap_or(fit), position), geometry, true)
}

/// One shape or more around the model, as the mode says.
fn made(mode: CollisionMode, solid: &Solid, max_hulls: u32) -> Vec<CollisionShape> {
    if solid.triangles.is_empty() {
        return Vec::new();
    }
    let (low, high) = bounds(&solid.points);
    let (middle, half) = (Mat4::from_translation((low + high) / 2.0), ((high - low) / 2.0).max(Vec3::splat(0.0005)));
    let one = |name: &str, place: Mat4, geometry: CollisionGeometry| vec![shape(name.to_owned(), place, geometry, false)];
    match mode {
        CollisionMode::Box => one("Box", middle, CollisionGeometry::Box { half: half.to_array() }),
        CollisionMode::Sphere => {
            let centre = (low + high) / 2.0;
            let radius = solid.points.iter().map(|p| p.distance(centre)).fold(0.0, f32::max);
            one("Sphere", middle, CollisionGeometry::Sphere { radius })
        }
        CollisionMode::Capsule => {
            let (turn, geometry) = capsule_in(half);
            one("Capsule", middle * Mat4::from_quat(turn), geometry)
        }
        CollisionMode::Hull => match Hull::of(&solid.points) {
            Some(hull) => one("Hull", Mat4::IDENTITY, hull.reduced().geometry()),
            None => triangles(solid),
        },
        CollisionMode::Hulls => hulls(solid, max_hulls).map_or_else(|| triangles(solid), named_hulls),
        _ => triangles(solid),
    }
}

/// The collision a new model gets: see [`CollisionMode::Auto`].
fn automatic(solid: &Solid, max_hulls: u32) -> Vec<CollisionShape> {
    if solid.triangles.is_empty() {
        return Vec::new();
    }
    let (low, high) = bounds(&solid.points);
    let size = high - low;
    if size.max_element() > AUTO_MESH_SIZE {
        return triangles(solid);
    }
    let Some(hulls) = hulls(solid, max_hulls) else { return triangles(solid) };
    if hulls.len() == 1
        && let Some(hull) = Hull::of(&solid.points)
    {
        // Nearly a box or a ball: the simple shape is faster and rolls better.
        // The whole hull says so: the one for the game has lost some corners.
        if hull.volume > 0.95 * size.x * size.y * size.z {
            return made(CollisionMode::Box, solid, 1);
        }
        let radius = size.max_element() / 2.0;
        if size.min_element() > 0.95 * size.max_element() && hull.volume > 0.9 * 4.0 / 3.0 * std::f32::consts::PI * radius.powi(3) {
            return vec![shape("Sphere".into(), Mat4::from_translation((low + high) / 2.0), CollisionGeometry::Sphere { radius }, false)];
        }
    }
    named_hulls(hulls)
}

fn triangles(solid: &Solid) -> Vec<CollisionShape> {
    let geometry = CollisionGeometry::Mesh { vertices: solid.points.iter().map(|p| p.to_array()).collect(), indices: solid.triangles.clone() };
    vec![shape("Mesh".into(), Mat4::IDENTITY, geometry, false)]
}

fn named_hulls(hulls: Vec<Hull>) -> Vec<CollisionShape> {
    let single = hulls.len() == 1;
    hulls
        .into_iter()
        .enumerate()
        .map(|(at, hull)| shape(if single { "Hull".into() } else { format!("Hull {}", at + 1) }, Mat4::IDENTITY, hull.geometry(), false))
        .collect()
}

/// A convex solid, by its corners.
#[derive(Clone)]
struct Hull {
    points: Vec<Vec3>,
    volume: f32,
}

type Vector = parry3d::math::Vector;

impl Hull {
    /// None for points that lie on a plane.
    fn of(points: &[Vec3]) -> Option<Self> {
        let input: Vec<Vector> = points.iter().map(|p| Vector::new(p.x, p.y, p.z)).collect();
        // A guard for bad input: a file must never stop the import.
        let result = std::panic::catch_unwind(|| parry3d::transformation::try_convex_hull(&input)).ok()?;
        let (points, triangles) = result.ok()?;
        let points: Vec<Vec3> = points.into_iter().map(|p| Vec3::new(p.x, p.y, p.z)).collect();
        let first = *points.first()?;
        let volume = triangles.iter().map(|t| t.map(|i| points[i as usize] - first)).map(|[a, b, c]| a.dot(b.cross(c)) / 6.0).sum::<f32>().abs();
        let (low, high) = bounds(&points);
        // Thinner than a sheet of paper: not a solid.
        (volume > (high - low).max_element().powi(2) * 1e-5).then_some(Self { points, volume })
    }

    /// With at most [`HULL_POINTS`] corners: the farthest ones all around.
    fn reduced(self) -> Self {
        if self.points.len() <= HULL_POINTS {
            return self;
        }
        let mut kept = BTreeSet::new();
        for i in 0..HULL_POINTS {
            // Directions spread evenly on a sphere (Fibonacci).
            let z = 1.0 - (2 * i + 1) as f32 / HULL_POINTS as f32;
            let (sin, cos) = (i as f32 * 2.399_963).sin_cos();
            let flat = (1.0 - z * z).sqrt();
            let direction = Vec3::new(flat * cos, flat * sin, z);
            let far = (0..self.points.len()).max_by(|a, b| self.points[*a].dot(direction).total_cmp(&self.points[*b].dot(direction)));
            kept.extend(far);
        }
        let points: Vec<Vec3> = kept.into_iter().map(|at| self.points[at]).collect();
        Self::of(&points).unwrap_or(self)
    }

    fn with(&self, other: &Self) -> Option<Self> {
        let points: Vec<Vec3> = self.points.iter().chain(&other.points).copied().collect();
        Self::of(&points)
    }

    fn geometry(self) -> CollisionGeometry {
        CollisionGeometry::Hull { points: self.points.iter().map(|p| p.to_array()).collect() }
    }
}

/// Convex pieces that follow the model, at most `max`: V-HACD cuts it, then the
/// pieces that add the least empty space when joined are joined.
fn hulls(solid: &Solid, max: u32) -> Option<Vec<Hull>> {
    let whole = Hull::of(&solid.points)?;
    if max <= 1 {
        return Some(vec![whole.reduced()]);
    }
    let points: Vec<Vector> = solid.points.iter().map(|p| Vector::new(p.x, p.y, p.z)).collect();
    let parameters = VHACDParameters { max_convex_hulls: (max * 2).clamp(16, 128), ..VHACDParameters::default() };
    let pieces = std::panic::catch_unwind(|| {
        let cut = VHACD::decompose(&parameters, &points, &solid.triangles, true);
        cut.voxel_parts().iter().map(|part| part.compute_exact_convex_hull(&points, &solid.triangles).0).collect::<Vec<_>>()
    })
    .unwrap_or_default();
    let mut hulls: Vec<Hull> = pieces.iter().filter_map(|piece| Hull::of(&piece.iter().map(|p| Vec3::new(p.x, p.y, p.z)).collect::<Vec<_>>())).map(Hull::reduced).collect();
    if hulls.is_empty() {
        return Some(vec![whole.reduced()]);
    }
    let total: f32 = hulls.iter().map(|hull| hull.volume).sum();
    let cost = |a: &Hull, b: &Hull| a.with(b).map_or((f32::INFINITY, None), |joined| ((joined.volume - a.volume - b.volume) / total, Some(joined)));
    let mut pairs: Vec<Vec<(f32, Option<Hull>)>> = (0..hulls.len()).map(|a| (0..a).map(|b| cost(&hulls[a], &hulls[b])).collect()).collect();
    loop {
        let best = (0..hulls.len()).flat_map(|a| (0..a).map(move |b| (a, b))).min_by(|x, y| pairs[x.0][x.1].0.total_cmp(&pairs[y.0][y.1].0));
        let Some((a, b)) = best else { break };
        let (price, joined) = &pairs[a][b];
        if hulls.len() <= max as usize && *price > MERGE_TOLERANCE {
            break;
        }
        // Pieces that cannot be joined into a solid: the smaller one goes.
        hulls[b] = match joined.clone() {
            Some(joined) => joined.reduced(),
            None => if hulls[a].volume > hulls[b].volume { hulls[a].clone() } else { hulls[b].clone() },
        };
        hulls.remove(a);
        pairs.remove(a);
        pairs.iter_mut().for_each(|row| {
            if row.len() > a {
                row.remove(a);
            }
        });
        for other in 0..hulls.len() {
            if other != b {
                pairs[b.max(other)][b.min(other)] = cost(&hulls[b], &hulls[other]);
            }
        }
    }
    // The largest first, so that the names stay the same as long as the model does.
    hulls.sort_by(|a, b| b.volume.total_cmp(&a.volume));
    Some(hulls)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A model from boxes: (name, low, high, material).
    pub(crate) fn boxes(parts: &[(&str, [f32; 3], [f32; 3], Option<&str>)]) -> (Value, Vec<u8>) {
        let mut bin: Vec<u8> = Vec::new();
        let (mut nodes, mut meshes, mut accessors, mut views, mut materials) = (vec![], vec![], vec![], vec![], vec![]);
        for (name, low, high, alpha) in parts {
            let corner = |i: usize| [0, 1, 2].map(|axis| if i >> axis & 1 == 0 { low[axis] } else { high[axis] });
            views.push(json!({ "buffer": 0, "byteOffset": bin.len(), "byteLength": 96 }));
            bin.extend((0..8).flat_map(corner).flat_map(f32::to_le_bytes));
            accessors.push(json!({ "bufferView": views.len() - 1, "componentType": 5126, "count": 8, "type": "VEC3", "min": low, "max": high }));
            let indices: [u16; 36] = [0, 2, 3, 0, 3, 1, 4, 5, 7, 4, 7, 6, 0, 1, 5, 0, 5, 4, 2, 6, 7, 2, 7, 3, 0, 4, 6, 0, 6, 2, 1, 3, 7, 1, 7, 5];
            views.push(json!({ "buffer": 0, "byteOffset": bin.len(), "byteLength": 72 }));
            bin.extend(indices.iter().flat_map(|i| i.to_le_bytes()));
            accessors.push(json!({ "bufferView": views.len() - 1, "componentType": 5123, "count": 36, "type": "SCALAR" }));
            let mut primitive = json!({ "attributes": { "POSITION": accessors.len() - 2 }, "indices": accessors.len() - 1 });
            if let Some(alpha) = alpha {
                materials.push(json!({ "alphaMode": alpha }));
                primitive["material"] = json!(materials.len() - 1);
            }
            meshes.push(json!({ "primitives": [primitive] }));
            nodes.push(json!({ "name": name, "mesh": meshes.len() - 1 }));
        }
        let doc = json!({
            "asset": { "version": "2.0" }, "scene": 0, "scenes": [{ "nodes": (0..nodes.len()).collect::<Vec<_>>() }],
            "nodes": nodes, "meshes": meshes, "accessors": accessors, "bufferViews": views, "materials": materials, "buffers": [{ "byteLength": bin.len() }]
        });
        (doc, bin)
    }

    fn settings(mode: CollisionMode) -> CollisionSettings {
        CollisionSettings { mode: Some(mode), ..Default::default() }
    }

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        Vec3::from_array(a).distance(Vec3::from_array(b)) < 1e-3
    }

    #[test]
    fn prefixes() {
        assert_eq!(prefix("UCX_Crate_01"), Some((Prefix::Convex, "Crate_01")));
        assert_eq!(prefix("ubx_Crate"), Some((Prefix::Box, "Crate")));
        assert_eq!(prefix("USP_a").unwrap().0, Prefix::Sphere);
        assert_eq!(prefix("UCP_a").unwrap().0, Prefix::Capsule);
        assert_eq!(prefix("Crate"), None);
        assert_eq!(prefix("UCX"), None);
        assert_eq!(prefix("èèè"), None);
    }

    #[test]
    fn drawn_shapes_leave_the_model() {
        let (mut doc, bin) = boxes(&[
            ("Crate", [0.0; 3], [1.0, 1.0, 1.0], None),
            ("UBX_Crate", [0.0; 3], [1.0, 2.0, 3.0], Some("OPAQUE")),
            ("UCX_Crate_01", [0.0; 3], [1.0; 3], None),
            ("USP_Crate", [-0.5; 3], [0.5; 3], None),
            ("UCP_Crate", [0.0; 3], [4.0, 1.0, 1.0], None),
        ]);
        let quarter = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        doc["nodes"][1]["rotation"] = json!(quarter.to_array());
        doc["nodes"][1]["scale"] = json!([2.0, 1.0, 1.0]);
        doc["nodes"][3]["translation"] = json!([5.0, 0.0, 0.0]);
        assert_eq!(extract(&mut doc, &bin).unwrap(), 4);
        assert_eq!(array(&doc["nodes"]).len(), 1, "only the crate is drawn");
        assert_eq!((array(&doc["meshes"]).len(), array(&doc["materials"]).len()), (1, 0));
        shift(&mut doc, Vec3::Z);
        for mode in [CollisionMode::File, CollisionMode::Auto] {
            let shapes = build(&mut doc, &bin, &settings(mode)).unwrap().shapes;
            assert_eq!(shapes.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["UBX_Crate", "UCX_Crate_01", "USP_Crate", "UCP_Crate"]);
            // The box is turned with its node: 2 m along Y, 2 m along X.
            assert!(near(shapes[0].position, [-1.0, 1.0, 2.5]), "{:?}", shapes[0]);
            let CollisionGeometry::Box { half } = shapes[0].geometry else { panic!() };
            assert!(near(half, [1.0, 1.0, 1.5]), "{half:?}");
            let CollisionGeometry::Hull { points } = &shapes[1].geometry else { panic!() };
            assert_eq!(points.len(), 8);
            assert_eq!(shapes[1].position, [0.0, 0.0, 1.0]);
            assert_eq!(shapes[2].geometry, CollisionGeometry::Sphere { radius: 0.5 });
            assert!(near(shapes[2].position, [5.0, 0.0, 1.0]));
            assert_eq!(shapes[3].geometry, CollisionGeometry::Capsule { half_height: 1.5, radius: 0.5 });
            assert!((Quat::from_array(shapes[3].rotation) * Vec3::Z).dot(Vec3::X).abs() > 0.999);
        }
        assert!(build(&mut doc, &bin, &settings(CollisionMode::None)).unwrap().shapes.is_empty());
        let removed = CollisionSettings { removed: vec!["UBX_Crate".into()], ..Default::default() };
        assert_eq!(build(&mut doc, &bin, &removed).unwrap().shapes.len(), 3);
    }

    #[test]
    fn a_box_drawn_askew_keeps_its_sides() {
        let turn = Quat::from_rotation_z(0.5);
        let points: Vec<Vec3> = (0..8).map(|i| turn * Vec3::new((i & 1) as f32 * 4.0, (i >> 1 & 1) as f32, (i >> 2) as f32 * 2.0)).collect();
        let (place, geometry) = drawn_shape(Prefix::Box, &points, Mat4::IDENTITY).unwrap();
        let CollisionGeometry::Box { half } = geometry else { panic!() };
        let mut sides = half;
        sides.sort_by(f32::total_cmp);
        assert!(near(sides, [0.5, 1.0, 2.0]), "{half:?}");
        assert!(place.w_axis.truncate().abs_diff_eq(turn * Vec3::new(2.0, 0.5, 1.0), 1e-4));
    }

    #[test]
    fn automatic_collision_suits_the_model() {
        // A crate is a box.
        let (mut doc, bin) = boxes(&[("Crate", [0.0; 3], [1.0, 1.0, 2.0], None)]);
        let shapes = build(&mut doc, &bin, &settings(CollisionMode::Auto)).unwrap().shapes;
        assert_eq!(shapes.len(), 1);
        assert_eq!(shapes[0].geometry, CollisionGeometry::Box { half: [0.5, 0.5, 1.0] });
        assert_eq!(shapes[0].position, [0.5, 0.5, 1.0]);
        // Nothing asked: only what the file has.
        assert!(build(&mut doc, &bin, &CollisionSettings::default()).unwrap().shapes.is_empty());
        // A table leaves room for the legs of who sits at it.
        let leg = |x: f32, y: f32| ("Leg", [x, y, 0.0], [x + 0.1, y + 0.1, 0.7], None);
        let (mut doc, bin) = boxes(&[("Top", [0.0, 0.0, 0.7], [1.6, 0.8, 0.75], None), leg(0.0, 0.0), leg(1.5, 0.0), leg(0.0, 0.7), leg(1.5, 0.7)]);
        let shapes = build(&mut doc, &bin, &settings(CollisionMode::Auto)).unwrap().shapes;
        assert!((3..=16).contains(&shapes.len()), "{}", shapes.len());
        let inside = |shape: &CollisionShape, p: Vec3| {
            let CollisionGeometry::Hull { points } = &shape.geometry else { panic!() };
            let points: Vec<Vec3> = points.iter().map(|p| Vec3::from_array(*p)).collect();
            let hull = Hull::of(&points).unwrap();
            Hull::of(&[points, vec![p]].concat()).unwrap().volume < hull.volume * 1.001
        };
        assert!(shapes.iter().all(|shape| !inside(shape, Vec3::new(0.8, 0.4, 0.3))), "the room under the table is free");
        assert!(shapes.iter().any(|shape| inside(shape, Vec3::new(0.8, 0.4, 0.72))), "the top is there");
        let few = CollisionSettings { max_hulls: Some(3), ..settings(CollisionMode::Hulls) };
        assert!(build(&mut doc, &bin, &few).unwrap().shapes.len() <= 3);
        // Leaves do not stop anyone, a trunk does.
        let (mut doc, bin) = boxes(&[("Trunk", [0.0; 3], [0.2, 0.2, 2.0], None), ("Leaves", [-1.0; 3], [1.0; 3], Some("MASK"))]);
        let shapes = build(&mut doc, &bin, &settings(CollisionMode::Auto)).unwrap().shapes;
        assert_eq!(shapes[0].geometry, CollisionGeometry::Box { half: [0.1, 0.1, 1.0] });
        // A house has rooms: its triangles.
        let (mut doc, bin) = boxes(&[("House", [0.0; 3], [10.0, 8.0, 6.0], None)]);
        let shapes = build(&mut doc, &bin, &settings(CollisionMode::Auto)).unwrap().shapes;
        let CollisionGeometry::Mesh { vertices, indices } = &shapes[0].geometry else { panic!() };
        assert_eq!((vertices.len(), indices.len()), (8, 12));
        // A character moves by itself.
        doc["nodes"][0]["skin"] = json!(0);
        assert!(build(&mut doc, &bin, &settings(CollisionMode::Auto)).unwrap().shapes.is_empty());
    }

    #[test]
    fn a_ball_rolls() {
        // A ball as modelling programs make it: 32 slices, 16 rings.
        let ring = |i: usize, j: usize| {
            let (around, down) = (i as f32 * std::f32::consts::TAU / 32.0, j as f32 * std::f32::consts::PI / 16.0);
            Vec3::new(around.cos() * down.sin(), around.sin() * down.sin(), down.cos()) * 0.5 + Vec3::Z * 0.5
        };
        let points: Vec<Vec3> = (0..32).flat_map(|i| (0..=16).map(move |j| ring(i, j))).collect();
        let at = |i: usize, j: usize| ((i % 32) * 17 + j) as u32;
        let triangles = (0..32).flat_map(|i| (0..16).flat_map(move |j| [[at(i, j), at(i, j + 1), at(i + 1, j + 1)], [at(i, j), at(i + 1, j + 1), at(i + 1, j)]])).collect();
        let shapes = automatic(&Solid { points, triangles, skinned: false }, 16);
        let CollisionGeometry::Sphere { radius } = shapes[0].geometry else { panic!("{shapes:?}") };
        assert!((radius - 0.5).abs() < 1e-3 && (shapes[0].position[2] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn shapes_added_by_hand_fit_the_model() {
        let (mut doc, bin) = boxes(&[("Post", [0.0; 3], [1.0, 1.0, 4.0], None)]);
        let add = |shape, size| AddedShape { name: "Mine".into(), shape, position: None, rotation: None, size };
        let settings = CollisionSettings {
            mode: Some(CollisionMode::Capsule),
            added: vec![add(SimpleShape::Box, None), add(SimpleShape::Sphere, Some([2.0, 1.0, 1.0]))],
            ..Default::default()
        };
        let shapes = build(&mut doc, &bin, &settings).unwrap().shapes;
        assert_eq!(shapes[0].geometry, CollisionGeometry::Capsule { half_height: 1.5, radius: 0.5 });
        assert_eq!(shapes[1].geometry, CollisionGeometry::Box { half: [0.5, 0.5, 2.0] });
        assert_eq!(shapes[1].position, [0.5, 0.5, 2.0]);
        assert_eq!(shapes[2].geometry, CollisionGeometry::Sphere { radius: 1.0 });
        assert!(shapes[1].added && !shapes[0].added);
    }
}
