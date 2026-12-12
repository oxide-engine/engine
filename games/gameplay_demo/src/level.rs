//! Il livello: arena, personaggio, monete, nemici, ostacoli, luce e camera.
//!
//! Le forme usano `Shape` e `BaseColor` di `oxide_runtime`: sono dati, quindi
//! l'editor le mostra e le modifica, e una scena salvata le ricrea.
//! Ogni entità ha un `Name` unico: è l'identità con cui l'hot-restart la ritrova.
//!
//! Pavimento, muri, pilastri, gradino e rampa sono collider statici (e da
//! questi nasce la navmesh del cacciatore); casse e palla sono corpi dinamici
//! che il personaggio spinge. Le entità che contano per una partita hanno
//! `Saveable`: finiscono nei salvataggi.

use bevy::prelude::*;
use oxide_runtime::physics::{Collider, Mass, PhysicsMaterial, RigidBody};
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::axes::{FORWARD, RIGHT, UP};
use oxide_runtime::{BaseColor, Shape};

use crate::game::{ARENA_HALF, Coin, Enemy, GameSet, Obstacle, PLAYER_SPAWN, Player, Pushable, Spinner, player_bundle};
use crate::hunter::{Hunter, hunter_bundle};

pub fn plugin(app: &mut App) {
    app.insert_resource(ClearColor(Color::srgb(0.08, 0.09, 0.12)))
        .insert_resource(GlobalAmbientLight { brightness: 300.0, ..default() })
        .add_systems(Startup, spawn_level)
        .add_systems(Update, follow_player.in_set(GameSet::Present));
}

/// La camera segue il giocatore da una distanza fissa, con un po' di inerzia.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct FollowCamera {
    /// Posizione rispetto al giocatore.
    pub offset: Vec3,
    /// Quanto in fretta raggiunge la posizione voluta (1/s).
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

/// Casse da spingere: nome, posizione, lato, massa.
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
    // Il piano non ha spessore: il suo collider è una lastra sotto la superficie.
    commands.spawn((
        Name::new("Floor Collider"),
        RigidBody::Static,
        Collider::Cuboid { size: Vec3::new(size + 2.0, size + 2.0, 0.2) },
        Transform::from_xyz(0.0, 0.0, -0.1),
    ));
    // Bordi dell'arena: collider veri per il personaggio e le casse; i nemici
    // restano dentro con `clamp_to_arena`.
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
    let player = Player::default();
    // Il manichino animato (vedi `anim.rs`) dentro la capsula del controller.
    // Il nome "Player" lo dà già `player_bundle`: due `Name` nello stesso
    // bundle fanno andare Bevy in panic.
    commands
        .spawn((Visibility::default(), player_bundle(player), crate::anim::player_animation()))
        .with_children(|player| {
            player.spawn(crate::anim::player_model());
        });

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
        ));
    }

    // Lontani dal punto di partenza più della loro vista: la partita non
    // finisce prima che il giocatore si muova.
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

    // Il santuario: vicino compare il prompt, `interact` (E) ridà una vita.
    commands.spawn((
        Name::new("Shrine"),
        crate::combat::Shrine::default(),
        Shape::Cylinder { radius: 0.45, height: 0.6 },
        BaseColor(Color::srgb(0.3, 0.85, 0.75)),
        Transform::from_xyz(-4.0, 0.0, 0.3),
        Saveable::default(),
    ));

    // Il cacciatore: navmesh e behavior tree. Fa il giro degli angoli.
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

fn follow_player(
    time: Res<Time<Real>>,
    player: Query<&Transform, (With<Player>, Without<FollowCamera>)>,
    mut cameras: Query<(&FollowCamera, &mut Transform)>,
) {
    let Ok(player) = player.single() else {
        return;
    };
    // Tempo reale: la camera resta reattiva anche con la simulazione in pausa.
    let dt = time.delta_secs();
    for (follow, mut transform) in &mut cameras {
        let wanted = player.translation + follow.offset;
        // Smorzamento esponenziale: indipendente dal frame rate.
        let t = 1.0 - (-follow.stiffness.max(0.0) * dt).exp();
        transform.translation = transform.translation.lerp(wanted, t);
        transform.look_at(player.translation, UP);
    }
}
