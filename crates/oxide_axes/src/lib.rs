//! The axes of the world: **X forward, Y right, Z up**, in metres.
//!
//! These are the usual axes, so the space is left-handed, while Bevy's math is
//! right-handed. The two live together because handedness only exists when a
//! picture is made or a file is read:
//!
//! - the numbers are the plain ones: `cross`, quaternions, Bevy's transforms and
//!   Rapier work on X, Y and Z without knowing what they look like. A positive
//!   rotation around Z turns from X (forward) to Y (right): a right turn;
//! - the **cameras** mirror the picture (`oxide_render::mirror`), so Y ends up on
//!   the right of the screen;
//! - whatever is authored elsewhere is converted once, when it enters:
//!   [`y_up`] for glTF, splats and the meshes Bevy generates.
//!
//! Two kinds of entities, two local frames:
//!
//! - **bodies** (characters, props, models): local X is the front, Z the top.
//!   Turn them with [`facing`];
//! - **lookers** (cameras, lights, projectors, lasers): Bevy draws along the
//!   local -Z with the local Y up. Aim them with [`look`] or with
//!   `Transform::looking_at(target, UP)`. Their local X is the **left** of the
//!   picture: take the right from [`look_right`].

pub use glam;
use glam::{EulerRot, Quat, Vec2, Vec3, vec3};

/// Where a body looks with no rotation.
pub const FORWARD: Vec3 = Vec3::X;
pub const BACK: Vec3 = Vec3::NEG_X;
pub const RIGHT: Vec3 = Vec3::Y;
pub const LEFT: Vec3 = Vec3::NEG_Y;
pub const UP: Vec3 = Vec3::Z;
pub const DOWN: Vec3 = Vec3::NEG_Z;

/// The order of the angles of a rotation as people read it: roll around X, then
/// pitch around Y, then yaw around Z. Only the pitch is limited (±90°).
pub const EULER: EulerRot = EulerRot::ZYX;

/// The ground coordinates of a point: forward and right.
pub fn ground(point: Vec3) -> Vec2 {
    point.truncate()
}

/// A point over the ground coordinates `ground`, `height` metres up.
pub fn over_ground(ground: Vec2, height: f32) -> Vec3 {
    ground.extend(height)
}

/// The angle of a direction around the vertical axis: 0 forward, +90° right.
pub fn yaw(direction: Vec3) -> f32 {
    direction.y.atan2(direction.x)
}

/// The upright rotation of a body whose front looks along `direction`
/// (its height is ignored).
pub fn facing(direction: Vec3) -> Quat {
    Quat::from_rotation_z(yaw(direction))
}

/// The front of a body with this rotation.
pub fn front(rotation: Quat) -> Vec3 {
    rotation * FORWARD
}

/// The rotation of a camera or light with no yaw and no pitch: along
/// [`FORWARD`], with [`UP`] at the top of the picture.
pub const LOOK_FORWARD: Quat = Quat::from_xyzw(0.5, -0.5, -0.5, 0.5);

/// The rotation of a camera from its angles: `yaw` as in [`yaw()`], `pitch`
/// positive upwards.
pub fn look_angles(yaw: f32, pitch: f32) -> Quat {
    Quat::from_rotation_z(yaw) * Quat::from_rotation_y(-pitch) * LOOK_FORWARD
}

/// The angles `(yaw, pitch)` of a camera or light.
pub fn angles_of(rotation: Quat) -> (f32, f32) {
    let direction = look_direction(rotation);
    // Straight up or down the direction has no yaw: the top of the picture does.
    let flat = if ground(direction).length_squared() > 1e-8 { direction } else { rotation * Vec3::Y * -direction.z.signum() };
    (yaw(flat), direction.z.clamp(-1.0, 1.0).asin())
}

/// The rotation of a camera or light that looks along `direction`, with
/// [`UP`] at the top of the picture ([`FORWARD`] when it looks straight up or down).
pub fn look(direction: Vec3) -> Quat {
    let Some(direction) = direction.try_normalize() else { return LOOK_FORWARD };
    let top = if direction.cross(UP).length_squared() > 1e-8 { UP } else { FORWARD };
    let x = direction.cross(top).normalize();
    Quat::from_mat3(&glam::Mat3::from_cols(x, x.cross(direction), -direction))
}

/// Where a camera or light with this rotation looks.
pub fn look_direction(rotation: Quat) -> Vec3 {
    rotation * Vec3::NEG_Z
}

/// The right of the picture of a camera with this rotation.
pub fn look_right(rotation: Quat) -> Vec3 {
    rotation * Vec3::NEG_X
}

/// From the right-handed, Y up space of glTF (front along +Z) to the engine.
///
/// It is a reflection: the numbers of a mesh change **and** its triangles must
/// be wound the other way round to keep facing outwards; the sign of the
/// tangents (`w`) flips too. The meshes Bevy generates (cuboids, planes,
/// cylinders) are in the same space: without the conversion their textures would
/// read mirrored and the cylinders would lie on their side.
pub mod y_up {
    use glam::{Mat3, Mat4, Quat, Vec3, vec3};

    /// The conversion as a matrix (determinant -1).
    pub const MATRIX: Mat3 = Mat3::from_cols(vec3(0.0, -1.0, 0.0), vec3(0.0, 0.0, 1.0), vec3(1.0, 0.0, 0.0));

    /// A position, a direction or a normal.
    pub fn point(v: Vec3) -> Vec3 {
        vec3(v.z, -v.x, v.y)
    }

    /// Back to the Y up space.
    pub fn point_back(v: Vec3) -> Vec3 {
        vec3(-v.y, v.z, v.x)
    }

    /// Sizes and scales along the axes (no sign).
    pub fn size(v: Vec3) -> Vec3 {
        vec3(v.z, v.x, v.y)
    }

    /// Back to the Y up space.
    pub fn size_back(v: Vec3) -> Vec3 {
        vec3(v.y, v.z, v.x)
    }

    /// A rotation between two converted frames.
    pub fn rotation(q: Quat) -> Quat {
        Quat::from_xyzw(-q.z, q.x, -q.y, q.w)
    }

    /// Back to the Y up space.
    pub fn rotation_back(q: Quat) -> Quat {
        Quat::from_xyzw(q.y, -q.z, -q.x, q.w)
    }

    /// A transform between two converted frames.
    pub fn matrix(m: Mat4) -> Mat4 {
        let convert = Mat4::from_mat3(MATRIX);
        convert * m * convert.transpose()
    }

    /// A camera or light that hangs from a converted frame keeps looking along
    /// its own -Z: this is its rotation inside that frame.
    pub const LOOK: Quat = Quat::from_xyzw(0.5, 0.5, 0.5, 0.5);
}

/// The middle of the sizes of an axis-aligned box, handy with [`y_up::size`].
pub fn box_size(forward: f32, right: f32, up: f32) -> Vec3 {
    vec3(forward, right, up)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat3, Mat4};

    fn close(a: Vec3, b: Vec3) {
        assert!(a.abs_diff_eq(b, 1e-5), "{a} != {b}");
    }

    #[test]
    fn a_positive_yaw_turns_right() {
        close(front(Quat::from_rotation_z(90f32.to_radians())), RIGHT);
        assert!((yaw(RIGHT) - 90f32.to_radians()).abs() < 1e-6);
        close(front(facing(vec3(-1.0, 1.0, 5.0))), vec3(-1.0, 1.0, 0.0).normalize());
    }

    #[test]
    fn a_camera_looks_forward_with_the_sky_on_top() {
        for rotation in [LOOK_FORWARD, look(FORWARD), look_angles(0.0, 0.0)] {
            close(look_direction(rotation), FORWARD);
            close(rotation * Vec3::Y, UP);
            close(look_right(rotation), RIGHT);
        }
    }

    #[test]
    fn look_angles_go_round() {
        for (yaw, pitch) in [(0.3f32, 0.2f32), (-2.5, -1.2), (3.0, 1.5), (1.0, -std::f32::consts::FRAC_PI_2)] {
            let rotation = look_angles(yaw, pitch);
            let (y, p) = angles_of(rotation);
            assert!((y - yaw).abs() < 1e-3 && (p - pitch).abs() < 1e-3, "{yaw} {pitch} -> {y} {p}");
            if pitch > -1.5 {
                close(look_direction(look(look_direction(rotation))), look_direction(rotation));
                close(look_right(look(look_direction(rotation))), look_right(rotation));
            }
        }
        // Pitch up looks up, yaw right looks right.
        assert!(look_direction(look_angles(0.0, 0.5)).z > 0.0);
        assert!(look_direction(look_angles(0.5, 0.0)).y > 0.0);
    }

    #[test]
    fn gltf_axes_land_on_ours() {
        // glTF: +Z is the front, +Y up, +X the left of the model.
        close(y_up::point(Vec3::Z), FORWARD);
        close(y_up::point(Vec3::Y), UP);
        close(y_up::point(Vec3::X), LEFT);
        close(y_up::MATRIX * vec3(1.0, 2.0, 3.0), y_up::point(vec3(1.0, 2.0, 3.0)));
        close(y_up::point_back(y_up::point(vec3(1.0, 2.0, 3.0))), vec3(1.0, 2.0, 3.0));
        close(y_up::size_back(y_up::size(vec3(1.0, 2.0, 3.0))), vec3(1.0, 2.0, 3.0));
        assert_eq!(y_up::MATRIX.determinant(), -1.0);
    }

    #[test]
    fn rotations_and_matrices_agree() {
        let q = Quat::from_euler(glam::EulerRot::XYZ, 0.4, -1.1, 2.0);
        let v = vec3(0.3, -0.7, 1.9);
        close(y_up::rotation(q) * y_up::point(v), y_up::point(q * v));
        assert!(y_up::rotation_back(y_up::rotation(q)).abs_diff_eq(q, 1e-6));
        let m = Mat4::from_scale_rotation_translation(vec3(1.0, 2.0, 3.0), q, vec3(4.0, 5.0, 6.0));
        let converted = Mat4::from_scale_rotation_translation(y_up::size(vec3(1.0, 2.0, 3.0)), y_up::rotation(q), y_up::point(vec3(4.0, 5.0, 6.0)));
        assert!(y_up::matrix(m).abs_diff_eq(converted, 1e-4));
        // A light in a converted node: same direction, same top of the picture.
        let light = Mat3::from_quat(y_up::rotation(q) * y_up::LOOK);
        close(light * Vec3::NEG_Z, y_up::point(q * Vec3::NEG_Z));
        close(light * Vec3::Y, y_up::point(q * Vec3::Y));
    }
}
