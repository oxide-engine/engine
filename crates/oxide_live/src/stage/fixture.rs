//! DMX fixtures: moving heads, washes, PARs, LED bars.
//!
//! Every frame a fixture decides what it does, in this order (the later
//! wins):
//!
//! 1. its own settings ([`Fixture`]: the look it has when nothing drives it);
//! 2. a console, when `follow_dmx` is on and its universe arrived over
//!    Art-Net/sACN in the last seconds (decoded with its profile);
//! 3. the patches (`Fixture("Wash 1").dimmer <- …`), attribute by attribute.
//!
//! The result moves the virtual twin (pan and tilt at a finite speed, like
//! real motors), drives a spot light (with light shafts in fog volumes when
//! `volumetric` is on) and a cheap beam cone that shows the beam in haze,
//! and is encoded back into the output universes (DMX monitor, Art-Net/sACN
//! out).

use std::path::PathBuf;
use oxide_platform::time::Instant;

use bevy::asset::RenderAssetUsages;
use bevy::light::{NotShadowCaster, NotShadowReceiver, VolumetricLight};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use oxide_render::axes::{DOWN, FORWARD, MeshFromYUpShape};

use super::dmx::Dmx;
use super::profiles::{self, Attributes, FixtureKind, FixtureProfile};
use super::{StageContent, StageOverrides, StageRoot, StageSettings, part, spawn_root};

/// A DMX light of the stage.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
#[require(Transform, Visibility, FixtureLive)]
pub struct Fixture {
    /// The profile: a built-in one (`Moving Spot`, `Moving Wash`, `RGB Par`,
    /// `LED Bar 8`, `Generic Dimmer`) or the `name` of a file in
    /// `Content/live/fixtures/`.
    pub profile: String,
    /// DMX universe, from 1 (Art-Net universe 0 is 1).
    pub universe: u16,
    /// First DMX channel, 1..512.
    pub address: u16,
    /// A console drives the fixture when its universe arrives.
    pub follow_dmx: bool,
    /// The look when nothing drives it: dimmer 0..1.
    pub dimmer: f32,
    pub color: Color,
    /// Degrees from the centre of the pan and tilt range. At 0, 0 the beam
    /// goes along the fixture's -Y (a head hanging from a truss points down).
    pub pan: f32,
    pub tilt: f32,
    /// Beam angle in degrees (0 = the middle of the profile's zoom).
    pub zoom: f32,
    pub gobo: u8,
    /// Flashes per second (0 = no strobe).
    pub strobe: f32,
    /// Light output at full, in lumens.
    pub intensity: f32,
    /// How far the beam reaches, in metres.
    pub range: f32,
    /// How visible the beam is in haze (0 hides the beam cone).
    pub beam: f32,
    /// Light shafts in fog volumes (costs a shadow map per fixture).
    pub volumetric: bool,
    pub shadows: bool,
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            profile: "Moving Wash".into(),
            universe: 1,
            address: 1,
            follow_dmx: true,
            dimmer: 1.0,
            color: Color::WHITE,
            pan: 0.0,
            tilt: 0.0,
            zoom: 0.0,
            gobo: 0,
            strobe: 0.0,
            intensity: 20000.0,
            range: 20.0,
            beam: 1.0,
            volumetric: false,
            shadows: false,
        }
    }
}

/// What the fixture does this frame (not saved).
#[derive(Component, Default, Clone, Debug)]
pub struct FixtureLive {
    pub attributes: Attributes,
    /// `fixture`, `dmx` or `patch`.
    pub source: &'static str,
    pub kind: FixtureKind,
    pub profile: String,
    pub footprint: u16,
    pub error: Option<String>,
    /// Where the motors are now.
    pub pan: f32,
    pub tilt: f32,
    /// The dimmer after the strobe.
    pub output: f32,
    strobe_phase: f32,
    started: bool,
}

/// The parts of a fixture.
#[derive(Component)]
pub struct FixtureRig {
    root: Entity,
    yoke: Entity,
    head: Entity,
    light: Entity,
    beams: Vec<(Entity, Handle<StandardMaterial>)>,
    lens: Vec<(Entity, Handle<StandardMaterial>)>,
    kind: FixtureKind,
    cells: u16,
    gobo: u8,
}

/// The profiles of the project, read again every few seconds (hot reload).
#[derive(Resource, Default)]
pub struct Profiles {
    pub list: Vec<(FixtureProfile, String)>,
    pub errors: Vec<String>,
    loaded_for: Option<Option<PathBuf>>,
    loaded_at: Option<Instant>,
}

impl Profiles {
    pub fn refresh(&mut self, content: &StageContent) {
        let stale = self.loaded_for.as_ref() != Some(&content.0) || self.loaded_at.is_none_or(|t| t.elapsed().as_secs_f32() > 3.0);
        if !stale {
            return;
        }
        let (list, errors) = profiles::load(content.0.as_deref());
        for error in errors.iter().filter(|e| !self.errors.contains(e)) {
            warn!("fixture profile {error}");
        }
        self.list = list;
        self.errors = errors;
        self.loaded_for = Some(content.0.clone());
        self.loaded_at = Some(Instant::now());
    }

    pub fn find(&self, name: &str) -> Option<&FixtureProfile> {
        let name = name.trim();
        self.list.iter().map(|(p, _)| p).find(|p| p.name.eq_ignore_ascii_case(name))
    }
}

/// Meshes shared by every device of the stage.
#[derive(Resource, Default)]
pub struct StageMeshes {
    handles: Option<MeshSet>,
}

#[derive(Clone)]
pub struct MeshSet {
    pub base: Handle<Mesh>,
    pub yoke: Handle<Mesh>,
    pub head: Handle<Mesh>,
    pub lens: Handle<Mesh>,
    pub can: Handle<Mesh>,
    pub cell: Handle<Mesh>,
    /// Beam cones: index 0 is the open beam, then one per gobo.
    pub beams: Vec<Handle<Mesh>>,
    pub box_body: Handle<Mesh>,
    /// Faces +X: width along Y, height along Z.
    pub quad: Handle<Mesh>,
}

pub const GOBO_MESHES: u8 = 8;

impl StageMeshes {
    pub fn get(&mut self, meshes: &mut Assets<Mesh>) -> MeshSet {
        self.handles
            .get_or_insert_with(|| MeshSet {
                base: meshes.add(Cuboid::new(0.32, 0.42, 0.14)),
                yoke: meshes.add(yoke_mesh()),
                head: meshes.add(Cylinder::new(0.13, 0.34).z_up()),
                lens: meshes.add(Cylinder::new(0.105, 0.012).z_up()),
                can: meshes.add(Cylinder::new(0.12, 0.3).z_up()),
                cell: meshes.add(Cuboid::new(0.085, 0.085, 0.04)),
                beams: (0..GOBO_MESHES).map(|gobo| meshes.add(beam_mesh(gobo))).collect(),
                box_body: meshes.add(Cuboid::new(1.0, 1.0, 1.0)),
                quad: meshes.add(Rectangle::new(1.0, 1.0).z_up()),
            })
            .clone()
    }
}

/// A U-shaped yoke: a bar and two arms, hanging from the base.
fn yoke_mesh() -> Mesh {
    let mut mesh = Mesh::from(Cuboid::new(0.1, 0.36, 0.04));
    for y in [-0.18, 0.18] {
        let arm = Mesh::from(Cuboid::new(0.1, 0.035, 0.3)).translated_by(Vec3::new(0.0, y, -0.15));
        let _ = mesh.merge(&arm);
    }
    mesh
}

/// A beam cone along -Z, apex at the origin, length 1 and radius 1 at the
/// end: an outer soft cone and an inner brighter one. Vertex colours fade
/// with the distance. `gobo > 0` breaks the beam into several shafts.
pub fn beam_mesh(gobo: u8) -> Mesh {
    const SEGMENTS: usize = 20;
    const RINGS: usize = 8;
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut colors: Vec<[f32; 4]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut cone = |center: Vec2, radius: f32, strength: f32| {
        let first = positions.len() as u32;
        for ring in 0..=RINGS {
            let t = ring as f32 / RINGS as f32;
            // Most of the light is near the fixture.
            let fade = (1.0 - t).powf(1.6) * strength;
            for s in 0..=SEGMENTS {
                let a = s as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
                let offset = center + Vec2::from_angle(a) * radius;
                positions.push([offset.x * t, offset.y * t, -t]);
                normals.push([a.cos(), a.sin(), 0.0]);
                colors.push([fade, fade, fade, fade]);
            }
        }
        let row = (SEGMENTS + 1) as u32;
        for ring in 0..RINGS as u32 {
            for s in 0..SEGMENTS as u32 {
                let a = first + ring * row + s;
                let b = a + row;
                indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
            }
        }
    };
    if gobo == 0 {
        cone(Vec2::ZERO, 1.0, 0.35);
        cone(Vec2::ZERO, 0.55, 0.65);
    } else {
        // A gobo: a ring of shafts (more shafts for higher slots).
        let shafts = usize::from(gobo) + 2;
        for i in 0..shafts {
            let center = Vec2::from_angle(i as f32 / shafts as f32 * std::f32::consts::TAU) * 0.62;
            cone(center, 0.2, 0.9);
        }
        cone(Vec2::ZERO, 1.0, 0.08);
    }
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
        .with_inserted_indices(Indices::U32(indices))
}

/// An additive, unlit material for beams (vertex colours carry the fade).
pub fn beam_material() -> StandardMaterial {
    StandardMaterial {
        base_color: Color::BLACK,
        unlit: true,
        alpha_mode: AlphaMode::Add,
        double_sided: true,
        cull_mode: None,
        fog_enabled: true,
        ..default()
    }
}

fn body_material() -> StandardMaterial {
    StandardMaterial { base_color: Color::srgb(0.06, 0.06, 0.07), perceptual_roughness: 0.55, metallic: 0.3, ..default() }
}

fn lens_material() -> StandardMaterial {
    StandardMaterial { base_color: Color::srgb(0.02, 0.02, 0.02), perceptual_roughness: 0.1, ..default() }
}

fn linear(color: Color) -> [f32; 3] {
    let c = color.to_linear();
    [c.red, c.green, c.blue]
}

/// The attributes of a fixture this frame, with where they come from.
pub fn resolve(fixture: &Fixture, profile: &FixtureProfile, dmx: Option<&super::dmx::Universe>, overrides: Option<&StageOverrides>) -> (Attributes, &'static str) {
    let defaults = Attributes {
        dimmer: fixture.dimmer.clamp(0.0, 1.0),
        color: linear(fixture.color),
        pan: fixture.pan,
        tilt: fixture.tilt,
        zoom: if fixture.zoom > 0.0 { fixture.zoom } else { (profile.zoom.0 + profile.zoom.1) * 0.5 },
        gobo: fixture.gobo.min(profile.gobos),
        strobe: fixture.strobe.max(0.0),
        cells: Vec::new(),
    };
    let mut source = "fixture";
    let mut out = defaults.clone();
    if fixture.follow_dmx
        && let Some(universe) = dmx
    {
        out = profile.decode(|channel| universe.get(channel), usize::from(fixture.address.max(1)), &defaults);
        source = "dmx";
    }
    if let Some(overrides) = overrides.filter(|o| !o.values.is_empty()) {
        source = "patch";
        if let Some(v) = overrides.scalar("dimmer") {
            out.dimmer = v.clamp(0.0, 1.0);
        }
        if let Some(c) = overrides.rgb("color") {
            out.color = c.map(|v| v.max(0.0));
            out.cells.clear();
        }
        for (i, name) in ["red", "green", "blue"].into_iter().enumerate() {
            if let Some(v) = overrides.scalar(name) {
                out.color[i] = v.max(0.0);
                out.cells.clear();
            }
        }
        if let Some(v) = overrides.scalar("pan") {
            out.pan = v.clamp(-profile.pan_range * 0.5, profile.pan_range * 0.5);
        }
        if let Some(v) = overrides.scalar("tilt") {
            out.tilt = v.clamp(-profile.tilt_range * 0.5, profile.tilt_range * 0.5);
        }
        if let Some(v) = overrides.scalar("zoom") {
            out.zoom = v.clamp(1.0, 120.0);
        }
        if let Some(v) = overrides.scalar("gobo") {
            out.gobo = (v.round().max(0.0) as u8).min(profile.gobos);
        }
        if let Some(v) = overrides.scalar("strobe") {
            out.strobe = v.clamp(0.0, profile.strobe_max);
        }
    }
    (out, source)
}

/// `Update`, after the patches: attributes of every fixture, motors, strobe,
/// and the output universes.
pub fn resolve_fixtures(
    time: Res<Time>,
    mut dmx: ResMut<Dmx>,
    mut profiles: ResMut<Profiles>,
    content: Res<StageContent>,
    mut fixtures: Query<(&Fixture, Option<&Name>, Option<&StageOverrides>, &mut FixtureLive)>,
) {
    profiles.refresh(&content);
    let dt = time.delta_secs().min(0.1);
    let fallback = profiles::built_in().into_iter().find(|p| p.kind == FixtureKind::Dimmer).expect("built-in dimmer");
    let mut patch = Vec::new();
    let mut used = Vec::new();
    let mut writes: Vec<(u16, usize, u8)> = Vec::new();
    for (fixture, name, overrides, mut live) in &mut fixtures {
        let (profile, error) = match profiles.find(&fixture.profile) {
            Some(profile) => (profile, None),
            None => (&fallback, Some(format!("no fixture profile {:?}", fixture.profile))),
        };
        let input = dmx.live_input(fixture.universe);
        let (attributes, source) = resolve(fixture, profile, input, overrides);
        let footprint = profile.footprint();
        // Motors: about 300°/s at most, with a soft start and stop.
        if !live.started {
            live.pan = attributes.pan;
            live.tilt = attributes.tilt;
            live.started = true;
        }
        let max_step = 300.0 * dt;
        let smooth = 1.0 - (-14.0 * dt).exp();
        let follow = |current: f32, target: f32| current + ((target - current) * smooth).clamp(-max_step, max_step);
        live.pan = follow(live.pan, attributes.pan);
        live.tilt = follow(live.tilt, attributes.tilt);
        let gate = if attributes.strobe > 0.0 {
            live.strobe_phase = (live.strobe_phase + attributes.strobe * dt).fract();
            if live.strobe_phase < 0.3 { 1.0 } else { 0.0 }
        } else {
            1.0
        };
        live.output = attributes.dimmer * gate;
        // Output universes: what the fixture does, as its console would send it.
        let values = profile.encode(&attributes);
        let address = usize::from(fixture.address.max(1));
        for (i, value) in values.iter().enumerate() {
            writes.push((fixture.universe, address + i, *value));
        }
        if !used.contains(&fixture.universe) {
            used.push(fixture.universe);
        }
        let label = name.map(|n| n.as_str().to_owned()).unwrap_or_else(|| "Fixture".into());
        patch.push((fixture.universe, fixture.address, fixture.address + footprint.saturating_sub(1), label));
        live.attributes = attributes;
        live.source = source;
        live.kind = profile.kind;
        live.profile = profile.name.clone();
        live.footprint = footprint;
        live.error = error;
    }
    dmx.outputs.retain(|universe, _| used.contains(universe));
    for (universe, channel, value) in writes {
        dmx.write_output(universe, channel, value);
    }
    patch.sort();
    dmx.patch = patch;
    dmx.join_universes(&used);
}

/// Makes the parts of fixtures that have none (or whose profile changed kind).
pub fn spawn_rigs(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut stage_meshes: ResMut<StageMeshes>,
    profiles: Res<Profiles>,
    fixtures: Query<(Entity, &Fixture, &FixtureLive, Option<&FixtureRig>, Option<&Name>)>,
    roots: Query<(), With<StageRoot>>,
) {
    for (entity, fixture, live, rig, name) in &fixtures {
        let cells = profiles.find(&fixture.profile).filter(|p| p.kind == FixtureKind::Bar).map_or(1, |p| p.cells.max(1));
        if let Some(rig) = rig {
            if roots.contains(rig.root) && rig.kind == live.kind && rig.cells == cells {
                continue;
            }
            commands.entity(rig.root).try_despawn();
        }
        if !live.started {
            // Resolved next frame: the kind is not known yet.
            continue;
        }
        let set = stage_meshes.get(&mut meshes);
        let label = name.map(|n| n.as_str().to_owned()).unwrap_or_else(|| "Fixture".into());
        let root = spawn_root(&mut commands, entity, &label);
        let body = materials.add(body_material());
        let mut lens = Vec::new();
        let mut beams = Vec::new();
        let yoke;
        let head;
        match live.kind {
            FixtureKind::Bar => {
                yoke = commands.spawn((Transform::default(), Visibility::default(), part(entity), ChildOf(root))).id();
                head = commands.spawn((Transform::default(), Visibility::default(), part(entity), ChildOf(yoke))).id();
                let count = cells as usize;
                let pitch = 0.1;
                commands.spawn((
                    Mesh3d(set.box_body.clone()),
                    MeshMaterial3d(body.clone()),
                    Transform::from_xyz(0.0, 0.0, 0.03).with_scale(Vec3::new(0.11, count as f32 * pitch + 0.04, 0.05)),
                    part(entity),
                    ChildOf(head),
                ));
                for i in 0..count {
                    let y = (i as f32 - (count as f32 - 1.0) * 0.5) * pitch;
                    let material = materials.add(lens_material());
                    let cell = commands.spawn((Mesh3d(set.cell.clone()), MeshMaterial3d(material.clone()), Transform::from_xyz(0.0, y, -0.005), part(entity), ChildOf(head))).id();
                    lens.push((cell, material));
                    let beam_material = materials.add(beam_material());
                    let beam = commands
                        .spawn((Mesh3d(set.beams[0].clone()), MeshMaterial3d(beam_material.clone()), Transform::from_xyz(0.0, y, -0.03), NotShadowCaster, NotShadowReceiver, part(entity), ChildOf(head)))
                        .id();
                    beams.push((beam, beam_material));
                }
            }
            kind => {
                let moving = kind != FixtureKind::Dimmer && profiles.find(&fixture.profile).is_some_and(|p| p.has("pan") || p.has("tilt"));
                if moving {
                    commands.spawn((Mesh3d(set.base.clone()), MeshMaterial3d(body.clone()), Transform::from_xyz(0.0, 0.0, 0.07), part(entity), ChildOf(root)));
                }
                yoke = commands.spawn((Transform::default(), Visibility::default(), part(entity), ChildOf(root))).id();
                if moving {
                    commands.spawn((Mesh3d(set.yoke.clone()), MeshMaterial3d(body.clone()), Transform::default(), part(entity), ChildOf(yoke)));
                }
                let head_z = if moving { -0.24 } else { -0.15 };
                head = commands.spawn((Transform::from_xyz(0.0, 0.0, head_z), Visibility::default(), part(entity), ChildOf(yoke))).id();
                let mesh = if moving { set.head.clone() } else { set.can.clone() };
                commands.spawn((Mesh3d(mesh), MeshMaterial3d(body.clone()), Transform::default(), part(entity), ChildOf(head)));
                let material = materials.add(lens_material());
                let lens_entity = commands.spawn((Mesh3d(set.lens.clone()), MeshMaterial3d(material.clone()), Transform::from_xyz(0.0, 0.0, -0.17), part(entity), ChildOf(head))).id();
                lens.push((lens_entity, material));
                let beam_material = materials.add(beam_material());
                let beam = commands
                    .spawn((Mesh3d(set.beams[0].clone()), MeshMaterial3d(beam_material.clone()), Transform::from_xyz(0.0, 0.0, -0.18), NotShadowCaster, NotShadowReceiver, part(entity), ChildOf(head)))
                    .id();
                beams.push((beam, beam_material));
            }
        }
        let light = commands
            .spawn((
                SpotLight { intensity: 0.0, range: fixture.range, shadow_maps_enabled: false, ..default() },
                Transform::from_xyz(0.0, 0.0, -0.18).looking_to(DOWN, FORWARD),
                part(entity),
                ChildOf(head),
            ))
            .id();
        commands.entity(entity).insert(FixtureRig { root, yoke, head, light, beams, lens, kind: live.kind, cells, gobo: 0 });
    }
}

/// Moves the parts and drives light, lens and beam.
#[allow(clippy::type_complexity)]
pub fn apply_fixtures(
    mut commands: Commands,
    settings: Option<Res<StageSettings>>,
    mut stage_meshes: ResMut<StageMeshes>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut fixtures: Query<(&Fixture, &FixtureLive, &mut FixtureRig)>,
    mut transforms: Query<&mut Transform, Without<Fixture>>,
    mut lights: Query<(&mut SpotLight, Has<VolumetricLight>)>,
    mut beam_meshes: Query<&mut Mesh3d>,
) {
    let haze = settings.map_or(1.0, |s| s.haze.max(0.0));
    let set = stage_meshes.get(&mut meshes);
    for (fixture, live, mut rig) in &mut fixtures {
        let a = &live.attributes;
        if let Ok(mut yoke) = transforms.get_mut(rig.yoke) {
            // Positive pan turns to the left seen from above, as the consoles
            // expect; positive tilt lifts the beam to the front (+X).
            let rotation = Quat::from_rotation_z(-live.pan.to_radians());
            if yoke.rotation != rotation {
                yoke.rotation = rotation;
            }
        }
        if let Ok(mut head) = transforms.get_mut(rig.head) {
            let rotation = Quat::from_rotation_y(-live.tilt.to_radians());
            if head.rotation != rotation {
                head.rotation = rotation;
            }
        }
        let level = live.output.clamp(0.0, 1.0);
        let average = if a.cells.is_empty() {
            a.color
        } else {
            let n = a.cells.len() as f32;
            a.cells.iter().fold([0.0; 3], |acc, c| [acc[0] + c[0] / n, acc[1] + c[1] / n, acc[2] + c[2] / n])
        };
        let half_angle = (a.zoom.clamp(1.0, 120.0) * 0.5).to_radians();
        if let Ok((mut light, volumetric)) = lights.get_mut(rig.light) {
            light.intensity = fixture.intensity.max(0.0) * level;
            light.color = Color::linear_rgb(average[0], average[1], average[2]);
            light.outer_angle = half_angle;
            light.inner_angle = half_angle * 0.75;
            light.range = fixture.range.max(0.5);
            light.shadow_maps_enabled = fixture.shadows || fixture.volumetric;
            if fixture.volumetric != volumetric {
                if fixture.volumetric {
                    commands.entity(rig.light).insert(VolumetricLight);
                } else {
                    commands.entity(rig.light).remove::<VolumetricLight>();
                }
            }
        }
        // The lens glows with the colour; cells of a bar each with theirs.
        for (i, (_, material)) in rig.lens.iter().enumerate() {
            let color = a.cells.get(i).copied().unwrap_or(a.color);
            if let Some(mut material) = materials.get_mut(material) {
                material.emissive = LinearRgba::rgb(color[0], color[1], color[2]) * (level * 2500.0);
            }
        }
        // Beams: brighter with the fixture's output and the haze.
        let gobo = a.gobo.min(GOBO_MESHES - 1);
        let strength = fixture.beam.max(0.0) * haze * (fixture.intensity / 20000.0).clamp(0.0, 4.0) * level * 0.08;
        let bar = rig.kind == FixtureKind::Bar;
        let (length, radius) = if bar {
            let length = fixture.range.max(0.5) * 0.4;
            (length, length * (7.5f32).to_radians().tan())
        } else {
            let length = fixture.range.max(0.5);
            (length, length * half_angle.tan())
        };
        for (i, (beam, material)) in rig.beams.iter().enumerate() {
            let color = a.cells.get(i).copied().unwrap_or(a.color);
            if let Some(mut material) = materials.get_mut(material) {
                material.base_color = Color::linear_rgb(color[0] * strength, color[1] * strength, color[2] * strength);
            }
            if let Ok(mut transform) = transforms.get_mut(*beam) {
                let scale = Vec3::new(radius, radius, length);
                if transform.scale != scale {
                    transform.scale = scale;
                }
            }
            if !bar
                && rig.gobo != gobo
                && let Ok(mut mesh) = beam_meshes.get_mut(*beam)
            {
                mesh.0 = set.beams[usize::from(gobo)].clone();
            }
        }
        rig.gobo = gobo;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::profiles::built_in;

    fn spot() -> FixtureProfile {
        built_in().into_iter().find(|p| p.name == "Moving Spot").unwrap()
    }

    #[test]
    fn patch_wins_over_console_wins_over_settings() {
        let fixture = Fixture { dimmer: 0.2, ..default() };
        let profile = spot();
        let (own, source) = resolve(&fixture, &profile, None, None);
        assert_eq!((own.dimmer, source), (0.2, "fixture"));
        let mut universe = crate::stage::dmx::Universe { channels: [0; 512], updated: Instant::now(), source: "test".into() };
        universe.channels[4] = 255; // dimmer is the fifth channel
        let (console, source) = resolve(&fixture, &profile, Some(&universe), None);
        assert_eq!((console.dimmer, source), (1.0, "dmx"));
        let mut overrides = StageOverrides::default();
        overrides.values.insert("dimmer".into(), oxide_tarsia::live::Sig::scalar(0.5));
        overrides.values.insert("color".into(), oxide_tarsia::live::Sig::color(1.0, 0.0, 0.0, 1.0));
        let (patched, source) = resolve(&fixture, &profile, Some(&universe), Some(&overrides));
        assert_eq!((patched.dimmer, source), (0.5, "patch"));
        assert_eq!(patched.color, [1.0, 0.0, 0.0]);
        // A console is ignored when the fixture does not follow it.
        let fixture = Fixture { follow_dmx: false, ..fixture };
        assert_eq!(resolve(&fixture, &profile, Some(&universe), None).1, "fixture");
    }

    #[test]
    fn beam_meshes_have_colours() {
        for gobo in 0..GOBO_MESHES {
            let mesh = beam_mesh(gobo);
            assert!(mesh.attribute(Mesh::ATTRIBUTE_COLOR).is_some());
            assert!(mesh.count_vertices() > 100);
        }
    }

    #[test]
    fn fixtures_drive_the_output_universe() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<Dmx>()
            .init_resource::<Profiles>()
            .init_resource::<StageContent>()
            .add_systems(Update, resolve_fixtures);
        app.world_mut().spawn((Name::new("Wash 1"), Fixture { profile: "RGB Par".into(), universe: 2, address: 10, dimmer: 1.0, color: Color::linear_rgb(1.0, 0.0, 0.0), ..default() }));
        app.update();
        let dmx = app.world().resource::<Dmx>();
        let universe = dmx.outputs.get(&2).expect("output universe");
        assert_eq!(universe.get(10), 255, "dimmer");
        assert_eq!(universe.get(11), 255, "red");
        assert_eq!(universe.get(12), 0, "green");
        assert_eq!(dmx.patch, vec![(2, 10, 14, "Wash 1".to_owned())]);
    }
}
