//! Cameras of the level rendered into textures, shared by everything that
//! shows one: projectors and screens of the stage, outputs.
//!
//! A capture is an internal camera ([`CaptureCamera`], `EditorOnly`, never
//! saved) that copies the transform and field of view of a camera of the
//! level every frame and renders into an image of the asked size. Users ask
//! for it every frame ([`CameraCaptures::request`]); a capture nobody asked
//! for in a frame goes away ([`maintain_captures`]). Two users of the same
//! camera at the same size share one render.

use std::collections::HashMap;

use bevy::camera::RenderTarget;
use bevy::diagnostic::FrameCount;
use bevy::prelude::*;
use bevy::render::render_resource::{TextureFormat, TextureUsages};
use oxide_remote::EditorOnly;

/// The internal camera that renders a camera of the level into a texture.
#[derive(Component)]
pub struct CaptureCamera {
    pub of: Entity,
}

struct Capture {
    image: Handle<Image>,
    camera: Entity,
    used: u32,
}

#[derive(Resource, Default)]
pub struct CameraCaptures {
    captures: HashMap<(Entity, UVec2), Capture>,
}

/// The cameras of the level a capture can copy (not the editor's, not
/// captures).
pub type LevelCameras<'w, 's> = Query<'w, 's, (Entity, Option<&'static Name>, &'static Camera, &'static Projection), (With<Camera3d>, Without<EditorOnly>)>;

/// The camera of the level with this name.
pub fn find_camera(cameras: &LevelCameras, name: &str) -> Option<Entity> {
    let name = name.trim();
    cameras.iter().find(|(_, n, ..)| n.is_some_and(|n| n.as_str() == name)).map(|(e, ..)| e)
}

/// The camera the level is seen through: the active one with the highest
/// order, else the first one.
pub fn main_camera(cameras: &LevelCameras) -> Option<Entity> {
    cameras
        .iter()
        .filter(|(_, _, camera, _)| camera.is_active)
        .max_by_key(|(entity, _, camera, _)| (camera.order, std::cmp::Reverse(*entity)))
        .or_else(|| cameras.iter().min_by_key(|(entity, ..)| *entity))
        .map(|(e, ..)| e)
}

impl CameraCaptures {
    /// The texture of `camera` rendered at `size` this frame.
    pub fn request(&mut self, commands: &mut Commands, images: &mut Assets<Image>, frame: &FrameCount, camera: Entity, projection: &Projection, label: &str, size: UVec2) -> Handle<Image> {
        let size = size.clamp(UVec2::splat(16), UVec2::splat(8192));
        let capture = self.captures.entry((camera, size)).or_insert_with(|| {
            let mut target = Image::new_target_texture(size.x, size.y, TextureFormat::Rgba8UnormSrgb, None);
            // Outputs read pictures back for Spout and recording.
            target.texture_descriptor.usage |= TextureUsages::COPY_SRC;
            let image = images.add(target);
            let entity = commands
                .spawn((
                    Name::new(format!("Capture of {label}")),
                    // Rendered in the frame it is spawned: the passes that
                    // sample the depth (height fog, Facet) need it bindable
                    // now, and single-sampled like the game's cameras.
                    Camera3d {
                        depth_texture_usages: (TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING).into(),
                        ..default()
                    },
                    Msaa::Off,
                    Camera { order: -20, ..default() },
                    RenderTarget::Image(image.clone().into()),
                    Transform::default(),
                    projection.clone(),
                    CaptureCamera { of: camera },
                    EditorOnly,
                ))
                .id();
            Capture { image, camera: entity, used: frame.0 }
        });
        capture.used = frame.0;
        capture.image.clone()
    }

    pub fn len(&self) -> usize {
        self.captures.len()
    }

    pub fn is_empty(&self) -> bool {
        self.captures.is_empty()
    }
}

/// `Update`, after every user: captures nobody asked for this frame go
/// away; the others follow their camera (transform and field of view; the
/// aspect follows the texture).
pub fn maintain_captures(
    mut commands: Commands,
    frame: Res<FrameCount>,
    mut captures: ResMut<CameraCaptures>,
    sources: Query<(&GlobalTransform, &Projection), (With<Camera3d>, Without<CaptureCamera>)>,
    mut cameras: Query<(&mut Transform, &mut Projection), With<CaptureCamera>>,
) {
    captures.captures.retain(|(of, _), capture| {
        let source = sources.get(*of).ok();
        if capture.used != frame.0 || source.is_none() {
            commands.entity(capture.camera).try_despawn();
            return false;
        }
        if let (Some((global, projection)), Ok((mut transform, mut own))) = (source, cameras.get_mut(capture.camera)) {
            let wanted = global.compute_transform();
            if *transform != wanted {
                *transform = wanted;
            }
            if let (Projection::Perspective(theirs), Projection::Perspective(mine)) = (projection, own.as_mut())
                && mine.fov != theirs.fov
            {
                mine.fov = theirs.fov;
            }
        }
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_systems_have_valid_access() {
        let mut world = World::new();
        IntoSystem::into_system(maintain_captures).initialize(&mut world);
    }

    #[test]
    fn unused_captures_go_away() {
        let mut app = App::new();
        app.init_resource::<CameraCaptures>().init_resource::<FrameCount>().init_resource::<Assets<Image>>().add_systems(Update, maintain_captures);
        let level_camera = app.world_mut().spawn((Camera3d::default(), Projection::default(), GlobalTransform::from_xyz(1.0, 2.0, 3.0))).id();
        let request = |app: &mut App| {
            let world = app.world_mut();
            world.resource_scope(|world, mut captures: Mut<CameraCaptures>| {
                world.resource_scope(|world, mut images: Mut<Assets<Image>>| {
                    let frame = *world.resource::<FrameCount>();
                    let mut queue = bevy::ecs::world::CommandQueue::default();
                    let mut commands = Commands::new(&mut queue, world);
                    let a = captures.request(&mut commands, &mut images, &frame, level_camera, &Projection::default(), "Main", UVec2::new(320, 180));
                    let b = captures.request(&mut commands, &mut images, &frame, level_camera, &Projection::default(), "Main", UVec2::new(320, 180));
                    assert_eq!(a, b);
                    queue.apply(world);
                });
            });
        };
        request(&mut app);
        app.update();
        assert_eq!(app.world().resource::<CameraCaptures>().len(), 1);
        let mut query = app.world_mut().query_filtered::<&Transform, With<CaptureCamera>>();
        assert_eq!(query.single(app.world()).unwrap().translation, Vec3::new(1.0, 2.0, 3.0));
        app.world_mut().resource_mut::<FrameCount>().0 += 1;
        app.update();
        assert!(app.world().resource::<CameraCaptures>().is_empty());
    }
}
