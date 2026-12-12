//! Il pennello nel viewport dell'editor.
//!
//! Il tasto sinistro è del pennello finché uno strumento è attivo: dipinge dove
//! sta il cursore, e a ogni pennellata finita l'editor riceve una modifica da
//! annullare. Shift rovescia lo strumento (alza/abbassa, dipingi/togli).

use crate::core::brush::{Brush, Dab, Stroke};
use crate::core::foliage::PlantStroke;
use crate::core::journal::Edit;
use crate::store::{Terrain, TerrainState, Terrains, normalize};
use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::{NoFrustumCulling, RenderLayers};
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use oxide_axes::{UP, ground, over_ground};
use oxide_protocol::terrain::{FoliageType, TerrainEdit, Tool, ToolBrush};
use oxide_remote::EditorOnly;
use oxide_remote::editor::{EDITOR_RENDER_LAYER, EditorCamera, EditorInput, EditorState, EditorGizmos, SurfaceRaycasts};

/// Quanto lontano arriva il cursore.
const REACH: f32 = 20_000.0;
/// Segmenti dei cerchi dell'anteprima.
const SEGMENTS: u32 = 64;
/// Anelli del riempimento: abbastanza da seguire il terreno.
const FILL_RINGS: u32 = 10;
/// Opacità del riempimento con forza 0 e 1: mai vuoto né pieno, così le linee
/// del raggio e della sfumatura restano leggibili.
const FILL_ALPHA: (f32, f32) = (0.06, 0.4);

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
    let steps = ((ground(from).distance(ground(to)) / (shape.radius * 0.25)).ceil() as u32).clamp(1, 256);
    match work {
        Work::Surface(stroke) => {
            let dab = match brush.tool {
                Tool::Raise => Dab::Sculpt { sign: if erase { -1.0 } else { 1.0 } },
                Tool::Lower => Dab::Sculpt { sign: if erase { 1.0 } else { -1.0 } },
                Tool::Smooth => Dab::Smooth,
                Tool::Flatten => Dab::Flatten { height: start.z },
                Tool::Noise => Dab::Noise { size: brush.noise_size.max(0.5) },
                Tool::Paint if brush.layer < layers => Dab::Paint { layer: brush.layer, erase },
                _ => return,
            };
            for i in 1..=steps {
                let center = ground(from).lerp(ground(to), i as f32 / steps as f32);
                state.edit(|data, scale| stroke.dab(data, scale, center, &shape, dab, dt / steps as f32));
            }
        }
        Work::Plants(stroke) => {
            let kinds: Vec<&FoliageType> = foliage.iter().collect();
            for i in 1..=steps {
                let center = ground(from).lerp(ground(to), i as f32 / steps as f32);
                state.edit(|data, scale| stroke.dab(data, scale, &kinds, center, &shape, erase, dt / steps as f32));
            }
        }
    }
}

fn ramp(state: &mut TerrainState, stroke: &mut Stroke, brush: &ToolBrush, from: Vec3, to: Vec3) {
    let shape = Brush { radius: brush.radius.max(0.1), strength: 1.0, falloff: brush.falloff };
    state.edit(|data, scale| stroke.ramp(data, scale, from, to, &shape));
}

/// Una pennellata fatta da un programma: passa per i punti (x, y nel mondo).
pub fn stroke(state: &mut TerrainState, at: &GlobalTransform, brush: &ToolBrush, points: &[[f32; 2]], seconds: f32) -> Option<TerrainEdit> {
    let inverse = at.affine().inverse();
    let place = |state: &TerrainState, p: &[f32; 2]| {
        let local = ground(inverse.transform_point3(Vec3::new(p[0], p[1], 0.0)));
        over_ground(local, state.height_at(local).unwrap_or(0.0))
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

/// Il riempimento del cerchio: un disco steso sul terreno, visto solo dalla
/// camera dell'editor.
struct Fill {
    entity: Entity,
    mesh: Handle<Mesh>,
}

/// I vertici del disco: il centro e poi gli anelli, dal più interno.
fn fill_mesh() -> Mesh {
    let count = (1 + FILL_RINGS * SEGMENTS) as usize;
    let ring = |r: u32, s: u32| 1 + (r - 1) * SEGMENTS + s % SEGMENTS;
    let mut indices = Vec::new();
    for s in 0..SEGMENTS {
        indices.extend([0, ring(1, s), ring(1, s + 1)]);
        for r in 1..FILL_RINGS {
            let (a, b, c, d) = (ring(r, s), ring(r, s + 1), ring(r + 1, s), ring(r + 1, s + 1));
            indices.extend([a, c, b, b, c, d]);
        }
    }
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32; 3]; count])
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![UP.to_array(); count])
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, vec![[1.0f32; 4]; count])
        .with_inserted_indices(Indices::U32(indices))
}

/// L'opacità del riempimento a `t` del raggio (0 al centro, 1 al bordo): dice
/// la forza, e nella sfumatura cala verso il bordo.
fn fill_alpha(strength: f32, falloff: f32, t: f32) -> f32 {
    let base = FILL_ALPHA.0 + (FILL_ALPHA.1 - FILL_ALPHA.0) * strength.clamp(0.0, 1.0);
    let inner = 1.0 - falloff.clamp(0.0, 1.0);
    if t <= inner || inner >= 1.0 { base } else { base * (1.0 - 0.75 * (t - inner) / (1.0 - inner)) }
}

/// I cerchi del pennello, stesi sul terreno, e il riempimento della forza.
#[allow(clippy::too_many_arguments)]
fn preview(
    tool: Res<TerrainTool>,
    terrains: Res<Terrains>,
    editor: Res<EditorState>,
    input: Res<EditorInput>,
    scene: Scene,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    window: Query<&Window, With<PrimaryWindow>>,
    mut gizmos: Gizmos<EditorGizmos>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut fill: Local<Option<Fill>>,
    mut visibility: Query<&mut Visibility>,
) {
    let shown = tool
        .brush
        .as_ref()
        .filter(|_| editor.brush_active && !input.buttons.pressed(MouseButton::Right))
        .and_then(|brush| Some((brush, under_point(&terrains, &scene, &camera, &window, tool.preview_at_center)?)))
        .and_then(|(brush, (entity, asset, point))| Some((brush, terrains.get(&asset)?, scene.get(entity).ok()?.2, point)));
    let Some((brush, state, at, point)) = shown else {
        if let Some(fill) = fill.as_ref()
            && let Ok(mut visible) = visibility.get_mut(fill.entity)
        {
            visible.set_if_neq(Visibility::Hidden);
        }
        return;
    };
    let shift = input.keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let color = match brush.tool {
        Tool::Paint | Tool::Foliage if brush.erase != shift => Color::srgb(1.0, 0.45, 0.35),
        Tool::Paint => Color::srgb(0.45, 0.8, 1.0),
        Tool::Foliage => Color::srgb(0.5, 0.95, 0.45),
        _ => Color::srgb(1.0, 0.82, 0.35),
    };
    let on_ground = |local: Vec2| {
        let height = state.height_at(local)?;
        Some(at.transform_point(over_ground(local, height + 0.05)))
    };
    let mut circle = |radius: f32, color: Color| {
        let points: Vec<Option<Vec3>> = (0..=SEGMENTS)
            .map(|i| on_ground(ground(point) + Vec2::from_angle(i as f32 / SEGMENTS as f32 * std::f32::consts::TAU) * radius))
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

    // Il riempimento: più è opaco, più il pennello è forte.
    let fill = fill.get_or_insert_with(|| {
        let mesh = meshes.add(fill_mesh());
        let material = materials.add(StandardMaterial {
            base_color: Color::WHITE,
            unlit: true,
            alpha_mode: AlphaMode::Blend,
            cull_mode: None,
            double_sided: true,
            ..default()
        });
        let entity = commands
            .spawn((
                Name::new("Brush Fill"),
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material),
                Transform::IDENTITY,
                Visibility::Hidden,
                RenderLayers::layer(EDITOR_RENDER_LAYER),
                EditorOnly,
                NotShadowCaster,
                NotShadowReceiver,
                NoFrustumCulling,
            ))
            .id();
        Fill { entity, mesh }
    });
    if let Ok(mut visible) = visibility.get_mut(fill.entity) {
        visible.set_if_neq(Visibility::Visible);
    }
    if let Some(mut mesh) = meshes.get_mut(&fill.mesh) {
        let rgb = color.to_linear();
        let mut positions = Vec::with_capacity((1 + FILL_RINGS * SEGMENTS) as usize);
        let mut colors = Vec::with_capacity(positions.capacity());
        let mut vertex = |local: Vec2, t: f32| {
            // Fuori dal terreno il disco non si vede.
            let (height, alpha) = match state.height_at(local) {
                Some(height) => (height, fill_alpha(brush.strength, brush.falloff, t)),
                None => (point.z, 0.0),
            };
            positions.push(at.transform_point(over_ground(local, height + 0.04)).to_array());
            colors.push([rgb.red, rgb.green, rgb.blue, alpha]);
        };
        vertex(ground(point), 0.0);
        for r in 1..=FILL_RINGS {
            let t = r as f32 / FILL_RINGS as f32;
            for s in 0..SEGMENTS {
                vertex(ground(point) + Vec2::from_angle(s as f32 / SEGMENTS as f32 * std::f32::consts::TAU) * brush.radius * t, t);
            }
        }
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
        mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    }
    // La rampa: da dove parte a dove arriva, larga come il pennello.
    if let Some(active) = tool.active.as_ref().filter(|_| brush.tool == Tool::Ramp) {
        let side = ground(point - active.start).normalize_or_zero().perp() * brush.radius;
        for offset in [Vec2::ZERO, side, -side] {
            let end = |p: Vec3| at.transform_point(p + over_ground(offset, 0.1));
            gizmos.line(end(active.start), end(point), color);
        }
    }
}

#[cfg(test)]
mod fill_tests {
    use super::*;

    /// Il sistema dell'anteprima non chiede due volte la stessa risorsa (B0002 all'avvio).
    #[test]
    fn the_preview_system_has_no_access_conflicts() {
        let mut system = IntoSystem::into_system(preview);
        system.initialize(&mut World::new());
    }

    #[test]
    fn the_fill_says_the_strength_without_hiding_the_lines() {
        assert!((fill_alpha(0.0, 0.5, 0.0) - FILL_ALPHA.0).abs() < 1e-6);
        assert!((fill_alpha(1.0, 0.5, 0.0) - FILL_ALPHA.1).abs() < 1e-6);
        // Nella sfumatura cala verso il bordo, senza sparire.
        assert!(fill_alpha(1.0, 0.5, 1.0) < fill_alpha(1.0, 0.5, 0.5));
        assert!(fill_alpha(1.0, 0.5, 1.0) > 0.0);
        assert_eq!(fill_alpha(0.7, 0.0, 1.0), fill_alpha(0.7, 0.0, 0.0));
    }
}
