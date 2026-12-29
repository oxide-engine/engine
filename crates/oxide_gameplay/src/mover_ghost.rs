//! Where a [`Mover`] gets to, while the level is edited (#116): with it selected,
//! a ghost of the object stands at the far end of its way, turned as it will be,
//! and a handle there drags the end (the `offset`) over the ground, or up and
//! down with Shift.
//!
//! `templates/showcase` has the same for a component of the game's own
//! (`src/patrol.rs`).

use bevy::prelude::*;
use oxide_protocol::icon_colors;
use oxide_remote::AssetPart;
use oxide_remote::editor::component_handles::component_edit;
use oxide_remote::editor::{EditorState, Ghosts, Handle, HandleId, HandleSystems, Handles, Motion};

use crate::mechanisms::{Mover, moved};

/// Closer than this (m) the two ends are the same place.
const SAME_PLACE: f32 = 0.05;

/// The component as it was when the drag of its end began.
#[derive(Resource, Default)]
struct Grabbed(Option<(Entity, Mover)>);

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<Grabbed>()
        .add_systems(Update, (offer.in_set(HandleSystems::Offer), apply.in_set(HandleSystems::Apply)));
}

type Placed<'w> = (Entity, &'w Mover, &'w Transform, Option<&'w ChildOf>, Option<&'w AssetPart>);

fn offer(editor: Option<Res<EditorState>>, ghosts: Option<ResMut<Ghosts>>, handles: Option<ResMut<Handles>>, movers: Query<Placed>, places: Query<&GlobalTransform>) {
    let (Some(editor), Some(mut ghosts), Some(mut handles)) = (editor, ghosts, handles) else { return };
    for (entity, mover, transform, parent, part) in &movers {
        if !editor.is_edited_or_part(entity, part) {
            continue;
        }
        let parent = parent.and_then(|parent| places.get(parent.parent()).ok()).copied().unwrap_or_default();
        let end = parent.mul_transform(moved(transform, mover.offset, mover.turn_degrees, 1.0));
        if mover.offset.length() < SAME_PLACE && mover.turn_degrees == 0.0 {
            continue;
        }
        ghosts.show_way(entity, end);
        // On top of the object it would hide the handles that move it.
        if mover.offset.length() >= SAME_PLACE {
            let color = icon_colors::ACTOR;
            handles.offer(Handle {
                id: HandleId { entity, index: 0 },
                position: end.translation(),
                motion: Motion::Free,
                color: Color::srgb_u8((color >> 16) as u8, (color >> 8) as u8, color as u8),
                selectable: false,
                label: Some(format!("{:.1} m", mover.offset.length())),
            });
        }
    }
}

fn apply(
    editor: Option<ResMut<EditorState>>,
    handles: Option<Res<Handles>>,
    registry: Res<AppTypeRegistry>,
    mut grabbed: ResMut<Grabbed>,
    mut movers: Query<(&mut Mover, &Transform, Option<&ChildOf>)>,
    places: Query<&GlobalTransform>,
) {
    let (Some(mut editor), Some(handles)) = (editor, handles) else { return };
    if let Some(drag) = handles.drag()
        && let Ok((mut mover, transform, parent)) = movers.get_mut(drag.id.entity)
    {
        if drag.started {
            grabbed.0 = Some((drag.id.entity, mover.clone()));
        }
        let local = parent.and_then(|parent| places.get(parent.parent()).ok()).map_or(drag.position, |parent| parent.affine().inverse().transform_point3(drag.position));
        let offset = transform.rotation.inverse() * (local - transform.translation);
        if mover.offset != offset {
            mover.offset = offset;
        }
    }
    if let Some(finished) = handles.finished()
        && let Some((entity, before)) = grabbed.0.take_if(|(entity, _)| *entity == finished.drag.id.entity)
        && let Ok((mut mover, ..)) = movers.get_mut(entity)
    {
        if finished.cancelled {
            *mover = before;
        } else {
            editor.component_edits.extend(component_edit(&registry, entity, "Move the End of the Way", &before, &mover));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(offer).initialize(&mut World::new());
        IntoSystem::into_system(apply).initialize(&mut World::new());
    }

    /// The ghost and the handle are at the end of the way, and a drag of the
    /// handle writes the offset in the axes of the object, whatever it hangs from.
    #[test]
    fn the_end_of_the_way_is_shown_and_can_be_dragged() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin)).register_type::<Mover>();
        app.init_resource::<EditorState>().init_resource::<Ghosts>().init_resource::<Handles>().init_resource::<Grabbed>();
        app.add_systems(Update, (offer, apply).chain());
        let quarter = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let group = app.world_mut().spawn(Transform::from_xyz(10.0, 0.0, 0.0)).id();
        let platform = app
            .world_mut()
            .spawn((Mover { offset: Vec3::X * 4.0, ..default() }, Transform::from_xyz(0.0, 1.0, 0.0).with_rotation(quarter), ChildOf(group)))
            .id();
        app.update();
        assert!(app.world().resource::<Ghosts>().asked().is_empty(), "not selected");
        app.world_mut().resource_mut::<EditorState>().selection = vec![platform].into();
        app.update();
        let end = Vec3::new(10.0, 5.0, 0.0);
        let ghost = app.world().resource::<Ghosts>().asked()[0];
        let at = ghost.place;
        assert!(ghost.entity == platform && at.translation().distance(end) < 1e-4, "{at:?}");
        let handle = app.world().resource::<Handles>().offered()[0].clone();
        assert!(handle.position.distance(end) < 1e-4);
        app.insert_resource(Handles::dragging(handle.id, end, Vec3::new(10.0, 8.0, 2.0), false));
        app.update();
        let offset = app.world().get::<Mover>(platform).unwrap().offset;
        assert!(offset.distance(Vec3::new(7.0, 0.0, 2.0)) < 1e-4, "{offset}");
        app.world_mut().resource_mut::<Handles>().finish(false);
        app.update();
        let edits = &app.world().resource::<EditorState>().component_edits;
        assert_eq!((edits.len(), edits[0].entity), (1, platform.to_bits()));
        // During Play nothing is shown.
        app.world_mut().resource_mut::<Ghosts>().clear();
        app.world_mut().resource_mut::<EditorState>().playing = true;
        app.update();
        assert!(app.world().resource::<Ghosts>().asked().is_empty());
    }
}
