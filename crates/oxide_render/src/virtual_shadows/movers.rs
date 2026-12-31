//! Bevy's meshes that move, in the virtual shadow map of the sun: the part of it that is
//! decided in the main world.
//!
//! Bevy draws its meshes into the squares that take the place of the cascades of the sun
//! (`windows.rs`), and a page drawn once keeps what was in the square then: a character
//! would leave its shadow where it stood. So the meshes are told apart, as Facet's
//! instances are (`docs/virtual-shadow-maps.md`):
//!
//! - a mesh that **stands still** is drawn into the squares of the pages that stand still,
//!   once. When it appears, goes away, is hidden or moves for the first time, the pages it
//!   fell on are drawn again ([`MeshShadows::stale`]);
//! - a mesh that **moves** ([`Moves`]: it has a skin or morph targets, a graph material that
//!   waves it, or it has moved since it was first seen; or the game says so, [`MovesShadow`]) is
//!   left out of those squares, for good, and drawn at every frame into squares of its own,
//!   placed around it ([`squares_of_movers`]). The renderer puts those into the pages of what
//!   moves (`moved_meshes` in `resolve.wesl`).
//!
//! Which meshes a cascade of a light draws is a list Bevy makes in the main world
//! (`CascadesVisibleEntities`): [`sort_casters`] takes from each square the meshes that are
//! not for it.

use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::{CascadesVisibleEntities, RenderLayers};
use bevy::light::NotShadowCaster;
use bevy::math::Affine3A;
use bevy::mesh::morph::MeshMorphWeights;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::prelude::*;

use super::clipmap::{LEVELS, Levels, level_of};
use super::windows::{Square, VirtualSun};
use crate::light_shadows::layers_of;
use crate::material_graph::runtime::GraphMaterialAsset;

/// For a mesh whose vertices move in a shader of its own: its shadow is drawn at every frame
/// into the pages of what moves of the virtual shadow map of the sun. A mesh with a skin, morph
/// targets or a graph material that changes its outline by itself does not need it, nor one
/// whose entity moves: the engine finds those.
#[derive(Component, Clone, Copy, Debug, Default, Reflect)]
#[reflect(Component, Default)]
pub struct MovesShadow;

/// The same, on what the engine has found by itself. Not a type that can be reflected: it is
/// about this run of the game, and a level saved in the editor must not have it.
#[derive(Component, Clone, Copy, Debug)]
pub(crate) struct Moves;

/// Every mesh whose shadow moves, whoever said so.
type Mover = Or<(With<Moves>, With<MovesShadow>)>;

/// On a mesh whose entity moves while what it draws stands still in the world (the patches
/// of a terrain, handed from place to place as the camera goes): its shadow is drawn once,
/// and nothing is told when the entity moves.
#[derive(Component, Clone, Copy, Debug, Default, Reflect)]
#[reflect(Component, Default)]
pub struct ShadowStandsStill;

/// Says that what casts a shadow changed shape in a box of the world, where nothing else would:
/// the ground of a terrain under the brush of the editor, whose meshes have
/// [`ShadowStandsStill`] and whose heights are read by their shader.
#[derive(Message, Clone, Copy, Debug, PartialEq)]
pub struct StillShadowChanged {
    pub low: Vec3,
    pub high: Vec3,
}

/// On a mesh that stands still and casts a shadow: where it was when it was last looked at,
/// the box of the world it filled, and the lights that saw it. Taken away when it moves, hides
/// or goes: the pages under that box are then drawn again.
#[derive(Component, Clone, Debug)]
pub(crate) struct StandsAt {
    world_from_local: Affine3A,
    low: Vec3,
    high: Vec3,
    layers: RenderLayers,
}

/// What the virtual shadow map is told about Bevy's meshes.
#[derive(Resource, Default)]
pub(crate) struct MeshShadows {
    /// Boxes of the world where a mesh that stands still appeared, went away or began to
    /// move, since `place_squares` last took them.
    pub stale: Vec<(Vec3, Vec3)>,
    /// Those it took, on their way to the renderer.
    pub sent: Vec<(Vec3, Vec3)>,
    /// The boxes of the meshes that move, in this frame.
    pub moving: Vec<(Vec3, Vec3)>,
}

impl MeshShadows {
    fn stale(&mut self, low: Vec3, high: Vec3) {
        // One more than anybody follows one by one: that says that it is too many.
        if self.stale.len() <= super::MOST_CHANGES {
            self.stale.push((low, high));
        }
    }
}

/// The box of the world a mesh fills.
fn world_box(world_from_local: &Affine3A, aabb: &Aabb, grown: f32) -> (Vec3, Vec3) {
    let center = world_from_local.transform_point3a(aabb.center);
    let m = world_from_local.matrix3;
    let half = aabb.half_extents * grown;
    let extent = m.x_axis.abs() * half.x + m.y_axis.abs() * half.y + m.z_axis.abs() * half.z;
    ((center - extent).into(), (center + extent).into())
}

type Caster = (With<Mesh3d>, Without<NotShadowCaster>, Without<ShadowStandsStill>);
type Looked = Or<(Changed<GlobalTransform>, Changed<Aabb>, Changed<InheritedVisibility>, Changed<Mesh3d>, Changed<MeshMaterial3d<GraphMaterialAsset>>, Changed<RenderLayers>)>;
type OfCaster = (
    Entity,
    &'static GlobalTransform,
    &'static Aabb,
    &'static InheritedVisibility,
    Option<&'static StandsAt>,
    Option<&'static RenderLayers>,
    Option<&'static MeshMaterial3d<GraphMaterialAsset>>,
    Has<SkinnedMesh>,
    Has<MeshMorphWeights>,
);

/// Looks at the meshes that changed: which stand still and where, which have begun to move.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn follow_meshes(
    mut commands: Commands,
    mut shadows: ResMut<MeshShadows>,
    graphs: Option<Res<Assets<GraphMaterialAsset>>>,
    mut told: MessageReader<StillShadowChanged>,
    changed: Query<OfCaster, (Caster, Without<Moves>, Without<MovesShadow>, Looked)>,
    casters: Query<OfCaster, (Caster, Without<Moves>, Without<MovesShadow>)>,
    (mut casts_again, mut without_layers): (RemovedComponents<NotShadowCaster>, RemovedComponents<RenderLayers>),
    no_more: Query<Entity, (With<StandsAt>, Or<(With<NotShadowCaster>, With<ShadowStandsStill>, With<MovesShadow>)>)>,
    movers: Query<(&GlobalTransform, &Aabb, &InheritedVisibility, Has<SkinnedMesh>), (Caster, Mover)>,
) {
    for changed in told.read() {
        shadows.stale(changed.low, changed.high);
    }
    // It casts no more, or not among what stands still. (Taking `StandsAt` away says it: `left`.)
    for entity in &no_more {
        commands.entity(entity).try_remove::<StandsAt>();
    }
    let again: Vec<Entity> = casts_again.read().chain(without_layers.read()).filter(|entity| !changed.contains(*entity)).collect();
    for (entity, transform, aabb, visible, stood, layers, graph, skinned, morphed) in changed.iter().chain(casters.iter_many(&again).flatten()) {
        let world_from_local = transform.affine();
        // (Without the layer Patina adds for a moment to what it takes a picture of.)
        let layers = layers_of(layers);
        let waves = graph.and_then(|graph| graphs.as_ref()?.get(graph)).is_some_and(|material| material.extension.moving_outline);
        if skinned || morphed || waves {
            // Taking `StandsAt` away says that the pages under it are stale (`left`).
            commands.entity(entity).try_remove::<StandsAt>().try_insert(Moves);
            continue;
        }
        if !visible.get() {
            commands.entity(entity).try_remove::<StandsAt>();
            continue;
        }
        let (low, high) = world_box(&world_from_local, aabb, 1.0);
        match stood {
            // It has just appeared, or is shown again.
            None => {
                shadows.stale(low, high);
                commands.entity(entity).try_insert(StandsAt { world_from_local, low, high, layers });
            }
            Some(stood) if stood.world_from_local != world_from_local => {
                commands.entity(entity).try_remove::<StandsAt>().try_insert(Moves);
            }
            // Another mesh in the same place, or other lights see it: the sun may be one of
            // them, or not any more.
            Some(stood) if (stood.low, stood.high) != (low, high) || stood.layers != layers => {
                shadows.stale(stood.low.min(low), stood.high.max(high));
                commands.entity(entity).try_insert(StandsAt { world_from_local, low, high, layers });
            }
            Some(_) => {}
        }
    }
    shadows.moving.clear();
    for (transform, aabb, visible, skinned) in &movers {
        if visible.get() {
            // The box of a mesh with a skin is that of its pose at rest: an arm reaches out of it.
            shadows.moving.push(world_box(&transform.affine(), aabb, if skinned { 1.5 } else { 1.0 }));
        }
    }
}

/// A mesh that stood still is gone, hidden, or moves: what the pages hold of it is stale.
pub(crate) fn left(event: On<Remove<StandsAt>>, stood: Query<&StandsAt>, mut shadows: ResMut<MeshShadows>) {
    if let Ok(stood) = stood.get(event.entity) {
        shadows.stale(stood.low, stood.high);
    }
}

/// A camera that looks at the shadows: where it is, and the size of one of its pixels a
/// metre away.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Eye {
    pub at: Vec3,
    pub pixel: f32,
}

impl Eye {
    /// The size of a pixel of this camera on the nearest side of a box.
    fn footprint(&self, low: Vec3, high: Vec3) -> f32 {
        self.at.distance(self.at.clamp(low, high)) * self.pixel
    }
}

/// The squares Bevy draws its moving meshes into in a frame, `most` at most. The nearest
/// meshes have squares around their boxes, each at the level of the pixels that see it (not
/// finer than what moves is drawn in, `finest`, and wide enough to hold it). When there are
/// more groups than that, the last square is one for all the others, at the level that
/// holds them all: the far ones of a level full of things that move have coarser shadows,
/// the one in front of the camera has its own, and none is missing.
///
/// `eyes`: the cameras that look, first the one the levels are around. A mesh is as near as
/// it is to the one that sees it largest.
pub(crate) fn squares_of_movers(levels: &Levels, boxes: &[(Vec3, Vec3)], eyes: &[Eye], finest: usize, square_pages: u32, most: usize) -> Vec<Square> {
    let side = IVec2::splat(square_pages as i32);
    let mut squares: Vec<Square> = Vec::new();
    let Some(centre) = eyes.first().filter(|_| most > 0) else { return squares };
    // The pages of a box at the first level from `level` on that holds it in a square, with a
    // page to spare on each side for what is read around a texel.
    let fitted = |mut level: usize, low: Vec3, high: Vec3| loop {
        match levels.pages_of(level, low, high) {
            Some((first, last)) if (last - first).max_element() + 3 > side.x && level + 1 < LEVELS => level += 1,
            pages => break pages.map(|(first, last)| (level, first, last)),
        }
    };
    let around = |level: usize, first: IVec2, last: IVec2| Square { level: level as u32, first: first - (side - (last - first + IVec2::ONE)) / 2 };
    let seen = |(low, high): &(Vec3, Vec3)| eyes.iter().map(|eye| eye.footprint(*low, *high)).fold(f32::INFINITY, f32::min);
    let mut nearest: Vec<(f32, &(Vec3, Vec3))> = boxes.iter().map(|mover| (seen(mover), mover)).collect();
    nearest.sort_by(|(a, _), (b, _)| a.total_cmp(b));
    let mut others: Option<(Vec3, Vec3, usize)> = None;
    for (footprint, &(low, high)) in nearest {
        let wanted = level_of(footprint, centre.at.distance(centre.at.clamp(low, high)), 0.0).max(finest);
        // Outside the window of its level, or nothing to it: no shadow anybody reads.
        let Some((level, first, last)) = fitted(wanted, low, high) else { continue };
        if squares.iter().any(|square| square.level == level as u32 && first.cmpge(square.first).all() && last.cmplt(square.first + side).all()) {
            continue;
        }
        if squares.len() + 1 < most {
            squares.push(around(level, first, last));
        } else {
            others = Some(others.map_or((low, high, wanted), |(a, b, level)| (a.min(low), b.max(high), level.min(wanted))));
        }
    }
    if let Some((low, high, wanted)) = others
        && let Some((level, first, last)) = fitted(wanted, low, high)
    {
        squares.push(around(level, first, last));
    }
    squares
}

/// Takes from each square of the sun the meshes that are not for it: those that move from
/// the squares of the pages that stand still, the others from the squares of what moves.
/// After Bevy has listed what each cascade of the light sees.
pub(crate) fn sort_casters(sun: Res<VirtualSun>, mut lights: Query<&mut CascadesVisibleEntities>, movers: Query<(), Mover>) {
    let Some((light, camera, moving_from)) = sun.drawn() else { return };
    let Ok(mut visible) = lights.get_mut(light) else { return };
    let Some(squares) = visible.entities.get_mut(&camera) else { return };
    for (index, square) in squares.iter_mut().enumerate() {
        let moves = index >= moving_from;
        square.entities.retain(|entity| movers.contains(*entity) == moves);
    }
}

#[cfg(test)]
mod tests {
    use super::super::clipmap::Clipmap;
    use super::*;

    #[test]
    fn the_systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(follow_meshes).initialize(&mut world);
        IntoSystem::into_system(sort_casters).initialize(&mut world);
    }

    #[test]
    fn a_mesh_that_moves_is_told_apart_and_leaves_its_place_stale() {
        let mut app = App::new();
        app.init_resource::<MeshShadows>().add_message::<StillShadowChanged>().add_systems(Update, follow_meshes).add_observer(left);
        let aabb = Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0));
        let crate_ = app.world_mut().spawn((Mesh3d::default(), GlobalTransform::from_xyz(10.0, 0.0, 0.0), aabb, InheritedVisibility::VISIBLE)).id();
        let ground = app.world_mut().spawn((Mesh3d::default(), ShadowStandsStill, GlobalTransform::default(), aabb, InheritedVisibility::VISIBLE)).id();
        app.update();
        // It appeared: the pages there are drawn again, with it.
        let stale = std::mem::take(&mut app.world_mut().resource_mut::<MeshShadows>().stale);
        assert_eq!(stale, [(Vec3::new(9.0, -1.0, -1.0), Vec3::new(11.0, 1.0, 1.0))]);
        assert!(app.world().get::<StandsAt>(crate_).is_some() && app.world().get::<Moves>(crate_).is_none());
        app.update();
        assert!(app.world().resource::<MeshShadows>().stale.is_empty());
        // It moves: where it stood is stale, and from now on it is one of those that move.
        *app.world_mut().get_mut::<GlobalTransform>(crate_).unwrap() = GlobalTransform::from_xyz(12.0, 0.0, 0.0);
        *app.world_mut().get_mut::<GlobalTransform>(ground).unwrap() = GlobalTransform::from_xyz(64.0, 0.0, 0.0);
        app.update();
        app.update();
        let shadows = app.world().resource::<MeshShadows>();
        assert_eq!(shadows.stale, [(Vec3::new(9.0, -1.0, -1.0), Vec3::new(11.0, 1.0, 1.0))]);
        assert_eq!(shadows.moving, [(Vec3::new(11.0, -1.0, -1.0), Vec3::new(13.0, 1.0, 1.0))]);
        assert!(app.world().get::<Moves>(crate_).is_some() && app.world().get::<StandsAt>(crate_).is_none());
        // (Not with the component of the games, which a level would be saved with.)
        assert!(app.world().get::<MovesShadow>(crate_).is_none());
        // What stands still in the world though its entity moves says nothing..
        assert!(app.world().get::<Moves>(ground).is_none() && app.world().get::<StandsAt>(ground).is_none());
        // ..until who draws it says that it is another shape.
        app.world_mut().resource_mut::<MeshShadows>().stale.clear();
        app.world_mut().write_message(StillShadowChanged { low: Vec3::ZERO, high: Vec3::ONE });
        app.update();
        assert_eq!(app.world().resource::<MeshShadows>().stale, [(Vec3::ZERO, Vec3::ONE)]);
    }

    #[test]
    fn a_mesh_that_stood_still_and_goes_leaves_its_place_stale() {
        let mut app = App::new();
        app.init_resource::<MeshShadows>().add_message::<StillShadowChanged>().add_systems(Update, follow_meshes).add_observer(left);
        let aabb = Aabb::from_min_max(Vec3::ZERO, Vec3::ONE);
        let rock = app.world_mut().spawn((Mesh3d::default(), GlobalTransform::default(), aabb, InheritedVisibility::VISIBLE)).id();
        app.update();
        app.world_mut().resource_mut::<MeshShadows>().stale.clear();
        app.world_mut().despawn(rock);
        app.update();
        assert_eq!(app.world().resource::<MeshShadows>().stale, [(Vec3::ZERO, Vec3::ONE)]);
    }

    #[test]
    fn a_mesh_that_goes_in_the_frame_it_is_looked_at_is_let_go() {
        // Who despawns it does so before the commands of `follow_meshes` are applied.
        fn away(mut commands: Commands, meshes: Query<Entity, With<Mesh3d>>) {
            meshes.iter().for_each(|entity| commands.entity(entity).despawn());
        }
        let mut app = App::new();
        app.init_resource::<MeshShadows>().add_message::<StillShadowChanged>().add_observer(left);
        app.add_systems(Update, (away, follow_meshes).chain_ignore_deferred());
        let aabb = Aabb::from_min_max(Vec3::ZERO, Vec3::ONE);
        for skinned in [false, true] {
            let mesh = app.world_mut().spawn((Mesh3d::default(), GlobalTransform::default(), aabb, InheritedVisibility::VISIBLE)).id();
            if skinned {
                app.world_mut().entity_mut(mesh).insert(SkinnedMesh::default());
            }
            app.update();
            assert!(app.world().get_entity(mesh).is_err());
        }
    }

    #[test]
    fn a_mesh_that_stops_casting_or_changes_lights_leaves_its_place_stale() {
        let mut app = App::new();
        app.init_resource::<MeshShadows>().add_message::<StillShadowChanged>().add_systems(Update, follow_meshes).add_observer(left);
        let aabb = Aabb::from_min_max(Vec3::ZERO, Vec3::ONE);
        let place = (Vec3::ZERO, Vec3::ONE);
        let rock = app.world_mut().spawn((Mesh3d::default(), GlobalTransform::default(), aabb, InheritedVisibility::VISIBLE)).id();
        let stale = |app: &mut App| {
            app.update();
            std::mem::take(&mut app.world_mut().resource_mut::<MeshShadows>().stale)
        };
        assert_eq!(stale(&mut app), [place]);
        assert_eq!(stale(&mut app), []);
        // It casts no more, and then again.
        app.world_mut().entity_mut(rock).insert(NotShadowCaster);
        assert_eq!(stale(&mut app), [place]);
        assert!(app.world().get::<StandsAt>(rock).is_none());
        app.world_mut().entity_mut(rock).remove::<NotShadowCaster>();
        assert_eq!(stale(&mut app), [place]);
        assert!(app.world().get::<StandsAt>(rock).is_some());
        // Other lights see it, and then those of before.
        app.world_mut().entity_mut(rock).insert(RenderLayers::layer(3));
        assert_eq!(stale(&mut app), [place]);
        assert_eq!(stale(&mut app), []);
        app.world_mut().entity_mut(rock).remove::<RenderLayers>();
        assert_eq!(stale(&mut app), [place]);
        // Patina takes a picture of it: at every frame, for some objects.
        for _ in 0..2 {
            app.world_mut().entity_mut(rock).insert(RenderLayers::default().with(crate::patina::surface_cache::CAPTURE_LAYER_BASE + 1));
            assert_eq!(stale(&mut app), []);
            app.world_mut().entity_mut(rock).remove::<RenderLayers>();
            assert_eq!(stale(&mut app), []);
        }
        // The game says that its shader moves it: it is not among what stands still any more.
        app.world_mut().entity_mut(rock).insert(MovesShadow);
        assert_eq!(stale(&mut app), [place]);
        assert_eq!(app.world().resource::<MeshShadows>().moving, [place]);
    }

    #[test]
    fn the_squares_of_what_moves_are_around_it() {
        let mut clipmap = Clipmap::default();
        let eye = Vec3::new(40.0, -12.0, 2.0);
        let pixel = 0.001;
        let levels = clipmap.update(eye, Quat::from_rotation_x(-0.9), pixel);
        let walker = |x: f32, y: f32| (eye + Vec3::new(x - 0.3, y - 0.3, -1.6), eye + Vec3::new(x + 0.3, y + 0.3, 0.2));
        // One, five metres away: a square of the level of those pixels (5 mm texels), all of it inside.
        let eyes = [Eye { at: eye, pixel }];
        let boxes = [walker(5.0, 0.0)];
        let squares = squares_of_movers(&levels, &boxes, &eyes, 4, 16, 2);
        assert_eq!(squares.len(), 1);
        let (first, last) = levels.pages_of(squares[0].level as usize, boxes[0].0, boxes[0].1).unwrap();
        assert_eq!(squares[0].level, 4);
        assert!(first.cmpgt(squares[0].first).all() && last.cmplt(squares[0].first + IVec2::splat(15)).all());
        // Another next to it is in the same square; one far away has its own.
        let boxes = [walker(5.0, 0.0), walker(5.5, 1.0), walker(300.0, 40.0)];
        let squares = squares_of_movers(&levels, &boxes, &eyes, 4, 16, 3);
        assert_eq!(squares.len(), 2);
        assert!(squares[1].level > squares[0].level);
        // More groups than squares: the nearest keeps its own, as fine as before, and one
        // wide square holds all the others.
        let boxes = [walker(300.0, 40.0), walker(5.0, 0.0), walker(-60.0, 30.0), walker(20.0, -90.0)];
        let squares = squares_of_movers(&levels, &boxes, &eyes, 4, 16, 2);
        assert_eq!(squares.len(), 2);
        assert_eq!(squares[0].level, 4);
        assert!(squares[1].level > 8);
        for (low, high) in &boxes {
            assert!(squares.iter().any(|square| {
                levels.pages_of(square.level as usize, *low, *high).is_some_and(|(first, last)| first.cmpge(square.first).all() && last.cmplt(square.first + IVec2::splat(16)).all())
            }));
        }
        assert!(squares_of_movers(&levels, &boxes, &eyes, 4, 16, 0).is_empty());
        // Another camera next to the one that is far from the first: it is seen as large as
        // the first camera sees the near one, in as fine a level as reaches that far.
        let far = [walker(300.0, 40.0)];
        let [alone, with_another] = [&eyes[..], &[eyes[0], Eye { at: eye + Vec3::new(295.0, 40.0, 0.0), pixel }][..]].map(|eyes| squares_of_movers(&levels, &far, eyes, 4, 16, 2)[0]);
        assert!(with_another.level < alone.level, "{with_another:?} {alone:?}");
    }
}
