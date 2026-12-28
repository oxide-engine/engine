//! BRP methods of the stage (`oxide.live.stage`, `oxide.live.dmx*`,
//! `oxide.live.profiles`, `oxide.live.laser.*`), names and parameters in
//! `oxide_protocol::stage`.

use oxide_platform::time::Instant;

use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_protocol::stage::{
    DmxConfig, DmxInject, DmxMonitor, DmxOutput, DmxQuery, FixtureRow, LaserArm, LaserFrameIn, LaserRow, ProfileRow, ProjectorRow, ScreenRow, StageState, ZoneRow, methods,
};
use oxide_remote::{OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::Value;

use super::dmx::Dmx;
use super::fixture::{Fixture, FixtureLive, Profiles};
use super::laser::{LaserPoint, LaserProjector, LaserRuntime, LaserSafety, LaserZone, ZoneKind};
use super::projector::{Projector, Screen, SourceLive, StageSource};
use super::{StageContent, StageOverrides};

pub fn register_methods(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::STATE, state)
        .with_method(methods::DMX, dmx)
        .with_method(methods::DMX_CONFIG, dmx_config)
        .with_method(methods::DMX_INJECT, dmx_inject)
        .with_method(methods::PROFILES, profiles)
        .with_method(methods::LASER_ARM, laser_arm)
        .with_method(methods::LASER_STOP, laser_stop)
        .with_method(methods::LASER_FRAME, laser_frame)
}

fn to_json<T: serde::Serialize>(value: T) -> BrpResult {
    serde_json::to_value(value).map_err(|err| internal_error(err.to_string()))
}

fn name_of(world: &World, entity: Entity, fallback: &str) -> String {
    world.get::<Name>(entity).map(|n| n.as_str().to_owned()).unwrap_or_else(|| fallback.to_owned())
}

fn source_text(source: StageSource, image: &str, camera: &str) -> String {
    match source {
        StageSource::TestPattern => "test pattern".into(),
        StageSource::Image => format!("image {}", image.trim()),
        StageSource::Camera => format!("camera {}", camera.trim()),
    }
}

fn laser_row(world: &World, entity: Entity) -> Option<LaserRow> {
    let runtime = world.get::<LaserRuntime>(entity)?;
    Some(LaserRow {
        entity: entity.to_bits(),
        name: name_of(world, entity, "Laser"),
        source: runtime.source.clone(),
        points: runtime.target.len() as u32,
        visible: if runtime.emitting { runtime.scan.iter().filter(|p| p.is_lit()).count() as u32 } else { 0 },
        refresh_hz: runtime.refresh_hz,
        galvo_error: runtime.galvo_error,
        cut_by_zones: runtime.cut_by_zones,
        limited_by_zones: runtime.limited_by_zones,
        power: runtime.power,
        warnings: runtime.warnings.clone(),
        emitting: runtime.emitting,
        error: runtime.error.clone(),
    })
}

/// Everything on the stage now.
pub fn stage_state(world: &mut World) -> StageState {
    let mut state = StageState::default();
    let mut fixtures = world.query::<(Entity, &Fixture, &FixtureLive)>();
    for (entity, fixture, live) in fixtures.iter(world) {
        let a = &live.attributes;
        state.fixtures.push(FixtureRow {
            entity: entity.to_bits(),
            name: name_of(world, entity, "Fixture"),
            profile: live.profile.clone(),
            kind: live.kind.key().into(),
            universe: fixture.universe,
            address: fixture.address,
            channels: live.footprint,
            source: live.source.into(),
            dimmer: live.output,
            color: a.color,
            pan: live.pan,
            tilt: live.tilt,
            zoom: a.zoom,
            gobo: a.gobo,
            strobe: a.strobe,
            error: live.error.clone(),
        });
    }
    let mut projectors = world.query::<(Entity, &Projector, &SourceLive, Option<&StageOverrides>)>();
    for (entity, projector, live, overrides) in projectors.iter(world) {
        state.projectors.push(ProjectorRow {
            entity: entity.to_bits(),
            name: name_of(world, entity, "Projector"),
            source: source_text(projector.source, &projector.image, &projector.camera),
            brightness: overrides.and_then(|o| o.scalar("brightness")).unwrap_or(projector.brightness),
            fov: overrides.and_then(|o| o.scalar("fov")).unwrap_or(projector.fov),
            enabled: overrides.and_then(|o| o.scalar("enabled")).map_or(projector.enabled, |v| v > 0.5),
            error: live.error.clone(),
        });
    }
    let mut screens = world.query::<(Entity, &Screen, &SourceLive, Option<&StageOverrides>)>();
    for (entity, screen, live, overrides) in screens.iter(world) {
        state.screens.push(ScreenRow {
            entity: entity.to_bits(),
            name: name_of(world, entity, "Screen"),
            source: source_text(screen.source, &screen.image, &screen.camera),
            brightness: overrides.and_then(|o| o.scalar("brightness")).unwrap_or(screen.brightness),
            size: screen.size.to_array(),
            error: live.error.clone(),
        });
    }
    let mut lasers = world.query_filtered::<Entity, With<LaserProjector>>();
    let entities: Vec<Entity> = lasers.iter(world).collect();
    state.lasers = entities.into_iter().filter_map(|entity| laser_row(world, entity)).collect();
    let mut zones = world.query::<(Entity, &LaserZone)>();
    for (entity, zone) in zones.iter(world) {
        state.zones.push(ZoneRow {
            entity: entity.to_bits(),
            name: name_of(world, entity, "Laser Zone"),
            kind: match zone.kind {
                ZoneKind::Forbidden => "forbidden".into(),
                ZoneKind::Limit => "limit".into(),
            },
            max_power: zone.max_power,
        });
    }
    let by_name = |a: &String, b: &String| a.to_lowercase().cmp(&b.to_lowercase());
    state.fixtures.sort_by(|a, b| (a.universe, a.address).cmp(&(b.universe, b.address)).then_with(|| by_name(&a.name, &b.name)));
    state.projectors.sort_by(|a, b| by_name(&a.name, &b.name));
    state.screens.sort_by(|a, b| by_name(&a.name, &b.name));
    state.lasers.sort_by(|a, b| by_name(&a.name, &b.name));
    state.zones.sort_by(|a, b| by_name(&a.name, &b.name));
    state.safety = world.get_resource::<LaserSafety>().map(LaserSafety::state).unwrap_or_default();
    state.dmx = world.get_resource::<Dmx>().map(Dmx::ports).unwrap_or_default();
    state
}

fn state(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    to_json(stage_state(world))
}

fn dmx(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let query: DmxQuery = match params {
        Some(Value::Null) | None => DmxQuery::default(),
        params => parse_params(params)?,
    };
    let dmx = world.resource::<Dmx>();
    to_json(DmxMonitor { universes: dmx.monitor(query.universe), patch: dmx.patch.clone() })
}

fn dmx_config(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let config: DmxConfig = parse_params(params)?;
    let mut dmx = world.resource_mut::<Dmx>();
    let mut errors = Vec::new();
    let lan_changed = config.lan.is_some_and(|lan| lan != dmx.lan);
    if let Some(lan) = config.lan {
        dmx.lan = lan;
    }
    // A change of `lan` binds the open inputs again on the new address.
    let artnet = config.artnet_port.or(if lan_changed { dmx.artnet_port() } else { None });
    let sacn = config.sacn_port.or(if lan_changed { dmx.sacn_port() } else { None });
    if let Some(port) = artnet
        && let Err(err) = dmx.listen_artnet(port)
    {
        errors.push(format!("Art-Net: {err}"));
    }
    if let Some(port) = sacn
        && let Err(err) = dmx.listen_sacn(port)
    {
        errors.push(format!("sACN: {err}"));
    }
    if let Some(output) = config.output {
        dmx.output = output;
    }
    if let Some(address) = config.output_address {
        let address = address.trim();
        if address != "multicast" && address.parse::<std::net::Ipv4Addr>().is_err() {
            return Err(invalid_params("`output_address`: an IPv4 address or `multicast`"));
        }
        dmx.output_address = address.to_owned();
    }
    if dmx.output == DmxOutput::ArtNet && dmx.output_address == "multicast" {
        errors.push("Art-Net does not use multicast: choose an address".into());
    }
    dmx.error = if errors.is_empty() { None } else { Some(errors.join("; ")) };
    to_json(dmx.ports())
}

fn dmx_inject(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let inject: DmxInject = parse_params(params)?;
    if inject.universe == 0 || inject.start == 0 || usize::from(inject.start) + inject.values.len() > 513 {
        return Err(invalid_params("`universe` from 1, `start` 1..512, at most 512 channels"));
    }
    let mut dmx = world.resource_mut::<Dmx>();
    dmx.receive(inject.universe, usize::from(inject.start), &inject.values, "inject");
    to_json(dmx.ports())
}

fn profiles(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let content = world.get_resource::<StageContent>().cloned().unwrap_or_default();
    let mut profiles = world.resource_mut::<Profiles>();
    profiles.refresh(&content);
    let rows: Vec<ProfileRow> = profiles
        .list
        .iter()
        .map(|(profile, origin)| {
            let mut channels = profile.channels.clone();
            for cell in 1..=profile.cells {
                if profile.cell_channels.is_empty() {
                    break;
                }
                channels.extend(profile.cell_channels.iter().map(|c| format!("{c} {cell}")));
            }
            ProfileRow { name: profile.name.clone(), kind: profile.kind.key().into(), channels, origin: origin.clone() }
        })
        .collect();
    to_json(rows)
}

fn laser_arm(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: LaserArm = parse_params(params)?;
    let mut safety = world.resource_mut::<LaserSafety>();
    safety.arm(request.armed);
    info!("lasers {}", if request.armed { "armed" } else { "disarmed" });
    to_json(safety.state())
}

fn laser_stop(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let mut safety = world.resource_mut::<LaserSafety>();
    safety.emergency_stop("control API");
    to_json(safety.state())
}

fn laser_frame(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: LaserFrameIn = parse_params(params)?;
    if request.points.len() > 20000 {
        return Err(invalid_params("at most 20000 points in a frame"));
    }
    let mut lasers = world.query_filtered::<(Entity, &Name), With<LaserProjector>>();
    let Some(entity) = lasers.iter(world).find(|(_, name)| name.as_str() == request.laser).map(|(e, _)| e) else {
        return Err(invalid_params(format!("no laser {:?}", request.laser)));
    };
    let points = request
        .points
        .iter()
        .map(|p| LaserPoint { x: p.x.clamp(-1.0, 1.0), y: p.y.clamp(-1.0, 1.0), color: [p.r, p.g, p.b].map(|c| c.clamp(0.0, 1.0)) })
        .collect();
    if let Some(mut runtime) = world.get_mut::<LaserRuntime>(entity) {
        runtime.network = Some((points, Instant::now()));
    }
    laser_row(world, entity).map(to_json).unwrap_or_else(|| Err(internal_error("laser without runtime")))
}
