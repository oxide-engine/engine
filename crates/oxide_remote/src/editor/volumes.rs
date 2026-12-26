//! The outlines of the volumes: what has a place and a size but nothing to see
//! (a trigger, a fog volume, a reflection probe), as the usual wire boxes (#121).
//! Faint for all of them (Show › Volumes), bright for the selected ones, and
//! fainter still where something is in front.
//!
//! Who owns the component offers its shape every frame ([`Volumes::offer`]).

use super::gizmo::{HelperGizmos, HiddenHelperGizmos};
use super::EditorState;
use bevy::prelude::*;
use std::f32::consts::{PI, TAU};

/// The shapes of a volume, in the space of its entity, centred on it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VolumeShape {
    Box { size: Vec3 },
    Sphere { radius: f32 },
    /// Standing (along Z): `height` is the total one.
    Capsule { radius: f32, height: f32 },
    Cylinder { radius: f32, height: f32 },
}

#[derive(Clone, Copy, Debug)]
pub struct Volume {
    pub entity: Entity,
    pub shape: VolumeShape,
    pub place: GlobalTransform,
    /// The colour of its family (`oxide_protocol::icon_colors`).
    pub color: u32,
    /// Selected, or part of what is.
    pub selected: bool,
}

/// The volumes offered in this frame.
#[derive(Resource, Default)]
pub struct Volumes(Vec<Volume>);

impl Volumes {
    pub fn offer(&mut self, volume: Volume) {
        self.0.push(volume);
    }

    /// The volumes offered so far in this frame.
    pub fn offered(&self) -> &[Volume] {
        &self.0
    }
}

/// Offer the volumes before this, in `PostUpdate`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct VolumeSystems;

const SEGMENTS: usize = 40;

pub(super) fn plugin(app: &mut App) {
    app.init_resource::<Volumes>().add_systems(PostUpdate, draw.in_set(VolumeSystems).after(TransformSystems::Propagate));
}

fn ring(radius: f32, z: f32) -> Vec<Vec3> {
    (0..=SEGMENTS).map(|step| (Vec2::from_angle(step as f32 / SEGMENTS as f32 * TAU) * radius).extend(z)).collect()
}

impl VolumeShape {
    /// The lines of the outline, in the space of the volume.
    fn lines(self) -> Vec<Vec<Vec3>> {
        match self {
            Self::Box { size } => {
                let half = size * 0.5;
                let corner = |x: f32, y: f32, z: f32| half * Vec3::new(x, y, z);
                let face = |z: f32| vec![corner(-1.0, -1.0, z), corner(1.0, -1.0, z), corner(1.0, 1.0, z), corner(-1.0, 1.0, z), corner(-1.0, -1.0, z)];
                let edges = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(x, y)| vec![corner(x, y, -1.0), corner(x, y, 1.0)]);
                [face(-1.0), face(1.0)].into_iter().chain(edges).collect()
            }
            Self::Sphere { radius } => {
                let flat = ring(radius, 0.0);
                let turned = |to: fn(Vec3) -> Vec3| flat.iter().copied().map(to).collect();
                vec![flat.clone(), turned(|p| Vec3::new(p.x, 0.0, p.y)), turned(|p| Vec3::new(0.0, p.x, p.y))]
            }
            Self::Cylinder { radius, height } => {
                let half = height * 0.5;
                let sides = Vec2::from_angle(0.0);
                let mut lines = vec![ring(radius, -half), ring(radius, half)];
                for side in [sides, sides.perp(), -sides, -sides.perp()] {
                    lines.push(vec![(side * radius).extend(-half), (side * radius).extend(half)]);
                }
                lines
            }
            Self::Capsule { radius, height } => {
                let straight = (height * 0.5 - radius).max(0.0);
                let mut lines = vec![ring(radius, -straight), ring(radius, straight)];
                // Two outlines across each other, each a stadium.
                for across in [Vec2::X, Vec2::Y] {
                    let line = (0..=SEGMENTS)
                        .map(|step| {
                            let angle = step as f32 / SEGMENTS as f32 * TAU;
                            let z = angle.sin() * radius;
                            // The upper half sits on the upper end, the lower one on the lower.
                            (across * angle.cos() * radius).extend(if angle <= PI { z + straight } else { z - straight })
                        })
                        .collect::<Vec<_>>();
                    let first = line[0];
                    lines.push(line.into_iter().chain([first]).collect());
                }
                lines
            }
        }
    }
}

fn draw(state: Res<EditorState>, mut volumes: ResMut<Volumes>, visible: Option<Gizmos<HelperGizmos>>, hidden: Option<Gizmos<HiddenHelperGizmos>>) {
    let offered = std::mem::take(&mut volumes.0);
    let (Some(mut visible), Some(mut hidden)) = (visible, hidden) else { return };
    if state.viewing_game() || state.show.game_view {
        return;
    }
    for volume in offered.into_iter().filter(|volume| volume.selected || state.show.volumes) {
        let color = Color::srgb_u8((volume.color >> 16) as u8, (volume.color >> 8) as u8, volume.color as u8);
        let (front, behind) = if volume.selected { (1.0, 0.35) } else { (0.55, 0.12) };
        for line in volume.shape.lines() {
            let points: Vec<Vec3> = line.into_iter().map(|point| volume.place.transform_point(point)).collect();
            visible.linestrip(points.iter().copied(), color.with_alpha(front));
            hidden.linestrip(points, color.with_alpha(behind));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_initialize() {
        IntoSystem::into_system(draw).initialize(&mut World::new());
    }

    /// Every outline reaches the sizes of its shape, and not past them.
    #[test]
    fn the_outlines_are_as_big_as_the_shapes() {
        for (shape, half) in [
            (VolumeShape::Box { size: Vec3::new(2.0, 4.0, 6.0) }, Vec3::new(1.0, 2.0, 3.0)),
            (VolumeShape::Sphere { radius: 1.5 }, Vec3::splat(1.5)),
            (VolumeShape::Cylinder { radius: 0.5, height: 3.0 }, Vec3::new(0.5, 0.5, 1.5)),
            (VolumeShape::Capsule { radius: 0.5, height: 3.0 }, Vec3::new(0.5, 0.5, 1.5)),
        ] {
            let points: Vec<Vec3> = shape.lines().into_iter().flatten().collect();
            let highest = points.iter().copied().fold(Vec3::MIN, Vec3::max);
            let lowest = points.iter().copied().fold(Vec3::MAX, Vec3::min);
            assert!(highest.abs_diff_eq(half, 1e-3) && lowest.abs_diff_eq(-half, 1e-3), "{shape:?}: {lowest} {highest}");
        }
    }
}
