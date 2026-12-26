//! Ghosts: a see-through copy of an object somewhere else than where it is, to
//! show while a level is edited where it will go (the far end of a moving
//! platform, #116). They exist in the editor's view only: never in Play, in the
//! level or in a packaged game.
//!
//! Whoever owns the component that moves the object asks for one every frame:
//!
//! ```ignore
//! fn show_the_end(editor: Option<Res<EditorState>>, ghosts: Option<ResMut<Ghosts>>, movers: Query<(Entity, &MyMover, &GlobalTransform)>) {
//!     let (Some(editor), Some(mut ghosts)) = (editor, ghosts) else { return };
//!     for (entity, mover, place) in &movers {
//!         if editor.is_edited(entity) {
//!             ghosts.show(entity, place.mul_transform(Transform::from_translation(mover.offset)));
//!         }
//!     }
//! }
//! ```
//!
//! With a [`super::Handle`] at the same place the end can also be dragged.

use super::gizmo::{EditorGizmos, HiddenHelperGizmos};
use super::{AssetPart, EDITOR_RENDER_LAYER, EditorOnly, EditorState};
use bevy::camera::visibility::{NoFrustumCulling, RenderLayers};
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::prelude::*;
use std::collections::HashMap;

/// One ghost asked for: the object, where it is shown, and whether a line leads there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ghost {
    pub entity: Entity,
    pub place: GlobalTransform,
    pub line: bool,
}

/// The ghosts asked for in this frame.
#[derive(Resource, Default)]
pub struct Ghosts(Vec<Ghost>);

impl Ghosts {
    /// Shows the meshes of `entity` (and of what is below it) as if it were at
    /// `place`, for this frame.
    pub fn show(&mut self, entity: Entity, place: GlobalTransform) {
        self.0.push(Ghost { entity, place, line: false });
    }

    /// The same, with a straight line from the object to its ghost: the way it goes.
    pub fn show_way(&mut self, entity: Entity, place: GlobalTransform) {
        self.0.push(Ghost { entity, place, line: true });
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// The ghosts asked for so far in this frame.
    pub fn asked(&self) -> &[Ghost] {
        &self.0
    }
}

/// One mesh of a ghost.
#[derive(Component)]
struct GhostMesh;

/// The colour of every ghost: the blue of the Actors, see-through.
const COLOR: Color = Color::srgba(0.31, 0.56, 1.0, 0.32);

pub(super) fn plugin(app: &mut App) {
    app.init_resource::<Ghosts>().add_systems(PostUpdate, (draw_boxes, draw).chain().before(TransformSystems::Propagate));
}

type Seen<'w> = (&'w Mesh3d, &'w GlobalTransform, Option<&'w InheritedVisibility>);

#[allow(clippy::too_many_arguments)]
fn draw(
    state: Res<EditorState>,
    mut ghosts: ResMut<Ghosts>,
    seen: Query<Seen, Without<GhostMesh>>,
    places: Query<&GlobalTransform, Without<GhostMesh>>,
    children: Query<&Children>,
    mut parts: Query<(Entity, &mut Mesh3d, &mut Transform), With<GhostMesh>>,
    mut materials: Option<ResMut<Assets<StandardMaterial>>>,
    mut material: Local<Option<Handle<StandardMaterial>>>,
    lines: Option<Gizmos<EditorGizmos>>,
    mut commands: Commands,
) {
    let asked = std::mem::take(&mut ghosts.0);
    let mut wanted: Vec<(Handle<Mesh>, Transform)> = Vec::new();
    if !state.playing && !state.show.game_view && state.show.gizmos {
        let mut lines = lines;
        for Ghost { entity, place: there, line } in asked {
            let Ok(here) = places.get(entity) else { continue };
            let moved = there.affine() * here.affine().inverse();
            for part in std::iter::once(entity).chain(children.iter_descendants(entity)) {
                if let Ok((mesh, at, visible)) = seen.get(part)
                    && visible.is_none_or(|visible| visible.get())
                {
                    wanted.push((mesh.0.clone(), GlobalTransform::from(moved * at.affine()).compute_transform()));
                }
            }
            if line
                && let Some(lines) = &mut lines
                && here.translation().distance(there.translation()) > 1e-3
            {
                lines.line(here.translation(), there.translation(), COLOR.with_alpha(0.9));
            }
        }
    }
    let mut wanted = wanted.into_iter();
    // The meshes of the last frame first: a drag spawns nothing.
    for (entity, mut mesh, mut transform) in &mut parts {
        match wanted.next() {
            Some((handle, place)) => {
                if mesh.0 != handle {
                    mesh.0 = handle;
                }
                transform.set_if_neq(place);
            }
            None => commands.entity(entity).despawn(),
        }
    }
    let Some(materials) = materials.as_mut() else { return };
    for (mesh, place) in wanted {
        let material = material
            .get_or_insert_with(|| {
                materials.add(StandardMaterial { base_color: COLOR, unlit: true, alpha_mode: AlphaMode::Blend, fog_enabled: false, ..default() })
            })
            .clone();
        commands.spawn((
            Name::new("Ghost"),
            GhostMesh,
            EditorOnly,
            Mesh3d(mesh),
            MeshMaterial3d(material),
            place,
            RenderLayers::layer(EDITOR_RENDER_LAYER),
            NotShadowCaster,
            NotShadowReceiver,
            NoFrustumCulling,
        ));
    }
}

/// The boxes of the ghosts whose meshes are not Bevy's (Virtual Geometry, a
/// Gaussian splat): the shape is not there to be copied, its bounds are.
pub(super) fn draw_boxes(world: &mut World, mut kept: Local<HashMap<Entity, Option<(Vec3, Vec3)>>>) {
    let asked: Vec<Ghost> = world.resource::<Ghosts>().0.clone();
    if asked.is_empty() {
        kept.clear();
        return;
    }
    let mut boxes = Vec::new();
    for Ghost { entity, place: there, .. } in asked {
        let bounds = match kept.get(&entity) {
            Some(bounds) => *bounds,
            None => {
                let bounds = (!has_mesh(world, entity)).then(|| super::vertex_snap::local_bounds(world, entity)).flatten();
                kept.insert(entity, bounds);
                bounds
            }
        };
        if let Some((min, max)) = bounds {
            boxes.push(there.mul_transform(Transform::from_translation((min + max) * 0.5).with_scale(max - min)));
        }
    }
    if boxes.is_empty() || !world.get_resource::<EditorState>().is_some_and(|state| !state.playing && !state.show.game_view && state.show.gizmos) {
        return;
    }
    let _ = world.run_system_cached_with(draw_lines, boxes);
}

fn draw_lines(In(boxes): In<Vec<GlobalTransform>>, lines: Option<Gizmos<HiddenHelperGizmos>>) {
    let Some(mut lines) = lines else { return };
    for place in boxes {
        lines.cube(place, COLOR.with_alpha(0.9));
    }
}

fn has_mesh(world: &World, entity: Entity) -> bool {
    world.get::<Mesh3d>(entity).is_some() || world.get::<Children>(entity).is_some_and(|children| children.iter().any(|child| has_mesh(world, child)))
}

impl EditorState {
    /// The level is being edited and `entity` is selected: when the helpers of its
    /// components show.
    pub fn is_edited(&self, entity: Entity) -> bool {
        !self.playing && self.selection.contains(&entity)
    }

    /// As [`Self::is_edited`], also when what is selected is the actor `entity` is a
    /// part of.
    pub fn is_edited_or_part(&self, entity: Entity, part: Option<&AssetPart>) -> bool {
        self.is_edited(entity) || part.is_some_and(|part| self.is_edited(part.instance))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin)).init_asset::<Mesh>().init_asset::<StandardMaterial>();
        app.init_resource::<Ghosts>().init_resource::<EditorState>();
        app.world_mut().resource_mut::<EditorState>().show.gizmos = true;
        app.add_systems(PostUpdate, draw.before(TransformSystems::Propagate));
        app
    }

    #[test]
    fn systems_initialize() {
        IntoSystem::into_system(draw).initialize(&mut World::new());
        IntoSystem::into_system(draw_boxes).initialize(&mut World::new());
        IntoSystem::into_system(draw_lines).initialize(&mut World::new());
    }

    /// The copy keeps the parts where they are on the object, and goes away when
    /// nobody asks for it any more.
    #[test]
    fn a_ghost_is_the_object_somewhere_else() {
        let mut app = app();
        let mesh = app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::new(1.0, 1.0, 1.0));
        let platform = app.world_mut().spawn(Transform::from_xyz(1.0, 0.0, 0.0)).id();
        app.world_mut().spawn((Mesh3d(mesh), Transform::from_xyz(0.0, 0.0, 0.5).with_scale(Vec3::new(3.0, 3.0, 0.2)), ChildOf(platform)));
        app.update();
        let ghosts = |app: &mut App| {
            app.world_mut().query_filtered::<&Transform, With<GhostMesh>>().iter(app.world()).copied().collect::<Vec<_>>()
        };
        let quarter = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        for x in [5.0, 6.0] {
            let there = GlobalTransform::from(Transform::from_xyz(x, 2.0, 0.0).with_rotation(quarter));
            app.world_mut().resource_mut::<Ghosts>().show(platform, there);
            app.update();
            let found = ghosts(&mut app);
            assert_eq!(found.len(), 1);
            assert!(found[0].translation.distance(Vec3::new(x, 2.0, 0.5)) < 1e-4, "{:?}", found[0]);
            assert!(found[0].scale.distance(Vec3::new(3.0, 3.0, 0.2)) < 1e-4 && found[0].rotation.angle_between(quarter) < 1e-3);
        }
        app.update();
        assert!(ghosts(&mut app).is_empty(), "nobody asks for it");
        // During Play there is none.
        app.world_mut().resource_mut::<EditorState>().playing = true;
        app.world_mut().resource_mut::<Ghosts>().show(platform, GlobalTransform::IDENTITY);
        app.update();
        assert!(ghosts(&mut app).is_empty());
    }
}
