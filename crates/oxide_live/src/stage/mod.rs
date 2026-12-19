//! The virtual stage (`docs/live.md`, "Virtual stage"): every device has a
//! virtual twin in the scene, and the same data go to the (optional) real
//! output.
//!
//! - [`fixture`]: DMX lights with a channel profile ([`profiles`]), driven
//!   by a console over Art-Net/sACN ([`dmx`]), by the patches or by their own
//!   settings, and sent out again as DMX;
//! - [`projector`]: video projectors that throw a texture on the stage, and
//!   screens that show one (a camera of the game, an image, a test pattern);
//! - [`laser`]: simulated laser projectors (shapes and text, ILDA files,
//!   frames from the network), galvos and the safety rules;
//! - [`gizmos`]: frustums, scan fields and zones in the editor;
//! - [`brp`]: `oxide.live.stage`, `oxide.live.dmx*`, `oxide.live.laser.*`.
//!
//! The visible parts of a device (the head of a moving light, its beam, the
//! body of a projector, the beams of a laser) are entities of their own:
//! a root marked [`StageRoot`] that follows the device, with
//! [`oxide_remote::AssetPart`] so the Outliner does not list them, the
//! level does not save them and a click selects the device. They are made
//! again when missing and removed when the device goes.

pub mod brp;
pub mod dmx;
pub mod fixture;
pub mod gizmos;
pub mod laser;
pub mod profiles;
pub mod projector;

use std::collections::HashMap;
use std::path::PathBuf;

use bevy::prelude::*;
use oxide_render::shader_complexity::ShaderComplexityAppExt;
use bevy::transform::helper::TransformHelper;
use oxide_cvar::{CvarAppExt, CvarHelp, CvarRange};
use oxide_remote::AssetPart;
use oxide_tarsia::live::Sig;

pub use fixture::Fixture;
pub use laser::{LaserProjector, LaserSafety, LaserZone};
pub use projector::{Projector, Screen};

/// Settings of the stage, as console variables (`stage.*`).
#[derive(Resource, Reflect, Clone, Debug)]
#[reflect(Resource)]
pub struct StageSettings {
    #[reflect(@CvarRange::new(0.0, 65535.0), @CvarHelp("UDP port of the Art-Net input (0 = off). Read when the game starts; live.dmx.config changes it at once."))]
    pub artnet_port: u16,
    #[reflect(@CvarRange::new(0.0, 65535.0), @CvarHelp("UDP port of the sACN (E1.31) input (0 = off)."))]
    pub sacn_port: u16,
    #[reflect(@CvarHelp("DMX inputs listen on the network too, not only on this computer (sACN joins its multicast groups)."))]
    pub dmx_lan: bool,
    #[reflect(@CvarHelp("DMX output of the fixtures: off, artnet or sacn."))]
    pub dmx_output: String,
    #[reflect(@CvarHelp("Where the DMX output goes: an IPv4 address (broadcast allowed) or `multicast` for sACN."))]
    pub dmx_output_address: String,
    #[reflect(@CvarRange::new(0.0, 4.0), @CvarHelp("How much haze is in the air: scales every beam of fixtures and lasers."))]
    pub haze: f32,
}

impl Default for StageSettings {
    fn default() -> Self {
        Self {
            artnet_port: dmx::ARTNET_PORT,
            sacn_port: dmx::SACN_PORT,
            dmx_lan: false,
            dmx_output: "off".into(),
            dmx_output_address: "127.0.0.1".into(),
            haze: 1.0,
        }
    }
}

/// The project's Content, for profiles, images and ILDA files.
#[derive(Resource, Default, Clone)]
pub struct StageContent(pub Option<PathBuf>);

impl StageContent {
    pub fn path(&self, relative: &str) -> Option<PathBuf> {
        let relative = relative.trim().replace('\\', "/");
        let relative = relative.trim_start_matches('/');
        if relative.is_empty() {
            return None;
        }
        self.0.as_ref().map(|dir| dir.join(relative))
    }
}

/// A visible part of a device: not solid for the laser beams, not saved.
#[derive(Component, Clone, Copy)]
pub struct StagePart;

/// The root of the parts of a device; it follows the device's transform.
#[derive(Component, Clone, Copy)]
pub struct StageRoot {
    pub device: Entity,
}

/// Values the patches write into a device (`Fixture("Wash 1").dimmer`).
/// They win over the device's own settings and over a DMX console, and go
/// away when the bind stops. Not saved.
#[derive(Component, Default, Clone, Debug)]
pub struct StageOverrides {
    pub values: HashMap<String, Sig>,
}

impl StageOverrides {
    pub fn get(&self, attribute: &str) -> Option<Sig> {
        self.values.get(attribute).copied()
    }

    pub fn scalar(&self, attribute: &str) -> Option<f32> {
        self.get(attribute).map(|v| v.x())
    }

    /// A colour (linear RGB) from a colour or a number (grey).
    pub fn rgb(&self, attribute: &str) -> Option<[f32; 3]> {
        self.get(attribute).map(|v| [v.get(0), v.get(1), v.get(2)])
    }
}

/// The attributes a patch can drive on each kind of device. A bind to an
/// attribute that is not here is an error shown in the Live panel.
pub fn device_attributes(kind: &str) -> &'static [&'static str] {
    match kind {
        "Fixture" => &["dimmer", "color", "red", "green", "blue", "pan", "tilt", "zoom", "gobo", "strobe"],
        "Projector" => &["brightness", "fov", "color", "enabled"],
        "Screen" => &["brightness", "color"],
        "Laser" => &["shape", "size", "rotation", "color", "power", "x", "y", "speed", "beams"],
        _ => &[],
    }
}

/// The device component's short name for a kind (`Laser` → `LaserProjector`).
pub fn device_component(kind: &str) -> &'static str {
    match kind {
        "Fixture" => "Fixture",
        "Projector" => "Projector",
        "Screen" => "Screen",
        "Laser" => "LaserProjector",
        _ => "",
    }
}

/// Does the entity hold a device of this kind?
pub fn is_device(world: &World, entity: Entity, kind: &str) -> bool {
    let Ok(entity) = world.get_entity(entity) else { return false };
    match kind {
        "Fixture" => entity.contains::<Fixture>(),
        "Projector" => entity.contains::<Projector>(),
        "Screen" => entity.contains::<Screen>(),
        "Laser" => entity.contains::<LaserProjector>(),
        _ => false,
    }
}

/// The root of the parts of a device, made by its module.
pub(crate) fn spawn_root(commands: &mut Commands, device: Entity, name: &str) -> Entity {
    commands
        .spawn((
            Name::new(format!("{name} (stage parts)")),
            Transform::default(),
            Visibility::default(),
            StageRoot { device },
            StagePart,
            AssetPart { instance: device },
        ))
        .id()
}

/// A part under a root.
pub(crate) fn part(device: Entity) -> (StagePart, AssetPart) {
    (StagePart, AssetPart { instance: device })
}

/// `PostUpdate`, before transforms propagate: roots follow their devices
/// (same frame), and roots whose device is gone go too.
pub fn follow_devices(
    mut commands: Commands,
    roots: Query<(Entity, &StageRoot)>,
    devices: Query<(), Or<(With<Fixture>, With<Projector>, With<Screen>, With<LaserProjector>)>>,
    mut params: ParamSet<(TransformHelper, Query<&mut Transform, With<StageRoot>>)>,
) {
    let mut wanted = Vec::new();
    {
        let helper = params.p0();
        for (root, link) in &roots {
            match helper.compute_global_transform(link.device) {
                Ok(global) if devices.contains(link.device) => wanted.push((root, global.compute_transform())),
                _ => commands.entity(root).try_despawn(),
            }
        }
    }
    let mut transforms = params.p1();
    for (root, transform) in wanted {
        if let Ok(mut current) = transforms.get_mut(root)
            && *current != transform
        {
            *current = transform;
        }
    }
}

/// The stage: fixtures, DMX, projectors, screens, lasers.
pub struct StagePlugin;

impl Plugin for StagePlugin {
    fn build(&self, app: &mut App) {
        // `embedded://oxide_live/stage/projector.wesl`
        bevy::asset::embedded_asset!(app, "projector.wesl");
        app.register_type::<Fixture>()
            .register_type::<Projector>()
            .register_type::<Screen>()
            .register_type::<LaserProjector>()
            .register_type::<LaserZone>()
            .register_type::<projector::StageSource>()
            .register_type::<laser::LaserSource>()
            .register_type::<laser::LaserShape>()
            .register_type::<laser::ZoneKind>()
            .register_cvars::<StageSettings>("stage")
            .init_resource::<StageContent>()
            .init_resource::<dmx::Dmx>()
            .init_resource::<fixture::Profiles>()
            .init_resource::<fixture::StageMeshes>()
            .init_resource::<LaserSafety>()
            .init_resource::<projector::Sources>()
            .add_plugins(MaterialPlugin::<projector::ProjectorMaterial>::default())
            // The projectors' light volumes: the Shader Complexity view leaves them as they are.
            .skip_shader_complexity::<projector::ProjectorMaterial>()
            .add_systems(Startup, projector::load_shader)
            .add_systems(PreUpdate, dmx::pump_dmx)
            .add_systems(
                Update,
                (
                    (fixture::resolve_fixtures, fixture::spawn_rigs, fixture::apply_fixtures).chain(),
                    (projector::update_sources, projector::spawn_rigs, projector::apply_projectors, projector::apply_screens).chain(),
                    (laser::safety_inputs, laser::build_frames, laser::project_lasers, laser::draw_lasers).chain(),
                    gizmos::draw_stage_gizmos,
                )
                    .after(crate::patches::run_patches)
                    .before(crate::capture::maintain_captures),
            )
            .add_systems(PostUpdate, (follow_devices.before(bevy::transform::TransformSystems::Propagate), dmx::send_dmx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_systems_have_valid_access() {
        let mut world = World::new();
        IntoSystem::into_system(follow_devices).initialize(&mut world);
        IntoSystem::into_system(dmx::pump_dmx).initialize(&mut world);
        IntoSystem::into_system(dmx::send_dmx).initialize(&mut world);
        IntoSystem::into_system(fixture::resolve_fixtures).initialize(&mut world);
        IntoSystem::into_system(fixture::spawn_rigs).initialize(&mut world);
        IntoSystem::into_system(fixture::apply_fixtures).initialize(&mut world);
        IntoSystem::into_system(projector::update_sources).initialize(&mut world);
        IntoSystem::into_system(projector::spawn_rigs).initialize(&mut world);
        IntoSystem::into_system(projector::apply_projectors).initialize(&mut world);
        IntoSystem::into_system(projector::apply_screens).initialize(&mut world);
        IntoSystem::into_system(projector::load_shader).initialize(&mut world);
        IntoSystem::into_system(laser::safety_inputs).initialize(&mut world);
        IntoSystem::into_system(laser::build_frames).initialize(&mut world);
        IntoSystem::into_system(laser::project_lasers).initialize(&mut world);
        IntoSystem::into_system(laser::draw_lasers).initialize(&mut world);
        IntoSystem::into_system(gizmos::draw_stage_gizmos).initialize(&mut world);
    }

    #[test]
    fn content_paths_stay_inside() {
        let content = StageContent(Some(PathBuf::from("C:/game/Content")));
        assert_eq!(content.path("live\\demo.ild"), Some(PathBuf::from("C:/game/Content").join("live/demo.ild")));
        assert_eq!(content.path("  "), None);
        assert_eq!(StageContent(None).path("x"), None);
    }
}
