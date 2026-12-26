//! The outlines of the fog volumes and of the reflection probes in the viewport
//! (#121). Both are a cube of one metre, as large as the scale of the entity.

use bevy::light::FogVolume;
use bevy::prelude::*;
use oxide_protocol::icon_colors;
use oxide_remote::editor::{EditorState, Volume, VolumeShape, VolumeSystems, Volumes};
use oxide_render::probes::ReflectionProbe;

pub fn plugin(app: &mut App) {
    app.add_systems(PostUpdate, offer.before(VolumeSystems).after(TransformSystems::Propagate));
}

type Boxes<'w> = (Entity, &'w GlobalTransform, Has<FogVolume>);

fn offer(editor: Option<Res<EditorState>>, volumes: Option<ResMut<Volumes>>, boxes: Query<Boxes, Or<(With<FogVolume>, With<ReflectionProbe>)>>) {
    let (Some(editor), Some(mut volumes)) = (editor, volumes) else { return };
    for (entity, place, fog) in &boxes {
        volumes.offer(Volume {
            entity,
            shape: VolumeShape::Box { size: Vec3::ONE },
            place: *place,
            color: if fog { icon_colors::FOG } else { icon_colors::REFLECTION_PROBE },
            selected: editor.selection.contains(&entity),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(offer).initialize(&mut World::new());
    }
}
