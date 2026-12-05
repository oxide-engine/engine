//! Il pennello nel viewport dell'editor.
//!
//! Il tasto sinistro è del pennello finché uno strumento è attivo: dipinge dove
//! sta il cursore, e a ogni pennellata finita l'editor riceve una modifica da
//! annullare. Shift rovescia lo strumento (alza/abbassa, dipingi/togli).

use crate::core::brush::{Brush, Dab, Stroke};
use crate::core::foliage::PlantStroke;
use crate::core::journal::Edit;
use crate::store::{Terrain, TerrainState, Terrains, normalize};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use oxide_protocol::terrain::{FoliageType, TerrainEdit, Tool, ToolBrush};
use oxide_remote::editor::{EditorCamera, EditorInput, EditorState, EditorGizmos, SurfaceRaycasts};

/// Quanto lontano arriva il cursore.
const REACH: f32 = 20_000.0;
/// Segmenti dei cerchi dell'anteprima.
const SEGMENTS: u32 = 64;

#[derive(Resource, Default)]
pub struct TerrainTool {
    /// Lo strumento scelto nel pannello Landscape.
    pub brush: Option<ToolBrush>,
    /// Si stanno regolando i valori del pennello: l'anteprima va al centro
    /// del viewport quando il cursore è fuori.
    pub preview_at_center: bool,
    active: Option<Active>,
}

/// Una pennellata in corso.
struct Active {
    asset: String,
    entity: Entity,
    work: Work,
    /// Ultimo punto toccato e quello di partenza, nello spazio del terreno.
    last: Vec3,
    start: Vec3,
    label: &'static str,
}

enum Work {
    Surface(Stroke),
    Plants(PlantStroke),
}

impl Work {
    fn new(tool: Tool) -> Self {
        if tool == Tool::Foliage { Self::Plants(PlantStroke::default()) } else { Self::Surface(Stroke::default()) }
    }

    fn finish(self, state: &TerrainState) -> Edit {
        match self {
            Self::Surface(stroke) => stroke.finish(state.data()),
            Self::Plants(stroke) => stroke.finish(),
        }
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<TerrainTool>();
    // Nel gioco distribuito l'editor non c'è.
    app.add_systems(
        Update,
        (paint, preview)
            .chain()
            .run_if(resource_exists::<EditorState>.and_then(resource_exists::<EditorInput>)),
    );
    if let Some(mut raycasts) = app.world_mut().get_resource_mut::<SurfaceRaycasts>() {
        raycasts.0.push(raycast);
    } else {
        app.insert_resource(SurfaceRaycasts(vec![raycast]));
    }
}

/// Il nome della modifica nella storia dell'editor (chiave di traduzione).
pub fn edit_label(tool: Tool, erase: bool) -> &'static str {
    match (tool, erase) {
        (Tool::Paint, false) => "Paint Terrain Layer",
        (Tool::Paint, true) => "Erase Terrain Layer",
        (Tool::Foliage, false) => "Paint Foliage",
        (Tool::Foliage, true) => "Erase Foliage",
        (Tool::Raise, _) => "Raise Terrain",
        (Tool::Lower, _) => "Lower Terrain",
        (Tool::Smooth, _) => "Smooth Terrain",
        (Tool::Flatten, _) => "Flatten Terrain",
        (Tool::Noise, _) => "Terrain Noise",
        (Tool::Ramp, _) => "Terrain Ramp",
    }
}

/// Il terreno più vicino lungo un raggio del mondo.
pub fn raycast(world: &World, ray: Ray3d) -> Option<(Entity, f32)> {
    let terrains = world.get_resource::<Terrains>()?;
    let mut scene = world.try_query::<(Entity, &Terrain, &GlobalTransform, &InheritedVisibility)>()?;
    let hits = scene.iter(world).filter(|(_, _, _, visible)| visible.get());
    let hits = hits.filter_map(|(entity, terrain, at, _)| Some((entity, cast(terrains.get(&terrain.asset)?, at, ray)?)));
    hits.min_by(|a, b| a.1.total_cmp(&b.1))
}

/// Distanza lungo il raggio (nel mondo) a cui tocca un terreno.
fn cast(state: &TerrainState, at: &GlobalTransform, ray: Ray3d) -> Option<f32> {
    let inverse = at.affine().inverse();
    state.raycast(inverse.transform_point3(ray.origin), inverse.transform_vector3(*ray.direction), REACH)
}

/// Un passaggio del pennello da `from` a `to` (spazio del terreno).
#[allow(clippy::too_many_arguments)]
fn apply(state: &mut TerrainState, work: &mut Work, brush: &ToolBrush, erase: bool, from: Vec3, to: Vec3, start: Vec3, dt: f32) {
    let shape = Brush { radius: brush.radius.max(0.1), strength: brush.strength.clamp(0.0, 1.0), falloff: brush.falloff };
    let layers = state.def().layers.len();
    let foliage: Vec<FoliageType> =
        state.def().foliage.iter().filter(|kind| brush.foliage.is_empty() || brush.foliage.contains(&kind.name)).cloned().collect();
    // Un movimento veloce non deve lasciare macchie staccate.
    let steps = ((from.xz().distance(to.xz()) / (shape.radius * 0.25)).ceil() as u32).clamp(1, 256);
    match work {
        Work::Surface(stroke) => {
            let dab = match brush.tool {
                Tool::Raise => Dab::Sculpt { sign: if erase { -1.0 } else { 1.0 } },
                Tool::Lower => Dab::Sculpt { sign: if erase { 1.0 } else { -1.0 } },
                Tool::Smooth => Dab::Smooth,
                Tool::Flatten => Dab::Flatten { height: start.y },
                Tool::Noise => Dab::Noise { size: brush.noise_size.max(0.5) },
                Tool::Paint if brush.layer < layers => Dab::Paint { layer: brush.layer, erase },
                _ => return,
            };
            for i in 1..=steps {
                let center = from.xz().lerp(to.xz(), i as f32 / steps as f32);
                state.edit(|data, scale| stroke.dab(data, scale, center, &shape, dab, dt / steps as f32));
            }
        }
        Work::Plants(stroke) => {
            let kinds: Vec<&FoliageType> = foliage.iter().collect();
            for i in 1..=steps {
                let center = from.xz().lerp(to.xz(), i as f32 / steps as f32);
                state.edit(|data, scale| stroke.dab(data, scale, &kinds, center, &shape, erase, dt / steps as f32));
            }
        }
    }
}

fn ramp(state: &mut TerrainState, stroke: &mut Stroke, brush: &ToolBrush, from: Vec3, to: Vec3) {
    let shape = Brush { radius: brush.radius.max(0.1), strength: 1.0, falloff: brush.falloff };
    state.edit(|data, scale| stroke.ramp(data, scale, from, to, &shape));
}

/// Una pennellata fatta da un programma: passa per i punti (x, z nel mondo).
pub fn stroke(state: &mut TerrainState, at: &GlobalTransform, brush: &ToolBrush, points: &[[f32; 2]], seconds: f32) -> Option<TerrainEdit> {
    let inverse = at.affine().inverse();
    let place = |state: &TerrainState, p: &[f32; 2]| {
        let local = inverse.transform_point3(Vec3::new(p[0], 0.0, p[1]));
        Vec3::new(local.x, state.height_at(local.xz()).unwrap_or(0.0), local.z)
    };
    let start = place(state, points.first()?);
    let mut work = Work::new(brush.tool);
    if brush.tool == Tool::Ramp {
        let end = place(state, points.last()?);
        if let Work::Surface(stroke) = &mut work {
            ramp(state, stroke, brush, start, end);
        }
    } else {
        // Ogni punto dura `seconds`, a passi come quelli del mouse.
        let passes = ((seconds / 0.05).ceil() as u32).clamp(1, 1200);
        let mut last = start;
        for point in points {
            let point = place(state, point);
            for _ in 0..passes {
                apply(state, &mut work, brush, brush.erase, last, point, start, seconds / passes as f32);
                last = point;
            }
        }
    }
    let edit = work.finish(state);
    committed(state, edit, edit_label(brush.tool, brush.erase))
}

/// Chiude una modifica e la descrive per l'annulla dell'editor.
pub(crate) fn committed(state: &mut TerrainState, edit: Edit, label: &str) -> Option<TerrainEdit> {
    let before = state.position();
    let after = state.commit(edit)?;
    Some(TerrainEdit { asset: state.path.clone(), epoch: state.epoch(), before, after, label: label.to_owned() })
}

type Scene<'w, 's> = Query<'w, 's, (Entity, &'static Terrain, &'static GlobalTransform, &'static InheritedVisibility)>;

/// Il terreno sotto il cursore: entità, asset e punto nello spazio del terreno.
fn under_cursor(
    terrains: &Terrains,
    scene: &Scene,
    camera: &Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    window: &Query<&Window, With<PrimaryWindow>>,
) -> Option<(Entity, String, Vec3)> {
    under_point(terrains, scene, camera, window, false)
}

/// Come [`under_cursor`]; con `center`, senza cursore nel viewport si guarda
/// il centro dello schermo, o il primo terreno sotto il centro se lì c'è il cielo.
fn under_point(
    terrains: &Terrains,
    scene: &Scene,
    camera: &Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    window: &Query<&Window, With<PrimaryWindow>>,
    center: bool,
) -> Option<(Entity, String, Vec3)> {
    let window = window.single().ok()?;
    if let Some(cursor) = window.cursor_position() {
        return hit_at(terrains, scene, camera, cursor);
    }
    if !center {
        return None;
    }
    let size = window.size();
    (0..=16).find_map(|step| hit_at(terrains, scene, camera, Vec2::new(size.x / 2.0, size.y * (0.5 + step as f32 * 0.025))))
}

/// Il terreno nel punto `cursor` del viewport.
fn hit_at(terrains: &Terrains, scene: &Scene, camera: &Query<(&Camera, &GlobalTransform), With<EditorCamera>>, cursor: Vec2) -> Option<(Entity, String, Vec3)> {
    let (camera, camera_at) = camera.single().ok()?;
    let ray = camera.viewport_to_world(camera_at, cursor).ok()?;
    let hits = scene.iter().filter(|(_, _, _, visible)| visible.get()).filter_map(|(entity, terrain, at, _)| {
        let distance = cast(terrains.get(&terrain.asset)?, at, ray)?;
        let local = at.affine().inverse().transform_point3(ray.get_point(distance));
        Some((entity, normalize(&terrain.asset), local, distance))
    });
    hits.min_by(|a, b| a.3.total_cmp(&b.3)).map(|(entity, asset, local, _)| (entity, asset, local))
}

/// `[` e `]` cambiano il raggio, Esc lascia lo strumento: il pannello Landscape
/// legge lo strumento dal gioco e si adegua.
fn shortcuts(tool: &mut TerrainTool, keys: &ButtonInput<KeyCode>) {
    if keys.just_pressed(KeyCode::Escape) {
        tool.brush = None;
        return;
    }
    let Some(brush) = &mut tool.brush else { return };
    if keys.just_pressed(KeyCode::BracketLeft) {
        brush.radius = (brush.radius / 1.25).max(0.5);
    }
    if keys.just_pressed(KeyCode::BracketRight) {
        brush.radius = (brush.radius * 1.25).min(500.0);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint(
    mut tool: ResMut<TerrainTool>,
    mut terrains: ResMut<Terrains>,
    mut editor: ResMut<EditorState>,
    input: Res<EditorInput>,
    time: Res<Time<Real>>,
    scene: Scene,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    window: Query<&Window, With<PrimaryWindow>>,
) {
    let working = tool.brush.is_some() && !editor.playing && !editor.viewing_game() && !scene.is_empty();
    if editor.brush_active != working {
        editor.brush_active = working;
    }
    let keys = &input.keys;
    if working {
        shortcuts(&mut tool, keys);
    }
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let pressed = input.buttons.pressed(MouseButton::Left);
    let brush = tool.brush.clone().filter(|_| working);

    if let Some(brush) = &brush
        && tool.active.is_none()
        && input.buttons.just_pressed(MouseButton::Left)
        && !input.buttons.pressed(MouseButton::Right)
        && !keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight])
        && let Some((entity, asset, point)) = under_cursor(&terrains, &scene, &camera, &window)
    {
        let label = match brush.tool {
            Tool::Raise if shift => edit_label(Tool::Lower, false),
            Tool::Lower if shift => edit_label(Tool::Raise, false),
            other => edit_label(other, brush.erase != shift),
        };
        tool.active = Some(Active { asset, entity, work: Work::new(brush.tool), last: point, start: point, label });
    }
    let Some(mut active) = tool.active.take() else { return };

    // Finita: tasto lasciato, strumento spento o terreno sparito.
    let alive = scene.contains(active.entity) && terrains.get(&active.asset).is_some();
    if let Some(brush) = &brush
        && pressed
        && alive
    {
        let hit = under_cursor(&terrains, &scene, &camera, &window).filter(|(entity, ..)| *entity == active.entity);
        let Some(state) = terrains.get_mut(&active.asset) else { return };
        let point = hit.map(|(_, _, point)| point);
        if brush.tool != Tool::Ramp {
            let erase = brush.erase != shift;
            if let Some(point) = point {
                apply(state, &mut active.work, brush, erase, active.last, point, active.start, time.delta_secs().min(0.1));
            }
        }
        active.last = point.unwrap_or(active.last);
        tool.active = Some(active);
        return;
    }
    let Some(state) = terrains.get_mut(&active.asset) else { return };
    if let (Some(brush), Work::Surface(stroke)) = (&brush, &mut active.work)
        && brush.tool == Tool::Ramp
        && active.start.distance(active.last) > 0.5
    {
        ramp(state, stroke, brush, active.start, active.last);
    }
    let edit = active.work.finish(state);
    if let Some(edit) = committed(state, edit, active.label) {
        editor.terrain_edits.push(edit);
    }
}

/// I cerchi del pennello, stesi sul terreno.
fn preview(
    tool: Res<TerrainTool>,
    terrains: Res<Terrains>,
    editor: Res<EditorState>,
    input: Res<EditorInput>,
    scene: Scene,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    window: Query<&Window, With<PrimaryWindow>>,
    mut gizmos: Gizmos<EditorGizmos>,
) {
    let Some(brush) = tool.brush.as_ref().filter(|_| editor.brush_active && !input.buttons.pressed(MouseButton::Right)) else { return };
    let Some((entity, asset, point)) = under_point(&terrains, &scene, &camera, &window, tool.preview_at_center) else { return };
    let (Some(state), Ok((_, _, at, _))) = (terrains.get(&asset), scene.get(entity)) else { return };
    let shift = input.keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let color = match brush.tool {
        Tool::Paint | Tool::Foliage if brush.erase != shift => Color::srgb(1.0, 0.45, 0.35),
        Tool::Paint => Color::srgb(0.45, 0.8, 1.0),
        Tool::Foliage => Color::srgb(0.5, 0.95, 0.45),
        _ => Color::srgb(1.0, 0.82, 0.35),
    };
    let on_ground = |local: Vec2| {
        let height = state.height_at(local)?;
        Some(at.transform_point(Vec3::new(local.x, height + 0.05, local.y)))
    };
    let mut circle = |radius: f32, color: Color| {
        let points: Vec<Option<Vec3>> = (0..=SEGMENTS)
            .map(|i| on_ground(point.xz() + Vec2::from_angle(i as f32 / SEGMENTS as f32 * std::f32::consts::TAU) * radius))
            .collect();
        for pair in points.windows(2) {
            if let [Some(a), Some(b)] = pair {
                gizmos.line(*a, *b, color);
            }
        }
    };
    circle(brush.radius, color);
    if brush.falloff > 0.02 && brush.falloff < 0.98 {
        circle(brush.radius * (1.0 - brush.falloff), color.with_alpha(0.45));
    }
    // La rampa: da dove parte a dove arriva, larga come il pennello.
    if let Some(active) = tool.active.as_ref().filter(|_| brush.tool == Tool::Ramp) {
        let side = (point.xz() - active.start.xz()).normalize_or_zero().perp() * brush.radius;
        for offset in [Vec2::ZERO, side, -side] {
            let end = |p: Vec3| at.transform_point(Vec3::new(p.x + offset.x, p.y + 0.1, p.z + offset.y));
            gizmos.line(end(active.start), end(point), color);
        }
    }
}
