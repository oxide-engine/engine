//! Look Through: the viewport shows what a camera of the level sees, while the
//! level is being edited (the usual Pilot, one way: the camera is not moved).
//!
//! The editor camera goes where the other one is, every frame, with its field
//! of view and its roll. Asked again it goes back where it was; moving the view
//! (or framing something) stays where the view is.

use super::camera::EditorCamera;
use super::{EditorOnly, EditorState};
use bevy::prelude::*;
use oxide_protocol::editing::LookThrough;

/// The editor camera copies the camera it looks through here, in `PostUpdate`:
/// whoever places a camera in the same schedule goes before it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct LookThroughSystems;

/// The camera looked through and what the editor camera was like before.
#[derive(Clone, Copy, Debug)]
pub struct Looking {
    camera: Entity,
    before: Transform,
    fov: Option<f32>,
    /// What was written last: something else means the view has been moved.
    written: Option<Transform>,
}

impl Looking {
    pub fn camera(&self) -> Entity {
        self.camera
    }

    /// Where the editor camera goes back to.
    pub fn before(&self) -> Transform {
        self.before
    }
}

pub(super) fn plugin(app: &mut App) {
    app.configure_sets(PostUpdate, LookThroughSystems.before(TransformSystems::Propagate))
        .add_systems(PostUpdate, follow.in_set(LookThroughSystems));
}

fn fov(projection: &Projection) -> Option<f32> {
    match projection {
        Projection::Perspective(perspective) => Some(perspective.fov),
        _ => None,
    }
}

fn set_fov(projection: &mut Mut<Projection>, wanted: Option<f32>) {
    if let Some(wanted) = wanted
        && fov(projection).is_some_and(|now| now != wanted)
        && let Projection::Perspective(perspective) = projection.as_mut()
    {
        perspective.fov = wanted;
    }
}

type Seen<'w, 's> = Query<'w, 's, Option<&'static Projection>, (With<Camera>, Without<EditorCamera>, Without<EditorOnly>)>;

fn follow(
    mut state: ResMut<EditorState>,
    seen: Seen,
    mut places: ParamSet<(TransformHelper, Query<(&mut Transform, &mut EditorCamera, &mut Projection)>)>,
) {
    let Some(mut looking) = state.look_through else { return };
    let place = seen.get(looking.camera).ok().and_then(|projection| {
        let place = places.p0().compute_global_transform(looking.camera).ok()?;
        Some((place.translation(), place.rotation(), projection.and_then(fov)))
    });
    let mut editor = places.p1();
    let Ok((mut transform, mut camera, mut projection)) = editor.single_mut() else { return };
    let moved = looking.written.is_some_and(|written| written != *transform);
    let place = place.filter(|_| !moved && !state.playing);
    let Some((translation, rotation, camera_fov)) = place else {
        // From the view it was, straight again, or back if the level has started.
        let stay = if state.playing { looking.before } else { *transform };
        camera.look_from(&mut transform, stay);
        set_fov(&mut projection, looking.fov);
        state.look_through = None;
        return;
    };
    let mut wanted = *transform;
    camera.look_from(&mut wanted, Transform::from_translation(translation).with_rotation(rotation));
    // The editor camera has no roll of its own: this one is borrowed.
    wanted.rotation = rotation;
    if *transform != wanted {
        *transform = wanted;
    }
    set_fov(&mut projection, camera_fov);
    looking.written = Some(wanted);
    state.look_through = Some(looking);
}

/// `oxide.view.look_through`.
pub(super) fn set(
    In(params): In<Option<serde_json::Value>>,
    state: Option<ResMut<EditorState>>,
    seen: Seen,
    mut editor: Query<(&mut Transform, &mut EditorCamera, &mut Projection)>,
) -> bevy::remote::BrpResult {
    let request: LookThrough = crate::parse_params(params)?;
    let mut state = super::editor_state(state)?;
    let (mut transform, mut camera, mut projection) = editor.single_mut().map_err(|_| crate::internal_error("editor tools are not active"))?;
    match request.entity {
        Some(bits) => {
            if state.playing {
                return Err(crate::invalid_params("not available while playing"));
            }
            let entity = Entity::try_from_bits(bits)
                .filter(|entity| seen.contains(*entity))
                .ok_or_else(|| crate::invalid_params(format!("entity {bits} is not a camera")))?;
            // From one camera to another, back is still where the editor camera was.
            let (before, fov) = state.look_through.map_or((*transform, fov(&projection)), |looking| (looking.before, looking.fov));
            state.look_through = Some(Looking { camera: entity, before, fov, written: None });
        }
        None => {
            if let Some(looking) = state.look_through.take() {
                camera.look_from(&mut transform, looking.before);
                set_fov(&mut projection, looking.fov);
            }
        }
    }
    super::to_json(LookThrough { entity: state.look_through.map(|looking| looking.camera.to_bits()) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_axes::{look, look_direction};

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(follow).initialize(&mut world);
        IntoSystem::into_system(set).initialize(&mut world);
    }

    fn app() -> (App, Entity, Entity) {
        let mut app = App::new();
        app.init_resource::<EditorState>().add_plugins(plugin);
        let editor = app
            .world_mut()
            .spawn((EditorOnly, EditorCamera::still(), Projection::Perspective(PerspectiveProjection { fov: 1.0, ..default() }), Transform::from_xyz(-5.0, 0.0, 2.0).with_rotation(look(Vec3::X))))
            .id();
        let shot = app
            .world_mut()
            .spawn((Camera::default(), Projection::Perspective(PerspectiveProjection { fov: 0.5, ..default() }), Transform::from_xyz(0.0, 0.0, 9.0).with_rotation(look(Vec3::Y) * Quat::from_rotation_z(0.3))))
            .id();
        (app, editor, shot)
    }

    fn ask(app: &mut App, entity: Option<Entity>) {
        let params = serde_json::to_value(LookThrough { entity: entity.map(Entity::to_bits) }).unwrap();
        app.world_mut().run_system_cached_with(set, Some(params)).unwrap().unwrap();
    }

    #[test]
    fn the_view_follows_the_camera_and_goes_back() {
        let (mut app, editor, shot) = app();
        let before = *app.world().get::<Transform>(editor).unwrap();
        ask(&mut app, Some(shot));
        app.update();
        app.world_mut().get_mut::<Transform>(shot).unwrap().translation.x = 3.0;
        app.update();
        let (view, camera) = (*app.world().get::<Transform>(editor).unwrap(), *app.world().get::<Transform>(shot).unwrap());
        assert!(view.translation == camera.translation && view.rotation.angle_between(camera.rotation) < 1e-3, "roll included");
        assert_eq!(fov(app.world().get::<Projection>(editor).unwrap()), Some(0.5));
        ask(&mut app, None);
        app.update();
        let now = *app.world().get::<Transform>(editor).unwrap();
        assert!(now.translation == before.translation && now.rotation.angle_between(before.rotation) < 1e-3);
        assert_eq!(fov(app.world().get::<Projection>(editor).unwrap()), Some(1.0));
    }

    #[test]
    fn moving_the_view_leaves_the_camera_and_stays_there() {
        let (mut app, editor, shot) = app();
        ask(&mut app, Some(shot));
        app.update();
        app.world_mut().get_mut::<Transform>(editor).unwrap().translation.z = 12.0;
        app.update();
        app.update();
        assert!(app.world().resource::<EditorState>().look_through.is_none());
        let place = app.world().get::<Transform>(editor).unwrap();
        assert_eq!(place.translation.z, 12.0);
        assert!(look_direction(place.rotation).distance(Vec3::Y) < 1e-3 && place.rotation.angle_between(look(Vec3::Y)) < 1e-3, "straight again");
        assert_eq!(app.world().get::<Transform>(shot).unwrap().translation.z, 9.0, "the camera was not moved");
    }

    #[test]
    fn a_deleted_camera_leaves_the_view_where_it_is() {
        let (mut app, editor, shot) = app();
        ask(&mut app, Some(shot));
        app.update();
        app.world_mut().despawn(shot);
        app.update();
        assert!(app.world().resource::<EditorState>().look_through.is_none());
        assert_eq!(app.world().get::<Transform>(editor).unwrap().translation.z, 9.0);
    }
}
