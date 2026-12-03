//! {{title}}: gioco creato dal template di OxideEngine.
//!
//! Avvio con hot-restart: `oxide-dev run .` (ricompila e riavvia a ogni
//! salvataggio, preservando le entità con un `Name`).

use bevy::prelude::*;
use oxide_runtime::{OxidePlugins, Shape};
use oxide_runtime::audio::prelude::*;
use oxide_runtime::renderer::material_graph::GraphMaterial;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::ui::prelude::*;
use oxide_runtime::renderer::materials::ShaderMaterial;
use oxide_runtime::renderer::vfx::ParticleEffect;

mod rotator;
mod stroller;

use oxide_runtime::animation::Animator;
use oxide_runtime::instances::AssetInstance;
use rotator::Rotator;
use stroller::Stroller;

fn main() {
    App::new()
        .add_plugins(OxidePlugins::new("{{title}}"))
        .add_plugins((rotator::plugin, stroller::plugin))
        // Menu principale e pausa standard (`Content/ui/screens/*.oxui`, da
        // modificare col UI Editor): il gioco parte dal menu, Esc mette in pausa.
        .insert_resource(StandardScreens { hud: None, match_over: None, ..default() })
        .add_input_context("gameplay", 0, true)
        .add_input_action(ActionDef::new("pause", ActionKind::Button, "gameplay").bind(KeyCode::Escape).bind(GamepadButton::Start))
        .add_systems(Startup, setup)
        .add_systems(Update, pause_on_escape)
        .run();
}

/// In partita, l'azione `pause` (Esc, Start) apre il menu di pausa.
fn pause_on_escape(actions: Res<ActionState>, state: Res<State<GameState>>, mut flow: MessageWriter<GameFlow>) {
    if *state.get() == GameState::Playing && actions.just_pressed("pause") {
        flow.write(GameFlow::Pause);
    }
}

fn setup(mut commands: Commands) {
    // Il `Name` è l'identità con cui l'hot-restart ritrova l'entità dopo il riavvio.
    // Forme e colori sono componenti di dati (`Shape`, `BaseColor`): una mesh
    // creata con `meshes.add(...)` non si salva nelle scene e, ricaricata la
    // scena, l'entità resterebbe senza mesh.
    // Il materiale è uno shader del Content (`Content/shaders/pulse.wesl`):
    // modificandolo con l'editor aperto, il cubo cambia subito.
    // Il cubo ronza piano (`Content/audio/hum.wav`, audio spaziale): il volume
    // cala allontanandosi e il suono si sposta fra le orecchie girando la camera.
    commands.spawn((
        Name::new("Cube"),
        Rotator { speed: 1.0 },
        Shape::Cuboid { size: Vec3::ONE },
        ShaderMaterial {
            shader: "shaders/pulse.wesl".into(),
            base_color: Color::srgb(0.9, 0.45, 0.2),
            params0: Vec4::new(2.0, 8.0, 4.0, 0.0),
            params1: Vec4::new(0.2, 0.8, 1.0, 1.0),
            ..default()
        },
        AudioEmitter { looping: true, volume_db: -12.0, max_distance: 12.0, ..AudioEmitter::new("audio/hum.wav") },
        Transform::from_xyz(0.0, 0.5, 0.0),
    ));
    // I materiali a grafo del Content (`Content/materials/*.oxmat`): doppio
    // click nel Content Browser per aprirli nell'editor a nodi; le modifiche
    // si vedono subito qui. Il pavimento è pietra con albedo e normal map
    // triplanari (niente UV).
    commands.spawn((
        Name::new("Ground"),
        Shape::Plane { size: Vec2::splat(12.0) },
        GraphMaterial::new("materials/stone.oxmat"),
        Transform::default(),
    ));
    // Lava emissiva animata, la sua istanza blu, un cristallo (funzione di
    // materiale), acqua trasparente e una foglia ritagliata mossa dal vento.
    let sphere = Shape::Sphere { radius: 0.45 };
    commands.spawn((Name::new("Lava"), sphere, GraphMaterial::new("materials/lava.oxmat"), Transform::from_xyz(-2.4, 0.45, 1.2)));
    commands.spawn((Name::new("Blue Lava"), sphere, GraphMaterial::new("materials/lava_blue.oxmatinst"), Transform::from_xyz(-1.3, 0.45, 1.9)));
    commands.spawn((Name::new("Crystal"), sphere, GraphMaterial::new("materials/crystal.oxmat"), Transform::from_xyz(-0.2, 0.45, 2.3)));
    commands.spawn((Name::new("Mossy Rock"), sphere, GraphMaterial::new("materials/stone_mossy.oxmatinst"), Transform::from_xyz(0.9, 0.45, 2.3)));
    commands.spawn((
        Name::new("Water"),
        Shape::Plane { size: Vec2::splat(2.2) },
        GraphMaterial::new("materials/water.oxmat"),
        Transform::from_xyz(-2.4, 0.12, -1.6),
    ));
    commands.spawn((
        Name::new("Leaf"),
        Shape::Plane { size: Vec2::new(0.9, 1.4) },
        GraphMaterial::new("materials/foliage.oxmat"),
        // In piedi: la base (V = 1 nelle UV) resta ferma, la cima oscilla.
        Transform::from_xyz(1.9, 0.7, 1.4).with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
    ));
    // Un falò: tre effetti di particelle del Content (`Content/effects/*.oxfx`).
    // Si modificano dal pannello Particles dell'editor o nel file, dal vivo.
    let effect = |path: &str| ParticleEffect { effect: path.into(), ..default() };
    commands
        .spawn((Name::new("Campfire"), Transform::from_xyz(2.0, 0.0, -1.0), Visibility::default()))
        .with_children(|campfire| {
            campfire.spawn((Name::new("Fire"), effect("effects/fire.oxfx"), Transform::from_xyz(0.0, 0.05, 0.0)));
            campfire.spawn((Name::new("Smoke"), effect("effects/smoke.oxfx"), Transform::from_xyz(0.0, 0.9, 0.0)));
            campfire.spawn((Name::new("Sparks"), effect("effects/sparks.oxfx"), Transform::from_xyz(0.0, 0.1, 0.0)));
        });
    commands.spawn((
        Name::new("Sun"),
        DirectionalLight {
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(3.0, 6.0, 4.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    // Un personaggio animato (`src/stroller.rs`): il modello glTF è un figlio
    // qualsiasi, l'`Animator` con la macchina a stati del Content sta sopra.
    commands
        .spawn((
            Name::new("Mannequin"),
            Stroller { center: Vec3::new(2.0, 0.0, -1.0), ..default() },
            Animator::new("characters/mannequin/mannequin.oxanim"),
            Transform::from_xyz(4.5, 0.0, -1.0),
            Visibility::default(),
        ))
        .with_children(|mannequin| {
            mannequin.spawn((
                Name::new("Mannequin Model"),
                AssetInstance { path: "characters/mannequin/Mannequin.glb".into() },
                Transform::default(),
                Visibility::default(),
            ));
        });
    commands.spawn((
        Name::new("Camera"),
        Camera3d::default(),
        Transform::from_xyz(-3.0, 3.0, 6.0).looking_at(Vec3::new(0.0, 0.5, 0.0), Vec3::Y),
    ));
}
