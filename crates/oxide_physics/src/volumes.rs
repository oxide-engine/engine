//! The outlines of the sensors in the viewport (#121): a trigger has a shape and
//! nothing to see. The sensor of an object that can be seen (the zone in front of
//! a door, around a coin) shows only when the object is selected.

use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;
use oxide_protocol::icon_colors;
use oxide_remote::AssetPart;
use oxide_remote::editor::{EditorState, Volume, VolumeShape, VolumeSystems, Volumes};

use crate::components::{Collider, Sensor};

pub(crate) fn plugin(app: &mut App) {
    app.add_systems(PostUpdate, offer.before(VolumeSystems).after(TransformSystems::Propagate));
}

type Placed<'w> = (Entity, &'w Collider, &'w GlobalTransform, Option<&'w AssetPart>);

fn offer(
    editor: Option<Res<EditorState>>,
    volumes: Option<ResMut<Volumes>>,
    sensors: Query<Placed, With<Sensor>>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    meshes: Query<(), With<Mesh3d>>,
) {
    let (Some(editor), Some(mut volumes)) = (editor, volumes) else { return };
    if editor.viewing_game() || editor.show.game_view {
        return;
    }
    let mut seen: EntityHashMap<bool> = EntityHashMap::default();
    for (entity, collider, place, part) in &sensors {
        let shape = match *collider {
            Collider::Cuboid { size } => VolumeShape::Box { size },
            Collider::Sphere { radius } => VolumeShape::Sphere { radius },
            Collider::Capsule { radius, height } => VolumeShape::Capsule { radius, height },
            Collider::Cylinder { radius, height } => VolumeShape::Cylinder { radius, height },
            // As the mesh it comes from, which can be seen.
            Collider::ConvexFromMesh | Collider::TrimeshFromMesh => continue,
        };
        let selected = std::iter::once(entity).chain(parents.iter_ancestors(entity)).any(|entity| editor.selection.contains(&entity));
        if !selected
            && let Some(part) = part
            && *seen.entry(part.instance).or_insert_with(|| {
                std::iter::once(part.instance).chain(children.iter_descendants(part.instance)).any(|entity| meshes.contains(entity))
            })
        {
            continue;
        }
        volumes.offer(Volume { entity, shape, place: *place, color: icon_colors::ACTOR, selected });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(offer).initialize(&mut World::new());
    }

    #[test]
    fn a_trigger_always_shows_and_the_zone_of_a_door_with_the_door() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).init_resource::<EditorState>().init_resource::<Volumes>().add_systems(Update, offer);
        let world = app.world_mut();
        let trigger = world.spawn((Sensor, Collider::default(), Transform::default())).id();
        let door = world.spawn(Transform::default()).id();
        world.spawn((Mesh3d(Handle::default()), Transform::default(), ChildOf(door), AssetPart { instance: door }));
        let zone = world.spawn((Sensor, Collider::Sphere { radius: 2.0 }, Transform::default(), ChildOf(door), AssetPart { instance: door })).id();
        world.spawn((Collider::default(), Transform::default()));
        let shown = |app: &mut App| {
            app.update();
            let offered = std::mem::take(&mut *app.world_mut().resource_mut::<Volumes>());
            offered.offered().iter().map(|volume| (volume.entity, volume.selected)).collect::<Vec<_>>()
        };
        assert_eq!(shown(&mut app), [(trigger, false)]);
        app.world_mut().resource_mut::<EditorState>().selection = vec![door].into();
        let mut both = shown(&mut app);
        both.sort();
        let mut wanted = [(trigger, false), (zone, true)];
        wanted.sort();
        assert_eq!(both, wanted);
    }
}
