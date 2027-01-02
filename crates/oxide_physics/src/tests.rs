//! Tests without a window: physics runs with `MinimalPlugins` and time
//! advances by one fixed step at every `update`.

use crate::*;
use bevy::ecs::system::RunSystemOnce;
use bevy::time::TimeUpdateStrategy;
use bevy_rapier3d::prelude as rp;
use oxide_axes::{FORWARD, RIGHT, UP};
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
            Collider::Cuboid { size: Vec3::new(40.0, 40.0, 1.0) },
            Transform::from_xyz(0.0, 0.0, -0.5),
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
        .spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.5 }, Velocity::default(), Transform::from_xyz(0.0, 0.0, 5.0)))
        .id();
    steps(&mut app, 30);
    let falling = app.world().get::<Velocity>(ball).unwrap().linear.z;
    assert!(falling < -1.0, "the reported velocity sees the fall: {falling}");
    steps(&mut app, 240);
    let at = app.world().get::<Transform>(ball).unwrap().translation;
    assert!(at.distance(Vec3::new(0.0, 0.0, 0.5)) < 0.05, "at rest on the floor: {at}");
}

#[test]
fn paused_virtual_time_stops_the_simulation() {
    let mut app = app();
    let body = app.world_mut().spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.5 }, Transform::from_xyz(0.0, 0.0, 5.0))).id();
    app.world_mut().resource_mut::<Time<Virtual>>().pause();
    steps(&mut app, 60);
    assert_eq!(app.world().get::<Transform>(body).unwrap().translation.z, 5.0);
    app.world_mut().resource_mut::<Time<Virtual>>().unpause();
    steps(&mut app, 30);
    assert!(app.world().get::<Transform>(body).unwrap().translation.z < 5.0);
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
    assert!((x - 3.0).abs() < 0.15, "1 s at 3 m/s: {x}");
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
    let ray = results.ray.expect("the ray hits the wall");
    assert_eq!(ray.entity, wall);
    assert!((ray.distance - 4.5).abs() < 1e-3, "{ray:?}");
    assert!((ray.normal - Vec3::NEG_X).length() < 1e-3);
    assert!(results.ray_other_layer.is_none(), "different layer");
    assert!(results.ray_excluded.is_none(), "excluded entity");
    let cast = results.cast.expect("the sphere touches the wall");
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
        .spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.25 }, Transform::from_xyz(0.0, 0.0, 3.0)))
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
    // A 20° ramp towards +X, then a 60° wall.
    let ramp_angle = 20f32.to_radians();
    app.world_mut().spawn((
        RigidBody::Static,
        Collider::Cuboid { size: Vec3::new(6.0, 4.0, 0.2) },
        Transform::from_xyz(4.0, 0.0, 3.0 * ramp_angle.sin() - 0.1).with_rotation(Quat::from_rotation_y(-ramp_angle)),
    ));
    let character = app
        .world_mut()
        .spawn((CharacterController::default(), Collider::Capsule { radius: 0.4, height: 1.8 }, Transform::from_xyz(0.0, 0.0, 0.9)))
        .id();
    steps(&mut app, 10);
    assert!(app.world().get::<CharacterState>(character).unwrap().grounded);

    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = Vec3::new(3.0, 0.0, 0.0);
    steps(&mut app, 60);
    let on_ramp = app.world().get::<Transform>(character).unwrap().translation;
    let state = *app.world().get::<CharacterState>(character).unwrap();
    assert!(on_ramp.x > 2.0 && on_ramp.z > 1.2, "climbs the ramp: {on_ramp}");
    assert!(state.grounded && state.ground_normal.z < 0.99 && state.ground_normal.x < -0.3, "{state:?}");

    // Past the top the ramp ends: down to the floor.
    steps(&mut app, 180);
    let after = app.world().get::<Transform>(character).unwrap().translation;
    assert!(after.x > 7.5 && (after.z - 0.9).abs() < 0.05, "back on the floor: {after}");

    // A steep wall blocks.
    app.world_mut().spawn((
        RigidBody::Static,
        Collider::Cuboid { size: Vec3::new(0.2, 6.0, 6.0) },
        Transform::from_xyz(14.0, 0.0, 1.0).with_rotation(Quat::from_rotation_y(30f32.to_radians())),
    ));
    steps(&mut app, 180);
    let blocked = app.world().get::<Transform>(character).unwrap().translation;
    assert!(blocked.x < 14.0 && blocked.z < 1.2, "a 60° wall cannot be climbed: {blocked}");
}

/// Pressed against a rock smaller than itself (a sphere resting on the
/// floor, as in the Third Person template), the character still stands on the
/// floor and jumps: the rock's lower half is not a ceiling.
#[test]
fn character_jumps_while_pressed_against_a_sphere() {
    let mut app = app();
    floor(&mut app);
    app.world_mut().spawn((RigidBody::Static, Collider::Sphere { radius: 0.45 }, Transform::from_xyz(1.5, 0.0, 0.45)));
    let character = app
        .world_mut()
        .spawn((CharacterController::default(), Collider::Capsule { radius: 0.35, height: 1.8 }, Transform::from_xyz(0.0, 0.0, 0.9)))
        .id();
    steps(&mut app, 10);
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = Vec3::new(3.0, 0.0, 0.0);
    steps(&mut app, 60);
    let pressed = app.world().get::<Transform>(character).unwrap().translation;
    let state = *app.world().get::<CharacterState>(character).unwrap();
    assert!(pressed.x > 0.5 && pressed.x < 1.5, "stopped by the rock: {pressed}");
    assert!(state.grounded, "still on the floor while pushing: {state:?}");

    let start = pressed.z;
    let mut top = start;
    for frame in 0..40 {
        // The game asks for the jump every frame the key is down.
        app.world_mut().get_mut::<CharacterInput>(character).unwrap().jump_speed = if frame == 0 { 6.0 } else { 0.0 };
        app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = Vec3::new(3.0, 0.0, 0.0);
        steps(&mut app, 1);
        let height = app.world().get::<Transform>(character).unwrap().translation.z;
        top = top.max(height);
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
    // A slope along X plus a wave along Y: swapping the axes or the diagonal shows.
    let samples = UVec2::new(9, 5);
    let heights: Vec<f32> = (0..5).flat_map(|y| (0..9).map(move |x| x as f32 * 0.5 + (y as f32 * 1.7).sin() + ((x * y) % 3) as f32 * 0.3)).collect();
    let collider = HeightfieldCollider::new(Heightfield { samples, heights, extent: Vec2::new(16.0, 8.0) });
    let field = collider.field.clone();
    let owner = app.world_mut().spawn_empty().id();
    app.world_mut().spawn((collider, ColliderOf(owner), Transform::from_xyz(3.0, -2.0, 1.0)));
    steps(&mut app, 3);
    app.world_mut()
        .run_system_once(move |query: PhysicsQuery| {
            for i in 0..100 {
                let local = Vec2::new((i as f32 * 1.37) % 15.8 - 7.9, (i as f32 * 0.71) % 7.8 - 3.9);
                let (height, normal) = field.sample(local).unwrap();
                let origin = Vec3::new(local.x + 3.0, local.y - 2.0, 50.0);
                let hit = query.raycast(origin, Dir3::NEG_Z, 100.0, &QueryFilter::default()).unwrap();
                assert!((hit.point.z - height - 1.0).abs() < 0.01, "{local}: {} {}", hit.point.z, height + 1.0);
                assert!(hit.normal.distance(normal) < 0.01, "{} {normal}", hit.normal);
                assert_eq!(hit.entity, owner);
            }
        })
        .unwrap();
    let ball = app
        .world_mut()
        .spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.3 }, Transform::from_xyz(3.0, -2.0, 8.0)))
        .id();
    steps(&mut app, 120);
    assert!(app.world().get::<Transform>(ball).unwrap().translation.z > 0.0, "the ball does not fall through the terrain");
}

/// Walks a capsule character (the Third Person template's player) forward (+X)
/// into `obstacle` until it stops, then jumps at 6 m/s, holding the move
/// towards the obstacle if `hold_move`. Returns how high the feet got.
fn jump_height_against(obstacle: impl Bundle, hold_move: bool) -> f32 {
    let mut app = app();
    floor(&mut app);
    app.world_mut().spawn(obstacle);
    let character = app
        .world_mut()
        .spawn((CharacterController::default(), Collider::Capsule { radius: 0.35, height: 1.8 }, Transform::from_xyz(-6.0, 0.0, 0.9)))
        .id();
    steps(&mut app, 10);
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = FORWARD * 2.0;
    steps(&mut app, 150);
    let pressed = app.world().get::<Transform>(character).unwrap().translation;
    assert!(pressed.x < -2.0 && pressed.x > -3.5, "stopped by the obstacle: {pressed}");
    assert!(app.world().get::<CharacterState>(character).unwrap().grounded);
    let start = pressed.z;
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
        let height = app.world().get::<Transform>(character).unwrap().translation.z;
        top = top.max(height);
        if !hold_move && height > start + 0.05 && app.world().get::<CharacterState>(character).unwrap().grounded {
            grounded_in_the_air.push((step, height - start));
        }
    }
    assert!(grounded_in_the_air.is_empty(), "grounded in mid-air (step, height): {grounded_in_the_air:?}, top {}", top - start);
    let end = app.world().get::<Transform>(character).unwrap().translation.z;
    // Pushing into a sphere, the character may land on top of it.
    if !hold_move {
        assert!((end - start).abs() < 0.05, "back on the floor after the jump: {start} -> {end}");
    }
    top - start
}

fn crystal_sphere() -> impl Bundle {
    (RigidBody::Static, Collider::Sphere { radius: 0.45 }, Transform::from_xyz(-2.3, 0.0, 0.45))
}

fn box_wall() -> impl Bundle {
    (RigidBody::Static, Collider::Cuboid { size: Vec3::new(0.5, 4.0, 3.0) }, Transform::from_xyz(-2.3, 0.0, 1.5))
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

/// Capsules, cylinders and their scale stand along Z, for rays, overlaps and
/// the simulation.
#[test]
fn capsules_and_cylinders_stand() {
    let mut app = app();
    floor(&mut app);
    // Stretched only upwards and only towards the right.
    let cylinder = Collider::Cylinder { radius: 0.5, height: 2.0 };
    for (collider, at) in [
        (Collider::Capsule { radius: 0.5, height: 4.0 }, Transform::from_xyz(0.0, 0.0, 2.0)),
        (Collider::Cylinder { radius: 0.5, height: 4.0 }, Transform::from_xyz(5.0, 0.0, 2.0)),
        (cylinder, Transform::from_xyz(10.0, 0.0, 3.0).with_scale(Vec3::new(1.0, 1.0, 3.0))),
        (cylinder, Transform::from_xyz(15.0, 0.0, 1.0).with_scale(Vec3::new(1.0, 4.0, 1.0))),
    ] {
        app.world_mut().spawn((RigidBody::Static, collider, at));
    }
    // It falls standing and stays so.
    let barrel = app.world_mut().spawn((RigidBody::Dynamic, cylinder, Transform::from_xyz(-5.0, 0.0, 1.5))).id();
    steps(&mut app, 120);
    app.world_mut()
        .run_system_once(|query: PhysicsQuery| {
            let filter = QueryFilter::default();
            // (x, half width towards the right, height)
            for (x, half_width, top) in [(0.0, 0.5, 4.0), (5.0, 0.5, 4.0), (10.0, 0.5, 6.0), (15.0, 2.0, 2.0)] {
                let down = query.raycast(Vec3::new(x, 0.0, 20.0), Dir3::NEG_Z, 50.0, &filter).unwrap();
                assert!((down.point.z - top).abs() < 0.02 && down.normal.abs_diff_eq(UP, 0.01), "{x}: {down:?}");
                let side = query.raycast(Vec3::new(x, 10.0, top / 2.0), Dir3::NEG_Y, 50.0, &filter).unwrap();
                assert!((side.point.y - half_width).abs() < 0.02 && side.normal.abs_diff_eq(RIGHT, 0.05), "{x}: {side:?}");
            }
            let shape = Collider::Cylinder { radius: 0.25, height: 3.0 };
            let cast = query.shape_cast(&shape, Vec3::new(5.0, 0.0, 10.0), Quat::IDENTITY, Dir3::NEG_Z, 50.0, &filter).unwrap();
            assert!((cast.distance - 4.5).abs() < 0.02 && cast.normal.abs_diff_eq(UP, 0.01), "{cast:?}");
            assert_eq!(query.overlap(&shape, Vec3::new(5.0, 0.0, 5.0), Quat::IDENTITY, &filter).len(), 1);
            assert!(query.overlap(&shape, Vec3::new(5.0, 1.0, 2.0), Quat::IDENTITY, &filter).is_empty());
        })
        .unwrap();
    let barrel = *app.world().get::<Transform>(barrel).unwrap();
    assert!((barrel.translation.z - 1.0).abs() < 0.02 && (barrel.rotation * UP).z > 0.999, "{barrel:?}");
}

/// A character shaped like a cylinder stands on the floor, walks to the right
/// and steps onto a low platform, itself a cylinder.
#[test]
fn a_character_with_a_cylinder_walks() {
    let mut app = app();
    floor(&mut app);
    app.world_mut().spawn((RigidBody::Static, Collider::Cylinder { radius: 2.0, height: 0.4 }, Transform::from_xyz(0.0, 5.0, 0.0)));
    let character = app
        .world_mut()
        .spawn((CharacterController::default(), Collider::Cylinder { radius: 0.4, height: 1.8 }, Transform::from_xyz(0.0, 0.0, 1.2)))
        .id();
    steps(&mut app, 30);
    let state = *app.world().get::<CharacterState>(character).unwrap();
    assert!(state.grounded && state.ground_normal.abs_diff_eq(UP, 0.01), "{state:?}");
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = RIGHT * 3.0;
    steps(&mut app, 100);
    let at = app.world().get::<Transform>(character).unwrap().translation;
    assert!((at.y - 5.0).abs() < 0.3 && at.x.abs() < 0.05 && (at.z - 1.1).abs() < 0.05, "{at}");
    assert!(app.world().get::<CharacterState>(character).unwrap().grounded);
}

/// A character falls along -Z and stops standing on a height field, also when
/// the field changes later.
#[test]
fn a_character_stands_on_a_heightfield() {
    let mut app = app();
    let slope = |rise: f32| {
        let samples = UVec2::new(9, 5);
        let heights = (0..5).flat_map(|_| (0..9).map(move |x| x as f32 * rise)).collect();
        HeightfieldCollider::new(Heightfield { samples, heights, extent: Vec2::new(16.0, 8.0) })
    };
    let ground = app.world_mut().spawn((slope(0.0), Transform::default())).id();
    let character = app
        .world_mut()
        .spawn((CharacterController::default(), Collider::Capsule { radius: 0.4, height: 1.8 }, Transform::from_xyz(2.0, 3.0, 3.0)))
        .id();
    steps(&mut app, 120);
    let at = app.world().get::<Transform>(character).unwrap().translation;
    assert!(at.abs_diff_eq(Vec3::new(2.0, 3.0, 0.9), 0.05), "{at}");
    // It rises forward: the normal leans back.
    app.world_mut().entity_mut(character).insert(Transform::from_xyz(2.0, 3.0, 6.0));
    app.world_mut().entity_mut(ground).insert(slope(0.5));
    steps(&mut app, 120);
    let at = app.world().get::<Transform>(character).unwrap().translation;
    let state = *app.world().get::<CharacterState>(character).unwrap();
    assert!((at.z - 0.9 - 2.5).abs() < 0.2, "{at}");
    assert!(state.grounded && state.ground_normal.abs_diff_eq(Vec3::new(-0.25, 0.0, 1.0).normalize(), 0.02), "{state:?}");
    assert_eq!(app.world().get::<Children>(ground).unwrap().len(), 1, "one shape, updated in place");
}

/// With more frames than fixed steps, a walking character is drawn a little
/// further at every frame (no frame where it stands still, none where it
/// jumps), and it still covers the distance its speed says.
#[test]
fn a_character_is_drawn_between_fixed_steps() {
    let mut app = app();
    // 240 frames a second over a 60 Hz step.
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 240.0)));
    floor(&mut app);
    let character = app.world_mut().spawn((CharacterController::default(), Transform::from_xyz(0.0, 0.0, 1.2))).id();
    steps(&mut app, 240);
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = FORWARD * 6.0;
    steps(&mut app, 60);
    let start = app.world().get::<Transform>(character).unwrap().translation.x;
    let mut drawn = app.world().get::<GlobalTransform>(character).unwrap().translation().x;
    for frame in 0..240 {
        app.update();
        let now = app.world().get::<GlobalTransform>(character).unwrap().translation().x;
        let advance = now - drawn;
        assert!((advance - 6.0 / 240.0).abs() < 0.005, "frame {frame}: drawn {advance} m further");
        drawn = now;
    }
    let walked = app.world().get::<Transform>(character).unwrap().translation.x - start;
    assert!((walked - 6.0).abs() < 0.15, "walked {walked} m in a second at 6 m/s");
    // A teleport is shown at once, not swept.
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = Vec3::ZERO;
    app.world_mut().get_mut::<Transform>(character).unwrap().translation = Vec3::new(-10.0, 3.0, 1.2);
    app.update();
    let drawn = app.world().get::<GlobalTransform>(character).unwrap().translation();
    assert!(drawn.distance(Vec3::new(-10.0, 3.0, 1.2)) < 0.05, "{drawn}");
    steps(&mut app, 8);
    let at = app.world().get::<Transform>(character).unwrap().translation;
    assert!(at.distance(Vec3::new(-10.0, 3.0, 1.2)) < 0.3, "{at}");
}

/// Thrown up by a jump pad of 80 m, a character covers most of a metre in a
/// step: it is still drawn a little further at every frame, not once a step (#120).
#[test]
fn a_character_thrown_far_is_drawn_between_fixed_steps_too() {
    let mut app = app();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 240.0)));
    floor(&mut app);
    let character = app.world_mut().spawn((CharacterController::default(), Transform::from_xyz(0.0, 0.0, 1.2))).id();
    steps(&mut app, 240);
    let mut state = app.world_mut().get_mut::<CharacterState>(character).unwrap();
    state.velocity.z = 50.0;
    state.grounded = false;
    let shown = |app: &App| app.world().get::<GlobalTransform>(character).unwrap().translation().z;
    // The first steps: the picture is up to one step behind.
    steps(&mut app, 12);
    let mut drawn = shown(&app);
    for frame in 0..60 {
        app.update();
        let advance = shown(&app) - drawn;
        assert!((0.1..0.25).contains(&advance), "frame {frame}: {advance} m further");
        drawn += advance;
    }
}

#[test]
fn character_picture_systems_initialize() {
    IntoSystem::into_system(character::show_between_steps).initialize(&mut World::new());
    IntoSystem::into_system(character::put_back_after_showing).initialize(&mut World::new());
}

/// A level opens paused in the editor and Play starts the simulation: the
/// character that was put on the floor stays where it lands, at every step.
/// (Rapier's controller, asked to move by zero from that height, sank the
/// capsule 12 cm into the floor every fourth step.)
#[test]
fn a_standing_character_stays_still_after_a_paused_start() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_plugins((TransformPlugin, OxidePhysicsPlugin))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 144.0)));
    app.finish();
    app.cleanup();
    app.world_mut().resource_mut::<Time<Virtual>>().pause();
    app.world_mut().spawn((RigidBody::Static, Collider::Cuboid { size: Vec3::new(22.0, 22.0, 0.2) }, Transform::from_xyz(0.0, 0.0, -0.1)));
    let character = app
        .world_mut()
        .spawn((CharacterController::default(), Collider::Capsule { radius: 0.4, height: 1.0 }, Transform::from_xyz(0.0, 0.0, 0.5)))
        .id();
    steps(&mut app, 50);
    app.world_mut().resource_mut::<Time<Virtual>>().unpause();
    steps(&mut app, 40);
    let rest = app.world().get::<Transform>(character).unwrap().translation;
    assert!((rest.z - 0.51).abs() < 0.005, "rests at {rest}");
    for frame in 0..400 {
        app.update();
        let real = app.world().get::<Transform>(character).unwrap().translation;
        let drawn = app.world().get::<GlobalTransform>(character).unwrap().translation();
        assert!(real.distance(rest) < 1e-4 && drawn.distance(rest) < 1e-4, "frame {frame}: at {real}, drawn at {drawn}");
    }
    assert!(app.world().get::<CharacterState>(character).unwrap().grounded);
    // It still walks, jumps and falls from there.
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = FORWARD * 3.0;
    steps(&mut app, 144);
    let walked = app.world().get::<Transform>(character).unwrap().translation.x;
    assert!((walked - 3.0).abs() < 0.15, "walked {walked} m");
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = Vec3::ZERO;
    steps(&mut app, 30);
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().jump_speed = 6.0;
    steps(&mut app, 30);
    assert!(app.world().get::<Transform>(character).unwrap().translation.z > 1.0, "it jumps");
    steps(&mut app, 300);
    let landed = app.world().get::<Transform>(character).unwrap().translation.z;
    assert!((landed - 0.51).abs() < 0.01, "lands at {landed}");
}

/// The floor goes away under a character that stands still: it falls.
#[test]
fn a_standing_character_falls_when_the_floor_goes() {
    let mut app = app();
    let ground = floor(&mut app);
    let character = app.world_mut().spawn((CharacterController::default(), Transform::from_xyz(0.0, 0.0, 1.2))).id();
    steps(&mut app, 120);
    assert!(app.world().get::<CharacterState>(character).unwrap().grounded);
    app.world_mut().despawn(ground);
    steps(&mut app, 60);
    let z = app.world().get::<Transform>(character).unwrap().translation.z;
    assert!(z < 0.0, "still at {z}");
}

#[test]
fn a_force_holds_a_body_up_and_a_force_off_centre_turns_it() {
    let mut app = app();
    let body = app
        .world_mut()
        .spawn((RigidBody::Dynamic, Collider::Cuboid { size: Vec3::ONE }, Forces::default(), Transform::from_xyz(0.0, 0.0, 10.0)))
        .id();
    // Holds against gravity: m g up, every step.
    fn hold(mut bodies: Query<&mut Forces>) {
        for mut forces in &mut bodies {
            let m = forces.mass();
            forces.add_force(UP * m * 9.81);
        }
    }
    app.add_systems(FixedUpdate, hold.before(PhysicsSystems));
    // The mass is known after the first step: from then on the body does
    // not speed up any more.
    steps(&mut app, 30);
    let before = app.world().get::<Forces>(body).unwrap().linear_velocity();
    steps(&mut app, 30);
    let forces = app.world().get::<Forces>(body).unwrap();
    assert!(forces.mass() > 0.0);
    assert!((forces.linear_velocity() - before).length() < 1e-3, "{before} {}", forces.linear_velocity());

    // An upward push on one side spins the body about the axis across the
    // push and the arm.
    let spun = app
        .world_mut()
        .spawn((RigidBody::Dynamic, Collider::Cuboid { size: Vec3::ONE }, Forces::default(), Transform::from_xyz(5.0, 0.0, 10.0)))
        .id();
    steps(&mut app, 2);
    app.world_mut().get_mut::<Forces>(spun).unwrap().add_impulse_at(UP * 100.0, Vec3::new(5.0, 0.5, 10.0));
    steps(&mut app, 2);
    let angular = app.world().get::<Forces>(spun).unwrap().angular_velocity();
    assert!(angular.x.abs() > 0.1 && angular.y.abs() < 1e-3, "{angular}");
}

#[test]
fn rays_can_skip_dynamic_bodies() {
    let mut app = app();
    floor(&mut app);
    // A crate resting on the floor, right under the ray.
    let crate_body = app
        .world_mut()
        .spawn((RigidBody::Dynamic, Collider::Cuboid { size: Vec3::splat(1.0) }, Transform::from_xyz(0.0, 0.0, 0.5)))
        .id();
    steps(&mut app, 3);
    app.world_mut()
        .run_system_once(move |query: PhysicsQuery| {
            let all = query.raycast(Vec3::new(0.0, 0.0, 10.0), Dir3::NEG_Z, 100.0, &QueryFilter::default()).unwrap();
            assert_eq!(all.entity, crate_body);
            let world = query.raycast(Vec3::new(0.0, 0.0, 10.0), Dir3::NEG_Z, 100.0, &QueryFilter::default().without_dynamic()).unwrap();
            assert_ne!(world.entity, crate_body);
            assert!(world.point.z < 0.1, "the floor under it: {}", world.point);
        })
        .unwrap();
}

#[test]
fn rays_see_colliders_spawned_while_time_is_paused() {
    let mut app = app();
    app.world_mut().resource_mut::<Time<Virtual>>().pause();
    steps(&mut app, 2);
    let ground = floor(&mut app);
    let ball = app.world_mut().spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.5 }, Transform::from_xyz(5.0, 0.0, 4.0))).id();
    steps(&mut app, 3);
    app.world_mut()
        .run_system_once(move |query: PhysicsQuery| {
            let hit = query.raycast(Vec3::new(0.0, 0.0, 10.0), Dir3::NEG_Z, 100.0, &QueryFilter::default()).expect("the floor is there");
            assert_eq!(hit.entity, ground);
        })
        .unwrap();
    // Nothing moved: the ball hangs where it was put until time runs.
    assert_eq!(app.world().get::<Transform>(ball).unwrap().translation.z, 4.0);
    app.world_mut().resource_mut::<Time<Virtual>>().unpause();
    steps(&mut app, 30);
    assert!(app.world().get::<Transform>(ball).unwrap().translation.z < 4.0, "it falls once time runs");
}

/// A model whose collision is two boxes of half a metre, one above the other.
fn tower() -> ModelCollider {
    let cube = |z: f32| (Vec3::Z * z, Quat::IDENTITY, ModelShape::Box { half: Vec3::splat(0.25) });
    ModelCollider(std::sync::Arc::new(ModelCollision::new(vec![cube(0.25), cube(0.75)])))
}

fn shapes_of(app: &mut App, entity: Entity) -> usize {
    app.world_mut().query::<(&ColliderOf, &rp::Collider)>().iter(app.world()).filter(|(of, _)| of.0 == entity).count()
}

#[test]
fn a_model_brings_its_collision() {
    let mut app = app();
    let model = app.world_mut().spawn((tower(), Transform::from_xyz(3.0, 0.0, 0.0).with_scale(Vec3::splat(2.0)))).id();
    let ball = app.world_mut().spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.25 }, Transform::from_xyz(3.0, 0.0, 4.0))).id();
    steps(&mut app, 180);
    assert_eq!(shapes_of(&mut app, model), 2);
    let z = app.world().get::<Transform>(ball).unwrap().translation.z;
    assert!((z - 2.25).abs() < 0.02, "the ball stands on the model, twice as large: {z}");
    // Rays answer with the model, once, and can leave it out.
    let hits = app.world_mut().run_system_once(move |query: PhysicsQuery| {
        let all = query.raycast_all(Vec3::new(0.0, 0.0, 0.2), Dir3::X, 10.0, 9, &QueryFilter::default());
        let up = query.raycast_all(Vec3::new(3.0, 0.0, -1.0), Dir3::Z, 10.0, 9, &QueryFilter::excluding([ball]));
        let none = query.raycast(Vec3::new(0.0, 0.0, 0.2), Dir3::X, 10.0, &QueryFilter::excluding([model]));
        (all.len(), all[0].entity, up.len(), none)
    });
    assert_eq!(hits.unwrap(), (1, model, 1, None));
}

#[test]
fn a_collider_placed_by_hand_wins() {
    let mut app = app();
    let own = app.world_mut().spawn((tower(), Collider::Sphere { radius: 1.0 }, Transform::default())).id();
    let off = app.world_mut().spawn((tower(), NoCollision, Transform::default())).id();
    let hero = app.world_mut().spawn((RigidBody::Kinematic, Collider::Sphere { radius: 1.0 }, Transform::default())).id();
    let sword = app.world_mut().spawn((tower(), Transform::default(), ChildOf(hero))).id();
    // Under a floor only for order: it keeps its own shapes.
    let ground = floor(&mut app);
    let crate_ = app.world_mut().spawn((tower(), Transform::default(), ChildOf(ground))).id();
    steps(&mut app, 2);
    let count = |app: &mut App| [own, off, sword, crate_].map(|entity| shapes_of(app, entity));
    assert_eq!(count(&mut app), [0, 0, 0, 2]);
    app.world_mut().entity_mut(own).remove::<Collider>();
    app.world_mut().entity_mut(off).remove::<NoCollision>();
    app.world_mut().entity_mut(sword).remove::<ChildOf>();
    app.world_mut().entity_mut(crate_).remove::<ModelCollider>();
    steps(&mut app, 2);
    assert_eq!(count(&mut app), [2, 2, 2, 0]);
}

#[test]
fn a_dynamic_model_falls_with_its_mass() {
    let mut app = app();
    floor(&mut app);
    let model = app.world_mut().spawn((tower(), RigidBody::Dynamic, Mass(12.0), Transform::from_xyz(0.0, 0.0, 1.0))).id();
    steps(&mut app, 180);
    let z = app.world().get::<Transform>(model).unwrap().translation.z;
    assert!(z.abs() < 0.02, "it stands on the floor: {z}");
    let mass = app.world().get::<rp::ReadMassProperties>(model).map(|mass| mass.mass);
    if let Some(mass) = mass {
        assert!((mass - 12.0).abs() < 0.01, "{mass}");
    }
}

/// `bevy_rapier3d` weighed every collider of the level (`third_party/bevy_rapier3d/OXIDE.md`).
#[test]
fn only_what_moves_is_weighed() {
    let mut app = app();
    let cube = |body: RigidBody, x: f32| (body, Collider::Cuboid { size: Vec3::ONE }, Transform::from_xyz(x, 0.0, 5.0));
    let still = app.world_mut().spawn(cube(RigidBody::Static, 0.0)).id();
    let falls = app.world_mut().spawn(cube(RigidBody::Dynamic, 3.0)).id();
    let weight = |app: &mut App, entity: Entity| {
        steps(app, 2);
        app.world().get::<rp::ReadColliderMassProperties>(entity).map(|mass| mass.mass)
    };
    assert_eq!(weight(&mut app, still), Some(0.0));
    assert!(weight(&mut app, falls).is_some_and(|mass| mass > 0.1));
    *app.world_mut().get_mut::<RigidBody>(still).unwrap() = RigidBody::Dynamic;
    assert_eq!(weight(&mut app, still), weight(&mut app, falls), "it can fall now, and it weighs as much as one like it");
}

#[derive(Resource, Default)]
struct Seen(Vec<(bool, Entity, Entity)>);

#[test]
fn a_model_enters_a_trigger_once() {
    let mut app = app();
    app.init_resource::<Seen>().add_systems(
        Update,
        |mut seen: ResMut<Seen>, mut entered: MessageReader<TriggerEntered>, mut exited: MessageReader<TriggerExited>| {
            seen.0.extend(entered.read().map(|m| (true, m.sensor, m.other)));
            seen.0.extend(exited.read().map(|m| (false, m.sensor, m.other)));
        },
    );
    let zone = app.world_mut().spawn((Sensor, Collider::Cuboid { size: Vec3::new(4.0, 4.0, 2.0) }, Transform::from_xyz(0.0, 0.0, 0.0))).id();
    let model = app.world_mut().spawn((tower(), RigidBody::Dynamic, Transform::from_xyz(0.0, 0.0, 3.0))).id();
    steps(&mut app, 150);
    assert_eq!(app.world().resource::<Seen>().0, [(true, zone, model), (false, zone, model)]);
}

/// Metres walked in two seconds at 3 m/s, at this many frames a second.
fn walked_at(frames: f64, child: bool) -> f32 {
    let mut app = app();
    app.insert_resource(Time::<Fixed>::from_hz(64.0))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / frames)));
    floor(&mut app);
    let character = app.world_mut().spawn((CharacterController::default(), Transform::from_xyz(-10.0, 0.0, 1.0))).id();
    if child {
        app.world_mut().spawn((Transform::from_xyz(0.0, 0.0, 0.5), ChildOf(character)));
    }
    steps(&mut app, frames as usize);
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = FORWARD * 3.0;
    let start = app.world().get::<Transform>(character).unwrap().translation.x;
    steps(&mut app, 2 * frames as usize);
    app.world().get::<Transform>(character).unwrap().translation.x - start
}

/// Under 64 frames a second a frame holds several fixed steps. A character with
/// children (a camera, a model) lost all of them but the first: the transforms
/// of its tree were not propagated again within the same frame.
#[test]
fn a_character_with_children_walks_as_fast_at_any_frame_rate() {
    for frames in [15.0, 30.0, 60.0, 144.0] {
        for child in [false, true] {
            let walked = walked_at(frames, child);
            assert!((walked - 6.0).abs() < 0.3, "{frames} FPS, child {child}: walked {walked} m instead of 6");
        }
    }
}

/// What Stop does to a body: the level puts its components back, time is paused.
fn stop_and_put_back(app: &mut App, body: Entity, at: Vec3) {
    app.world_mut().resource_mut::<Time<Virtual>>().pause();
    let mut entity = app.world_mut().entity_mut(body);
    entity.insert(Transform::from_translation(at));
    if entity.contains::<Velocity>() {
        entity.insert(Velocity::default());
    }
    play_stopped(app.world_mut());
    steps(app, 10);
}

/// A body that fell asleep in one Play falls again in the next one, the same way.
#[test]
fn a_body_that_slept_moves_again_in_the_next_play() {
    let mut app = app();
    floor(&mut app);
    let start = Vec3::new(0.0, 0.0, 3.0);
    let body = app
        .world_mut()
        .spawn((RigidBody::Dynamic, Collider::Cuboid { size: Vec3::ONE }, Velocity::default(), Transform::from_translation(start)))
        .id();
    let mut falls = Vec::new();
    for play in 0..3 {
        app.world_mut().resource_mut::<Time<Virtual>>().unpause();
        steps(&mut app, 20);
        falls.push(app.world().get::<Transform>(body).unwrap().translation.z);
        // Long enough to land and fall asleep.
        steps(&mut app, 400);
        let rest = app.world().get::<Transform>(body).unwrap().translation.z;
        assert!((rest - 0.5).abs() < 0.05, "play {play}: rests at {rest}");
        stop_and_put_back(&mut app, body, start);
        assert_eq!(app.world().get::<Transform>(body).unwrap().translation, start, "play {play}: stays where Stop put it");
    }
    assert!(falls[0] < 2.9, "it falls: {falls:?}");
    assert!(falls.iter().all(|z| (z - falls[0]).abs() < 0.02), "every play is the same: {falls:?}");
}

/// Stop in mid-air: the next Play starts from rest, not from the speed of the last one.
#[test]
fn a_body_stopped_in_flight_starts_the_next_play_from_rest() {
    let mut app = app();
    let start = Vec3::new(0.0, 0.0, 50.0);
    for with_velocity in [false, true] {
        let mut body = app.world_mut().spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.5 }, Transform::from_translation(start)));
        if with_velocity {
            body.insert(Velocity::default());
        }
        let body = body.id();
        let mut falls = Vec::new();
        for _ in 0..3 {
            app.world_mut().resource_mut::<Time<Virtual>>().unpause();
            steps(&mut app, 60);
            falls.push(app.world().get::<Transform>(body).unwrap().translation.z);
            stop_and_put_back(&mut app, body, start);
        }
        assert!(falls.iter().all(|z| (z - falls[0]).abs() < 0.1), "Velocity {with_velocity}: {falls:?}");
        app.world_mut().despawn(body);
    }
}

/// The character of a level played twice: it slept at the end of the first Play.
#[test]
fn a_character_that_slept_walks_in_the_next_play() {
    let mut app = app();
    floor(&mut app);
    let start = Vec3::new(0.0, 0.0, 2.0);
    let character = app.world_mut().spawn((CharacterController::default(), Transform::from_translation(start))).id();
    let mut ends = Vec::new();
    for play in 0..3 {
        app.world_mut().resource_mut::<Time<Virtual>>().unpause();
        steps(&mut app, 60);
        let landed = app.world().get::<Transform>(character).unwrap().translation.z;
        assert!((landed - 0.91).abs() < 0.03, "play {play}: it falls to the ground, at {landed}");
        app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = FORWARD * 3.0;
        steps(&mut app, 60);
        app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = Vec3::ZERO;
        // Long enough to fall asleep.
        steps(&mut app, 400);
        let end = app.world().get::<Transform>(character).unwrap().translation;
        assert!((end.x - 3.0).abs() < 0.2, "play {play}: walked to {end}");
        ends.push(end);
        app.world_mut().entity_mut(character).insert(CharacterState::default());
        stop_and_put_back(&mut app, character, start);
    }
    assert!(ends.iter().all(|end| end.distance(ends[0]) < 0.02), "every play is the same: {ends:?}");
}

/// The gate a script is opening.
#[derive(Resource)]
struct Opening(Entity);

/// A gate: a kinematic body the game moves. What stands in its way feels it.
#[test]
fn a_gate_that_slept_still_pushes_in_the_next_play() {
    let mut app = app();
    app.add_systems(
        FixedUpdate,
        (|opening: Res<Opening>, mut gates: Query<&mut Transform>| gates.get_mut(opening.0).unwrap().translation.x += 1.0 / 30.0)
            .before(PhysicsSystems)
            .run_if(resource_exists::<Opening>),
    );
    floor(&mut app);
    let start = Vec3::new(0.0, 0.0, 1.0);
    let gate = app
        .world_mut()
        .spawn((RigidBody::Kinematic, Collider::Cuboid { size: Vec3::new(0.2, 4.0, 1.9) }, Transform::from_translation(start)))
        .id();
    let ball_start = Vec3::new(1.0, 0.0, 0.5);
    let ball = app.world_mut().spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.5 }, Transform::from_translation(ball_start))).id();
    for play in 0..3 {
        app.world_mut().resource_mut::<Time<Virtual>>().unpause();
        steps(&mut app, 400);
        app.world_mut().insert_resource(Opening(gate));
        steps(&mut app, 60);
        app.world_mut().remove_resource::<Opening>();
        let pushed = app.world().get::<Transform>(ball).unwrap().translation.x;
        assert!(pushed > 2.4, "play {play}: the gate went to 2 m, the ball is at {pushed}");
        let seen = app
            .world_mut()
            .run_system_once(|query: PhysicsQuery| query.raycast(Vec3::new(-5.0, 1.5, 1.0), Dir3::X, 100.0, &QueryFilter::default()).map(|hit| hit.point.x))
            .unwrap();
        assert!(seen.is_some_and(|x| (x - 1.9).abs() < 0.1), "play {play}: the gate is seen at {seen:?}");
        steps(&mut app, 400);
        app.world_mut().resource_mut::<Time<Virtual>>().pause();
        app.world_mut().entity_mut(ball).insert(Transform::from_translation(ball_start));
        stop_and_put_back(&mut app, gate, start);
    }
}

/// How many bodies Rapier says are awake, and how many it really moves.
fn awake(app: &mut App) -> (usize, usize) {
    app.world_mut()
        .run_system_once(|context: rp::ReadRapierContext| {
            let context = context.single().unwrap();
            let said = context.rigidbody_set.bodies.iter().filter(|(_, body)| !body.is_fixed() && !body.is_sleeping()).count();
            (said, context.simulation.islands.num_active_bodies())
        })
        .unwrap()
}

/// Bodies of every kind, asleep at Stop: at Play all that Rapier calls awake is moved.
#[test]
fn what_is_awake_after_stop_is_moved() {
    let mut app = app();
    floor(&mut app);
    let mut bodies = Vec::new();
    for i in 0..4 {
        let at = Vec3::new(i as f32 * 3.0, 0.0, 0.5);
        let mut body = app.world_mut().spawn((RigidBody::Dynamic, Collider::Cuboid { size: Vec3::ONE }, Transform::from_translation(at)));
        if i % 2 == 0 {
            body.insert(Velocity::default());
        }
        bodies.push((body.id(), at));
    }
    steps(&mut app, 600);
    assert_eq!(awake(&mut app), (0, 0), "all asleep at the end of the first Play");
    app.world_mut().resource_mut::<Time<Virtual>>().pause();
    for (body, at) in &bodies {
        app.world_mut().entity_mut(*body).insert(Transform::from_translation(*at + UP * 3.0));
    }
    steps(&mut app, 10);
    app.world_mut().resource_mut::<Time<Virtual>>().unpause();
    steps(&mut app, 2);
    assert_eq!(awake(&mut app), (4, 4));
    steps(&mut app, 60);
    for (body, at) in &bodies {
        let z = app.world().get::<Transform>(*body).unwrap().translation.z;
        assert!(z < at.z + 1.0, "it falls again: {z}");
    }
}

#[test]
fn play_and_stop_systems_initialize() {
    IntoSystem::into_system(show_to_queries).initialize(&mut World::new());
}

/// Between two Plays the rays follow what the editor moves, resizes, adds and deletes.
#[test]
fn rays_follow_the_level_while_time_is_paused() {
    let mut app = app();
    floor(&mut app);
    let gate = app.world_mut().spawn((RigidBody::Kinematic, Collider::Cuboid { size: Vec3::ONE }, Transform::from_xyz(3.0, 0.0, 1.0))).id();
    steps(&mut app, 300);
    app.world_mut().resource_mut::<Time<Virtual>>().pause();
    steps(&mut app, 2);
    let seen = |app: &mut App, y: f32| {
        app.world_mut()
            .run_system_once(move |query: PhysicsQuery| query.raycast(Vec3::new(-5.0, y, 1.0), Dir3::X, 100.0, &QueryFilter::default()).map(|hit| hit.point.x))
            .unwrap()
    };
    assert!((seen(&mut app, 0.0).unwrap() - 2.5).abs() < 0.01);
    // A Play takes it elsewhere, Stop brings it back to the same place.
    app.world_mut().resource_mut::<Time<Virtual>>().unpause();
    app.world_mut().get_mut::<Transform>(gate).unwrap().translation = Vec3::new(8.0, 5.0, 1.0);
    steps(&mut app, 5);
    assert_eq!(seen(&mut app, 0.0), None);
    stop_and_put_back(&mut app, gate, Vec3::new(3.0, 0.0, 1.0));
    assert!((seen(&mut app, 0.0).unwrap() - 2.5).abs() < 0.01, "back after Stop");
    app.world_mut().get_mut::<Transform>(gate).unwrap().translation = Vec3::new(8.0, 5.0, 1.0);
    steps(&mut app, 2);
    assert_eq!(seen(&mut app, 0.0), None, "it is no longer there");
    assert!((seen(&mut app, 5.0).unwrap() - 7.5).abs() < 0.01, "moved");
    app.world_mut().entity_mut(gate).insert(Collider::Cuboid { size: Vec3::splat(2.0) });
    steps(&mut app, 2);
    assert!((seen(&mut app, 5.0).unwrap() - 7.0).abs() < 0.01, "larger");
    app.world_mut().despawn(gate);
    let other = app.world_mut().spawn((RigidBody::Static, Collider::Cuboid { size: Vec3::ONE }, Transform::from_xyz(0.0, -5.0, 1.0))).id();
    steps(&mut app, 2);
    assert_eq!(seen(&mut app, 5.0), None, "deleted");
    assert!((seen(&mut app, -5.0).unwrap() + 0.5).abs() < 0.01, "added");
    // The same once time runs.
    app.world_mut().resource_mut::<Time<Virtual>>().unpause();
    steps(&mut app, 5);
    assert_eq!(seen(&mut app, 5.0), None);
    assert!((seen(&mut app, -5.0).unwrap() + 0.5).abs() < 0.01);
    app.world_mut().despawn(other);
}

/// A kinematic body carried a little at every frame by the game, in `Update`,
/// moves in physics too, turns and pushes; one moved in `FixedUpdate` still does.
#[test]
fn a_kinematic_body_moved_in_update_pushes() {
    #[derive(Component)]
    struct Carried;
    for (frames_per_second, in_fixed) in [(60.0, false), (144.0, false), (31.0, false), (144.0, true)] {
        let mut app = app();
        app.finish();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / frames_per_second)));
        floor(&mut app);
        let carry = |mut carried: Query<&mut Transform, With<Carried>>, time: Res<Time>| {
            for mut transform in &mut carried {
                transform.translation.x += time.delta_secs();
                transform.rotate_z(0.1 * time.delta_secs());
            }
        };
        if in_fixed {
            app.add_systems(FixedUpdate, carry.before(PhysicsSystems));
        } else {
            app.add_systems(Update, carry);
        }
        let plate = app
            .world_mut()
            .spawn((Carried, RigidBody::Kinematic, Collider::Cuboid { size: Vec3::ONE }, Transform::from_xyz(0.0, 0.0, 0.55)))
            .id();
        let crate_ = app.world_mut().spawn((RigidBody::Dynamic, Collider::Cuboid { size: Vec3::ONE }, Transform::from_xyz(1.5, 0.0, 0.5))).id();
        steps(&mut app, (2.0 * frames_per_second) as usize);
        let at = |entity: Entity| *app.world().get::<Transform>(entity).unwrap();
        let what = format!("{frames_per_second} fps, fixed: {in_fixed}");
        assert!((at(plate).translation.x - 2.0).abs() < 0.08, "{what}: {}", at(plate).translation);
        assert!((at(plate).rotation.to_euler(EulerRot::ZYX).0 - 0.2).abs() < 0.02, "{what}");
        assert!(at(crate_).translation.x > 2.8, "{what}: pushed to {}", at(crate_).translation);
    }
}

#[test]
fn the_system_that_keeps_moved_bodies_starts() {
    IntoSystem::into_system(reset_easing_on_teleport).initialize(&mut World::new());
}

/// A platform that slides, turns, goes up and comes down takes along who stands on it,
/// who walks on it at their own speed.
#[test]
fn a_moving_platform_carries_a_character() {
    #[derive(Component)]
    struct Moves(Vec3, f32);
    for (speed, turn, child) in [(RIGHT * 2.0, 0.0, false), (UP * 2.0, 0.0, false), (-UP * 2.0, 0.0, false), (Vec3::ZERO, 0.5, false), (RIGHT * 3.0 + UP, 0.0, true)] {
        let mut app = app();
        app.add_systems(
            FixedUpdate,
            (|mut platforms: Query<(&mut Transform, &Moves)>, time: Res<Time>| {
                for (mut transform, moves) in &mut platforms {
                    transform.translation += moves.0 * time.delta_secs();
                    transform.rotate_z(moves.1 * time.delta_secs());
                }
            })
            .before(CharacterSystems),
        );
        let platform = app.world_mut().spawn((Moves(Vec3::ZERO, 0.0), RigidBody::Kinematic, Transform::from_xyz(0.0, 0.0, 10.0))).id();
        let slab = Collider::Cuboid { size: Vec3::new(6.0, 6.0, 0.4) };
        if child {
            app.world_mut().spawn((slab, Transform::from_xyz(0.0, 0.0, -0.2), ChildOf(platform)));
        } else {
            app.world_mut().entity_mut(platform).insert(slab);
        }
        let top = if child { 10.0 } else { 10.2 };
        let character = app.world_mut().spawn((CharacterController::default(), Transform::from_xyz(1.0, 0.0, top + 0.95))).id();
        steps(&mut app, 40);
        let place = |app: &App, entity: Entity| *app.world().get::<Transform>(entity).unwrap();
        let on = |app: &App| place(app, platform).compute_affine().inverse().transform_point3(place(app, character).translation);
        let before = on(&app);
        app.world_mut().get_mut::<Moves>(platform).unwrap().0 = speed;
        app.world_mut().get_mut::<Moves>(platform).unwrap().1 = turn;
        let what = format!("{speed} turning {turn}, child {child}");
        for step in 0..90 {
            app.update();
            assert!(app.world().get::<CharacterState>(character).unwrap().grounded, "{what}: in the air at step {step}");
        }
        let after = on(&app);
        assert!(after.distance(before) < 0.08, "{what}: stood at {before}, now at {after}");
        let state = *app.world().get::<CharacterState>(character).unwrap();
        assert!(state.velocity.length() < 0.05, "{what}: {state:?}");
        // Walking across it, at its own speed.
        app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = -FORWARD;
        steps(&mut app, 60);
        let walked = on(&app) - after;
        let own = app.world().get::<CharacterState>(character).unwrap().velocity;
        assert!((own + FORWARD).length() < 0.05, "{what}: {own}");
        if turn == 0.0 {
            assert!((walked + FORWARD).length() < 0.1, "{what}: walked {walked}");
        }
    }
}

/// A volume that stands still notices a character, which is kinematic.
#[test]
fn a_character_sets_off_a_volume() {
    let mut app = app();
    floor(&mut app);
    let volume = app.world_mut().spawn((Sensor, Collider::Cuboid { size: Vec3::splat(2.0) }, Transform::from_xyz(3.0, 0.0, 1.0))).id();
    let character = app.world_mut().spawn((CharacterController::default(), Transform::from_xyz(0.0, 0.0, 0.95))).id();
    #[derive(Resource, Default)]
    struct Seen(Vec<(bool, Entity, Entity)>);
    app.init_resource::<Seen>().add_systems(
        Update,
        |mut entered: MessageReader<TriggerEntered>, mut exited: MessageReader<TriggerExited>, mut seen: ResMut<Seen>| {
            seen.0.extend(entered.read().map(|m| (true, m.sensor, m.other)));
            seen.0.extend(exited.read().map(|m| (false, m.sensor, m.other)));
        },
    );
    steps(&mut app, 10);
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = FORWARD * 4.0;
    steps(&mut app, 120);
    assert_eq!(app.world().resource::<Seen>().0, [(true, volume, character), (false, volume, character)]);
}

/// Rapier's own write-back turned the scale of the parent: a body under an object that is
/// turned and stretched was shown somewhere else (#123).
#[test]
fn a_body_under_a_turned_and_scaled_parent_falls_straight_down() {
    for scale in [Vec3::ONE, Vec3::new(1.0, 2.0, 4.0)] {
        let mut app = app();
        floor(&mut app);
        let parent = Transform::from_xyz(3.0, -2.0, 1.0).with_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)).with_scale(scale);
        let parent = app.world_mut().spawn(parent).id();
        let body = app.world_mut().spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.5 }, Transform::from_xyz(1.0, 0.5, 1.0), ChildOf(parent))).id();
        app.update();
        let start = app.world().get::<GlobalTransform>(body).unwrap().translation();
        // Still in the air: a stretched sphere topples when it lands on its tip.
        steps(&mut app, 25);
        let at = app.world().get::<GlobalTransform>(body).unwrap().translation();
        assert!((at.truncate() - start.truncate()).length() < 0.02, "scale {scale}: from {start} to {at}");
        assert!(at.z < start.z - 0.2, "scale {scale}: from {start} to {at}");
        let handle = app.world().get::<rp::RapierRigidBodyHandle>(body).unwrap().0;
        let mut physics = app.world_mut().query::<&rp::RapierRigidBodySet>();
        let real = physics.single(app.world()).unwrap().bodies.get(handle).unwrap().translation();
        assert!(at.distance(real) < 1e-3, "scale {scale}: shown at {at}, really at {real}");
    }
}

/// A jump pad, water, an explosion: they push bodies that were there long before.
#[test]
fn forces_added_to_a_body_that_is_there_know_its_mass() {
    let mut app = app();
    floor(&mut app);
    let body = app.world_mut().spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.5 }, Transform::from_xyz(0.0, 0.0, 0.5))).id();
    steps(&mut app, 30);
    app.world_mut().entity_mut(body).insert(Forces::default());
    steps(&mut app, 3);
    let mut forces = app.world_mut().get_mut::<Forces>(body).unwrap();
    let mass = forces.mass();
    assert!(mass > 0.1, "{mass}");
    forces.add_impulse(UP * 5.0 * mass);
    steps(&mut app, 10);
    let height = app.world().get::<Transform>(body).unwrap().translation.z;
    assert!(height > 0.9, "{height}");
}

#[test]
fn a_character_walks_through_what_its_layers_ignore() {
    const GLASS: u32 = 1 << 3;
    let mut app = app();
    floor(&mut app);
    app.world_mut().spawn((
        RigidBody::Static,
        Collider::Cuboid { size: Vec3::new(0.5, 10.0, 4.0) },
        CollisionLayers::new(GLASS, u32::MAX),
        Transform::from_xyz(2.0, 0.0, 2.0),
    ));
    let character = app
        .world_mut()
        .spawn((
            CharacterController::default(),
            Collider::Capsule { radius: 0.4, height: 1.8 },
            CharacterInput { velocity: FORWARD * 3.0, ..default() },
            Transform::from_xyz(0.0, 0.0, 0.95),
        ))
        .id();
    let x = |app: &App| app.world().get::<Transform>(character).unwrap().translation.x;
    steps(&mut app, 90);
    assert!(x(&app) < 1.5, "the wall stops it: {}", x(&app));
    app.world_mut().entity_mut(character).insert(CollisionLayers::new(1, !GLASS));
    steps(&mut app, 90);
    assert!(x(&app) > 3.5, "the wall is not there for it: {}", x(&app));
    // Without layers of its own it meets everything again.
    app.world_mut().get_mut::<Transform>(character).unwrap().translation.x = 0.0;
    app.world_mut().entity_mut(character).remove::<CollisionLayers>();
    steps(&mut app, 90);
    assert!(x(&app) < 1.5, "the wall is back: {}", x(&app));
}

/// What a game writes `.before(PhysicsSystems)` counts in the same step.
#[test]
fn a_velocity_written_before_the_step_moves_the_body_in_it() {
    let mut app = app();
    let body = app
        .world_mut()
        .spawn((RigidBody::Dynamic, Collider::Sphere { radius: 0.5 }, Damping { gravity_scale: 0.0, ..default() }, Velocity::default(), Transform::default()))
        .id();
    steps(&mut app, 3);
    #[derive(Resource, Default)]
    struct Steps(u32, f32);
    app.init_resource::<Steps>();
    app.add_systems(FixedUpdate, (|mut bodies: Query<&mut Velocity>| bodies.single_mut().unwrap().linear.x += 6.0).before(PhysicsSystems));
    app.add_systems(
        FixedUpdate,
        (|bodies: Query<&Transform, With<Velocity>>, mut seen: ResMut<Steps>| {
            if seen.0 == 0 {
                seen.1 = bodies.single().unwrap().translation.x;
            }
            seen.0 += 1;
        })
        .after(PhysicsSystems),
    );
    steps(&mut app, 2);
    let seen = app.world().resource::<Steps>();
    assert!((seen.1 - 0.1).abs() < 0.01, "{} after the first of {} steps", seen.1, seen.0);
    let _ = body;
}

/// A character that the game turns at the fixed step is drawn turning at every frame; one
/// that is turned between the steps is drawn as it is.
#[test]
fn a_character_is_drawn_turning_between_fixed_steps() {
    #[derive(Resource)]
    struct Turning(bool);
    let mut app = app();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 240.0)));
    floor(&mut app);
    app.insert_resource(Turning(true)).add_systems(
        FixedUpdate,
        (|mut characters: Query<&mut Transform, With<CharacterController>>, turning: Res<Turning>| {
            for mut transform in characters.iter_mut().filter(|_| turning.0) {
                transform.rotate_z(0.1);
            }
        })
        .before(CharacterSystems),
    );
    let character = app.world_mut().spawn((CharacterController::default(), Transform::from_xyz(0.0, 0.0, 1.2))).id();
    steps(&mut app, 60);
    let shown = |app: &App| app.world().get::<GlobalTransform>(character).unwrap().rotation();
    let mut before = shown(&app);
    for frame in 0..60 {
        app.update();
        let turn = before.angle_between(shown(&app));
        assert!((turn - 0.025).abs() < 0.004, "frame {frame}: {turn}");
        before = shown(&app);
    }
    app.insert_resource(Turning(false));
    steps(&mut app, 12);
    let asked = Quat::from_rotation_z(2.0);
    app.world_mut().get_mut::<Transform>(character).unwrap().rotation = asked;
    app.update();
    assert!(shown(&app).angle_between(asked) < 1e-3);
    steps(&mut app, 8);
    assert!(shown(&app).angle_between(asked) < 1e-3);
}

/// The clip moves the character as much as it weighs, and the game the rest.
#[test]
fn root_motion_is_mixed_with_what_the_character_wants() {
    let input = CharacterInput { velocity: FORWARD * 4.0, root_motion: RootMotion { velocity: RIGHT * 2.0, weight: 0.5, ..default() }, ..default() };
    assert_eq!(input.wanted(), Vec2::new(2.0, 2.0));
    assert_eq!(CharacterInput { velocity: FORWARD * 4.0, ..default() }.wanted(), Vec2::new(4.0, 0.0));
}

/// A clip turns a character at its steps: all of the turn is there at any frame rate, and it
/// is drawn between them.
#[test]
fn root_motion_turns_a_character_between_fixed_steps() {
    let mut app = app();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 240.0)));
    floor(&mut app);
    let character = app.world_mut().spawn((CharacterController::default(), Transform::from_xyz(0.0, 0.0, 1.2))).id();
    steps(&mut app, 60);
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().root_motion.turning = 1.2;
    steps(&mut app, 12);
    let shown = |app: &App| app.world().get::<GlobalTransform>(character).unwrap().rotation();
    let (first, mut before) = (shown(&app), shown(&app));
    for frame in 0..240 {
        app.update();
        let turn = before.angle_between(shown(&app));
        assert!((turn - 1.2 / 240.0).abs() < 1e-3, "frame {frame}: {turn}");
        before = shown(&app);
    }
    assert!((first.angle_between(before) - 1.2).abs() < 0.03, "{}", first.angle_between(before));
}

/// How far a platform took who stands on it, as it is drawn: each frame its part.
#[test]
fn what_a_platform_does_is_told_frame_by_frame() {
    #[derive(Component)]
    struct Platform;
    let mut app = app();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 144.0)));
    app.add_systems(FixedUpdate, (|time: Res<Time>, mut platforms: Query<&mut Transform, With<Platform>>| platforms.iter_mut().for_each(|mut t| t.translation.y += 2.0 * time.delta_secs())).before(CharacterSystems));
    app.world_mut().spawn((Platform, RigidBody::Kinematic, Collider::Cuboid { size: Vec3::new(4.0, 4.0, 1.0) }, Transform::from_xyz(0.0, 0.0, -0.5)));
    let character = app.world_mut().spawn((CharacterController::default(), Transform::from_xyz(0.0, 0.0, 0.95))).id();
    steps(&mut app, 60);
    let shown = |app: &App| app.world().get::<GlobalTransform>(character).unwrap().translation();
    let mut before = shown(&app);
    for frame in 0..100 {
        app.update();
        let taken = app.world().get::<StandingOn>(character).unwrap().taken;
        let moved = shown(&app) - before;
        assert!(moved.y > 0.005 && taken.distance(moved) < 1e-3, "frame {frame}: {taken} {moved}");
        before = shown(&app);
    }
}

/// On a client a body goes where the server says: no gravity, no push moves it, and it
/// still stops who walks into it. When it is no longer a copy it falls again.
#[test]
fn a_copied_body_is_only_shown() {
    let mut app = app();
    floor(&mut app);
    let place = Transform::from_xyz(3.0, 0.0, 4.0);
    let crate_ = app.world_mut().spawn((RigidBody::Dynamic, Collider::Cuboid { size: Vec3::splat(2.0) }, oxide_net::Copied, place)).id();
    let character = app.world_mut().spawn((CharacterController::default(), Transform::from_xyz(0.0, 0.0, 1.0))).id();
    steps(&mut app, 30);
    assert_eq!(app.world().get::<Transform>(crate_).unwrap().translation, place.translation);
    app.world_mut().get_mut::<Transform>(crate_).unwrap().translation.z = 1.0;
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = FORWARD * 5.0;
    steps(&mut app, 60);
    let at = app.world().get::<Transform>(character).unwrap().translation;
    assert!((1.4..1.7).contains(&at.x), "stopped by it: {at}");
    assert_eq!(app.world().get::<Transform>(crate_).unwrap().translation, Vec3::new(3.0, 0.0, 1.0));
    app.world_mut().get_mut::<Transform>(crate_).unwrap().translation.z = 4.0;
    app.world_mut().entity_mut(crate_).remove::<oxide_net::Copied>();
    steps(&mut app, 60);
    assert!(app.world().get::<Transform>(crate_).unwrap().translation.z < 1.1);
}

/// A copied character goes where it is put, whatever its input says.
#[test]
fn a_copied_character_does_not_walk() {
    let mut app = app();
    floor(&mut app);
    let character = app.world_mut().spawn((CharacterController::default(), oxide_net::Copied, Transform::from_xyz(0.0, 0.0, 3.0))).id();
    app.world_mut().get_mut::<CharacterInput>(character).unwrap().velocity = FORWARD * 5.0;
    steps(&mut app, 30);
    assert_eq!(app.world().get::<Transform>(character).unwrap().translation, Vec3::new(0.0, 0.0, 3.0));
}

/// The game lets go of a crate that was only an obstacle (#153).
#[test]
fn a_body_added_after_its_collider_falls() {
    let mut app = app();
    floor(&mut app);
    let crate_ = app.world_mut().spawn((Collider::Cuboid { size: Vec3::ONE }, Mass(20.0), Forces::default(), Transform::from_xyz(0.0, 0.0, 5.0))).id();
    steps(&mut app, 10);
    assert_eq!(app.world().get::<Transform>(crate_).unwrap().translation.z, 5.0);
    app.world_mut().entity_mut(crate_).insert(RigidBody::Dynamic);
    steps(&mut app, 180);
    let world = app.world();
    let (at, mass) = (world.get::<Transform>(crate_).unwrap().translation, world.get::<Forces>(crate_).unwrap().mass());
    assert!(at.distance(UP * 0.5) < 0.05, "it lies on the floor: {at}");
    assert!((mass - 20.0).abs() < 1e-3, "{mass}");
}

#[test]
fn a_body_takes_the_colliders_below_it_and_leaves_those_of_others() {
    let mut app = app();
    floor(&mut app);
    // A table of two legs, each beside the middle, and something with a body of its own on it.
    let table = app.world_mut().spawn((Forces::default(), Transform::from_xyz(0.0, 0.0, 3.0))).id();
    for y in [-1.0, 1.0] {
        app.world_mut().spawn((Collider::Cuboid { size: Vec3::ONE }, Mass(5.0), Transform::from_xyz(0.0, y, 0.0), ChildOf(table)));
    }
    let fixed = (RigidBody::Static, Collider::Cuboid { size: Vec3::splat(0.2) }, Mass(100.0), Transform::from_xyz(0.0, 0.0, 9.0), ChildOf(table));
    app.world_mut().spawn(fixed);
    steps(&mut app, 5);
    app.world_mut().entity_mut(table).insert(RigidBody::Dynamic);
    steps(&mut app, 180);
    let world = app.world();
    let (at, mass) = (world.get::<Transform>(table).unwrap(), world.get::<Forces>(table).unwrap().mass());
    assert!(at.translation.distance(UP * 0.5) < 0.05 && (at.rotation * UP).z > 0.999, "it stands on its legs: {at:?}");
    assert!((mass - 10.0).abs() < 1e-3, "{mass}");
}

/// The bed under the water is measured again where a rock came or went, and not because
/// somebody walks (#158).
#[test]
fn only_what_stands_still_changes_the_still_world() {
    let mut app = app();
    fn changes(app: &mut App, n: usize) -> Vec<Rect> {
        // Read at every frame, as a system does: a message lasts two.
        let mut all = Vec::new();
        for _ in 0..n {
            steps(app, 1);
            all.extend(app.world_mut().resource_mut::<Messages<StillChanged>>().drain().map(|change| change.0));
        }
        all
    }
    let near = |rect: &Rect, center: Vec2, side: f32| rect.center().distance(center) < 0.01 && (rect.size() - Vec2::splat(side)).length() < 0.02;
    floor(&mut app);
    let cube = Collider::Cuboid { size: Vec3::ONE };
    let rock = app.world_mut().spawn((cube, Transform::from_xyz(8.0, 0.0, 0.5))).id();
    app.world_mut().spawn((RigidBody::Dynamic, cube, Transform::from_xyz(-4.0, 0.0, 6.0)));
    let lift = app.world_mut().spawn((RigidBody::Kinematic, cube, Transform::from_xyz(-8.0, 0.0, 0.5))).id();
    app.world_mut().spawn((Sensor, cube, Transform::from_xyz(-8.0, 8.0, 0.5)));
    let arrived = changes(&mut app, 3);
    assert!(arrived.iter().any(|rect| near(rect, Vec2::ZERO, 40.0)) && arrived.iter().any(|rect| near(rect, Vec2::new(8.0, 0.0), 1.0)), "{arrived:?}");
    assert!(arrived.iter().all(|rect| rect.center().x > -1.0), "{arrived:?}");
    // The crate falls and the lift goes up: nothing.
    for _ in 0..20 {
        app.world_mut().get_mut::<Transform>(lift).unwrap().translation.z += 0.05;
        assert_eq!(changes(&mut app, 1), []);
    }
    // Written again where it was: nothing. Put elsewhere: here and there.
    app.world_mut().get_mut::<Transform>(rock).unwrap().set_changed();
    assert_eq!(changes(&mut app, 2), []);
    app.world_mut().get_mut::<Transform>(rock).unwrap().translation.y = 5.0;
    let moved = changes(&mut app, 2);
    assert!(moved.iter().any(|rect| near(rect, Vec2::new(8.0, 0.0), 1.0)) && moved.iter().any(|rect| near(rect, Vec2::new(8.0, 5.0), 1.0)), "{moved:?}");
    // Let go it is no longer part of the world that stands still, and neither when it falls.
    app.world_mut().entity_mut(rock).insert(RigidBody::Dynamic);
    let freed = changes(&mut app, 1);
    assert!(freed.iter().any(|rect| near(rect, Vec2::new(8.0, 5.0), 1.0)), "{freed:?}");
    assert_eq!(changes(&mut app, 10), []);
    // While the game is stopped too, as in the editor.
    app.world_mut().resource_mut::<Time<Virtual>>().pause();
    let pier = app.world_mut().spawn((cube, Transform::from_xyz(3.0, 3.0, 0.5))).id();
    assert!(changes(&mut app, 3).iter().any(|rect| near(rect, Vec2::splat(3.0), 1.0)));
    app.world_mut().despawn(pier);
    assert!(changes(&mut app, 3).iter().any(|rect| near(rect, Vec2::splat(3.0), 1.0)));
}

/// The walls of a level are where the game put them, to the last digit, also under a parent
/// whose coordinates they would come back from with another one.
#[test]
fn a_body_that_stands_still_keeps_the_transform_the_game_gave_it() {
    #[derive(Resource, Default)]
    struct Written(usize);
    fn count(mut written: ResMut<Written>, bodies: Query<(), (With<RigidBody>, Changed<Transform>)>) {
        written.0 += bodies.iter().count();
    }
    let mut app = app();
    app.init_resource::<Written>().add_systems(Last, count);
    let parent = Transform::from_xyz(31.7, -12.3, 1.1).with_rotation(Quat::from_euler(EulerRot::ZYX, 0.7, 0.2, -0.4)).with_scale(Vec3::splat(1.3));
    let parent = app.world_mut().spawn(parent).id();
    let given = |index: usize| {
        let index = index as f32;
        Transform::from_xyz(index * 0.37, index * 1.13, 0.21).with_rotation(Quat::from_rotation_z(index * 0.31))
    };
    let shape = || Collider::Cylinder { radius: 0.3, height: 0.2 };
    let tyres: Vec<Entity> = (0..200).map(|index| app.world_mut().spawn((RigidBody::Static, shape(), given(index), ChildOf(parent))).id()).collect();
    app.update();
    app.world_mut().resource_mut::<Written>().0 = 0;
    steps(&mut app, 20);
    assert_eq!(app.world().resource::<Written>().0, 0, "written again");
    for (index, tyre) in tyres.iter().enumerate() {
        assert_eq!(*app.world().get::<Transform>(*tyre).unwrap(), given(index));
    }
    // Moved by the game they are there, and stay.
    app.world_mut().get_mut::<Transform>(tyres[3]).unwrap().translation.z = 2.0;
    steps(&mut app, 20);
    assert_eq!(app.world().get::<Transform>(tyres[3]).unwrap().translation.z, 2.0);
    let handle = app.world().get::<rp::RapierRigidBodyHandle>(tyres[3]).unwrap().0;
    let at = app.world().get::<GlobalTransform>(tyres[3]).unwrap().translation();
    let mut physics = app.world_mut().query::<&rp::RapierRigidBodySet>();
    assert!(physics.single(app.world()).unwrap().bodies.get(handle).unwrap().translation().distance(at) < 1e-3);
}

/// A car that turns in the air, with its weight off its origin, and how fast it has thought a
/// point of it goes, before each step.
fn turning_car(app: &mut App) -> Entity {
    app.init_resource::<Fastest>();
    fn drive(cars: Query<(&Forces, &Transform)>, mut fastest: ResMut<Fastest>) {
        for (forces, at) in &cars {
            fastest.0 = fastest.0.max(forces.velocity_at(at.transform_point(Vec3::X)).length());
        }
    }
    app.add_systems(FixedUpdate, drive.before(PhysicsSystems));
    app.world_mut().resource_mut::<PhysicsSettings>().gravity = Vec3::ZERO;
    app.update();
    let car = app.world_mut().spawn((RigidBody::Dynamic, Velocity { linear: Vec3::ZERO, angular: UP * 2.0 }, Forces::default(), Transform::from_xyz(0.0, 0.0, 5.0))).id();
    app.world_mut().spawn((Collider::Cuboid { size: Vec3::ONE }, Transform::from_xyz(0.0, 0.0, -0.5), ChildOf(car)));
    steps(app, 10);
    car
}

#[derive(Resource, Default)]
struct Fastest(f32);

#[test]
fn a_body_moved_by_the_game_takes_its_centre_of_mass_along() {
    let mut app = app();
    let car = turning_car(&mut app);
    let before = app.world().resource::<Fastest>().0;
    assert!(before > 1.0 && before < 3.0, "{before}");
    app.world_mut().get_mut::<Transform>(car).unwrap().translation = Vec3::new(400.0, -250.0, 5.0);
    steps(&mut app, 5);
    let after = app.world().resource::<Fastest>().0;
    assert!(after < 3.0, "the arm was as long as the way: {after} m/s");
    let (forces, at) = (app.world().get::<Forces>(car).unwrap(), app.world().get::<Transform>(car).unwrap());
    assert!((at.translation - Vec3::new(400.0, -250.0, 5.0)).length() < 0.1 && (forces.center_of_mass() - at.translation + UP * 0.5).length() < 0.1);
    // What the game wrote in the velocity is there before the step too.
    app.world_mut().get_mut::<Velocity>(car).unwrap().linear = FORWARD * 30.0;
    app.update();
    assert!(app.world().resource::<Fastest>().0 > 27.0);
}

/// Where the next step puts the bodies with `Forces`.
#[derive(Resource, Default)]
struct Goes(Option<Vec3>);

fn jump(mut goes: ResMut<Goes>, mut bodies: Query<&mut Transform, With<Forces>>) {
    let Some(to) = goes.0.take() else { return };
    bodies.iter_mut().for_each(|mut at| at.translation = to);
}

/// Two equal pushes up, one on each side: they lift the car and do not turn it.
fn lift(mut cars: Query<(&mut Forces, &Transform)>) {
    for (mut forces, at) in &mut cars {
        let push = UP * forces.mass();
        for side in [Vec3::X, Vec3::NEG_X] {
            forces.add_force_at(push, at.transform_point(side));
            forces.add_impulse_at(push * 0.01, at.transform_point(side));
        }
    }
}

#[test]
fn a_force_acts_where_the_body_was_put_in_the_same_step() {
    let mut app = app();
    let car = turning_car(&mut app);
    app.init_resource::<Goes>().add_systems(FixedUpdate, (jump, lift).chain().before(PhysicsSystems));
    steps(&mut app, 5);
    let turns = |app: &App| app.world().get::<Velocity>(car).unwrap().angular;
    assert!(turns(&app).distance(UP * 2.0) < 0.01, "{}", turns(&app));
    let to = Vec3::new(400.0, -250.0, 5.0);
    app.world_mut().resource_mut::<Goes>().0 = Some(to);
    steps(&mut app, 5);
    assert!(turns(&app).distance(UP * 2.0) < 0.01, "turned about where it was: {}", turns(&app));
    assert!(app.world().get::<Transform>(car).unwrap().translation.distance(to) < 2.0);
}

#[test]
fn the_velocity_of_a_point_follows_within_a_step_when_it_is_asked_to() {
    #[derive(Resource, Default)]
    struct Worst(f32, f32);
    fn look(cars: Query<(&Forces, &Transform, &GlobalTransform, &Children)>, wheels: Query<&GlobalTransform>, mut worst: ResMut<Worst>) {
        for (forces, at, global, children) in &cars {
            worst.0 = worst.0.max(forces.velocity_at(at.transform_point(Vec3::X)).length());
            let wheel = wheels.get(children[0]).unwrap().translation();
            worst.1 = worst.1.max(global.translation().distance(at.translation)).max(wheel.distance(at.transform_point(UP * -0.5)));
        }
    }
    let mut app = app();
    let car = turning_car(&mut app);
    app.init_resource::<Goes>().init_resource::<Worst>().add_systems(FixedUpdate, (jump, follow_moved_bodies, look).chain().before(PhysicsSystems));
    app.world_mut().resource_mut::<Goes>().0 = Some(Vec3::new(400.0, -250.0, 5.0));
    steps(&mut app, 5);
    let worst = app.world().resource::<Worst>();
    assert!(worst.0 > 1.0 && worst.0 < 3.0 && worst.1 < 1e-3, "{} m/s, {} m", worst.0, worst.1);
    // The same within the step in which it is placed.
    fn back(mut commands: Commands, cars: Query<Entity, With<Forces>>, mut done: Local<bool>) {
        if !std::mem::replace(&mut *done, true) {
            cars.iter().for_each(|car| _ = commands.entity(car).place_body(UP * 5.0, Quat::IDENTITY));
        }
    }
    app.add_systems(FixedUpdate, back.before(jump));
    steps(&mut app, 5);
    let worst = app.world().resource::<Worst>();
    assert!(worst.0 < 3.0 && worst.1 < 1e-3, "{} m/s, {} m", worst.0, worst.1);
    assert!(app.world().get::<Transform>(car).unwrap().translation.distance(UP * 5.0) < 1e-3);
}

/// The games reckon the points they push on from either transform, and several steps may go by
/// between two pictures.
#[test]
fn a_fast_body_has_one_place_when_a_step_begins() {
    #[derive(Resource, Default)]
    struct Apart(f32, usize);
    fn compare(bodies: Query<(&Transform, &GlobalTransform, &Forces), Without<ChildOf>>, mut apart: ResMut<Apart>) {
        for (at, global, forces) in &bodies {
            let center = forces.center_of_mass().distance(global.transform_point(UP * -0.5));
            apart.0 = apart.0.max(global.translation().distance(at.translation)).max(center);
            apart.1 += 1;
        }
    }
    let mut app = app();
    let car = turning_car(&mut app);
    app.init_resource::<Apart>()
        .add_systems(FixedUpdate, (compare.before(PhysicsSystems), (|cars: Query<(&Transform, &Forces)>| {
            for (at, forces) in &cars {
                assert!(forces.center_of_mass().distance(at.transform_point(UP * -0.5)) < 1e-3, "after the step too");
            }
        }).after(PhysicsSystems)))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(2.4 / 60.0)));
    app.world_mut().get_mut::<Velocity>(car).unwrap().linear = FORWARD * 40.0;
    steps(&mut app, 20);
    let apart = app.world().resource::<Apart>();
    assert!(apart.1 > 40 && apart.0 < 1e-3, "{} m in {} steps", apart.0, apart.1);
}

/// Followed before every step it does not seem moved: it falls asleep.
#[test]
fn a_body_at_rest_below_something_turned_sleeps() {
    let mut app = app();
    floor(&mut app);
    let parent = app.world_mut().spawn(Transform::from_xyz(3.7, -2.3, 0.1).with_rotation(Quat::from_rotation_z(0.7)).with_scale(Vec3::splat(1.3))).id();
    let above = app.world_mut().spawn((Transform::from_xyz(0.31, 0.17, 0.0).with_rotation(Quat::from_rotation_z(0.33)), ChildOf(parent))).id();
    let crate_ = app.world_mut().spawn((RigidBody::Dynamic, Collider::Cuboid { size: Vec3::ONE }, Forces::default(), Transform::from_xyz(0.2, 0.1, 0.7), ChildOf(above))).id();
    steps(&mut app, 400);
    let handle = app.world().get::<rp::RapierRigidBodyHandle>(crate_).unwrap().0;
    let mut physics = app.world_mut().query::<&rp::RapierRigidBodySet>();
    assert!(physics.single(app.world()).unwrap().bodies.get(handle).unwrap().is_sleeping());
}

#[test]
fn a_body_that_is_placed_is_there_and_at_rest() {
    let mut app = app();
    let car = turning_car(&mut app);
    let parent = app.world_mut().spawn(Transform::from_xyz(3.0, 4.0, 0.0).with_rotation(Quat::from_rotation_z(0.8)).with_scale(Vec3::splat(2.0))).id();
    // Without a `Velocity`, and below something turned.
    let crate_ = app.world_mut().spawn((RigidBody::Dynamic, Collider::Cuboid { size: Vec3::ONE }, Transform::from_xyz(20.0, 0.0, 3.0), ChildOf(parent))).id();
    let platform = app.world_mut().spawn((RigidBody::Kinematic, Collider::Cuboid { size: Vec3::ONE }, Transform::from_xyz(-20.0, 0.0, 3.0))).id();
    steps(&mut app, 5);
    app.world_mut().get_mut::<Velocity>(car).unwrap().linear = Vec3::new(0.0, 40.0, 7.0);
    app.world_mut().entity_mut(crate_).insert(rp::ExternalImpulse { impulse: Vec3::X * 5000.0, torque_impulse: Vec3::ZERO });
    steps(&mut app, 3);
    app.world_mut().get_mut::<Forces>(car).unwrap().add_impulse(Vec3::splat(1000.0));
    let (to, turned) = (Vec3::new(90.0, 30.0, 8.0), Quat::from_rotation_z(1.1));
    for (index, body) in [car, crate_, platform].into_iter().enumerate() {
        app.world_mut().commands().entity(body).place_body(to + UP * 10.0 * index as f32, turned);
    }
    app.world_mut().flush();
    let see = |app: &App, body: Entity, index: usize| {
        let at = app.world().get::<GlobalTransform>(body).unwrap();
        let wanted = to + UP * 10.0 * index as f32;
        assert!(at.translation().distance(wanted) < 1e-2 && at.rotation().angle_between(turned) < 1e-2, "{index}: {at:?}");
    };
    for _ in 0..30 {
        [car, crate_, platform].into_iter().enumerate().for_each(|(index, body)| see(&app, body, index));
        app.update();
    }
    assert!(app.world().get::<Velocity>(car).unwrap().angular.length() < 1e-3);
    assert_eq!(app.world().get::<Transform>(crate_).unwrap().scale, Vec3::ONE);
    // No place: nothing happens.
    assert!(!place_body(app.world_mut(), car, Vec3::NAN, turned));
    see(&app, car, 0);
}

#[test]
fn a_character_that_is_placed_stays_there() {
    let mut app = app();
    floor(&mut app);
    let walker = app.world_mut().spawn((CharacterController::default(), Transform::from_xyz(0.0, 0.0, 1.2))).id();
    steps(&mut app, 20);
    // Near enough to be taken for the noise of the picture.
    let to = app.world().get::<Transform>(walker).unwrap().translation + FORWARD * 0.2;
    app.world_mut().commands().entity(walker).place_body(to, Quat::IDENTITY);
    steps(&mut app, 20);
    let at = app.world().get::<Transform>(walker).unwrap().translation;
    assert!(at.distance(to) < 0.03, "{at} instead of {to}");
}
