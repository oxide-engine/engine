//! Zones on the editor link: `oxide.zone.state`, the shells of the selected
//! zones in the viewport, with the weight written on each, and the handles
//! that change their size (radius and middle stop of a sphere; fade, bottom
//! and top of a region).

use bevy::prelude::*;
use bevy::reflect::ReflectPath;
use bevy::remote::{BrpError, BrpResult};
use oxide_protocol::zones::{OverrideParams, OverrideResult, StateParams, TargetField, ZoneField, ZoneRow, ZoneState};
use oxide_render::zones::{Overridable, ZoneOverride, ZoneValue};
use oxide_remote::EditorOnly;
use oxide_remote::editor::component_handles::component_edit;
use oxide_remote::editor::{Label, ViewportLabels};
use oxide_remote::editor::{EditorCamera, EditorGizmos, EditorState, GizmoFill, Handle, HandleId, HandleSystems, Handles, Motion};
use oxide_render::resolved::{LevelRenderSettings, ZONE_TARGET};
use oxide_render::weather::zones::{PRESET_FIELD, WeatherZoneTarget, ZONE_TARGET as WEATHER};
use oxide_render::weather::{LevelWeather, WeatherAt};
use oxide_render::zones::{Spline, Zone, ZoneRegion, ZoneSphere, Zones, path_in, region_outline};
use serde_json::Value;

pub fn plugin(app: &mut App) {
    app.init_resource::<ZoneGrab>().add_systems(
        Update,
        (draw_selected_zones, draw_selected_regions, draw_zone_weights, offer_zone_handles.in_set(HandleSystems::Offer), apply_zone_handles.in_set(HandleSystems::Apply)),
    );
}

/// The handles of a zone.
const RADIUS: u32 = 0;
const MIDDLE: u32 = 1;
const FADE: u32 = 2;
const BELOW: u32 = 3;
const ABOVE: u32 = 4;

/// A weight as the user reads it.
fn percent(weight: f32) -> String {
    format!("{:.0}%", weight * 100.0)
}

fn metres(value: f32) -> String {
    format!("{value:.1} m")
}

/// Where the handles of a sphere are: its centre, the direction they lie
/// along (the front of the zone) and the reach of the radius in the world.
fn sphere_axis(sphere: &ZoneSphere, transform: &GlobalTransform) -> (Vec3, Vec3, f32) {
    let (scale, rotation, center) = transform.to_scale_rotation_translation();
    (center, rotation * Vec3::X, (sphere.radius * scale.x).abs().max(1e-3))
}

/// Where the handles of a region are: a place on its outline away from the
/// points of the spline, the direction inwards there, and the lowest and
/// highest of the outline.
fn region_anchor(outline: &[Vec3]) -> Option<(Vec3, Vec3, f32, f32)> {
    if outline.len() < 3 {
        return None;
    }
    let ground: Vec<Vec2> = outline.iter().map(|point| point.truncate()).collect();
    let at = (oxide_render::zones::OUTLINE_STEPS / 2).min(outline.len() - 1);
    let inwards = inwards(&ground, at)?;
    let lowest = outline.iter().map(|point| point.z).fold(f32::INFINITY, f32::min);
    let highest = outline.iter().map(|point| point.z).fold(f32::NEG_INFINITY, f32::max);
    Some((outline[at], inwards.extend(0.0), lowest, highest))
}

/// The direction on the ground that goes inside the outline at one of its places.
fn inwards(ground: &[Vec2], i: usize) -> Option<Vec2> {
    let n = ground.len();
    let (previous, next) = (ground[(i + n - 1) % n], ground[(i + 1) % n]);
    let along = (next - previous).normalize_or_zero();
    let normal = Vec2::new(-along.y, along.x);
    [normal, -normal].into_iter().find(|side| oxide_render::zones::spline::inside(ground, ground[i] + *side * 0.05))
}

fn offer_zone_handles(
    editor: Option<Res<EditorState>>,
    handles: Option<ResMut<Handles>>,
    spheres: Query<(&ZoneSphere, &GlobalTransform)>,
    regions: Query<(&ZoneRegion, &Spline, &GlobalTransform)>,
) {
    let (Some(editor), Some(mut handles)) = (editor, handles) else { return };
    let Some(entity) = editor.primary().filter(|_| !editor.playing) else { return };
    let mut offer = |index: u32, position: Vec3, origin: Vec3, direction: Vec3, weight: f32, label: String| {
        handles.offer(Handle {
            id: HandleId { entity, index },
            position,
            motion: Motion::Line { origin, direction },
            color: zone_color(weight),
            selectable: false,
            label: Some(label),
        });
    };
    if let Ok((sphere, transform)) = spheres.get(entity) {
        let (center, axis, reach) = sphere_axis(sphere, transform);
        let falloff = sphere.falloff;
        offer(RADIUS, center + axis * reach, center, axis, falloff.edge, format!("Edge {} · {}", percent(falloff.edge), metres(sphere.radius)));
        if falloff.middle {
            let position = falloff.middle_position.clamp(0.0, 1.0);
            offer(MIDDLE, center + axis * reach * position, center, axis, falloff.middle_value, format!("Middle {}", percent(falloff.middle_value)));
        }
    }
    if let Ok((region, spline, transform)) = regions.get(entity)
        && let Some((anchor, inwards, lowest, highest)) = region_anchor(&region_outline(spline, transform))
    {
        let fade = region.fade.max(0.0);
        offer(FADE, anchor + inwards * fade, anchor, inwards, region.falloff.center, format!("Inside {} · fade {}", percent(region.falloff.center), metres(fade)));
        if region.limit_height {
            let (below, above) = (region.below.max(0.0), region.above.max(0.0));
            offer(BELOW, anchor.with_z(lowest - below), anchor.with_z(lowest), -Vec3::Z, 0.0, format!("Below {}", metres(below)));
            offer(ABOVE, anchor.with_z(highest + above), anchor.with_z(highest), Vec3::Z, 0.0, format!("Above {}", metres(above)));
        }
    }
}

/// A zone as it was when one of its handles was grabbed.
#[derive(Resource, Default)]
struct ZoneGrab(Option<Grabbed>);

#[derive(Clone, Copy)]
enum Grabbed {
    Sphere(Entity, ZoneSphere),
    Region(Entity, ZoneRegion),
}

/// Follows the drag of a zone handle; once it ends the change goes to the
/// editor's command log, and Esc puts the zone back.
fn apply_zone_handles(
    editor: Option<ResMut<EditorState>>,
    handles: Option<Res<Handles>>,
    registry: Res<AppTypeRegistry>,
    mut grabbed: ResMut<ZoneGrab>,
    mut spheres: Query<(&mut ZoneSphere, &GlobalTransform)>,
    mut regions: Query<(&mut ZoneRegion, &Spline, &GlobalTransform)>,
) {
    let (Some(mut editor), Some(handles)) = (editor, handles) else { return };
    if let Some(drag) = handles.drag() {
        let entity = drag.id.entity;
        if let Ok((mut sphere, transform)) = spheres.get_mut(entity)
            && matches!(drag.id.index, RADIUS | MIDDLE)
        {
            if drag.started {
                grabbed.0 = Some(Grabbed::Sphere(entity, *sphere));
            }
            let (center, axis, reach) = sphere_axis(&sphere, transform);
            let along = (drag.position - center).dot(axis).max(0.0);
            let mut changed = *sphere;
            match drag.id.index {
                RADIUS => changed.radius = (along / reach * sphere.radius).max(0.01),
                _ => changed.falloff.middle_position = (along / reach).clamp(0.01, 0.99),
            }
            if *sphere != changed {
                *sphere = changed;
            }
        } else if let Ok((mut region, spline, transform)) = regions.get_mut(entity)
            && matches!(drag.id.index, FADE | BELOW | ABOVE)
            && let Some((anchor, inwards, lowest, highest)) = region_anchor(&region_outline(spline, transform))
        {
            if drag.started {
                grabbed.0 = Some(Grabbed::Region(entity, *region));
            }
            let mut changed = *region;
            match drag.id.index {
                FADE => changed.fade = (drag.position - anchor).dot(inwards).max(0.0),
                BELOW => changed.below = (lowest - drag.position.z).max(0.0),
                _ => changed.above = (drag.position.z - highest).max(0.0),
            }
            if *region != changed {
                *region = changed;
            }
        }
    }
    if let Some(finished) = handles.finished() {
        match grabbed.0.take() {
            Some(Grabbed::Sphere(entity, before)) => {
                if let Ok((mut sphere, _)) = spheres.get_mut(entity) {
                    if finished.cancelled {
                        *sphere = before;
                    } else {
                        let label = if finished.drag.id.index == RADIUS { "Zone Radius" } else { "Zone Middle Stop" };
                        editor.component_edits.extend(component_edit(&registry, entity, label, &before, &*sphere));
                    }
                }
            }
            Some(Grabbed::Region(entity, before)) => {
                if let Ok((mut region, ..)) = regions.get_mut(entity) {
                    if finished.cancelled {
                        *region = before;
                    } else {
                        let label = if finished.drag.id.index == FADE { "Zone Fade" } else { "Zone Height" };
                        editor.component_edits.extend(component_edit(&registry, entity, label, &before, &*region));
                    }
                }
            }
            None => {}
        }
    }
}

/// `oxide.zone.state`: the zones of the level and what they do at a position.
pub fn state_method(
    In(params): In<Option<Value>>,
    zones: Zones,
    rows: Query<(Entity, Option<&Name>, &Zone), Without<EditorOnly>>,
    cameras: Query<(&Camera, &GlobalTransform, Has<EditorOnly>), With<Camera3d>>,
    level: Option<Res<LevelRenderSettings>>,
    weather: Option<Res<LevelWeather>>,
    weather_at: WeatherAt,
    registry: Res<AppTypeRegistry>,
) -> BrpResult {
    let request: StateParams = match params {
        Some(params) => oxide_remote::parse_params(Some(params))?,
        None => StateParams::default(),
    };
    // Where the picture is drawn from: the camera that is on, the editor's first.
    let position = request.position.map(Vec3::from).or_else(|| {
        let on = cameras.iter().filter(|(camera, ..)| camera.is_active);
        on.max_by_key(|(_, _, editor)| *editor).map(|(_, transform, _)| transform.translation())
    });
    let position = position.ok_or_else(|| oxide_remote::invalid_params("no camera is on: give a position"))?;

    let weights = zones.weights(position);
    let mut list: Vec<ZoneRow> = rows
        .iter()
        .map(|(entity, name, zone)| ZoneRow {
            entity: entity.to_bits(),
            name: name.map(|n| n.as_str().to_owned()).unwrap_or_else(|| format!("{entity}")),
            weight: weights.iter().find(|(zone, _)| *zone == entity).map_or(0.0, |(_, weight)| *weight),
            strength: zone.strength,
            overrides: zone.overrides.iter().map(|o| o.field.clone()).collect(),
        })
        .collect();
    list.sort_by(|a, b| b.weight.total_cmp(&a.weight).then(a.name.cmp(&b.name)).then(a.entity.cmp(&b.entity)));

    // Every value the zones change: the level's and what it becomes here.
    let mut fields = Vec::new();
    let mut catalog = Vec::new();
    let mut compare = |target: &str, base: &dyn PartialReflect, here: &dyn PartialReflect| {
        let show = |from: &dyn PartialReflect, path: &str| path.reflect_element(from).map(|value| format!("{value:?}")).ok();
        let mut seen: Vec<&str> = Vec::new();
        for (_, _, zone) in &rows {
            for o in &zone.overrides {
                let Some(path) = path_in(target, &o.field) else { continue };
                if seen.contains(&path) {
                    continue;
                }
                seen.push(path);
                if let (Some(level), Some(value)) = (show(base, path), show(here, path)) {
                    fields.push(ZoneField { field: o.field.clone(), level, value });
                }
            }
        }
    };
    if let Some(base) = level.as_deref().and_then(|level| level.0.as_ref()) {
        for field in oxide_render::zones::overridable(ZONE_TARGET, base) {
            if let Some(value) = oxide_remote::editor::component_handles::component_json(&registry, &field.value) {
                catalog.push(TargetField { field: field.field, value, options: field.options });
            }
        }
        let mut here = base.clone();
        zones.resolve(ZONE_TARGET, &mut here, position);
        compare(ZONE_TARGET, base, &here);
    }
    if let Some(weather) = weather.as_deref().filter(|weather| weather.active) {
        let (values, surface) = weather_at.resolve(position);
        compare(WEATHER, &WeatherZoneTarget::new(&weather.values, &weather.surface), &WeatherZoneTarget::new(&values, &surface));
    }
    fields.sort_by(|a, b| a.field.cmp(&b.field));
    for field in other_targets(weather.as_deref()) {
        if let Some(value) = oxide_remote::editor::component_handles::component_json(&registry, &field.value) {
            catalog.push(TargetField { field: field.field, value, options: field.options });
        }
    }
    serde_json::to_value(ZoneState { position: position.to_array(), zones: list, fields, catalog }).map_err(BrpError::internal)
}

/// The value of an override as the control API gives it, for a field of the level.
fn zone_value(given: &Value, known: &Overridable) -> Result<ZoneValue, BrpError> {
    let wrong = |wanted: &str| oxide_remote::invalid_params(format!("`{}` takes {wanted}", known.field));
    let numbers = |count: std::ops::RangeInclusive<usize>| {
        let list: Option<Vec<f32>> = given.as_array().and_then(|items| items.iter().map(|item| item.as_f64().map(|x| x as f32)).collect());
        list.filter(|list| count.contains(&list.len()))
    };
    match &known.value {
        ZoneValue::Number(_) => given.as_f64().map(|x| ZoneValue::Number(x as f32)).ok_or_else(|| wrong("a number")),
        ZoneValue::Switch(_) => given.as_bool().map(ZoneValue::Switch).ok_or_else(|| wrong("true or false")),
        // The preset of the weather: the engine's by name or path, or a file of the project.
        ZoneValue::Choice(_) if known.field == PRESET_FIELD => {
            let path = given.as_str().map(crate::weather::preset_path);
            let exists = |path: &String| oxide_weather_core::engine_preset(path).is_some() || path.ends_with(".oxweather");
            path.filter(exists).map(ZoneValue::Choice).ok_or_else(|| wrong("a weather preset: a name (Rain) or the path of an .oxweather"))
        }
        ZoneValue::Choice(_) => {
            let name = given.as_str().filter(|name| known.options.iter().any(|option| option == name));
            name.map(|name| ZoneValue::Choice(name.to_owned())).ok_or_else(|| wrong(&format!("one of {}", known.options.join(", "))))
        }
        ZoneValue::Vector(_) => numbers(3..=3).map(|v| ZoneValue::Vector(Vec3::new(v[0], v[1], v[2]))).ok_or_else(|| wrong("[x, y, z]")),
        ZoneValue::Color(_) => numbers(3..=4)
            .map(|c| ZoneValue::Color(Color::linear_rgba(c[0], c[1], c[2], c.get(3).copied().unwrap_or(1.0))))
            .ok_or_else(|| wrong("[r, g, b, a], linear")),
    }
}

/// `oxide.zone.override`: a zone overrides a field, changes the value it
/// wants, or stops overriding it. The editor records the answer in its
/// command log.
pub fn override_method(
    In(params): In<Option<Value>>,
    registry: Res<AppTypeRegistry>,
    level: Option<Res<LevelRenderSettings>>,
    weather: Option<Res<LevelWeather>>,
    mut zones: Query<&mut Zone>,
) -> BrpResult {
    let request: OverrideParams = oxide_remote::parse_params(params)?;
    let entity = Entity::try_from_bits(request.entity).ok_or_else(|| oxide_remote::invalid_params("entity is not valid"))?;
    let mut zone = zones.get_mut(entity).map_err(|_| oxide_remote::invalid_params("the entity is not a zone"))?;
    let mut after = zone.clone();
    if request.remove {
        let before = after.overrides.len();
        after.overrides.retain(|o| o.field != request.field);
        if after.overrides.len() == before {
            return Err(oxide_remote::invalid_params(format!("the zone does not override `{}`", request.field)));
        }
    } else {
        let base = level.as_deref().and_then(|level| level.0.as_ref());
        let render = base.map(|base| oxide_render::zones::overridable(ZONE_TARGET, base)).unwrap_or_default();
        let known = render.into_iter().chain(other_targets(weather.as_deref())).find(|known| known.field == request.field).ok_or_else(|| {
            if base.is_none() && path_in(ZONE_TARGET, &request.field).is_some() {
                oxide_remote::invalid_params("the level has no Render Settings to override")
            } else {
                oxide_remote::invalid_params(format!("`{}` cannot be overridden: see `catalog` in zone.state", request.field))
            }
        })?;
        let existing = after.overrides.iter().position(|o| o.field == request.field);
        let value = match (&request.value, existing) {
            (Some(given), _) => zone_value(given, &known)?,
            // No value: a new override starts from the level's, an existing one stays.
            (None, Some(at)) => after.overrides[at].value.clone(),
            (None, None) => known.value.clone(),
        };
        match existing {
            Some(at) => after.overrides[at].value = value,
            None => after.overrides.push(ZoneOverride::new(request.field.clone(), value)),
        }
    }
    let edit = component_edit(&registry, entity, if request.remove { "Remove Zone Override" } else { "Zone Override" }, &*zone, &after);
    if edit.is_some() {
        *zone = after;
    }
    let overrides = zone.overrides.iter().map(|o| o.field.clone()).collect();
    serde_json::to_value(OverrideResult { edit, overrides }).map_err(BrpError::internal)
}

/// Lines of the weights view, each way.
const WEIGHT_LINES: usize = 72;

/// The colour of a zone in the weights view: one each, far apart on the wheel.
fn weight_color(index: usize) -> Color {
    // The golden angle: neighbours in the list never get neighbouring hues.
    Color::hsl((index as f32 * 137.508) % 360.0, 0.85, 0.6)
}

/// What the weights view paints at a place: the colours of the zones there,
/// mixed by their weight, as solid as the total weight (nothing where no
/// zone reaches). Where zones add up to more than 1 the paint turns white:
/// there they share, none gets its whole weight.
fn weight_paint(weights: &[(usize, f32)]) -> Color {
    let total: f32 = weights.iter().map(|(_, weight)| weight).sum();
    if total <= 1e-4 {
        return Color::NONE;
    }
    let mut mixed = Vec3::ZERO;
    for (index, weight) in weights {
        let color = weight_color(*index).to_linear();
        mixed += Vec3::new(color.red, color.green, color.blue) * (*weight / total);
    }
    let crowded = ((total - 1.0) / 1.0).clamp(0.0, 1.0);
    let mixed = mixed.lerp(Vec3::ONE, crowded * 0.7);
    Color::linear_rgba(mixed.x, mixed.y, mixed.z, 0.15 + 0.85 * total.min(1.0))
}

/// Show › Zone Weights: the weight of every zone painted on a level sheet
/// around what the camera looks at, one colour per zone, with the name of
/// each zone at its place. The sheet lies at the height of the selected
/// zone, or of the middle of all the zones.
fn draw_zone_weights(
    editor: Option<Res<EditorState>>,
    zones: Zones,
    places: Query<(Entity, &GlobalTransform, Option<&Name>), With<Zone>>,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    // Optional: the gizmo group exists only with the editor plugins.
    paint: Option<Gizmos<GizmoFill>>,
    mut labels: Option<ResMut<ViewportLabels>>,
) {
    let (Some(editor), Some(mut paint)) = (editor, paint) else { return };
    if !editor.show.zone_weights || editor.show.game_view || editor.viewing_game() || places.is_empty() {
        return;
    }
    let Ok((_, camera_transform)) = camera.single() else { return };
    // The order of the zones, the same as `Zones::weights` gives them in.
    let mut order: Vec<Entity> = places.iter().map(|(entity, ..)| entity).collect();
    order.sort();
    let height = editor
        .primary()
        .and_then(|primary| places.get(primary).ok())
        .map(|(_, place, _)| place.translation().z)
        .unwrap_or_else(|| places.iter().map(|(_, place, _)| place.translation().z).sum::<f32>() / order.len() as f32);

    // Where the camera looks at the sheet, and how much of it to paint.
    let eye = camera_transform.translation();
    let forward = camera_transform.forward().as_vec3();
    let reach = if forward.z.abs() > 1e-3 { (height - eye.z) / forward.z } else { -1.0 };
    let distance = if reach > 0.0 { reach.min(2000.0) } else { (eye.z - height).abs().max(20.0) * 3.0 };
    let focus = (eye + forward * distance).with_z(height);
    let half = (distance * 1.1).clamp(10.0, 2000.0);
    // The lines stay on a grid of the world: the paint does not swim as the camera moves.
    let step = (half * 2.0 / WEIGHT_LINES as f32).log2().ceil().exp2();
    let origin = ((focus.truncate() - Vec2::splat(half)) / step).floor() * step;
    let count = (half * 2.0 / step).ceil() as usize + 1;

    let at = |column: usize, row: usize| (origin + Vec2::new(column as f32, row as f32) * step).extend(height);
    let colors: Vec<Color> = (0..count * count)
        .map(|cell| {
            let weights: Vec<(usize, f32)> = zones
                .weights(at(cell % count, cell / count))
                .into_iter()
                .filter_map(|(zone, weight)| Some((order.binary_search(&zone).ok()?, weight)))
                .collect();
            weight_paint(&weights)
        })
        .collect();
    for line in 0..count {
        paint.linestrip_gradient((0..count).map(|i| (at(i, line), colors[line * count + i])));
        paint.linestrip_gradient((0..count).map(|i| (at(line, i), colors[i * count + line])));
    }

    // The legend, in place: each zone's name in its colour, with its weight at the camera.
    let here = zones.weights(eye);
    for (entity, place, name) in &places {
        let Ok(index) = order.binary_search(&entity) else { continue };
        let position = place.translation();
        if (position - eye).dot(forward) <= 0.0 {
            continue;
        }
        let weight = here.iter().find(|(zone, _)| *zone == entity).map_or(0.0, |(_, weight)| *weight);
        let name = name.map_or_else(|| format!("{entity}"), |name| name.as_str().to_owned());
        if let Some(labels) = labels.as_mut() {
            labels.add_with(Label { position, text: format!("{name} · {}", percent(weight)), color: weight_color(index), offset: Vec2::new(16.0, -22.0), priority: 1 });
        }
    }
}

/// Rings of the fill of a selected zone, from its centre to its edge.
const FILL_RINGS: usize = 28;

/// The colour of the fill where the zone weighs `weight`: thin, so the rings
/// read as a tint and the scene stays visible through them.
fn fill_color(weight: f32) -> Color {
    zone_color(1.0).with_alpha(0.06 + 0.5 * weight.clamp(0.0, 1.0))
}

/// How visible a zone that is not selected is, with Show › Zones on.
const FAINT: f32 = 0.35;

/// The colour of zones in the viewport (`oxide_protocol::icon_colors::ZONE`).
fn zone_color(weight: f32) -> Color {
    let rgb = oxide_protocol::icon_colors::ZONE;
    let channel = |shift: u32| ((rgb >> shift) & 0xff) as u8;
    // A shell is as bright as the zone weighs there; an empty one stays visible.
    Color::srgb_u8(channel(16), channel(8), channel(0)).with_alpha(0.25 + 0.75 * weight.clamp(0.0, 1.0))
}

/// The shells of the selected sphere zones, on the editor's gizmo layer: the
/// centre, the stop in the middle if there is one, and the edge, each as
/// bright as the weight there.
fn draw_selected_zones(
    editor: Option<Res<EditorState>>,
    spheres: Query<(&ZoneSphere, &GlobalTransform)>,
    all: Query<(Entity, &ZoneSphere, &GlobalTransform)>,
    // Optional: the gizmo groups exist only with the editor plugins.
    gizmos: Option<Gizmos<EditorGizmos>>,
    fill: Option<Gizmos<GizmoFill>>,
    mut labels: Option<ResMut<ViewportLabels>>,
) {
    let (Some(editor), Some(mut gizmos), Some(mut fill)) = (editor, gizmos, fill) else { return };
    if editor.playing {
        return;
    }
    // Show › Zones: every other zone, faint.
    if editor.show.zones && !editor.show.game_view {
        for (entity, sphere, transform) in &all {
            if !editor.selection.contains(&entity) {
                let (scale, rotation, center) = transform.to_scale_rotation_translation();
                shell(&mut gizmos, center, rotation, scale * sphere.radius.max(1e-3), zone_color(0.0).with_alpha(FAINT));
            }
        }
    }
    for entity in &editor.selection {
        let Ok((sphere, transform)) = spheres.get(*entity) else { continue };
        let (scale, rotation, center) = transform.to_scale_rotation_translation();
        let falloff = sphere.falloff;
        let radius = sphere.radius.max(1e-3);
        shell(&mut gizmos, center, rotation, scale * radius, zone_color(falloff.edge));
        if falloff.middle {
            let position = falloff.middle_position.clamp(0.0, 1.0);
            shell(&mut gizmos, center, rotation, scale * radius * position, zone_color(falloff.middle_value));
        }
        // The fill: rings on the ground plane of the zone, each as solid as
        // the weight there, so the gradient is seen at a glance.
        for ring in 1..FILL_RINGS {
            let t = ring as f32 / FILL_RINGS as f32;
            let weight = falloff.at(t);
            if weight > 0.0 {
                let half = (scale * radius * t).abs().max(Vec3::splat(1e-3));
                fill.ellipse(Isometry3d::new(center, rotation), Vec2::new(half.x, half.y), fill_color(weight)).resolution(64);
            }
        }
        // The centre: a small cross along the axes of the zone.
        let arm = (scale * radius * 0.04).max(Vec3::splat(0.05));
        let color = zone_color(falloff.center);
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            let half = rotation * (axis * arm);
            gizmos.line(center - half, center + half, color);
        }
        // The weight at the centre, written next to it (the edge and the
        // middle stop have theirs on their handles).
        if editor.primary() == Some(*entity)
            && let Some(labels) = labels.as_mut()
        {
            labels.add_with(Label { position: center, text: format!("Center {}", percent(falloff.center)), color: zone_color(1.0), offset: Vec2::new(16.0, 0.0), priority: 4 });
        }
    }
}

/// The selected region zones, on the editor's gizmo layer: the outline, as
/// bright as the weight on it, the line inside it where the fade ends, and
/// its bottom and top when it has them. The points of the spline are handles.
fn draw_selected_regions(
    editor: Option<Res<EditorState>>,
    regions: Query<(&ZoneRegion, &Spline, &GlobalTransform)>,
    all: Query<(Entity, &Spline, &GlobalTransform), With<ZoneRegion>>,
    // Optional: the gizmo groups exist only with the editor plugins.
    gizmos: Option<Gizmos<EditorGizmos>>,
    fill: Option<Gizmos<GizmoFill>>,
) {
    let (Some(editor), Some(mut gizmos), Some(mut fill)) = (editor, gizmos, fill) else { return };
    if editor.playing {
        return;
    }
    let closed = |line: &[Vec3]| line.iter().copied().chain(line.first().copied()).collect::<Vec<_>>();
    // Show › Zones: every other region, faint.
    if editor.show.zones && !editor.show.game_view {
        for (entity, spline, transform) in &all {
            if !editor.selection.contains(&entity) {
                gizmos.linestrip(closed(&region_outline(spline, transform)), zone_color(0.0).with_alpha(FAINT));
            }
        }
    }
    for entity in &editor.selection {
        let Ok((region, spline, transform)) = regions.get(*entity) else { continue };
        let outline = region_outline(spline, transform);
        if outline.len() < 2 {
            continue;
        }
        gizmos.linestrip(closed(&outline), zone_color(region.falloff.edge));
        if region.fade > 0.0 {
            gizmos.linestrip(closed(&inset(&outline, region.fade)), zone_color(region.falloff.center));
            // The fill: lines across the fade, each as solid as the weight there.
            let bands = FILL_RINGS / 2;
            for band in 1..bands {
                let across = band as f32 / bands as f32;
                let weight = region.falloff.at(1.0 - across);
                let line = inset(&outline, region.fade * across);
                if weight > 0.0 && line.len() >= 3 {
                    fill.linestrip(closed(&line), fill_color(weight));
                }
            }
        }
        if region.limit_height {
            // The bottom and the top of the region.
            let lowest = outline.iter().map(|point| point.z).fold(f32::INFINITY, f32::min) - region.below.max(0.0);
            let highest = outline.iter().map(|point| point.z).fold(f32::NEG_INFINITY, f32::max) + region.above.max(0.0);
            for z in [lowest, highest] {
                gizmos.linestrip(closed(&outline).into_iter().map(|point| point.with_z(z)), zone_color(0.0));
            }
        }
    }
}

/// An outline moved inwards by `distance` on the ground: where the fade of a
/// region ends. Points that would cross to the other side stay out.
fn inset(outline: &[Vec3], distance: f32) -> Vec<Vec3> {
    let ground: Vec<Vec2> = outline.iter().map(|point| point.truncate()).collect();
    let n = outline.len();
    (0..n)
        .filter_map(|i| {
            let moved = ground[i] + inwards(&ground, i)? * distance;
            let far_enough = oxide_render::zones::spline::distance_to_outline(&ground, moved) >= distance * 0.98;
            (far_enough && oxide_render::zones::spline::inside(&ground, moved)).then(|| moved.extend(outline[i].z))
        })
        .collect()
}

/// An ellipsoid as three ellipses, one per plane of the zone.
fn shell(gizmos: &mut Gizmos<EditorGizmos>, center: Vec3, rotation: Quat, half: Vec3, color: Color) {
    let half = half.abs().max(Vec3::splat(1e-3));
    // An ellipse is drawn in the XY plane of its isometry.
    let planes = [
        (Quat::IDENTITY, Vec2::new(half.x, half.y)),
        (Quat::from_rotation_x(std::f32::consts::FRAC_PI_2), Vec2::new(half.x, half.z)),
        (Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2), Vec2::new(half.z, half.y)),
    ];
    for (plane, half_size) in planes {
        gizmos.ellipse(Isometry3d::new(center, rotation * plane), half_size, color).resolution(64);
    }
}


/// Targets other than the Render Settings that zones can change: the weather of the
/// Sky (a preset, or value by value) and the water's wave scale (evaluated where the
/// water is, not at the camera).
fn other_targets(weather: Option<&LevelWeather>) -> Vec<Overridable> {
    let mut targets = Vec::new();
    if let Some(weather) = weather.filter(|weather| weather.active) {
        targets.push(Overridable {
            field: PRESET_FIELD.to_owned(),
            value: ZoneValue::Choice(weather.preset.clone()),
            options: oxide_protocol::weather::engine_rows().into_iter().map(|row| row.path).collect(),
        });
        targets.extend(oxide_render::zones::overridable(WEATHER, &WeatherZoneTarget::new(&weather.values, &weather.surface)));
    }
    #[cfg(feature = "water")]
    targets.extend(oxide_render::zones::overridable(oxide_water::surface::ZONE_TARGET, &oxide_water::surface::WaterZoneTarget::default()));
    targets
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn systems_initialize() {
        IntoSystem::into_system(state_method).initialize(&mut World::new());
        IntoSystem::into_system(draw_selected_zones).initialize(&mut World::new());
        IntoSystem::into_system(draw_selected_regions).initialize(&mut World::new());
        IntoSystem::into_system(override_method).initialize(&mut World::new());
        IntoSystem::into_system(draw_zone_weights).initialize(&mut World::new());
        IntoSystem::into_system(offer_zone_handles).initialize(&mut World::new());
        IntoSystem::into_system(apply_zone_handles).initialize(&mut World::new());
    }

    fn world_with(bundle: impl Bundle) -> (World, Entity) {
        let mut world = World::new();
        let registry = AppTypeRegistry::default();
        registry.write().register::<ZoneSphere>();
        registry.write().register::<ZoneRegion>();
        world.insert_resource(registry);
        world.init_resource::<EditorState>();
        world.init_resource::<ZoneGrab>();
        let entity = world.spawn(bundle).id();
        world.resource_mut::<EditorState>().selection = vec![entity].into();
        (world, entity)
    }

    #[test]
    fn the_weights_view_paints_each_zone_in_its_colour() {
        assert_eq!(weight_paint(&[]), Color::NONE);
        assert_eq!(weight_paint(&[(0, 0.0)]), Color::NONE, "a hole stays empty");
        // One zone at full weight: its own colour, solid.
        let alone = weight_paint(&[(2, 1.0)]).to_linear();
        let own = weight_color(2).to_linear();
        assert!((alone.red - own.red).abs() < 1e-4 && (alone.green - own.green).abs() < 1e-4 && (alone.alpha - 1.0).abs() < 1e-4);
        // Half weight: the same colour, thinner.
        assert!(weight_paint(&[(2, 0.5)]).alpha() < 0.6);
        // Two zones that add up to more than 1: whiter than either.
        let crowded = weight_paint(&[(0, 1.0), (1, 1.0)]).to_linear();
        let (a, b) = (weight_color(0).to_linear(), weight_color(1).to_linear());
        assert!(crowded.red + crowded.green + crowded.blue > (a.red + a.green + a.blue + b.red + b.green + b.blue) / 2.0);
        assert_ne!(weight_color(0), weight_color(1));
    }

    #[test]
    fn a_value_from_the_control_api_takes_the_kind_of_the_field() {
        let field = |value: ZoneValue, options: &[&str]| Overridable { field: "RenderSettings.x".into(), value, options: options.iter().map(|o| (*o).to_owned()).collect() };
        assert_eq!(zone_value(&serde_json::json!(0.5), &field(ZoneValue::Number(0.0), &[])).unwrap(), ZoneValue::Number(0.5));
        assert!(zone_value(&serde_json::json!("thick"), &field(ZoneValue::Number(0.0), &[])).is_err());
        assert_eq!(zone_value(&serde_json::json!(true), &field(ZoneValue::Switch(false), &[])).unwrap(), ZoneValue::Switch(true));
        let choice = field(ZoneValue::Choice("Calm".into()), &["Calm", "Storm"]);
        assert_eq!(zone_value(&serde_json::json!("Storm"), &choice).unwrap(), ZoneValue::Choice("Storm".into()));
        assert!(zone_value(&serde_json::json!("Windy"), &choice).is_err(), "not one of its names");
        assert_eq!(zone_value(&serde_json::json!([1.0, 2.0, 3.0]), &field(ZoneValue::Vector(Vec3::ZERO), &[])).unwrap(), ZoneValue::Vector(Vec3::new(1.0, 2.0, 3.0)));
        assert_eq!(zone_value(&serde_json::json!([0.0, 1.0, 0.0]), &field(ZoneValue::Color(Color::BLACK), &[])).unwrap(), ZoneValue::Color(Color::linear_rgba(0.0, 1.0, 0.0, 1.0)));
    }

    #[test]
    fn a_weather_preset_is_given_by_name_or_by_path() {
        assert!(other_targets(None).iter().all(|target| !target.field.starts_with("Weather.")), "no Sky, no weather to change");
        let weather = LevelWeather { active: true, preset: "engine://weather/clear".into(), ..default() };
        let targets = other_targets(Some(&weather));
        assert!(targets.iter().any(|target| target.field == "Weather.rain" && target.value == ZoneValue::Number(0.0)));
        assert!(targets.iter().any(|target| target.field == "Weather.snow_cover"));
        let preset = targets.iter().find(|target| target.field == PRESET_FIELD).unwrap();
        assert_eq!(preset.options.len(), 13);
        for (given, path) in [("Light Rain", "engine://weather/light_rain"), ("engine://weather/snow", "engine://weather/snow"), ("weather/monsoon.oxweather", "weather/monsoon.oxweather")] {
            assert_eq!(zone_value(&serde_json::json!(given), preset).unwrap(), ZoneValue::Choice(path.into()));
        }
        assert!(zone_value(&serde_json::json!("hail"), preset).is_err());
    }

    #[test]
    fn the_radius_handle_follows_the_scale_of_the_zone() {
        let place = Transform::from_xyz(5.0, 0.0, 0.0).with_scale(Vec3::splat(2.0));
        let (mut world, entity) = world_with((ZoneSphere { radius: 10.0, falloff: oxide_render::zones::Gradient { middle: true, middle_position: 0.5, ..default() } }, place, GlobalTransform::from(place)));
        world.init_resource::<Handles>();
        world.run_system_once(offer_zone_handles).unwrap();
        let offered = world.resource::<Handles>().offered().to_vec();
        assert_eq!(offered.len(), 2, "the radius and the middle stop");
        assert_eq!(offered[0].position, Vec3::new(25.0, 0.0, 0.0));
        assert_eq!(offered[1].position, Vec3::new(15.0, 0.0, 0.0));
        assert!(offered[0].label.as_deref().is_some_and(|label| label.ends_with("10.0 m")), "{:?}", offered[0].label);

        // Dragged to 35 in the world: 15 metres before the scale.
        world.insert_resource(Handles::dragging(offered[0].id, offered[0].position, Vec3::new(35.0, 0.0, 0.0), false));
        world.run_system_once(apply_zone_handles).unwrap();
        assert_eq!(world.get::<ZoneSphere>(entity).unwrap().radius, 15.0);
        world.resource_mut::<Handles>().finish(false);
        world.run_system_once(apply_zone_handles).unwrap();
        let edits = &world.resource::<EditorState>().component_edits;
        assert_eq!((edits.len(), edits[0].label.as_str()), (1, "Zone Radius"));
    }

    #[test]
    fn the_fade_handle_moves_inwards_from_the_outline() {
        let spline = Spline::circle(20.0, 8);
        let (mut world, entity) = world_with((ZoneRegion { fade: 4.0, ..default() }, spline.clone(), Transform::default(), GlobalTransform::default()));
        world.init_resource::<Handles>();
        world.run_system_once(offer_zone_handles).unwrap();
        let offered = world.resource::<Handles>().offered().to_vec();
        assert_eq!(offered.len(), 1, "no bottom and top without a height limit");
        let (anchor, inwards, ..) = region_anchor(&region_outline(&spline, &GlobalTransform::default())).unwrap();
        assert!(inwards.dot(-anchor) > 0.0, "inwards points at the middle of the circle");
        assert!(offered[0].position.distance(anchor + inwards * 4.0) < 1e-4);

        world.insert_resource(Handles::dragging(offered[0].id, offered[0].position, anchor + inwards * 9.0, false));
        world.run_system_once(apply_zone_handles).unwrap();
        assert!((world.get::<ZoneRegion>(entity).unwrap().fade - 9.0).abs() < 1e-4);
        // Esc: as it was.
        world.resource_mut::<Handles>().finish(true);
        world.run_system_once(apply_zone_handles).unwrap();
        assert_eq!(world.get::<ZoneRegion>(entity).unwrap().fade, 4.0);
        assert!(world.resource::<EditorState>().component_edits.is_empty());
    }

    #[test]
    fn the_inner_line_of_a_region_is_inside_it() {
        let square = [Vec3::ZERO, Vec3::new(40.0, 0.0, 2.0), Vec3::new(40.0, 40.0, 2.0), Vec3::new(0.0, 40.0, 0.0)];
        let outline: Vec<Vec3> = (0..40).map(|i| {
            let (side, u) = (i / 10, (i % 10) as f32 / 10.0);
            square[side].lerp(square[(side + 1) % 4], u)
        }).collect();
        let inner = inset(&outline, 5.0);
        assert!(inner.len() > 20, "only the corners drop out: {}", inner.len());
        for point in &inner {
            assert!(point.x >= 4.9 && point.x <= 35.1 && point.y >= 4.9 && point.y <= 35.1, "{point}");
        }
        assert!(inset(&outline, 30.0).is_empty(), "a fade wider than the region leaves no inner line");
    }

    #[test]
    fn the_fill_is_denser_where_the_zone_weighs_more() {
        assert!(fill_color(1.0).alpha() > fill_color(0.2).alpha());
        assert!(fill_color(1.0).alpha() < 0.7, "the scene stays visible through the fill");
    }

    #[test]
    fn a_shell_is_brighter_where_the_zone_weighs_more() {
        assert!(zone_color(1.0).alpha() > zone_color(0.0).alpha());
        assert!(zone_color(0.0).alpha() > 0.0, "an empty shell is still drawn");
    }
}
