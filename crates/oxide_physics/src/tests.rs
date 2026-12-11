//! Test senza finestra: la fisica gira con `MinimalPlugins` e il tempo
//! avanza di un passo fisso a ogni `update`.

use crate::*;
use bevy::ecs::system::RunSystemOnce;
use bevy::time::TimeUpdateStrategy;
use std::time::Duration;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_plugins((TransformPlugin, OxidePhysicsPlugin))
        .insert_resource(Time::<Fixed>::from_hz(60.0))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)));
    app.update();
    app
}

fn floor(app: &mut App) -> Entity {
    app.world_mut()
        .spawn((
            RigidBody::Static,
            Collider::Cuboid { size: Vec3::new(40.0, 1.0, 40.0) },
            Transform::from_xyz(0.0, -0.5, 0.0),
        ))
        .id()
}

fn steps(app: &mut App, n: usize) {
    for _ in 0..n {
        app.update();
    }
}

#[test]
fn dynamic_body_falls_and_rests_on_static_floor() {
    let mut app = app();
    floor(&mut app);
    let ball = app
        .world_mut()
        .spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.5 }, Velocity::default(), Transform::from_xyz(0.0, 5.0, 0.0)))
        .id();
    steps(&mut app, 30);
    let falling = app.world().get::<Velocity>(ball).unwrap().linear.y;
    assert!(falling < -1.0, "la velocità riportata deve vedere la caduta: {falling}");
    steps(&mut app, 240);
    let y = app.world().get::<Transform>(ball).unwrap().translation.y;
    assert!((y - 0.5).abs() < 0.05, "a riposo sul pavimento: {y}");
}

#[test]
fn paused_virtual_time_stops_the_simulation() {
    let mut app = app();
    let body = app.world_mut().spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.5 }, Transform::from_xyz(0.0, 5.0, 0.0))).id();
    app.world_mut().resource_mut::<Time<Virtual>>().pause();
    steps(&mut app, 60);
    assert_eq!(app.world().get::<Transform>(body).unwrap().translation.y, 5.0);
    app.world_mut().resource_mut::<Time<Virtual>>().unpause();
    steps(&mut app, 30);
    assert!(app.world().get::<Transform>(body).unwrap().translation.y < 5.0);
}

#[test]
fn velocity_written_by_the_game_moves_the_body() {
    let mut app = app();
    let body = app
        .world_mut()
        .spawn((
            RigidBody::Dynamic,
            Collider::Sphere { radius: 0.5 },
            Damping { gravity_scale: 0.0, ..default() },
            Velocity::default(),
            Transform::default(),
        ))
        .id();
    steps(&mut app, 2);
    app.world_mut().get_mut::<Velocity>(body).unwrap().linear = Vec3::new(3.0, 0.0, 0.0);
    steps(&mut app, 60);
    let x = app.world().get::<Transform>(body).unwrap().translation.x;
    assert!((x - 3.0).abs() < 0.15, "1 s a 3 m/s: {x}");
}

#[test]
fn queries_hit_colliders_and_respect_filters() {
    let mut app = app();
    let wall = app
        .world_mut()
        .spawn((
            RigidBody::Static,
            Collider::Cuboid { size: Vec3::new(1.0, 4.0, 4.0) },
            CollisionLayers::new(0b10, u32::MAX),
            Transform::from_xyz(5.0, 0.0, 0.0),
        ))
        .id();
    steps(&mut app, 2);

    #[derive(Resource, Default, Debug)]
    struct Results {
        ray: Option<RayHit>,
        ray_other_layer: Option<RayHit>,
        ray_excluded: Option<RayHit>,
        cast: Option<ShapeHit>,
        overlap: Vec<Entity>,
        overlap_far: Vec<Entity>,
    }
    app.init_resource::<Results>();
    let ask = move |query: PhysicsQuery, mut results: ResMut<Results>| {
        results.ray = query.raycast(Vec3::ZERO, Dir3::X, 100.0, &QueryFilter::default());
        results.ray_other_layer = query.raycast(Vec3::ZERO, Dir3::X, 100.0, &QueryFilter::default().with_layers(0b01));
        results.ray_excluded = query.raycast(Vec3::ZERO, Dir3::X, 100.0, &QueryFilter::excluding([wall]));
        results.cast =
            query.shape_cast(&Collider::Sphere { radius: 0.5 }, Vec3::ZERO, Quat::IDENTITY, Dir3::X, 100.0, &QueryFilter::default());
        results.overlap = query.overlap(&Collider::Sphere { radius: 1.0 }, Vec3::new(4.0, 0.0, 0.0), Quat::IDENTITY, &QueryFilter::default());
        results.overlap_far = query.overlap(&Collider::Sphere { radius: 1.0 }, Vec3::new(-4.0, 0.0, 0.0), Quat::IDENTITY, &QueryFilter::default());
    };
    app.world_mut().run_system_once(ask).unwrap();
    let results = app.world().resource::<Results>();
    let ray = results.ray.expect("il raggio colpisce il muro");
    assert_eq!(ray.entity, wall);
    assert!((ray.distance - 4.5).abs() < 1e-3, "{ray:?}");
    assert!((ray.normal - Vec3::NEG_X).length() < 1e-3);
    assert!(results.ray_other_layer.is_none(), "layer diverso");
    assert!(results.ray_excluded.is_none(), "entità esclusa");
    let cast = results.cast.expect("la sfera tocca il muro");
    assert!((cast.distance - 4.0).abs() < 1e-2, "{cast:?}");
    assert_eq!(results.overlap, vec![wall]);
    assert!(results.overlap_far.is_empty());
}

#[test]
fn sensor_reports_enter_and_exit() {
    let mut app = app();
    let sensor = app
        .world_mut()
        .spawn((RigidBody::Static, Collider::Cuboid { size: Vec3::splat(2.0) }, Sensor, Transform::default()))
        .id();
    let body = app
        .world_mut()
        .spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.25 }, Transform::from_xyz(0.0, 3.0, 0.0)))
        .id();

    #[derive(Resource, Default)]
    struct Seen(Vec<(&'static str, Entity, Entity)>);
    app.init_resource::<Seen>().add_systems(
        FixedUpdate,
        (|mut entered: MessageReader<TriggerEntered>, mut exited: MessageReader<TriggerExited>, mut seen: ResMut<Seen>| {
            for e in entered.read() {
                seen.0.push(("enter", e.sensor, e.other));
            }
            for e in exited.read() {
                seen.0.push(("exit", e.sensor, e.other));
            }
        })
        .after(PhysicsSystems),
    );
    steps(&mut app, 120);
    let seen = &app.world().resource::<Seen>().0;
    assert_eq!(seen.as_slice(), &[("enter", sensor, body), ("exit", sensor, body)], "{seen:?}");
}

#[test]
fn character_walks_up_slopes_but_not_walls_and_falls_off_ledges() {
    let mut app = app();
    floor(&mut app);
    // Rampa da 20° verso +X, poi un muro a 60°.
    let ramp_angle = 20f32.to_radians();
    app.world_mut().spawn((
        RigidBody::Static,
        Collider::Cuboid { size: Vec3::new(6.0, 0.2, 4.0) },
        Transform::from_xyz(4.0, 3.0 * ramp_angle.sin() - 0.1, 0.0).with_rotation(Quat::from_rotation_z(ramp_angle)),
    ));
    let character = app
        .world_mut()
        .spawn((CharacterController::default(), Collider::Capsule { radius: 0.4, height: 1.8 }, Transform::from_xyz(0.0, 0.9, 0.0)))
        .id();
    steps(&mut app, 10);
    assert!(app.world().get::<CharacterState>(character).unwrap().grounded);

    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = Vec3::new(3.0, 0.0, 0.0);
    steps(&mut app, 60);
    let on_ramp = app.world().get::<Transform>(character).unwrap().translation;
    let state = *app.world().get::<CharacterState>(character).unwrap();
    assert!(on_ramp.x > 2.0 && on_ramp.y > 1.2, "sale la rampa: {on_ramp}");
    assert!(state.grounded && state.ground_normal.y < 0.99, "{state:?}");

    // Oltre la cima la rampa finisce: si cade fino al pavimento.
    steps(&mut app, 180);
    let after = app.world().get::<Transform>(character).unwrap().translation;
    assert!(after.x > 7.5 && (after.y - 0.9).abs() < 0.05, "ricaduto sul pavimento: {after}");

    // Un muro ripido blocca.
    app.world_mut().spawn((
        RigidBody::Static,
        Collider::Cuboid { size: Vec3::new(0.2, 6.0, 6.0) },
        Transform::from_xyz(14.0, 1.0, 0.0).with_rotation(Quat::from_rotation_z(-30f32.to_radians())),
    ));
    steps(&mut app, 180);
    let blocked = app.world().get::<Transform>(character).unwrap().translation;
    assert!(blocked.x < 14.0 && blocked.y < 1.2, "il muro a 60° non si sale: {blocked}");
}

/// Pressed against a rock smaller than itself (a sphere resting on the
/// floor, as in the Third Person template), the character still stands on the
/// floor and jumps: the rock's lower half is not a ceiling.
#[test]
fn character_jumps_while_pressed_against_a_sphere() {
    let mut app = app();
    floor(&mut app);
    app.world_mut().spawn((RigidBody::Static, Collider::Sphere { radius: 0.45 }, Transform::from_xyz(1.5, 0.45, 0.0)));
    let character = app
        .world_mut()
        .spawn((CharacterController::default(), Collider::Capsule { radius: 0.35, height: 1.8 }, Transform::from_xyz(0.0, 0.9, 0.0)))
        .id();
    steps(&mut app, 10);
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = Vec3::new(3.0, 0.0, 0.0);
    steps(&mut app, 60);
    let pressed = app.world().get::<Transform>(character).unwrap().translation;
    let state = *app.world().get::<CharacterState>(character).unwrap();
    assert!(pressed.x > 0.5 && pressed.x < 1.5, "stopped by the rock: {pressed}");
    assert!(state.grounded, "still on the floor while pushing: {state:?}");

    let start = pressed.y;
    let mut top = start;
    for frame in 0..40 {
        // The game asks for the jump every frame the key is down.
        app.world_mut().get_mut::<CharacterInput>(character).unwrap().jump_speed = if frame == 0 { 6.0 } else { 0.0 };
        app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = Vec3::new(3.0, 0.0, 0.0);
        steps(&mut app, 1);
        let y = app.world().get::<Transform>(character).unwrap().translation.y;
        top = top.max(y);
    }
    assert!(top - start > 0.6, "the jump goes up: {start} -> {top}");
}

#[test]
fn debug_draw_method_toggles_the_setting() {
    let mut app = app();
    let system = app.world_mut().register_system(debug_draw_method);
    let toggled = app.world_mut().run_system_with(system, None).unwrap().unwrap();
    assert_eq!(toggled, serde_json::json!({ "enabled": true }));
    assert!(app.world().resource::<PhysicsSettings>().debug_draw);
    let set = app.world_mut().run_system_with(system, Some(serde_json::json!({ "enabled": false }))).unwrap().unwrap();
    assert_eq!(set, serde_json::json!({ "enabled": false }));
    assert!(!app.world().resource::<PhysicsSettings>().debug_draw);
}

#[test]
fn heightfields_match_their_samples() {
    let mut app = app();
    // Un pendio lungo X più un'onda lungo Z: scambiare gli assi o la diagonale si vede.
    let samples = UVec2::new(9, 5);
    let heights: Vec<f32> = (0..5).flat_map(|z| (0..9).map(move |x| x as f32 * 0.5 + (z as f32 * 1.7).sin() + ((x * z) % 3) as f32 * 0.3)).collect();
    let collider = HeightfieldCollider::new(Heightfield { samples, heights, extent: Vec2::new(16.0, 8.0) });
    let field = collider.field.clone();
    let owner = app.world_mut().spawn_empty().id();
    app.world_mut().spawn((collider, ColliderOf(owner), Transform::from_xyz(3.0, 1.0, -2.0)));
    steps(&mut app, 3);
    app.world_mut()
        .run_system_once(move |query: PhysicsQuery| {
            for i in 0..100 {
                let local = Vec2::new((i as f32 * 1.37) % 15.8 - 7.9, (i as f32 * 0.71) % 7.8 - 3.9);
                let (height, normal) = field.sample(local).unwrap();
                let origin = Vec3::new(local.x + 3.0, 50.0, local.y - 2.0);
                let hit = query.raycast(origin, Dir3::NEG_Y, 100.0, &QueryFilter::default()).unwrap();
                assert!((hit.point.y - height - 1.0).abs() < 0.01, "{local}: {} {}", hit.point.y, height + 1.0);
                assert!(hit.normal.distance(normal) < 0.01, "{} {normal}", hit.normal);
                assert_eq!(hit.entity, owner);
            }
        })
        .unwrap();
    let ball = app
        .world_mut()
        .spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.3 }, Transform::from_xyz(3.0, 8.0, -2.0)))
        .id();
    steps(&mut app, 120);
    assert!(app.world().get::<Transform>(ball).unwrap().translation.y > 0.0, "la palla non attraversa il terreno");
}

/// Walks a capsule character (the Third Person template's player) towards -Z
/// into `obstacle` until it stops, then jumps at 6 m/s, holding the move
/// towards the obstacle if `hold_move`. Returns how high the feet got.
fn jump_height_against(obstacle: impl Bundle, hold_move: bool) -> f32 {
    let mut app = app();
    floor(&mut app);
    app.world_mut().spawn(obstacle);
    let character = app
        .world_mut()
        .spawn((CharacterController::default(), Collider::Capsule { radius: 0.35, height: 1.8 }, Transform::from_xyz(0.0, 0.9, 6.0)))
        .id();
    steps(&mut app, 10);
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = Vec3::new(0.0, 0.0, -2.0);
    steps(&mut app, 150);
    let pressed = app.world().get::<Transform>(character).unwrap().translation;
    assert!(pressed.z > 2.0 && pressed.z < 3.5, "stopped by the obstacle: {pressed}");
    assert!(app.world().get::<CharacterState>(character).unwrap().grounded);
    let start = pressed.y;
    {
        let mut input = app.world_mut().get_mut::<CharacterInput>(character).unwrap();
        input.jump_speed = 6.0;
        if !hold_move {
            input.velocity = Vec3::ZERO;
        }
    }
    let mut top = start;
    let mut grounded_in_the_air = Vec::new();
    for step in 0..90 {
        app.update();
        let y = app.world().get::<Transform>(character).unwrap().translation.y;
        top = top.max(y);
        if !hold_move && y > start + 0.05 && app.world().get::<CharacterState>(character).unwrap().grounded {
            grounded_in_the_air.push((step, y - start));
        }
    }
    assert!(grounded_in_the_air.is_empty(), "grounded in mid-air (step, height): {grounded_in_the_air:?}, top {}", top - start);
    let end = app.world().get::<Transform>(character).unwrap().translation.y;
    // Pushing into a sphere, the character may land on top of it.
    if !hold_move {
        assert!((end - start).abs() < 0.05, "back on the floor after the jump: {start} -> {end}");
    }
    top - start
}

fn crystal_sphere() -> impl Bundle {
    (RigidBody::Static, Collider::Sphere { radius: 0.45 }, Transform::from_xyz(0.0, 0.45, 2.3))
}

fn box_wall() -> impl Bundle {
    (RigidBody::Static, Collider::Cuboid { size: Vec3::new(4.0, 3.0, 0.5) }, Transform::from_xyz(0.0, 1.5, 2.3))
}

/// Coming down, the character must not stop on the sphere's steep flank.
#[test]
fn character_jumps_while_touching_a_sphere() {
    let height = jump_height_against(crystal_sphere(), false);
    assert!(height > 0.5, "jump next to a sphere: {height}");
}

#[test]
fn character_jumps_while_touching_a_wall() {
    let height = jump_height_against(box_wall(), false);
    assert!(height > 0.5, "jump next to a wall: {height}");
}

#[test]
fn character_jumps_while_pushing_into_a_wall() {
    let height = jump_height_against(box_wall(), true);
    assert!(height > 0.5, "jump pushing into a wall: {height}");
}
