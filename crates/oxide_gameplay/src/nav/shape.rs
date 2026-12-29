//! What the navmesh is made from: shapes that stand still, and what each of them takes of the
//! vertical through a point.

use std::ops::Range;
use std::sync::Arc;

use bevy::math::Affine3A;
use bevy::prelude::*;
use oxide_physics::{Heightfield, ModelCollision};

/// A shape of the geometry, already in world space.
#[derive(Clone, Debug)]
pub enum NavShape {
    Box { center: Vec3, rotation: Quat, half: Vec3 },
    Sphere { center: Vec3, radius: f32 },
    /// Segment `a`-`b` with radius.
    Capsule { a: Vec3, b: Vec3, radius: f32 },
    /// A cylinder along its local Z.
    Cylinder { center: Vec3, rotation: Quat, half_height: f32, radius: f32 },
    /// Triangles (mesh), in world space.
    Triangles(Vec<[Vec3; 3]>),
    /// A model with the collision it brings, shared by all its copies.
    Model { model: Arc<ModelCollision>, world_from_local: Affine3A },
    /// A piece of terrain. Below it is solid: you cannot walk into it.
    Heightfield { field: Arc<Heightfield>, world_from_local: Affine3A, local_from_world: Affine3A, aabb: (Vec3, Vec3) },
}

/// A box around some corners of one.
fn around(low: Vec3, high: Vec3, place: &Affine3A) -> (Vec3, Vec3) {
    let corners = (0..8).map(|corner| {
        let pick = |axis: usize| if corner >> axis & 1 == 0 { low[axis] } else { high[axis] };
        place.transform_point3(Vec3::new(pick(0), pick(1), pick(2)))
    });
    corners.fold((Vec3::MAX, Vec3::MIN), |(low, high), corner| (low.min(corner), high.max(corner)))
}

impl NavShape {
    /// `None`: the model has no collision.
    pub fn model(model: Arc<ModelCollision>, world_from_local: Affine3A) -> Option<Self> {
        model.bounds().is_some().then_some(Self::Model { model, world_from_local })
    }

    /// A height field in the world. `None` if it is tilted: the vertical would not
    /// meet it at a single point.
    pub fn heightfield(field: Arc<Heightfield>, world_from_local: Affine3A) -> Option<Self> {
        let up = world_from_local.transform_vector3(Vec3::Z);
        if up.xy().length() > 1e-3 * up.length() || up.z <= 0.0 {
            return None;
        }
        let (low, high) = field.heights.iter().fold((f32::MAX, f32::MIN), |(a, b), &h| (a.min(h), b.max(h)));
        let half = field.extent * 0.5;
        let aabb = around(half.extend(0.0).with_z(-low) * -1.0, half.extend(high), &world_from_local);
        Some(Self::Heightfield { field, world_from_local, local_from_world: world_from_local.inverse(), aabb })
    }

    /// Whether they are the same shape in the same place, to less than a millimetre: what the
    /// text of a level says and what the world says do not agree on the last digits.
    pub(crate) fn is_like(&self, other: &Self) -> bool {
        let near = |a: Vec3, b: Vec3| a.abs_diff_eq(b, 1e-3);
        let as_long = |a: f32, b: f32| (a - b).abs() < 1e-3;
        let turned = |a: Quat, b: Quat| a.dot(b).abs() > 1.0 - 1e-6;
        let placed = |a: &Affine3A, b: &Affine3A| a.translation.abs_diff_eq(b.translation, 1e-3) && a.matrix3.abs_diff_eq(b.matrix3, 1e-4);
        match (self, other) {
            (Self::Box { center, rotation, half }, Self::Box { center: c, rotation: r, half: h }) => near(*center, *c) && near(*half, *h) && turned(*rotation, *r),
            (Self::Sphere { center, radius }, Self::Sphere { center: c, radius: r }) => near(*center, *c) && as_long(*radius, *r),
            (Self::Capsule { a, b, radius }, Self::Capsule { a: c, b: d, radius: r }) => near(*a, *c) && near(*b, *d) && as_long(*radius, *r),
            (Self::Cylinder { center, rotation, half_height, radius }, Self::Cylinder { center: c, rotation: r, half_height: h, radius: s }) => {
                near(*center, *c) && turned(*rotation, *r) && as_long(*half_height, *h) && as_long(*radius, *s)
            }
            (Self::Triangles(ours), Self::Triangles(theirs)) => {
                ours.len() == theirs.len() && ours.iter().flatten().zip(theirs.iter().flatten()).all(|(a, b)| near(*a, *b))
            }
            (Self::Model { model, world_from_local }, Self::Model { model: m, world_from_local: w }) => Arc::ptr_eq(model, m) && placed(world_from_local, w),
            (Self::Heightfield { field, world_from_local, .. }, Self::Heightfield { field: f, world_from_local: w, .. }) => {
                Arc::ptr_eq(field, f) && placed(world_from_local, w)
            }
            _ => false,
        }
    }

    /// Bounding box in the world.
    pub fn aabb(&self) -> (Vec3, Vec3) {
        match self {
            NavShape::Box { center, rotation, half } => {
                // Projection of the rotated axes: |R| * half.
                let m = Mat3::from_quat(*rotation);
                let extent = m.x_axis.abs() * half.x + m.y_axis.abs() * half.y + m.z_axis.abs() * half.z;
                (*center - extent, *center + extent)
            }
            NavShape::Sphere { center, radius } => (*center - Vec3::splat(*radius), *center + Vec3::splat(*radius)),
            NavShape::Capsule { a, b, radius } => (a.min(*b) - Vec3::splat(*radius), a.max(*b) + Vec3::splat(*radius)),
            NavShape::Cylinder { center, rotation, half_height, radius } => {
                let axis = *rotation * Vec3::Z * *half_height;
                let r = Vec3::splat(*radius);
                ((*center - axis).min(*center + axis) - r, (*center - axis).max(*center + axis) + r)
            }
            NavShape::Heightfield { aabb, .. } => *aabb,
            NavShape::Triangles(triangles) => triangles.iter().flatten().fold(
                (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)),
                |(lo, hi), p| (lo.min(*p), hi.max(*p)),
            ),
            NavShape::Model { model, world_from_local } => {
                let (low, high) = model.bounds().unwrap_or_default();
                around(low, high, world_from_local)
            }
        }
    }

    /// Signed distance from the surface (negative inside), for convex
    /// shapes without a direct formula.
    fn sdf(&self, p: Vec3) -> f32 {
        match self {
            NavShape::Capsule { a, b, radius } => {
                let ab = *b - *a;
                let t = if ab.length_squared() > 0.0 { ((p - *a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
                p.distance(*a + ab * t) - radius
            }
            NavShape::Cylinder { center, rotation, half_height, radius } => {
                let local = rotation.inverse() * (p - *center);
                let d = Vec2::new(local.xy().length() - radius, local.z.abs() - half_height);
                d.max_element().min(0.0) + d.max(Vec2::ZERO).length()
            }
            _ => f32::MAX,
        }
    }

    /// What the shape takes of the verticals through `columns`.
    pub(super) fn spans(&self, columns: &Columns, out: &mut Vec<Span>, hits: &mut Vec<Hit>) {
        match self {
            Self::Triangles(triangles) => triangles.iter().for_each(|triangle| hit(*triangle, columns, hits)),
            Self::Model { model, world_from_local } => {
                // A mirrored model keeps its outside outside.
                let mirrored = world_from_local.matrix3.determinant() < 0.0;
                for [a, b, c] in model.faces() {
                    let triangle = if mirrored { [a, c, b] } else { [a, b, c] };
                    hit(triangle.map(|point| world_from_local.transform_point3(*point)), columns, hits);
                }
            }
            _ => {
                let (low, high) = self.aabb();
                let along = columns.between(low.x, high.x, 0);
                // What does not change from one vertical to the next.
                let turned_back = match self {
                    Self::Box { rotation, .. } => rotation.inverse(),
                    _ => Quat::IDENTITY,
                };
                for y in columns.between(low.y, high.y, 1) {
                    for x in along.clone() {
                        if let Some((bottom, top, up)) = self.span(columns.middle(x, y), turned_back) {
                            out.push(Span { column: columns.index(x, y), bottom, top, up });
                        }
                    }
                }
                return;
            }
        }
        hits.sort_unstable_by(|a, b| a.column.cmp(&b.column).then(a.height.total_cmp(&b.height)));
        for of_one in hits.chunk_by_mut(|a, b| a.column == b.column) {
            mesh_spans(of_one, columns.cell, out);
        }
        hits.clear();
    }

    /// What it takes of the vertical through `at`: from where, to where, and how much the top
    /// looks up.
    fn span(&self, at: Vec2, turned_back: Quat) -> Option<(f32, f32, f32)> {
        match self {
            NavShape::Box { center, rotation, half } => {
                // Vertical line in the box's local space: slab method.
                let origin = turned_back * (at.extend(0.0) - *center);
                let dir = turned_back * Vec3::Z;
                let (mut t0, mut t1) = (f32::MIN, f32::MAX);
                let mut exit_axis = 2;
                let mut exit_sign = 1.0;
                for axis in 0..3 {
                    let (o, d, h) = (origin[axis], dir[axis], half[axis]);
                    if d.abs() < 1e-6 {
                        if o.abs() > h {
                            return None;
                        }
                        continue;
                    }
                    let (a, b) = ((-h - o) / d, (h - o) / d);
                    let (near, far) = if a < b { (a, b) } else { (b, a) };
                    t0 = t0.max(near);
                    if far < t1 {
                        t1 = far;
                        exit_axis = axis;
                        // The face it exits from going up.
                        exit_sign = if b > a { 1.0 } else { -1.0 };
                    }
                }
                (t0 <= t1).then(|| {
                    let mut normal = Vec3::ZERO;
                    normal[exit_axis] = exit_sign;
                    (t0, t1, (*rotation * normal).z)
                })
            }
            NavShape::Sphere { center, radius } => {
                let d2 = (at - center.xy()).length_squared();
                let h = (radius * radius - d2).max(0.0).sqrt();
                (h > 0.0).then(|| (center.z - h, center.z + h, h / radius))
            }
            NavShape::Capsule { .. } | NavShape::Cylinder { .. } => {
                // Convex shapes: the signed distance along the vertical is
                // convex, so it has a single minimum. The minimum is searched (ternary)
                // and then the two zeros (bisection).
                let (lo, hi) = self.aabb();
                let f = |z: f32| self.sdf(at.extend(z));
                let (mut a, mut b) = (lo.z, hi.z);
                for _ in 0..40 {
                    let m1 = a + (b - a) / 3.0;
                    let m2 = b - (b - a) / 3.0;
                    if f(m1) < f(m2) { b = m2 } else { a = m1 }
                }
                let zmin = (a + b) / 2.0;
                if f(zmin) > 0.0 {
                    return None;
                }
                let root = |mut inside: f32, mut outside: f32| {
                    for _ in 0..30 {
                        let m = (inside + outside) / 2.0;
                        if f(m) <= 0.0 { inside = m } else { outside = m }
                    }
                    inside
                };
                let top = root(zmin, hi.z + 1e-3);
                let bottom = root(zmin, lo.z - 1e-3);
                let e = 1e-3;
                let p = at.extend(top);
                let grad = Vec3::new(
                    self.sdf(p + Vec3::X * e) - self.sdf(p - Vec3::X * e),
                    self.sdf(p + Vec3::Y * e) - self.sdf(p - Vec3::Y * e),
                    self.sdf(p + Vec3::Z * e) - self.sdf(p - Vec3::Z * e),
                );
                Some((bottom, top, grad.normalize_or(Vec3::Z).z))
            }
            NavShape::Heightfield { field, world_from_local, local_from_world, aabb } => {
                let local = local_from_world.transform_point3(at.extend(0.0));
                let (height, normal) = field.sample(local.xy())?;
                let top = world_from_local.transform_point3(local.xy().extend(height)).z;
                // The normal is transformed with the inverse transpose.
                let normal = local_from_world.matrix3.transpose() * Vec3::from(normal);
                Some((aabb.0.z - 1.0, top, normal.normalize_or(Vec3::Z).z))
            }
            NavShape::Triangles(_) | NavShape::Model { .. } => None,
        }
    }
}

/// The geometry the navmesh is generated from (a copy, without ECS).
#[derive(Clone, Debug, Default)]
pub struct NavGeometry {
    pub shapes: Vec<NavShape>,
}

/// The verticals that a square of the navmesh looks at: one for each cell, in its middle.
#[derive(Clone, Copy, Debug)]
pub(super) struct Columns {
    /// The cell of the first one, from the origin of the world.
    pub first: IVec2,
    /// How many there are on a side.
    pub side: usize,
    /// The side of a cell, in metres.
    pub cell: f32,
}

impl Columns {
    pub fn index(&self, x: usize, y: usize) -> u32 {
        (y * self.side + x) as u32
    }

    pub fn middle(&self, x: usize, y: usize) -> Vec2 {
        ((self.first + IVec2::new(x as i32, y as i32)).as_vec2() + 0.5) * self.cell
    }

    /// Those between `low` and `high` metres along an axis.
    fn between(&self, low: f32, high: f32, axis: usize) -> Range<usize> {
        let first = self.first[axis] as f32;
        let from = ((low / self.cell - 0.5).ceil() - first).clamp(0.0, self.side as f32) as usize;
        let to = ((high / self.cell - 0.5).floor() - first + 1.0).clamp(0.0, self.side as f32) as usize;
        from..to.max(from)
    }
}

/// What a shape takes of a vertical, and how much its top looks up (the Z of its normal).
#[derive(Clone, Copy, Debug)]
pub(super) struct Span {
    pub column: u32,
    pub bottom: f32,
    pub top: f32,
    pub up: f32,
}

/// Where a vertical meets a triangle.
#[derive(Clone, Copy, Debug)]
pub(super) struct Hit {
    column: u32,
    height: f32,
    up: f32,
}

fn hit([a, b, c]: [Vec3; 3], columns: &Columns, hits: &mut Vec<Hit>) {
    let (low, high) = (a.min(b).min(c), a.max(b).max(c));
    let along = columns.between(low.x - 1e-4, high.x + 1e-4, 0);
    // Most triangles of a model are between two columns.
    if along.is_empty() {
        return;
    }
    let rows = columns.between(low.y - 1e-4, high.y + 1e-4, 1);
    if rows.is_empty() {
        return;
    }
    let (one, two) = (b - a, c - a);
    let area = one.xy().perp_dot(two.xy());
    if area.abs() < 1e-9 {
        return; // vertical triangle
    }
    let up = one.cross(two).normalize_or(Vec3::Z).z;
    for y in rows {
        for x in along.clone() {
            let from_a = columns.middle(x, y) - a.xy();
            let u = from_a.perp_dot(two.xy()) / area;
            let v = one.xy().perp_dot(from_a) / area;
            if u >= -1e-5 && v >= -1e-5 && u + v <= 1.0 + 1e-5 {
                hits.push(Hit { column: columns.index(x, y), height: a.z + u * one.z + v * two.z, up });
            }
        }
    }
}

/// The spans of a mesh along a vertical, from its hits, the lowest first. Between a face that
/// looks down and the one above it that looks up there is matter: nobody walks inside
/// a wall. A face on its own is a thin surface, as thick as a cell.
fn mesh_spans(hits: &mut [Hit], thickness: f32, spans: &mut Vec<Span>) {
    // The two sides of a sheet are at the same height: the lower one comes first,
    // or the sheet would open a solid that ends at the next floor.
    for i in 1..hits.len() {
        if hits[i - 1].up > 0.0 && hits[i].up < 0.0 && hits[i].height - hits[i - 1].height < 1e-3 {
            hits.swap(i - 1, i);
        }
    }
    let (mut depth, mut bottom) = (0, 0.0);
    for &Hit { column, height, up } in hits.iter() {
        // Alone until something closes it.
        spans.push(Span { column, bottom: height - thickness, top: height, up });
        if up < 0.0 {
            if depth == 0 {
                bottom = height;
            }
            depth += 1;
        } else if depth > 0 {
            depth -= 1;
            if depth == 0 {
                spans.push(Span { column, bottom, top: height, up });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mesh_is_solid_between_its_faces() {
        let (up, down) = (1.0, -1.0);
        let solid = |hits: &[(f32, f32)]| {
            let mut hits: Vec<Hit> = hits.iter().map(|&(height, up)| Hit { column: 0, height, up }).collect();
            hits.sort_by(|a, b| a.height.total_cmp(&b.height));
            let mut spans = Vec::new();
            mesh_spans(&mut hits, 0.25, &mut spans);
            spans.into_iter().map(|span| (span.bottom, span.top)).filter(|(bottom, top)| top - bottom > 0.3).collect::<Vec<_>>()
        };
        // A wall on a slab, whichever of the two faces at zero comes first.
        assert_eq!(solid(&[(3.0, up), (0.0, up), (0.0, down), (-0.5, down)]), [(-0.5, 3.0)]);
        // A sheet with two sides under a roof leaves the room between them free.
        assert_eq!(solid(&[(0.0, up), (0.0, down), (3.0, down), (3.5, up)]), [(3.0, 3.5)]);
        // Open surfaces.
        assert!(solid(&[(0.0, up), (4.0, up)]).is_empty() && solid(&[(0.0, up), (3.0, down)]).is_empty());
    }

    /// The same box, said as a shape and as twelve triangles, stands in the same columns.
    #[test]
    fn a_box_of_triangles_is_a_box() {
        let (half, place) = (Vec3::new(1.3, 0.7, 1.0), Affine3A::from_rotation_translation(Quat::from_rotation_z(0.6), Vec3::new(12.2, -7.7, 1.0)));
        let corner = |i: usize| place.transform_point3(Vec3::select(BVec3::new(i & 1 == 0, i & 2 == 0, i & 4 == 0), -half, half));
        let faces = [[0, 2, 1, 3], [4, 5, 6, 7], [0, 1, 4, 5], [2, 6, 3, 7], [0, 4, 2, 6], [1, 3, 5, 7]];
        let triangles = faces.iter().flat_map(|[a, b, c, d]| [[*a, *b, *c], [*c, *b, *d]]).map(|corners| corners.map(corner)).collect();
        let shapes = [NavShape::Triangles(triangles), NavShape::Box { center: Vec3::new(12.2, -7.7, 1.0), rotation: Quat::from_rotation_z(0.6), half }];
        let columns = Columns { first: IVec2::new(40, -40), side: 24, cell: 0.25 };
        let [mesh, solid] = shapes.map(|shape| {
            let mut spans = Vec::new();
            shape.spans(&columns, &mut spans, &mut Vec::new());
            spans.retain(|span| span.top - span.bottom > 0.3);
            assert!(spans.iter().all(|span| (span.top - 2.0).abs() < 1e-3 && span.bottom.abs() < 1e-3 && span.up > 0.999), "{spans:?}");
            spans.into_iter().map(|span| span.column).collect::<Vec<_>>()
        });
        assert!(solid.len() > 40 && mesh == solid, "{} and {}", mesh.len(), solid.len());
    }

    #[test]
    fn a_shape_is_like_itself_read_from_a_text() {
        let shape = |x: f32| NavShape::Box { center: Vec3::new(x, 2.0, 0.0), rotation: Quat::from_rotation_z(0.3), half: Vec3::ONE };
        assert!(shape(2000.0).is_like(&shape(2000.0001)) && !shape(2000.0).is_like(&shape(2000.01)));
        let NavShape::Box { center, rotation, half } = shape(1.0) else { unreachable!() };
        assert!(shape(1.0).is_like(&NavShape::Box { center, rotation: -rotation, half }), "the same turn");
        assert!(!shape(1.0).is_like(&NavShape::Sphere { center, radius: 1.0 }));
    }
}
