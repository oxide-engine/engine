//! The water's BRP methods (`oxide.water.*`, `oxide.flow.*`), behind the
//! editor's `water.query`, `water.bodies`, `water.cost`, `flow.simulate`,
//! `flow.bake` and `flow.set_mode`.

use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_physics::PhysicsQuery;
use oxide_protocol::water::{
    BakeParams, BakeResult, FlowDomainRow, ModeResult, ProposeDomainParams, ProposeDomainResult, QueryParams, QueryResult, SetModeParams, SimulateParams,
    WaterAt, WaterBodies, WaterBodyRow, WaterCost, methods,
};
use oxide_remote::{EditorOnly, OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::Value;

use crate::body::{BodyWaves, WaterBody, WaterShape};
use crate::flow::{self, FlowDomain, FlowMode, FlowModifier, FlowRuntime};
use crate::query::WaterQuery;
use crate::surface::BodyShape;
use crate::WaterContent;

/// The frame budget the cost read-outs compare with, ms (60 frames a second).
pub const BUDGET_MS: f32 = 1000.0 / 60.0;

/// Adds the water's methods.
pub fn register_methods(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::QUERY, query_method)
        .with_method(methods::BODIES, bodies_method)
        .with_method(methods::COST, cost_method)
        .with_method(methods::SIMULATE, simulate_method)
        .with_method(methods::BAKE, bake_method)
        .with_method(methods::SET_MODE, set_mode_method)
        .with_method(methods::PROPOSE_DOMAIN, propose_domain_method)
}

fn entity_of(bits: u64) -> Result<Entity, bevy::remote::BrpError> {
    Entity::try_from_bits(bits).ok_or_else(|| invalid_params("entity is not valid"))
}

fn name_of(entity: Entity, name: Option<&Name>) -> String {
    name.map(|n| n.as_str().to_owned()).unwrap_or_else(|| format!("{entity}"))
}

/// `oxide.water.query`: the water at a position (default: the camera).
pub fn query_method(
    In(params): In<Option<Value>>,
    water: WaterQuery,
    names: Query<Option<&Name>>,
    cameras: Query<(&Camera, &GlobalTransform, Has<EditorOnly>), With<Camera3d>>,
) -> BrpResult {
    let request: QueryParams = match params {
        Some(Value::Null) | None => QueryParams::default(),
        params => parse_params(params)?,
    };
    let position = request.position.map(Vec3::from).or_else(|| {
        let on = cameras.iter().filter(|(camera, ..)| camera.is_active);
        on.max_by_key(|(_, _, editor)| *editor).map(|(_, transform, _)| transform.translation())
    });
    let position = position.ok_or_else(|| invalid_params("no camera is on: give a position"))?;
    let hit = water.at(position).map(|hit| WaterAt {
        entity: hit.entity.to_bits(),
        name: name_of(hit.entity, names.get(hit.entity).ok().flatten()),
        height: hit.sample.height,
        normal: hit.sample.normal.to_array(),
        velocity: hit.sample.velocity.to_array(),
        depth: hit.sample.depth,
        submersion: hit.sample.submersion(position),
        deterministic: hit.sample.deterministic,
    });
    serde_json::to_value(QueryResult { position: position.to_array(), water: hit }).map_err(|e| internal_error(e.to_string()))
}

type BodyRowQuery<'w, 's> = Query<'w, 's, (Entity, Option<&'static Name>, &'static WaterBody, &'static GlobalTransform, Option<&'static BodyWaves>, Option<&'static BodyShape>), Without<EditorOnly>>;
type DomainRowQuery<'w, 's> = Query<'w, 's, (Entity, Option<&'static Name>, &'static FlowDomain, Option<&'static FlowRuntime>), Without<EditorOnly>>;

fn body_rows(bodies: &BodyRowQuery) -> Vec<WaterBodyRow> {
    let mut rows: Vec<WaterBodyRow> = bodies
        .iter()
        .map(|(entity, name, body, at, waves, shape)| {
            let area = match shape {
                Some(BodyShape::Lake(outline)) => polygon_area(outline),
                Some(BodyShape::River(river)) => river.samples.windows(2).map(|p| p[0].at.distance(p[1].at) * (p[0].half_width + p[1].half_width)).sum(),
                None => 0.0,
            };
            let size = body.waves.quality.size() as f32;
            let cascades = waves.map_or(0, |w| w.cascades.len()) as f32;
            // About 0.02 ms per cascade of 256² for the FFT, plus the drawing.
            let gpu_ms = 0.02 * cascades * (size / 256.0).powi(2) + if body.shape == WaterShape::Ocean { 0.6 } else { 0.15 };
            WaterBodyRow {
                entity: entity.to_bits(),
                name: name_of(entity, name),
                shape: format!("{:?}", body.shape),
                level: at.translation().z,
                wave_height: waves.map_or(0.0, |w| w.height),
                wave_period: waves.map_or(0.0, |w| w.period),
                area,
                gpu_ms,
                measured: false,
            }
        })
        .collect();
    rows.sort_by(|a, b| a.name.cmp(&b.name).then(a.entity.cmp(&b.entity)));
    rows
}

fn polygon_area(outline: &[Vec2]) -> f32 {
    let n = outline.len();
    (0..n).map(|i| outline[i].perp_dot(outline[(i + 1) % n])).sum::<f32>().abs() * 0.5
}

pub fn domain_row(entity: Entity, name: Option<&Name>, domain: &FlowDomain, runtime: Option<&FlowRuntime>) -> FlowDomainRow {
    let (w, h) = domain.cells();
    let cells = (w * h) as u64;
    let window = ((domain.local_window / domain.cell.max(0.05)).powi(2)) as usize;
    let measured = runtime.is_some_and(|r| r.measured) && domain.mode != FlowMode::Baked;
    let ms = if measured { runtime.map_or(0.0, |r| r.ms) } else { flow::estimate_ms(cells as usize, domain.mode, window) };
    FlowDomainRow {
        entity: entity.to_bits(),
        name: name_of(entity, name),
        mode: domain.mode.name().to_owned(),
        size: domain.size.to_array(),
        cell: domain.cell,
        cells,
        memory: cells * 5 * 4,
        ms,
        measured,
        baked: (!domain.baked.is_empty()).then(|| domain.baked.clone()),
        volume: runtime.map_or(0.0, |r| r.state.volume() as f32),
        time: runtime.map_or(0.0, |r| r.state.time as f32),
        settling: runtime.is_some_and(|r| r.settling || r.simulating().is_some()),
        warnings: flow::warnings(domain, runtime, BUDGET_MS),
    }
}

fn domain_rows(domains: &DomainRowQuery) -> Vec<FlowDomainRow> {
    let mut rows: Vec<FlowDomainRow> = domains.iter().map(|(e, name, domain, runtime)| domain_row(e, name, domain, runtime)).collect();
    rows.sort_by(|a, b| a.name.cmp(&b.name).then(a.entity.cmp(&b.entity)));
    rows
}

/// `oxide.water.bodies`: every body and domain.
pub fn bodies_method(In(_): In<Option<Value>>, bodies: BodyRowQuery, domains: DomainRowQuery) -> BrpResult {
    serde_json::to_value(WaterBodies { bodies: body_rows(&bodies), domains: domain_rows(&domains) }).map_err(|e| internal_error(e.to_string()))
}

/// `oxide.water.cost`: the same, with totals and the frame budget.
pub fn cost_method(In(_): In<Option<Value>>, bodies: BodyRowQuery, domains: DomainRowQuery, wakes: Option<Res<crate::wakes::Wakes>>) -> BrpResult {
    let bodies = body_rows(&bodies);
    let domains = domain_rows(&domains);
    let wakes_ms = wakes.map_or(0.0, |w| w.ms);
    let cost = WaterCost {
        // Folded from 0.0: an empty `sum` of floats is -0.0, which reads
        // "-0.00 ms" in the Water panel.
        cpu_ms: domains.iter().map(|d| d.ms).fold(wakes_ms, |a, b| a + b),
        wakes_ms,
        gpu_ms: bodies.iter().map(|b| b.gpu_ms).fold(0.0, |a, b| a + b) + domains.iter().filter(|d| d.cells > 0).count() as f32 * 0.1,
        memory: domains.iter().map(|d| d.memory).sum(),
        budget_ms: BUDGET_MS,
        bodies,
        domains,
    };
    serde_json::to_value(cost).map_err(|e| internal_error(e.to_string()))
}

/// `oxide.flow.simulate`: runs a domain in the background until its water
/// settles (or for `seconds`); `reset` starts from a dry bed captured again.
pub fn simulate_method(
    In(params): In<Option<Value>>,
    mut domains: Query<(Option<&Name>, &FlowDomain, &GlobalTransform, &mut FlowRuntime, Option<&flow::FlowEdgeWater>)>,
    modifiers: Query<(&FlowModifier, &GlobalTransform)>,
    physics: PhysicsQuery,
) -> BrpResult {
    let request: SimulateParams = parse_params(params)?;
    let entity = entity_of(request.entity)?;
    let (name, domain, at, mut runtime, edges) = domains.get_mut(entity).map_err(|_| invalid_params("the entity is not a Flow domain (or it is not ready yet)"))?;
    let all = modifiers.iter().map(|(m, at)| m.to_core(at)).collect();
    let bed = request.reset.then(|| flow::capture_bed(&physics, domain, at.translation()));
    if !flow::start_simulation(&mut runtime, all, domain.borders(), edges.map(|e| e.0.clone()), request.seconds, bed) {
        return Err(invalid_params("the domain is simulating already"));
    }
    serde_json::to_value(domain_row(entity, name, domain, Some(&runtime))).map_err(|e| internal_error(e.to_string()))
}

/// `oxide.flow.bake`: saves the domain's water as `.oxflow` in the project
/// and points the domain at it.
pub fn bake_method(
    In(params): In<Option<Value>>,
    mut domains: Query<(Option<&Name>, &mut FlowDomain, &mut FlowRuntime)>,
    content: Res<WaterContent>,
    registry: Res<AppTypeRegistry>,
) -> BrpResult {
    let request: BakeParams = parse_params(params)?;
    let entity = entity_of(request.entity)?;
    let (name, mut domain, mut runtime) = domains.get_mut(entity).map_err(|_| invalid_params("the entity is not a Flow domain (or it is not ready yet)"))?;
    if runtime.simulating().is_some() {
        return Err(invalid_params("the domain is still simulating: bake when it has settled"));
    }
    let slug = |text: &str| -> String {
        let s: String = text.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
        s.trim_matches('_').to_owned()
    };
    let path = request.path.clone().unwrap_or_else(|| format!("water/{}.oxflow", { let s = slug(&name_of(entity, name)); if s.is_empty() { "flow".to_owned() } else { s } }));
    if !path.ends_with(".oxflow") || path.contains("..") {
        return Err(invalid_params("path must be a Content path ending in .oxflow"));
    }
    let full = content.0.join(&path);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).map_err(|e| internal_error(format!("cannot create {}: {e}", parent.display())))?;
    }
    let mut bytes = Vec::new();
    runtime.state.write(&runtime.settings, &mut bytes).map_err(|e| internal_error(e.to_string()))?;
    std::fs::write(&full, &bytes).map_err(|e| internal_error(format!("cannot write {}: {e}", full.display())))?;
    let before = domain.clone();
    domain.baked = path.clone();
    // The state in memory is the one saved: no reload.
    runtime.loaded = path.clone();
    let edit = oxide_remote::editor::component_handles::component_edit(&registry, entity, "Bake Flow", &before, &*domain);
    let result = BakeResult { domain: domain_row(entity, name, &domain, Some(&runtime)), path, bytes: bytes.len() as u64, edit };
    serde_json::to_value(result).map_err(|e| internal_error(e.to_string()))
}

/// `oxide.flow.set_mode`: Baked, BakedLocal or Live.
pub fn set_mode_method(
    In(params): In<Option<Value>>,
    mut domains: Query<(Option<&Name>, &mut FlowDomain, Option<&FlowRuntime>)>,
    registry: Res<AppTypeRegistry>,
) -> BrpResult {
    let request: SetModeParams = parse_params(params)?;
    let entity = entity_of(request.entity)?;
    let mode = FlowMode::from_name(&request.mode).ok_or_else(|| invalid_params("mode must be Baked, BakedLocal or Live"))?;
    let (name, mut domain, runtime) = domains.get_mut(entity).map_err(|_| invalid_params("the entity is not a Flow domain"))?;
    let before = domain.clone();
    if domain.mode != mode {
        domain.mode = mode;
    }
    let edit = oxide_remote::editor::component_handles::component_edit(&registry, entity, "Flow Mode", &before, &*domain);
    let result = ModeResult { domain: domain_row(entity, name, &domain, runtime), edit };
    serde_json::to_value(result).map_err(|e| internal_error(e.to_string()))
}

/// `oxide.flow.propose_domain`: spawns a `FlowDomain` sized along a river's
/// spline path (`docs/water.md`, *Rivers from a path*).
pub fn propose_domain_method(
    In(params): In<Option<Value>>,
    mut commands: Commands,
    rivers: Query<(Option<&Name>, &WaterBody, &BodyShape)>,
) -> BrpResult {
    let request: ProposeDomainParams = parse_params(params)?;
    let entity = entity_of(request.entity)?;
    let (name, body, shape) = rivers.get(entity).map_err(|_| invalid_params("the entity is not a River water body"))?;
    let BodyShape::River(river) = shape else {
        return Err(invalid_params("the entity is not a River water body"));
    };
    let Some((center, domain)) = flow::propose_domain_for_river(river, &body.look, &body.waves) else {
        return Err(invalid_params("the river spline has fewer than two points"));
    };
    let domain_name = format!("{} Flow Domain", name_of(entity, name));
    let size = domain.size.to_array();
    let cell = domain.cell;
    let spawned = commands.spawn((Name::new(domain_name.clone()), Transform::from_translation(center), domain)).id();
    serde_json::to_value(ProposeDomainResult { entity: spawned.to_bits(), name: domain_name, size, cell }).map_err(|e| internal_error(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn methods_have_compatible_access() {
        IntoSystem::into_system(query_method).initialize(&mut World::new());
        IntoSystem::into_system(bodies_method).initialize(&mut World::new());
        IntoSystem::into_system(cost_method).initialize(&mut World::new());
        IntoSystem::into_system(simulate_method).initialize(&mut World::new());
        IntoSystem::into_system(bake_method).initialize(&mut World::new());
        IntoSystem::into_system(set_mode_method).initialize(&mut World::new());
        IntoSystem::into_system(propose_domain_method).initialize(&mut World::new());
    }

    #[test]
    fn a_level_without_domains_costs_plus_zero() {
        let mut world = World::new();
        let mut system = IntoSystem::into_system(cost_method);
        system.initialize(&mut world);
        let cost = system.run(None, &mut world).unwrap().unwrap();
        let cpu = cost["cpu_ms"].as_f64().unwrap();
        assert!(cpu == 0.0 && cpu.is_sign_positive(), "{cpu}");
    }

    #[test]
    fn a_square_lake_has_its_area() {
        let outline = [Vec2::ZERO, Vec2::new(10.0, 0.0), Vec2::new(10.0, 5.0), Vec2::new(0.0, 5.0)];
        assert_eq!(polygon_area(&outline), 50.0);
    }
}
