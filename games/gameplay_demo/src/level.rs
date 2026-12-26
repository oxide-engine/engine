//! The level: arena, character, coins, enemies, obstacles, light and camera.
//!
//! The shapes use `Shape` and `BaseColor` from `oxide_runtime`: they are data, so
//! the editor shows and edits them, and a saved scene recreates them.
//! Every entity has a unique `Name`: it is the identity with which hot-restart finds it again.
//!
//! Floor, walls, pillars, step and ramp are static colliders (and the hunter's
//! navmesh is born from them); crates and ball are dynamic bodies
//! that the character pushes. The entities that matter for a match have
//! `Saveable`: they end up in the saves.

use bevy::prelude::*;
use oxide_runtime::physics::{Collider, Mass, PhysicsMaterial, RigidBody};
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::axes::{FORWARD, RIGHT, UP};
use oxide_runtime::folders::EditorFolder;
use oxide_runtime::{BaseColor, Shape};

use crate::game::{ARENA_HALF, Coin, Enemy, GameSet, Obstacle, PLAYER_SPAWN, Hero, Pushable, Spinner, player_bundle};
use crate::hunter::{Hunter, hunter_bundle};

pub fn plugin(app: &mut App) {
    app.insert_resource(ClearColor(Color::srgb(0.08, 0.09, 0.12)))
        .insert_resource(GlobalAmbientLight { brightness: 300.0, ..default() })
        // Everybody who plays gets a hero of their own.
        .insert_resource(PlayerSpawner::new(|commands, at| spawn_hero(commands, at)))
        .add_systems(Startup, spawn_level)
        .add_systems(OnEnter(GameState::MainMenu), hero_of_the_menu)
        .add_systems(Update, follow_player.in_set(GameSet::Present));
}

/// The camera follows the player from a fixed distance, with a bit of inertia.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct FollowCamera {
    /// Position relative to the player.
    pub offset: Vec3,
    /// How quickly it reaches the wanted position (1/s).
    pub stiffness: f32,
}

impl Default for FollowCamera {
    fn default() -> Self {
        Self { offset: Vec3::new(-9.0, 0.0, 11.0), stiffness: 5.0 }
    }
}

/// On the ground (X, Y): the first ones are in front.
const COINS: [Vec2; 8] = [
    Vec2::new(7.0, -7.0),
    Vec2::new(8.0, 0.0),
    Vec2::new(7.0, 7.0),
    Vec2::new(0.0, -8.0),
    Vec2::new(0.0, 8.0),
    Vec2::new(-7.0, -7.0),
    Vec2::new(-8.0, 0.0),
    Vec2::new(-7.0, 7.0),
];

const PILLARS: [Vec2; 4] = [
    Vec2::new(4.0, -4.0),
    Vec2::new(4.0, 4.0),
    Vec2::new(-4.0, -4.0),
    Vec2::new(-4.0, 4.0),
];

/// Crates to push: name, position, side, mass.
const CRATES: [(&str, Vec3, f32, f32); 3] = [
    ("Crate 1", Vec3::new(-2.0, 2.0, 0.45), 0.9, 15.0),
    ("Crate 2", Vec3::new(-1.5, -2.5, 0.45), 0.9, 15.0),
    ("Crate 3", Vec3::new(2.5, -1.5, 0.6), 1.2, 40.0),
];

fn spawn_level(mut commands: Commands) {
    let size = 2.0 * ARENA_HALF;
    commands.spawn((
        Name::new("Floor"),
        Shape::Plane { size: Vec2::splat(size) },
        BaseColor(Color::srgb(0.22, 0.25, 0.3)),
        Transform::default(),
    ));
    // The plane has no thickness: its collider is a slab below the surface.
    commands.spawn((
        Name::new("Floor Collider"),
        RigidBody::Static,
        Collider::Cuboid { size: Vec3::new(size + 2.0, size + 2.0, 0.2) },
        Transform::from_xyz(0.0, 0.0, -0.1),
    ));
    // Arena edges: real colliders for the character and the crates; the enemies
    // stay inside with `clamp_to_arena`.
    for (index, (center, half)) in [
        (Vec2::new(ARENA_HALF + 0.25, 0.0), Vec2::new(0.25, ARENA_HALF + 0.5)),
        (Vec2::new(-ARENA_HALF - 0.25, 0.0), Vec2::new(0.25, ARENA_HALF + 0.5)),
        (Vec2::new(0.0, -ARENA_HALF - 0.25), Vec2::new(ARENA_HALF, 0.25)),
        (Vec2::new(0.0, ARENA_HALF + 0.25), Vec2::new(ARENA_HALF, 0.25)),
    ]
    .into_iter()
    .enumerate()
    {
        commands.spawn((
            Name::new(format!("Wall {}", index + 1)),
            Shape::Cuboid { size: Vec3::new(half.x * 2.0, half.y * 2.0, 0.6) },
            BaseColor(Color::srgb(0.35, 0.38, 0.45)),
            Transform::from_xyz(center.x, center.y, 0.3),
            RigidBody::Static,
            Collider::Cuboid { size: Vec3::new(half.x * 2.0, half.y * 2.0, 0.6) },
        ));
    }
    for (index, at) in PILLARS.into_iter().enumerate() {
        commands.spawn((
            Name::new(format!("Pillar {}", index + 1)),
            Obstacle { half_extents: Vec2::splat(0.75) },
            Shape::Cuboid { size: Vec3::new(1.5, 1.5, 2.0) },
            BaseColor(Color::srgb(0.45, 0.42, 0.5)),
            Transform::from_xyz(at.x, at.y, 1.0),
            RigidBody::Static,
            Collider::Cuboid { size: Vec3::new(1.5, 1.5, 2.0) },
        ));
    }

    // A step one walks up and a 15° ramp that rises towards +Y.
    commands.spawn((
        Name::new("Step"),
        Shape::Cuboid { size: Vec3::new(2.0, 2.0, 0.25) },
        BaseColor(Color::srgb(0.4, 0.45, 0.35)),
        Transform::from_xyz(-3.5, -6.5, 0.125),
        RigidBody::Static,
        Collider::Cuboid { size: Vec3::new(2.0, 2.0, 0.25) },
    ));
    let ramp = Vec3::new(2.0, 3.0, 0.2);
    let angle = 15f32.to_radians();
    commands.spawn((
        Name::new("Ramp"),
        Shape::Cuboid { size: ramp },
        BaseColor(Color::srgb(0.4, 0.45, 0.35)),
        Transform::from_xyz(3.5, 6.5, 0.5 * ramp.y * angle.sin() - 0.1).with_rotation(Quat::from_rotation_x(angle)),
        RigidBody::Static,
        Collider::Cuboid { size: ramp },
    ));

    for (name, at, side, mass) in CRATES {
        commands.spawn((
            Name::new(name),
            Shape::Cuboid { size: Vec3::splat(side) },
            BaseColor(Color::srgb(0.62, 0.45, 0.25)),
            Transform::from_translation(at),
            RigidBody::Dynamic,
            Collider::Cuboid { size: Vec3::splat(side) },
            Mass(mass),
            PhysicsMaterial { friction: 0.6, restitution: 0.0 },
            Pushable { home: at },
            Saveable::default(),
        ));
    }
    let ball = Vec3::new(1.5, 2.5, 0.4);
    commands.spawn((
        Name::new("Ball"),
        Shape::Sphere { radius: 0.4 },
        BaseColor(Color::srgb(0.3, 0.8, 0.45)),
        Transform::from_translation(ball),
        RigidBody::Dynamic,
        Collider::Sphere { radius: 0.4 },
        Mass(4.0),
        PhysicsMaterial { friction: 0.4, restitution: 0.4 },
        Pushable { home: ball },
        Saveable::default(),
    ));

    commands.spawn((Name::new("Player Start"), PlayerStart::default(), Transform::from_translation(PLAYER_SPAWN)));
    let spawn = PLAYER_SPAWN;

    for (index, at) in COINS.into_iter().enumerate() {
        commands.spawn((
            Name::new(format!("Coin {}", index + 1)),
            Coin::default(),
            Spinner::default(),
            Shape::Cuboid { size: Vec3::new(0.15, 0.6, 0.6) },
            BaseColor(Color::srgb(1.0, 0.8, 0.15)),
            Transform::from_xyz(at.x, at.y, 0.6),
            Visibility::Inherited,
            Saveable::default(),
            // One folder in the Outliner for the eight of them.
            EditorFolder { path: "Coins".into() },
        ));
    }

    // Farther from the starting point than their sight: the match does not
    // end before the player moves.
    for (index, (home, axis)) in [(Vec3::new(5.5, 0.0, 0.55), RIGHT), (Vec3::new(-2.0, 5.5, 0.55), FORWARD)]
        .into_iter()
        .enumerate()
    {
        commands.spawn((
            Name::new(format!("Enemy {}", index + 1)),
            Enemy { home, patrol_axis: axis, patrol_extent: 3.0, ..default() },
            crate::game::guard_script(),
            Shape::Sphere { radius: 0.55 },
            BaseColor(Color::srgb(0.9, 0.2, 0.25)),
            Transform::from_translation(home),
            Saveable::default(),
        ));
    }

    // The shrine: nearby the prompt appears, `interact` (E) gives back a life.
    commands.spawn((
        Name::new("Shrine"),
        crate::combat::Shrine::default(),
        Shape::Cylinder { radius: 0.45, height: 0.6 },
        BaseColor(Color::srgb(0.3, 0.85, 0.75)),
        Transform::from_xyz(-4.0, 0.0, 0.3),
        Saveable::default(),
    ));

    // The hunter: navmesh and behavior tree. It goes around the corners.
    let corners = [Vec3::new(-8.0, -8.0, 0.0), Vec3::new(8.0, -8.0, 0.0), Vec3::new(8.0, 8.0, 0.0), Vec3::new(-8.0, 8.0, 0.0)];
    commands.spawn((
        Name::new("Hunter"),
        Shape::Sphere { radius: 0.45 },
        BaseColor(Color::srgb(0.65, 0.3, 0.95)),
        hunter_bundle(Hunter { home: Vec3::new(-8.5, -8.5, 0.45), waypoints: corners.to_vec(), sight: 6.0, ..default() }),
    ));

    commands.spawn((
        Name::new("Sun"),
        DirectionalLight { shadow_maps_enabled: true, illuminance: 8000.0, ..default() },
        Transform::from_xyz(-6.0, 4.0, 10.0).looking_at(Vec3::ZERO, UP),
    ));
    let follow = FollowCamera::default();
    commands.spawn((
        Name::new("Camera"),
        Camera3d::default(),
        Transform::from_translation(spawn + follow.offset).looking_at(spawn, UP),
        follow,
    ));
}

/// The animated mannequin (see `anim.rs`) inside the controller's capsule.
fn spawn_hero(commands: &mut Commands, at: Transform) -> Entity {
    commands
        .spawn((Visibility::default(), player_bundle(Hero::default()), crate::anim::player_animation()))
        .insert(at)
        .with_children(|hero| {
            hero.spawn(crate::anim::player_model());
        })
        .id()
}

/// Behind the menu stands a hero that nobody plays: the match takes it away.
fn hero_of_the_menu(mut commands: Commands) {
    let hero = spawn_hero(&mut commands, Transform::from_translation(PLAYER_SPAWN));
    commands.entity(hero).insert(MatchScoped).remove::<PlayerPawn>();
}

fn follow_player(
    time: Res<Time<Real>>,
    pawns: LocalPawns,
    heroes: Query<(Entity, &Transform), (With<Hero>, Without<FollowCamera>)>,
    mut cameras: Query<(&FollowCamera, &mut Transform)>,
) {
    let Some((_, player)) = heroes.iter().find(|(hero, _)| pawns.may_follow(*hero)) else {
        return;
    };
    // Real time: the camera stays responsive while the simulation is paused.
    let dt = time.delta_secs();
    for (follow, mut transform) in &mut cameras {
        let wanted = player.translation + follow.offset;
        // Exponential damping: independent of the frame rate.
        let t = 1.0 - (-follow.stiffness.max(0.0) * dt).exp();
        transform.translation = transform.translation.lerp(wanted, t);
        // The player moves in the fixed step and is not interpolated: looking
        // straight at it would turn the camera in jumps, at the rate of the
        // step. The camera looks at the point it is following instead, so its
        // rotation never changes and only the damped position moves.
        let focus = transform.translation - follow.offset;
        transform.look_at(focus, UP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_player_initializes() {
        IntoSystem::into_system(follow_player).initialize(&mut World::new());
    }

    #[test]
    fn the_camera_does_not_turn_when_the_player_moves_in_steps() {
        let mut app = App::new();
        app.init_resource::<Time<Real>>().add_systems(Update, follow_player);
        let follow = FollowCamera::default();
        let player = app.world_mut().spawn((crate::game::Hero::default(), Transform::default())).id();
        let camera = app
            .world_mut()
            .spawn((Transform::from_translation(follow.offset).looking_at(Vec3::ZERO, UP), follow))
            .id();
        let start = app.world().get::<Transform>(camera).unwrap().rotation;
        for frame in 0..40 {
            // The player advances only on some frames, as with a fixed step.
            if frame % 3 == 0 {
                app.world_mut().get_mut::<Transform>(player).unwrap().translation.x += 0.1;
            }
            app.world_mut().resource_mut::<Time<Real>>().advance_by(std::time::Duration::from_millis(8));
            app.update();
            let rotation = app.world().get::<Transform>(camera).unwrap().rotation;
            // Directions, not `angle_between`: its `acos` is noisy near zero.
            let turned = (rotation * Vec3::NEG_Z).distance(start * Vec3::NEG_Z);
            assert!(turned < 1e-4, "frame {frame}: the camera turned by {turned}");
        }
        let moved = app.world().get::<Transform>(camera).unwrap().translation.x - FollowCamera::default().offset.x;
        assert!(moved > 0.3, "the camera follows the player, moved {moved}");
    }
}
