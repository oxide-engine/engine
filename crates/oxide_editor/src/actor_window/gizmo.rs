//! The view of an actor's window: where a point falls in the picture, and the handles
//! that move, turn and scale. Only numbers: who draws and who writes are elsewhere.

use oxide_axes::glam::{Mat3, Quat, Vec2, Vec3};
use oxide_protocol::GizmoMode;
use oxide_protocol::actors::ActorViewReply;
use oxide_protocol::editing::Snap;

/// Length of the arrows, in pixels.
const LENGTH: f32 = 88.;
/// The squares of the planes: where they start and end, as a share of the length.
pub const PLANE: (f32, f32) = (0.26, 0.48);
/// How near a handle takes the mouse, in pixels.
const REACH: f32 = 8.;
pub const RING_STEPS: usize = 48;

/// The camera that drew the picture, and the size it is shown at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lens {
    pub eye: Vec3,
    pub rotation: Quat,
    /// Vertical, in radians.
    pub fov: f32,
    pub size: Vec2,
}

impl Lens {
    pub fn new(reply: &ActorViewReply, size: Vec2) -> Self {
        Self { eye: reply.eye.into(), rotation: Quat::from_array(reply.rotation).normalize(), fov: reply.fov, size }
    }

    fn half(&self) -> Vec2 {
        let half = (self.fov * 0.5).tan();
        Vec2::new(half * self.size.x / self.size.y.max(1.), half)
    }

    /// Pixels from the corner of the picture; `None` behind the camera.
    pub fn project(&self, point: Vec3) -> Option<Vec2> {
        let from_eye = point - self.eye;
        let depth = from_eye.dot(oxide_axes::look_direction(self.rotation));
        if depth <= 1e-4 {
            return None;
        }
        let half = self.half() * depth;
        let right = from_eye.dot(oxide_axes::look_right(self.rotation)) / half.x;
        let up = from_eye.dot(self.rotation * Vec3::Y) / half.y;
        Some(Vec2::new((right + 1.) * 0.5, (1. - up) * 0.5) * self.size)
    }

    /// The direction of what is seen at a pixel.
    pub fn ray(&self, at: Vec2) -> Vec3 {
        let half = self.half();
        let share = at / self.size.max(Vec2::ONE) * 2. - 1.;
        (oxide_axes::look_direction(self.rotation) + oxide_axes::look_right(self.rotation) * share.x * half.x - self.rotation * Vec3::Y * share.y * half.y).normalize()
    }

    /// Metres of a length in pixels, at the distance of a point.
    pub fn metres(&self, pixels: f32, at: Vec3) -> f32 {
        let depth = (at - self.eye).dot(oxide_axes::look_direction(self.rotation)).max(1e-3);
        pixels * 2. * depth * self.half().y / self.size.y.max(1.)
    }

    /// Where the ray of a pixel meets a plane.
    pub fn on_plane(&self, at: Vec2, point: Vec3, normal: Vec3) -> Option<Vec3> {
        let ray = self.ray(at);
        let slope = ray.dot(normal);
        let along = (point - self.eye).dot(normal) / slope;
        (slope.abs() > 1e-4 && along > 0.).then(|| self.eye + ray * along)
    }

    /// How far along an axis is the point nearest to the ray of a pixel.
    fn along(&self, at: Vec2, origin: Vec3, axis: Vec3) -> Option<f32> {
        // On the plane that holds the axis and faces the camera the most.
        let normal = axis.cross((origin - self.eye).cross(axis)).try_normalize()?;
        Some((self.on_plane(at, origin, normal)? - origin).dot(axis))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Handle {
    Axis(usize),
    /// The plane across this axis.
    Plane(usize),
    /// All the axes together, for the scale.
    Center,
}

/// The handles on the main selected object.
#[derive(Clone, Copy, Debug)]
pub struct Gizmo {
    pub mode: GizmoMode,
    pub at: Vec3,
    /// The directions of the handles.
    pub axes: Mat3,
    pub length: f32,
}

/// What a drag asks for, from its start.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Change {
    pub by: Vec3,
    pub turn: Option<(Vec3, f32)>,
    pub scale: Option<Vec3>,
}

#[derive(Clone, Copy, Debug)]
pub struct Drag {
    pub handle: Handle,
    gizmo: Gizmo,
    from: Vec2,
}

impl Gizmo {
    pub fn new(mode: GizmoMode, at: Vec3, rotation: Quat, local: bool, lens: &Lens) -> Self {
        // A scale is always along the axes of the object.
        let rotation = if local || mode == GizmoMode::Scale { rotation } else { Quat::IDENTITY };
        Self { mode, at, axes: Mat3::from_quat(rotation), length: lens.metres(LENGTH, at) }
    }

    /// The corners of the square of a plane.
    pub fn plane(&self, across: usize) -> [Vec3; 4] {
        let (a, b) = (self.axes.col((across + 1) % 3), self.axes.col((across + 2) % 3));
        let (near, far) = (PLANE.0 * self.length, PLANE.1 * self.length);
        [(near, near), (far, near), (far, far), (near, far)].map(|(x, y)| self.at + a * x + b * y)
    }

    /// The points of the ring around an axis, those on the side of the camera only.
    pub fn ring(&self, axis: usize, lens: &Lens) -> Vec<Vec3> {
        let (a, b) = (self.axes.col((axis + 1) % 3), self.axes.col((axis + 2) % 3));
        let away = (self.at - lens.eye).normalize_or_zero();
        let start = (0..RING_STEPS).find(|step| !self.faces(*step, a, b, away) && self.faces(step + 1, a, b, away)).unwrap_or(0);
        (start..=start + RING_STEPS)
            .filter(|step| self.faces(*step, a, b, away) || away.dot(self.axes.col(axis)).abs() > 0.98)
            .map(|step| self.at + self.around(step, a, b) * self.length)
            .collect()
    }

    fn around(&self, step: usize, a: Vec3, b: Vec3) -> Vec3 {
        let (sin, cos) = (step as f32 / RING_STEPS as f32 * std::f32::consts::TAU).sin_cos();
        a * cos + b * sin
    }

    fn faces(&self, step: usize, a: Vec3, b: Vec3, away: Vec3) -> bool {
        self.around(step, a, b).dot(away) < 0.08
    }

    /// The handle under a pixel.
    pub fn hit(&self, at: Vec2, lens: &Lens) -> Option<Handle> {
        let center = lens.project(self.at)?;
        if self.mode == GizmoMode::Scale && center.distance(at) < REACH + 2. {
            return Some(Handle::Center);
        }
        if self.mode == GizmoMode::Translate {
            // From some sides one square is behind another: the one whose middle is closer.
            let far = |across: usize| {
                let [Some(a), Some(b), Some(c), Some(d)] = self.plane(across).map(|corner| lens.project(corner)) else { return None };
                inside([a, b, c, d], at).then(|| at.distance((a + b + c + d) / 4.))
            };
            let over = (0..3).filter_map(|across| Some((across, far(across)?))).min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((across, _)) = over {
                return Some(Handle::Plane(across));
            }
        }
        let near = |axis: usize| {
            if self.mode == GizmoMode::Rotate {
                let ring: Vec<Vec2> = self.ring(axis, lens).into_iter().filter_map(|point| lens.project(point)).collect();
                return ring.windows(2).map(|ends| to_segment(at, ends[0], ends[1])).reduce(f32::min);
            }
            Some(to_segment(at, center, lens.project(self.at + self.axes.col(axis) * self.length)?))
        };
        (0..3).filter_map(|axis| Some((axis, near(axis)?))).filter(|(_, far)| *far < REACH).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(axis, _)| Handle::Axis(axis))
    }
}

impl Drag {
    pub fn new(gizmo: Gizmo, handle: Handle, from: Vec2) -> Self {
        Self { handle, gizmo, from }
    }

    /// What the objects do with the mouse at `to`. `None` if it cannot be told from there.
    pub fn change(&self, to: Vec2, snap: &Snap, lens: &Lens) -> Option<Change> {
        let Gizmo { mode, at, axes, length } = self.gizmo;
        let step = |value: f32, step: Option<f32>| step.filter(|step| *step > 0.).map_or(value, |step| (value / step).round() * step);
        Some(match (mode, self.handle) {
            (GizmoMode::Translate, Handle::Axis(axis)) => {
                let axis = axes.col(axis);
                let along = lens.along(to, at, axis)? - lens.along(self.from, at, axis)?;
                Change { by: axis * step(along, snap.translate), ..Change::default() }
            }
            (GizmoMode::Translate, Handle::Plane(across)) => {
                let normal = axes.col(across);
                let by = lens.on_plane(to, at, normal)? - lens.on_plane(self.from, at, normal)?;
                let (a, b) = (axes.col((across + 1) % 3), axes.col((across + 2) % 3));
                Change { by: a * step(by.dot(a), snap.translate) + b * step(by.dot(b), snap.translate), ..Change::default() }
            }
            (GizmoMode::Rotate, Handle::Axis(axis)) => {
                let axis = axes.col(axis);
                let angle = self.turned(to, at, axis, lens)?;
                Change { turn: Some((axis, step(angle.to_degrees(), snap.rotate).to_radians())), ..Change::default() }
            }
            (GizmoMode::Scale, Handle::Axis(axis)) => {
                let direction = axes.col(axis);
                let grown = (lens.along(to, at, direction)? - lens.along(self.from, at, direction)?) / length;
                let mut scale = Vec3::ONE;
                scale[axis] = step(1. + grown, snap.scale).max(0.01);
                Change { scale: Some(scale), ..Change::default() }
            }
            (GizmoMode::Scale, _) => {
                let grown = (to.x - self.from.x - (to.y - self.from.y)) / LENGTH;
                Change { scale: Some(Vec3::splat(step(1. + grown, snap.scale).max(0.01))), ..Change::default() }
            }
            _ => return None,
        })
    }

    fn turned(&self, to: Vec2, at: Vec3, axis: Vec3, lens: &Lens) -> Option<f32> {
        let away = (at - lens.eye).normalize_or_zero();
        // Seen from the side the ring is a line: it turns by the way the mouse goes along it.
        if away.dot(axis).abs() < 0.15 {
            let along = away.cross(axis).normalize_or_zero();
            let (a, b) = (lens.project(at)?, lens.project(at + along * lens.metres(LENGTH, at))?);
            let way = (b - a).try_normalize()?;
            // On the near side, `along` is where a positive turn goes if the axis says so.
            let sign = axis.cross(-away).dot(along).signum();
            return Some((to - self.from).dot(way) / LENGTH * sign);
        }
        let from = (lens.on_plane(self.from, at, axis)? - at).try_normalize()?;
        let to = (lens.on_plane(to, at, axis)? - at).try_normalize()?;
        Some(axis.dot(from.cross(to)).atan2(from.dot(to)))
    }
}

fn to_segment(at: Vec2, a: Vec2, b: Vec2) -> f32 {
    let line = b - a;
    let along = ((at - a).dot(line) / line.length_squared().max(1e-6)).clamp(0., 1.);
    at.distance(a + line * along)
}

fn inside(corners: [Vec2; 4], at: Vec2) -> bool {
    let sides = (0..4).map(|index| (corners[(index + 1) % 4] - corners[index]).perp_dot(at - corners[index]));
    let (mut left, mut right) = (false, false);
    for side in sides {
        left |= side < 0.;
        right |= side > 0.;
    }
    left != right
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From behind and above, looking forward.
    fn lens() -> Lens {
        let eye = Vec3::new(-4., 0., 3.);
        Lens { eye, rotation: oxide_axes::look(-eye), fov: 0.7, size: Vec2::new(800., 600.) }
    }

    #[test]
    fn points_go_to_the_picture_and_back() {
        let lens = lens();
        let center = lens.project(Vec3::ZERO).unwrap();
        assert!(center.distance(Vec2::new(400., 300.)) < 0.1);
        // Y is on the right, Z up.
        assert!(lens.project(Vec3::Y).unwrap().x > 450.);
        assert!(lens.project(Vec3::Z).unwrap().y < 250.);
        assert!(lens.project(Vec3::new(-20., 0., 0.)).is_none());
        let point = Vec3::new(1., 0.5, 0.);
        let back = lens.on_plane(lens.project(point).unwrap(), Vec3::ZERO, Vec3::Z).unwrap();
        assert!(back.distance(point) < 1e-3, "{back}");
    }

    #[test]
    fn a_handle_follows_the_mouse() {
        let lens = lens();
        let gizmo = Gizmo::new(GizmoMode::Translate, Vec3::ZERO, Quat::from_rotation_z(1.), false, &lens);
        let from = lens.project(Vec3::Y * gizmo.length * 0.8).unwrap();
        assert_eq!(gizmo.hit(from, &lens), Some(Handle::Axis(1)));
        assert_eq!(gizmo.hit(Vec2::new(10., 10.), &lens), None);
        let to = lens.project(Vec3::Y * (gizmo.length * 0.8 + 0.52)).unwrap();
        let drag = Drag::new(gizmo, Handle::Axis(1), from);
        let free = drag.change(to, &Snap::default(), &lens).unwrap();
        assert!(free.by.distance(Vec3::Y * 0.52) < 1e-2, "{free:?}");
        let snapped = drag.change(to, &Snap { translate: Some(0.25), ..Snap::default() }, &lens).unwrap();
        assert!(snapped.by.distance(Vec3::Y * 0.5) < 1e-4);
        let square = gizmo.plane(2).into_iter().sum::<Vec3>() / 4.;
        assert_eq!(gizmo.hit(lens.project(square).unwrap(), &lens), Some(Handle::Plane(2)));
    }

    #[test]
    fn a_ring_turns_with_the_mouse() {
        let lens = lens();
        let gizmo = Gizmo::new(GizmoMode::Rotate, Vec3::ZERO, Quat::IDENTITY, false, &lens);
        let at = |angle: f32| lens.project(Vec3::new(angle.cos(), angle.sin(), 0.) * gizmo.length).unwrap();
        // The side towards the camera.
        assert_eq!(gizmo.hit(at(3.), &lens), Some(Handle::Axis(2)));
        let change = Drag::new(gizmo, Handle::Axis(2), at(3.)).change(at(3.5), &Snap::default(), &lens).unwrap();
        let (axis, angle) = change.turn.unwrap();
        assert!(axis == Vec3::Z && (angle - 0.5).abs() < 1e-2, "{angle}");
        // From the side, the same way as around: right to left seen from -X is towards -Y.
        let flat = Lens { eye: Vec3::new(-5., 0., 0.), rotation: oxide_axes::look(Vec3::X), ..lens };
        let gizmo = Gizmo::new(GizmoMode::Rotate, Vec3::ZERO, Quat::IDENTITY, false, &flat);
        let center = Vec2::new(400., 300.);
        let (_, angle) = Drag::new(gizmo, Handle::Axis(2), center).change(center - Vec2::X * 44., &Snap::default(), &flat).unwrap().turn.unwrap();
        assert!((angle - 0.5).abs() < 1e-2, "the near point (-X) goes to -Y: {angle}");
    }

    #[test]
    fn a_box_scales() {
        let lens = lens();
        let gizmo = Gizmo::new(GizmoMode::Scale, Vec3::ZERO, Quat::from_rotation_z(std::f32::consts::FRAC_PI_2), false, &lens);
        // The X of the object is where Y is.
        let end = lens.project(Vec3::Y * gizmo.length).unwrap();
        assert_eq!(gizmo.hit(end, &lens), Some(Handle::Axis(0)));
        let to = lens.project(Vec3::Y * gizmo.length * 1.5).unwrap();
        let scale = Drag::new(gizmo, Handle::Axis(0), end).change(to, &Snap::default(), &lens).unwrap().scale.unwrap();
        assert!(scale.distance(Vec3::new(1.5, 1., 1.)) < 1e-2, "{scale}");
        assert_eq!(gizmo.hit(Vec2::new(400., 300.), &lens), Some(Handle::Center));
    }
}
