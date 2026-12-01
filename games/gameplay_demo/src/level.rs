//! Il livello: arena, personaggio, monete, nemici, ostacoli, luce e camera.
//!
//! Le forme usano `Shape` e `BaseColor` di `oxide_runtime`: sono dati, quindi
//! l'editor le mostra e le modifica, e una scena salvata le ricrea.
//! Ogni entità ha un `Name` unico: è l'identità con cui l'hot-restart la ritrova.

use bevy::prelude::*;
use oxide_runtime::{BaseColor, Shape};

use crate::game::{ARENA_HALF, Coin, Enemy, GameSet, Obstacle, Player, Spinner};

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
        Self { offset: Vec3::new(0.0, 11.0, 9.0), stiffness: 5.0 }
    }
}

const COINS: [Vec2; 8] = [
    Vec2::new(-7.0, -7.0),
    Vec2::new(0.0, -8.0),
    Vec2::new(7.0, -7.0),
    Vec2::new(-8.0, 0.0),
    Vec2::new(8.0, 0.0),
    Vec2::new(-7.0, 7.0),
    Vec2::new(0.0, 8.0),
    Vec2::new(7.0, 7.0),
];

const PILLARS: [Vec2; 4] = [
    Vec2::new(-4.0, -4.0),
    Vec2::new(4.0, -4.0),
    Vec2::new(-4.0, 4.0),
    Vec2::new(4.0, 4.0),
];

fn spawn_level(mut commands: Commands) {
    let size = 2.0 * ARENA_HALF;
    commands.spawn((
        Name::new("Floor"),
        Shape::Plane { size: Vec2::splat(size) },
        BaseColor(Color::srgb(0.22, 0.25, 0.3)),
        Transform::default(),
    ));
    // Bordi dell'arena: solo scenografia, il limite vero è `clamp_to_arena`.
    for (index, (center, half)) in [
        (Vec2::new(0.0, -ARENA_HALF - 0.25), Vec2::new(ARENA_HALF + 0.5, 0.25)),
        (Vec2::new(0.0, ARENA_HALF + 0.25), Vec2::new(ARENA_HALF + 0.5, 0.25)),
        (Vec2::new(-ARENA_HALF - 0.25, 0.0), Vec2::new(0.25, ARENA_HALF)),
        (Vec2::new(ARENA_HALF + 0.25, 0.0), Vec2::new(0.25, ARENA_HALF)),
    ]
    .into_iter()
    .enumerate()
    {
        commands.spawn((
            Name::new(format!("Wall {}", index + 1)),
            Shape::Cuboid { size: Vec3::new(half.x * 2.0, 0.6, half.y * 2.0) },
            BaseColor(Color::srgb(0.35, 0.38, 0.45)),
            Transform::from_xyz(center.x, 0.3, center.y),
        ));
    }
    for (index, at) in PILLARS.into_iter().enumerate() {
        commands.spawn((
            Name::new(format!("Pillar {}", index + 1)),
            Obstacle { half_extents: Vec2::splat(0.75) },
            Shape::Cuboid { size: Vec3::new(1.5, 2.0, 1.5) },
            BaseColor(Color::srgb(0.45, 0.42, 0.5)),
            Transform::from_xyz(at.x, 1.0, at.y),
        ));
    }

    let player = Player::default();
    let spawn = player.spawn;
    commands.spawn((
        Name::new("Player"),
        Shape::Cuboid { size: Vec3::new(0.8, 1.0, 0.8) },
        BaseColor(Color::srgb(0.2, 0.6, 1.0)),
        Transform::from_translation(player.spawn),
        player,
    ));

    for (index, at) in COINS.into_iter().enumerate() {
        commands.spawn((
            Name::new(format!("Coin {}", index + 1)),
            Coin::default(),
            Spinner::default(),
            Shape::Cuboid { size: Vec3::new(0.6, 0.6, 0.15) },
            BaseColor(Color::srgb(1.0, 0.8, 0.15)),
            Transform::from_xyz(at.x, 0.6, at.y),
            Visibility::Inherited,
        ));
    }

    // Lontani dal punto di partenza più della loro vista: la partita non
    // finisce prima che il giocatore si muova.
    for (index, (home, axis)) in [(Vec3::new(0.0, 0.55, -5.5), Vec3::X), (Vec3::new(5.5, 0.55, 2.0), Vec3::Z)]
        .into_iter()
        .enumerate()
    {
        commands.spawn((
            Name::new(format!("Enemy {}", index + 1)),
            Enemy { home, patrol_axis: axis, patrol_extent: 3.0, ..default() },
            Shape::Sphere { radius: 0.55 },
            BaseColor(Color::srgb(0.9, 0.2, 0.25)),
            Transform::from_translation(home),
        ));
    }

    commands.spawn((
        Name::new("Sun"),
        DirectionalLight { shadow_maps_enabled: true, illuminance: 8000.0, ..default() },
        Transform::from_xyz(4.0, 10.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    let follow = FollowCamera::default();
    commands.spawn((
        Name::new("Camera"),
        Camera3d::default(),
        Transform::from_translation(spawn + follow.offset).looking_at(spawn, Vec3::Y),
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
        transform.look_at(player.translation, Vec3::Y);
    }
}
