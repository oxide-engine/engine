//! Flow domains (`docs/water.md`, *Flow*): real shallow water over the
//! level, in a box on the ground.
//!
//! The bed is what the colliders below the domain are (the terrain, rocks,
//! a dam), captured once by rays straight down. [`FlowModifier`]s add and
//! remove water, hold a level, push it. A domain has three modes, the main
//! scalability control:
//!
//! | Mode | What runs | Deterministic |
//! |---|---|---|
//! | Baked | nothing: the baked state is drawn and answers the query | yes |
//! | Baked + local | a window of the solver around the camera, over the baked state | looks only |
//! | Live | the whole domain, from the baked state or empty | no |
//!
//! *Simulate* (`flow.simulate`) runs the solver in the background until the
//! water settles; *Bake* (`flow.bake`) saves the state as `.oxflow` in the
//! project, and the domain loads it from then on.

use bevy::asset::RenderAssetUsages;
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::NoAutoAabb;
use bevy::light::NotShadowCaster;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages};
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use oxide_physics::{PhysicsQuery, QueryFilter};
use oxide_remote::EditorOnly;
use oxide_render::water::{self, WaterMaterial, WaterShader, WaterUniform, base_material, mode};
use oxide_water_core::flow::{Border, Borders, DRY, EdgeSample, EdgeWater, FlowSettings, FlowState, Modifier};
use oxide_water_core::{Grid, WaterSample};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use oxide_platform::time::Instant;

use crate::body::{BodyWaves, WaterLook, Waves};
use crate::surface::{look_uniform, main_camera};
use crate::{WaterClock, WaterContent, WaterSystems};

/// A box of real water over the level.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(Transform, Visibility)]
pub struct FlowDomain {
    /// Size on the ground, metres, centred on the entity (forward, right).
    pub size: Vec2,
    /// Side of a cell, metres: half the cell, four times the cells.
    pub cell: f32,
    pub mode: FlowMode,
    /// The baked state, a Content path (`.oxflow`); empty: not baked yet.
    pub baked: String,
    pub edges: FlowEdges,
    /// Roughness of the bed (Manning): 0.02 concrete, 0.035 a river, 0.1 a
    /// flooded forest.
    pub roughness: f32,
    /// The fastest the water may go, m/s.
    pub max_speed: f32,
    /// How much foam fast water makes.
    pub foam: f32,
    /// Baked + local: side of the window around the camera, metres.
    pub local_window: f32,
    /// Live and local: at most this many solver steps per frame.
    pub max_steps: u32,
    /// Live and local: the solver sleeps when the camera is farther, metres.
    pub active_distance: f32,
    pub look: WaterLook,
    /// Small waves on the flow (the wind's ripples).
    pub ripples: Waves,
}

impl Default for FlowDomain {
    fn default() -> Self {
        let river = crate::WaterBody::river();
        Self {
            size: Vec2::new(64.0, 64.0),
            cell: 0.5,
            mode: FlowMode::Live,
            baked: String::new(),
            edges: FlowEdges::default(),
            roughness: 0.035,
            max_speed: 15.0,
            foam: 1.0,
            local_window: 48.0,
            max_steps: 8,
            active_distance: 500.0,
            look: river.look,
            ripples: river.waves,
        }
    }
}

impl FlowDomain {
    pub fn cells(&self) -> (usize, usize) {
        let cell = self.cell.max(0.05);
        ((self.size.x / cell).round().max(2.0) as usize, (self.size.y / cell).round().max(2.0) as usize)
    }

    pub fn settings(&self) -> FlowSettings {
        FlowSettings { roughness: self.roughness.max(0.0), max_speed: self.max_speed.max(0.5), foam_rate: self.foam.max(0.0), ..default() }
    }

    pub fn borders(&self) -> Borders {
        let b = |e: FlowEdge| match e {
            FlowEdge::Closed => Border::Closed,
            FlowEdge::Open => Border::Open,
            FlowEdge::Surface | FlowEdge::Domain => Border::Joined,
        };
        [b(self.edges.back), b(self.edges.front), b(self.edges.left), b(self.edges.right)]
    }

    /// Packed 2-bit border flags for [`oxide_render::water::GpuFlow`].
    pub fn packed_borders(&self) -> u32 {
        let code = |e: FlowEdge| match e {
            FlowEdge::Closed => 0u32,
            FlowEdge::Open => 1u32,
            FlowEdge::Surface | FlowEdge::Domain => 2u32,
        };
        code(self.edges.back) | (code(self.edges.front) << 2) | (code(self.edges.left) << 4) | (code(self.edges.right) << 6)
    }

    /// The world position of cell (0, 0)'s centre.
    pub fn origin(&self, center: Vec3) -> Vec2 {
        let (w, h) = self.cells();
        let cell = self.cell.max(0.05);
        center.truncate() - Vec2::new(w as f32, h as f32) * cell * 0.5 + Vec2::splat(cell * 0.5)
    }
}

/// What the domain runs (see the module).
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum FlowMode {
    /// Nothing runs: the baked state is drawn.
    Baked,
    /// A window of the solver follows the camera over the baked state.
    BakedLocal,
    /// The whole domain runs.
    #[default]
    Live,
}

impl FlowMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Baked => "Baked",
            Self::BakedLocal => "BakedLocal",
            Self::Live => "Live",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "Baked" => Some(Self::Baked),
            "BakedLocal" | "Baked + local" => Some(Self::BakedLocal),
            "Live" => Some(Self::Live),
            _ => None,
        }
    }
}

/// What happens at the sides of a domain.
#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Default)]
pub struct FlowEdges {
    /// The side towards -X.
    pub back: FlowEdge,
    /// The side towards +X.
    pub front: FlowEdge,
    /// The side towards -Y.
    pub left: FlowEdge,
    /// The side towards +Y.
    pub right: FlowEdge,
}

impl Default for FlowEdges {
    fn default() -> Self {
        Self { back: FlowEdge::Closed, front: FlowEdge::Open, left: FlowEdge::Closed, right: FlowEdge::Closed }
    }
}

#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum FlowEdge {
    /// A wall.
    #[default]
    Closed,
    /// Water leaves freely.
    Open,
    /// Joined to the Surface water beyond it (a river, a lake, the sea):
    /// that water sets the level and the current along the edge, water
    /// crosses both ways, and waves leaving fade instead of bouncing back.
    Surface,
    /// Chained to an adjacent [`FlowDomain`]: level and velocity cross both
    /// ways seamlessly between neighbouring domains (falls back to Surface
    /// water where no neighbour domain covers the cell).
    Domain,
}

/// Minimum cell count at which a Live domain automatically switches from the
/// CPU solver to the GPU compute solver ([`oxide_render::water::GpuFlow`]).
pub const GPU_FLOW_CELLS: usize = 32_768;

/// Proposes a [`FlowDomain`] and world centre covering a river spline path
/// (`docs/water.md`, *Rivers from a path*).
pub fn propose_domain_for_river(river: &crate::surface::RiverPath, look: &WaterLook, waves: &Waves) -> Option<(Vec3, FlowDomain)> {
    if river.samples.len() < 2 {
        return None;
    }
    let mut min = Vec2::splat(f32::MAX);
    let mut max = Vec2::splat(f32::MIN);
    let mut z_sum = 0.0f32;
    for s in &river.samples {
        let pad = Vec2::splat(s.half_width + 2.0);
        min = min.min(s.at - pad);
        max = max.max(s.at + pad);
        z_sum += s.level;
    }
    let center_xy = (min + max) * 0.5;
    let size = (max - min).max(Vec2::splat(4.0));
    let cell = if size.x * size.y > 4000.0 { 0.5 } else { 0.25 };
    let z = z_sum / river.samples.len() as f32;
    let domain = FlowDomain {
        size,
        cell,
        mode: FlowMode::Live,
        edges: FlowEdges { back: FlowEdge::Surface, front: FlowEdge::Open, left: FlowEdge::Closed, right: FlowEdge::Closed },
        look: look.clone(),
        ripples: waves.clone(),
        ..default()
    };
    Some((center_xy.extend(z), domain))
}

/// The Surface water beyond each joined edge of a domain, measured each
/// frame for its solver ([`gather_edges`]).
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct FlowEdgeWater(pub EdgeWater);

/// Measures the Surface water or chained neighbour FlowDomain just beyond
/// each joined edge of a domain, one sample per edge cell.
pub(crate) fn gather_edges(
    mut commands: Commands,
    mut domains: Query<(Entity, &FlowDomain, &GlobalTransform, &FlowRuntime, Option<&mut FlowEdgeWater>)>,
    water: crate::query::WaterQuery,
) {
    // Snapshot needed domain info first so chained domains can sample each other.
    let snapshots: Vec<(Entity, [FlowEdge; 4], Vec2, f32, usize, usize, f32)> = domains
        .iter()
        .map(|(e, d, at, r, _)| {
            (
                e,
                [d.edges.back, d.edges.front, d.edges.left, d.edges.right],
                r.state.origin,
                r.state.cell,
                r.state.width,
                r.state.height,
                at.translation().z,
            )
        })
        .collect();

    let mut computed: Vec<(Entity, EdgeWater)> = Vec::with_capacity(snapshots.len());
    for &(entity, raw_edges, origin, cell, w, h, z) in &snapshots {
        let mut next: EdgeWater = Default::default();
        if raw_edges.iter().any(|e| matches!(e, FlowEdge::Surface | FlowEdge::Domain)) {
            for side in 0..4 {
                let edge_kind = raw_edges[side];
                if !matches!(edge_kind, FlowEdge::Surface | FlowEdge::Domain) {
                    continue;
                }
                let count = if side < 2 { h } else { w };
                next[side] = (0..count)
                    .map(|j| {
                        let cell_at = match side {
                            0 => Vec2::new(-1.0, j as f32),
                            1 => Vec2::new(w as f32, j as f32),
                            2 => Vec2::new(j as f32, -1.0),
                            _ => Vec2::new(j as f32, h as f32),
                        };
                        let point = origin + cell_at * cell;
                        if edge_kind == FlowEdge::Domain {
                            for (other_e, _, _, other_rt, _) in &domains {
                                if other_e != entity
                                    && let Some(sample) = other_rt.sample(point)
                                {
                                    return EdgeSample { level: sample.height, velocity: sample.velocity.truncate() };
                                }
                            }
                        }
                        match water.surface_at(point.extend(z)) {
                            Some(hit) => EdgeSample { level: hit.sample.height, velocity: hit.sample.velocity.truncate() },
                            None => EdgeSample { level: f32::NAN, velocity: Vec2::ZERO },
                        }
                    })
                    .collect();
            }
        }
        computed.push((entity, next));
    }

    for (entity, next) in computed {
        if let Ok((_, _, _, _, edges)) = domains.get_mut(entity) {
            match edges {
                Some(mut edges) => {
                    if edges.0 != next {
                        edges.0 = next;
                    }
                }
                None if next.iter().any(|s| !s.is_empty()) => {
                    commands.entity(entity).try_insert(FlowEdgeWater(next));
                }
                None => {}
            }
        }
    }
}

/// Something that changes the water of the domains it is in.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(Transform, Visibility)]
pub struct FlowModifier {
    pub kind: FlowModifierKind,
    /// Metres around the entity.
    pub radius: f32,
    /// Source and Drain: m³/s. Force: m/s².
    pub rate: f32,
    /// Source: how fast the water leaves it, along the entity's forward.
    pub speed: f32,
}

impl Default for FlowModifier {
    fn default() -> Self {
        Self { kind: FlowModifierKind::Source, radius: 2.0, rate: 4.0, speed: 1.0 }
    }
}

#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum FlowModifierKind {
    /// Adds water.
    #[default]
    Source,
    /// Removes water.
    Drain,
    /// Holds the water at the entity's height (a lake, the sea).
    Level,
    /// Pushes the water along the entity's forward (wind, a jet).
    Force,
}

impl FlowModifier {
    pub fn to_core(&self, at: &GlobalTransform) -> Modifier {
        let center = at.translation().truncate();
        let forward = at.affine().transform_vector3(Vec3::X).truncate().normalize_or(Vec2::X);
        let radius = self.radius.max(0.0);
        match self.kind {
            FlowModifierKind::Source => Modifier::Source { center, radius, rate: self.rate.max(0.0), velocity: forward * self.speed },
            FlowModifierKind::Drain => Modifier::Drain { center, radius, rate: self.rate.max(0.0) },
            FlowModifierKind::Level => Modifier::Level { center, radius, level: at.translation().z, seconds: 2.0 },
            FlowModifierKind::Force => Modifier::Force { center, radius, acceleration: forward * self.rate },
        }
    }
}

/// The running state of a domain. Not saved.
#[derive(Component)]
pub struct FlowRuntime {
    pub state: FlowState,
    pub settings: FlowSettings,
    /// What the state was made for: cells, cell size, origin.
    key: (usize, usize, u32, [u32; 2]),
    /// The `.oxflow` loaded, to load again when the field changes.
    pub loaded: String,
    /// The baked state, kept for the local window.
    baked: Option<FlowState>,
    local: Option<LocalWindow>,
    /// Milliseconds per frame of the solver, smoothed; measured while it runs.
    pub ms: f32,
    pub measured: bool,
    /// The surface moved more than a millimetre per second in the last step.
    pub settling: bool,
    job: Option<Job>,
    /// The state changed since it was last given to the GPU.
    pub(crate) gpu_dirty: bool,
    /// True when the GPU compute solver is stepping this domain directly.
    pub gpu_simulated: bool,
    /// Something went wrong (loading the baked state).
    pub problem: Option<String>,
}

struct LocalWindow {
    state: FlowState,
    /// Cell of the domain at the window's (0, 0).
    at: (usize, usize),
}

/// A simulation in the background (`flow.simulate`).
struct Job {
    task: Task<FlowState>,
    /// Seconds of water simulated so far, ×100.
    progress: Arc<AtomicU32>,
}

impl FlowRuntime {
    /// The water at a ground point, the local window first.
    pub fn sample(&self, ground: Vec2) -> Option<WaterSample> {
        if let Some(local) = &self.local
            && local.state.contains(ground)
        {
            return local.state.sample(ground);
        }
        self.state.sample(ground)
    }

    /// The point is in the local window, where the water is not the baked one.
    pub fn locally_changed(&self, ground: Vec2) -> bool {
        self.local.as_ref().is_some_and(|local| local.state.contains(ground))
    }

    pub fn simulating(&self) -> Option<f32> {
        self.job.as_ref().map(|job| job.progress.load(Ordering::Relaxed) as f32 / 100.0)
    }
}

pub(crate) fn build(app: &mut App) {
    app.add_systems(Update, (prepare_domains, gather_edges).before(run_domains).in_set(WaterSystems::Simulate))
        .add_systems(Update, (draw_domains, draw_water_cost_gizmos).in_set(WaterSystems::Draw));
}

/// *Show › Water Cost* viewport overlay (`docs/water.md`, *The editor says
/// what it costs*): colours every Flow domain footprint and grid density
/// green (cheap/baked) → yellow (moderate) → red (heavy).
fn draw_water_cost_gizmos(
    editor: Option<Res<oxide_remote::editor::EditorState>>,
    domains: Query<(Entity, &FlowDomain, &GlobalTransform, Option<&FlowRuntime>)>,
    mut gizmos: Gizmos,
) {
    let Some(editor) = editor else { return };
    if editor.show.game_view {
        return;
    }
    let show_all = editor.show.water_cost;
    for (entity, domain, at, runtime) in &domains {
        let selected = editor.selection.contains(&entity);
        if !show_all && !selected {
            continue;
        }
        let (w, h) = domain.cells();
        let cells = w * h;
        let window = ((domain.local_window / domain.cell.max(0.05)).powi(2)) as usize;
        let ms = runtime.filter(|r| r.measured).map_or_else(|| estimate_ms(cells, domain.mode, window), |r| r.ms);
        let color = if show_all {
            if domain.mode == FlowMode::Baked || ms < 0.5 {
                Color::srgba(0.18, 0.85, 0.35, 0.9)
            } else if ms < 2.0 {
                Color::srgba(0.95, 0.78, 0.15, 0.9)
            } else {
                Color::srgba(0.95, 0.22, 0.18, 0.95)
            }
        } else {
            Color::srgba(0.35, 0.78, 0.98, 0.55)
        };
        let center = at.translation();
        let half = domain.size * 0.5;
        let z = center.z + 0.12;
        let c00 = Vec3::new(center.x - half.x, center.y - half.y, z);
        let c10 = Vec3::new(center.x + half.x, center.y - half.y, z);
        let c11 = Vec3::new(center.x + half.x, center.y + half.y, z);
        let c01 = Vec3::new(center.x - half.x, center.y + half.y, z);
        gizmos.line(c00, c10, color);
        gizmos.line(c10, c11, color);
        gizmos.line(c11, c01, color);
        gizmos.line(c01, c00, color);
        // Subtle grid density lines (capped so huge domains stay readable).
        let step_x = (domain.size.x / (w.min(24) as f32)).max(domain.cell);
        let step_y = (domain.size.y / (h.min(24) as f32)).max(domain.cell);
        let faint = color.with_alpha(color.alpha() * 0.35);
        let mut x = center.x - half.x + step_x;
        while x < center.x + half.x - 1e-3 {
            gizmos.line(Vec3::new(x, center.y - half.y, z), Vec3::new(x, center.y + half.y, z), faint);
            x += step_x;
        }
        let mut y = center.y - half.y + step_y;
        while y < center.y + half.y - 1e-3 {
            gizmos.line(Vec3::new(center.x - half.x, y, z), Vec3::new(center.x + half.x, y, z), faint);
            y += step_y;
        }
    }
}

fn key(domain: &FlowDomain, origin: Vec2) -> (usize, usize, u32, [u32; 2]) {
    let (w, h) = domain.cells();
    (w, h, domain.cell.to_bits(), [origin.x.to_bits(), origin.y.to_bits()])
}

/// The bed under a domain: rays straight down onto the colliders.
pub fn capture_bed(physics: &PhysicsQuery, domain: &FlowDomain, center: Vec3) -> Grid {
    let (w, h) = domain.cells();
    let origin = domain.origin(center);
    let mut grid = Grid::new(origin, domain.cell.max(0.05), w, h, center.z - 50.0);
    let filter = QueryFilter::default().without_sensors().without_dynamic();
    let top = center.z + 500.0;
    for y in 0..h {
        for x in 0..w {
            let at = grid.position(x, y);
            if let Some(hit) = physics.raycast(at.extend(top), Dir3::NEG_Z, 1000.0, &filter) {
                grid.set(x, y, hit.point.z);
            }
        }
    }
    grid
}

/// Gives every domain a state that fits it: the baked one, or a dry bed.
fn prepare_domains(
    mut commands: Commands,
    mut domains: Query<(Entity, &FlowDomain, &GlobalTransform, Option<&mut FlowRuntime>)>,
    physics: PhysicsQuery,
    content: Res<WaterContent>,
) {
    for (entity, domain, at, runtime) in &mut domains {
        let center = at.translation();
        let origin = domain.origin(center);
        let wanted = key(domain, origin);
        let fits = runtime.as_ref().is_some_and(|r| r.key == wanted);
        let baked_changed = runtime.as_ref().is_some_and(|r| r.loaded != domain.baked);
        if fits && !baked_changed {
            if let Some(mut runtime) = runtime {
                runtime.settings = domain.settings();
            }
            continue;
        }
        // The baked state, when it is there and fits.
        let mut problem = None;
        let baked = if domain.baked.is_empty() {
            None
        } else {
            match std::fs::File::open(content.0.join(&domain.baked)).and_then(|f| FlowState::read(&mut std::io::BufReader::new(f))) {
                Ok((state, _)) if (state.width, state.height) == (wanted.0, wanted.1) && (state.cell - domain.cell).abs() < 1e-4 => {
                    if state.origin.distance(origin) > domain.cell * 0.5 {
                        problem = Some("The domain moved after it was baked: simulate and bake again.".to_owned());
                    }
                    Some(state)
                }
                Ok(_) => {
                    problem = Some("The baked water was made for another size or cell: simulate and bake again.".to_owned());
                    None
                }
                Err(err) => {
                    problem = Some(format!("The baked water cannot be read ({err}): simulate and bake again."));
                    None
                }
            }
        };
        let state = match (&baked, runtime.as_ref()) {
            (Some(baked), _) => baked.clone(),
            // Same size, only the baked file changed (cleared): keep the water.
            (None, Some(r)) if fits => r.state.clone(),
            _ => FlowState::new(&capture_bed(&physics, domain, center)),
        };
        let runtime = FlowRuntime {
            state,
            settings: domain.settings(),
            key: wanted,
            loaded: domain.baked.clone(),
            baked,
            local: None,
            ms: 0.0,
            measured: false,
            settling: false,
            job: None,
            gpu_dirty: true,
            gpu_simulated: false,
            problem,
        };
        commands.entity(entity).try_insert(runtime);
    }
}

/// Runs the Live domains and the local windows; picks up background
/// simulations that finished.
/// A floating body as an obstacle of the flow: its weight pressing on its
/// footprint.
pub(crate) fn floating_obstacle(transform: &GlobalTransform, forces: &oxide_physics::Forces, collider: Option<&oxide_physics::Collider>, hull: Option<&crate::BuoyancyHull>) -> Option<Modifier> {
    let (scale, rotation, center) = transform.to_scale_rotation_translation();
    let size = crate::wakes::body_size(collider, hull, scale);
    let half = Vec2::new(size.x, size.y) * 0.5;
    if half.x <= 0.0 || half.y <= 0.0 || forces.mass() <= 0.0 {
        return None;
    }
    let ahead = oxide_axes::front(rotation);
    let head = (forces.mass() / (crate::buoyancy::WATER_DENSITY * 4.0 * half.x * half.y)).min(size.z.max(0.05));
    Some(Modifier::Obstacle { center: center.truncate(), half, angle: ahead.y.atan2(ahead.x), head, velocity: forces.linear_velocity().truncate() })
}

pub(crate) fn run_domains(
    mut domains: Query<(&FlowDomain, &GlobalTransform, &mut FlowRuntime, Option<&FlowEdgeWater>)>,
    modifiers: Query<(&FlowModifier, &GlobalTransform)>,
    floating: Query<(&GlobalTransform, &oxide_physics::Forces, Option<&oxide_physics::Collider>, Option<&crate::BuoyancyHull>), With<crate::Buoyancy>>,
    cameras: Query<(&Camera, &GlobalTransform), crate::Viewers>,
    time: Res<Time<Real>>,
) {
    let camera = main_camera(cameras.iter());
    let dt = time.delta_secs().min(1.0 / 20.0);
    let mut all: Vec<Modifier> = modifiers.iter().map(|(m, at)| m.to_core(at)).collect();
    // Floating bodies push the water aside (`docs/water.md`, *Bodies in
    // the flow*).
    all.extend(floating.iter().filter_map(|(at, forces, collider, hull)| floating_obstacle(at, forces, collider, hull)));
    for (domain, at, mut runtime, edges) in &mut domains {
        let runtime = &mut *runtime;
        let edges = edges.map(|e| &e.0);
        // A finished simulation.
        if let Some(job) = runtime.job.as_mut()
            && let Some(state) = block_on(future::poll_once(&mut job.task))
        {
            runtime.state = state;
            runtime.job = None;
            runtime.gpu_dirty = true;
            runtime.settling = false;
        }
        if runtime.job.is_some() {
            continue;
        }
        let center = at.translation();
        let dist = camera.map_or(0.0, |c| c.truncate().distance(center.truncate()) - domain.size.max_element() * 0.5);
        let near = dist < domain.active_distance;
        if !near || dt <= 0.0 {
            runtime.local = None;
            runtime.gpu_simulated = false;
            continue;
        }
        // Scalability LOD (`docs/water.md`): a Live domain with a baked state
        // drops to Baked + local beyond half its activation distance.
        let effective_mode = if domain.mode == FlowMode::Live && runtime.baked.is_some() && dist > domain.active_distance * 0.5 {
            FlowMode::BakedLocal
        } else {
            domain.mode
        };
        let inside: Vec<Modifier> = all.clone();
        match effective_mode {
            FlowMode::Baked => {
                runtime.local = None;
                runtime.gpu_simulated = false;
            }
            FlowMode::Live => {
                runtime.local = None;
                if runtime.state.cells() > GPU_FLOW_CELLS {
                    // Large Live domains step directly on the GPU compute queue.
                    runtime.gpu_simulated = true;
                    runtime.ms = 0.25;
                    runtime.measured = false;
                    runtime.settling = true;
                } else {
                    runtime.gpu_simulated = false;
                    let start = Instant::now();
                    let report = runtime.state.step_joined(dt, &runtime.settings, &inside, domain.borders(), edges, domain.max_steps.max(1));
                    let ms = start.elapsed().as_secs_f32() * 1000.0;
                    runtime.ms = if runtime.measured { runtime.ms * 0.9 + ms * 0.1 } else { ms };
                    runtime.measured = true;
                    runtime.settling = report.change > 1e-3;
                    runtime.gpu_dirty = true;
                }
            }
            FlowMode::BakedLocal => {
                runtime.gpu_simulated = false;
                let Some(camera) = camera else { continue };
                let settings = runtime.settings;
                let Some((at, w, h)) = local_window(runtime, domain, camera.truncate()).map(|window| (window.at, window.state.width, window.state.height)) else {
                    continue;
                };
                // The window's sides inside the domain are joined to the baked
                // water around it: open sides drained it, and its level stood
                // as a wall against the baked water at its edges.
                let base = runtime.baked.as_ref().unwrap_or(&runtime.state);
                let (borders, window_edges) = base.window_borders(at.0, at.1, w, h, domain.borders());
                let start = Instant::now();
                if let Some(window) = runtime.local.as_mut() {
                    window.state.step_joined(dt, &settings, &inside, borders, Some(&window_edges), domain.max_steps.max(1));
                }
                let ms = start.elapsed().as_secs_f32() * 1000.0;
                runtime.ms = if runtime.measured { runtime.ms * 0.9 + ms * 0.1 } else { ms };
                runtime.measured = true;
                runtime.gpu_dirty = true;
            }
        }
    }
}

/// The local window around the camera, cut again from the baked state when
/// the camera has moved a quarter of it: `local_window` metres a side, less
/// along a side where the domain is narrower.
fn local_window<'a>(runtime: &'a mut FlowRuntime, domain: &FlowDomain, camera: Vec2) -> Option<&'a mut LocalWindow> {
    let base = runtime.baked.as_ref().unwrap_or(&runtime.state);
    let (x0, y0, w, h) = window_cells(base, domain.local_window, camera);
    let recut = match &runtime.local {
        None => true,
        Some(window) => {
            let (ax, ay) = window.at;
            (ax as isize - x0 as isize).unsigned_abs() > w / 4
                || (ay as isize - y0 as isize).unsigned_abs() > h / 4
                || (window.state.width, window.state.height) != (w, h)
        }
    };
    if recut {
        runtime.local = Some(LocalWindow { state: crop(base, x0, y0, w, h), at: (x0, y0) });
    }
    runtime.local.as_mut()
}

/// Where the window around `camera` falls: first cell and size, in cells.
fn window_cells(base: &FlowState, metres: f32, camera: Vec2) -> (usize, usize, usize, usize) {
    let wanted = ((metres / base.cell).round() as usize).max(8);
    let (w, h) = (wanted.min(base.width), wanted.min(base.height));
    let local = ((camera - base.origin) / base.cell).round();
    let x0 = (local.x as isize - w as isize / 2).clamp(0, (base.width - w) as isize) as usize;
    let y0 = (local.y as isize - h as isize / 2).clamp(0, (base.height - h) as isize) as usize;
    (x0, y0, w, h)
}

/// A piece of a state.
pub fn crop(state: &FlowState, x0: usize, y0: usize, w: usize, h: usize) -> FlowState {
    let mut out = FlowState::new(&Grid::new(state.origin + Vec2::new(x0 as f32, y0 as f32) * state.cell, state.cell, w, h, 0.0));
    for y in 0..h {
        for x in 0..w {
            let (sx, sy) = (x0 + x, y0 + y);
            out.bed[y * w + x] = state.bed[sy * state.width + sx];
            out.depth[y * w + x] = state.depth[sy * state.width + sx];
            out.foam[y * w + x] = state.foam[sy * state.width + sx];
        }
        for x in 0..=w {
            out.u[y * (w + 1) + x] = state.u[(y0 + y) * (state.width + 1) + x0 + x];
        }
    }
    for y in 0..=h {
        for x in 0..w {
            out.v[y * w + x] = state.v[(y0 + y) * state.width + x0 + x];
        }
    }
    out.time = state.time;
    out
}

/// Starts a background simulation of a domain: `seconds` of water time, or
/// until it settles (at most ten minutes). Returns false if one runs already.
pub fn start_simulation(runtime: &mut FlowRuntime, modifiers: Vec<Modifier>, borders: Borders, edges: Option<EdgeWater>, seconds: Option<f32>, reset_to: Option<Grid>) -> bool {
    if runtime.job.is_some() {
        return false;
    }
    let mut state = match reset_to {
        Some(bed) => FlowState::new(&bed),
        None => runtime.state.clone(),
    };
    let settings = runtime.settings;
    let progress = Arc::new(AtomicU32::new(0));
    let shared = progress.clone();
    let task = AsyncComputeTaskPool::get().spawn(async move {
        let limit = seconds.unwrap_or(600.0).max(0.0);
        let mut simulated: f32 = 0.0;
        let frame: f32 = 0.25;
        while simulated < limit {
            let report = state.step_joined(frame.min(limit - simulated).max(1e-3), &settings, &modifiers, borders, edges.as_ref(), 256);
            simulated += frame;
            shared.store((simulated * 100.0) as u32, Ordering::Relaxed);
            if seconds.is_none() && simulated > 5.0 && report.change < 1e-3 {
                break;
            }
        }
        state
    });
    runtime.job = Some(Job { task, progress });
    runtime.settling = true;
    true
}

/// Estimated milliseconds per frame of a domain that is not running: about
/// 40 ns per cell per step, three steps a frame.
pub fn estimate_ms(cells: usize, mode: FlowMode, window_cells: usize) -> f32 {
    let per = 40e-6 * 3.0;
    match mode {
        FlowMode::Baked => 0.0,
        FlowMode::BakedLocal => window_cells as f32 * per,
        FlowMode::Live => cells as f32 * per,
    }
}

/// Problems of a domain in plain words, each with its fix.
pub fn warnings(domain: &FlowDomain, runtime: Option<&FlowRuntime>, budget_ms: f32) -> Vec<String> {
    let (w, h) = domain.cells();
    let cells = w * h;
    let mut out = Vec::new();
    let ms = estimate_ms(cells, domain.mode, ((domain.local_window / domain.cell.max(0.05)).powi(2)) as usize);
    if domain.mode == FlowMode::Live && cells > 1_000_000 {
        let coarser = domain.cell * 2.0;
        out.push(format!(
            "This domain simulates {:.1} million cells. Baking it, or a cell size of {coarser} m, brings it to {:.1} million.",
            cells as f32 / 1e6,
            cells as f32 / 4e6
        ));
    }
    let measured = runtime.filter(|r| r.measured).map(|r| r.ms);
    let cost = measured.unwrap_or(ms);
    if domain.mode != FlowMode::Baked && cost > budget_ms * 0.25 {
        out.push(format!(
            "The water takes {cost:.1} ms of a {budget_ms:.1} ms frame. Baking the domain, or Baked + local, makes it almost free."
        ));
    }
    if domain.mode != FlowMode::Live && domain.baked.is_empty() {
        out.push("Nothing is baked yet: the domain shows its water only after Simulate and Bake.".to_owned());
    }
    if let Some(problem) = runtime.and_then(|r| r.problem.clone()) {
        out.push(problem);
    }
    if domain.cell < 0.1 {
        out.push("Cells under 10 cm cost a lot and gain little: 0.25–1 m suits most rivers.".to_owned());
    }
    out
}

/// The drawing of a domain.
#[derive(Component)]
pub struct DomainDrawing {
    material: Handle<WaterMaterial>,
    entity: Entity,
    bed: Handle<Image>,
    state: Handle<Image>,
    foam: Handle<Image>,
    size: (usize, usize),
}

fn pack_gpu_modifier(m: &Modifier) -> water::GpuFlowModifier {
    match *m {
        Modifier::Source { center, radius, rate, velocity } => water::GpuFlowModifier {
            a: [center.x, center.y, radius.max(0.1), 0.0],
            b: [velocity.x, velocity.y, rate, 0.0],
        },
        Modifier::Drain { center, radius, rate } => water::GpuFlowModifier {
            a: [center.x, center.y, radius.max(0.1), 1.0],
            b: [0.0, 0.0, rate, 0.0],
        },
        Modifier::Level { center, radius, level, seconds } => water::GpuFlowModifier {
            a: [center.x, center.y, radius.max(0.1), 2.0],
            b: [0.0, level, seconds, 0.0],
        },
        Modifier::Force { center, radius, acceleration } => water::GpuFlowModifier {
            a: [center.x, center.y, radius.max(0.1), 3.0],
            b: [acceleration.x, acceleration.y, 0.0, 0.0],
        },
        Modifier::Obstacle { center, half, angle, head, velocity } => water::GpuFlowModifier {
            a: [center.x, center.y, half.length().max(0.2), 4.0],
            b: [velocity.x, velocity.y, head, angle],
        },
    }
}

/// The mesh entity of a domain.
#[derive(Component)]
pub struct DomainMesh;

#[allow(clippy::too_many_arguments)]
fn draw_domains(
    mut commands: Commands,
    mut domains: Query<(
        Entity,
        &FlowDomain,
        &GlobalTransform,
        &InheritedVisibility,
        Option<&mut FlowRuntime>,
        Option<&BodyWaves>,
        Option<&DomainDrawing>,
        Option<&mut water::GpuFlow>,
    )>,
    modifiers: Query<(&FlowModifier, &GlobalTransform)>,
    mut meshes_q: Query<(&mut Transform, &mut Visibility, &mut Aabb), With<DomainMesh>>,
    clock: Res<WaterClock>,
    time: Res<Time<Real>>,
    wakes: Res<crate::wakes::Wakes>,
    scene: Res<oxide_render::water::WaterScene>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<WaterMaterial>>,
) {
    let dt = time.delta_secs().min(1.0 / 20.0);
    let gpu_mods: Vec<water::GpuFlowModifier> = modifiers
        .iter()
        .take(water::flow_gpu::MAX_GPU_MODIFIERS)
        .map(|(m, at)| pack_gpu_modifier(&m.to_core(at)))
        .collect();
    for (entity, domain, at, visible, runtime, waves, drawing, gpu_flow) in &mut domains {
        let Some(mut runtime) = runtime else { continue };
        // What the shader reads: the local window drawn into the state.
        let shown = match &runtime.local {
            Some(local) => {
                let mut state = runtime.state.clone();
                paste(&mut state, &local.state, local.at);
                state
            }
            None => runtime.state.clone(),
        };
        let (w, h) = (shown.width, shown.height);
        let mut params = WaterUniform::default();
        let cascades = waves.map_or(0, |w| if w.images.is_some() { w.cascades.len().min(4) } else { 0 }) as u32;
        params.counts = UVec4::new(mode::FLOW, cascades, 0, 0);
        params.surface = Vec4::new(at.translation().z, clock.seconds(), domain.foam.max(0.0), domain.look.roughness);
        if let Some(waves) = waves {
            for (i, cascade) in waves.cascades.iter().take(4).enumerate() {
                params.lengths[i] = cascade.length;
                params.fades[i] = water::cascade_fade(cascade.length, cascade.size as u32);
            }
        }
        look_uniform(&mut params, &domain.look);
        params.flow_area = Vec4::new(shown.origin.x, shown.origin.y, shown.cell, w as f32);
        params.flow = Vec4::new(h as f32, 0.0, 4.0, 0.0);
        if let Some(waves) = waves {
            crate::surface::waves_uniform(&mut params, waves);
        }
        params.shore_area = Vec4::ZERO;
        params.wakes_area = wakes.area();
        params.scene_view = scene.view();
        params.previous_clip = scene.previous_clip_from_world;
        scene.limit(&mut params);
        let (displacement, normals) = waves.and_then(|w| w.images.clone()).map_or((None, None), |(_, d, n)| (Some(d), Some(n)));

        let needs_new = drawing.is_none_or(|d| d.size != (w, h));
        if needs_new {
            if let Some(old) = drawing {
                commands.entity(old.entity).try_despawn();
            }
            let bed = images.add(water::GpuFlow::bed_image(w as u32, h as u32, &shown.bed));
            let state = images.add(state_image(&shown));
            let foam = images.add(foam_image(&shown));
            let extension = WaterShader { params, displacement, normals, flow: Some(state.clone()), flow_foam: Some(foam.clone()), shore: None, wakes: wakes.image.clone(), scene: scene.image.clone(), scene_depth: scene.depth.clone(), reflection: scene.reflection.clone(), foam_atlas: None };
            let material = materials.add(WaterMaterial { base: base_material(), extension });
            let quads = (w.max(h) as u32).clamp(8, 256);
            let mesh = meshes.add(water::grid_mesh(quads));
            let place = domain_place(&shown);
            let bounds = domain_bounds(&shown);
            let mesh_entity = commands
                .spawn((
                    DomainMesh,
                    Name::new("Flow Surface"),
                    (EditorOnly, oxide_remote::FramedWith(entity)),
                    Mesh3d(mesh),
                    MeshMaterial3d(material.clone()),
                    place,
                    bounds,
                    NoAutoAabb,
                    NotShadowCaster,
                ))
                .id();
            commands.entity(entity).try_insert(DomainDrawing { material, entity: mesh_entity, bed, state, foam, size: (w, h) });
            runtime.gpu_dirty = false;
            continue;
        }
        let Some(drawing) = drawing else { continue };
        if let Some(mut material) = materials.get_mut(&drawing.material) {
            material.extension.params = params;
            material.extension.wakes = wakes.image.clone();
            material.extension.scene = scene.image.clone();
            material.extension.scene_depth = scene.depth.clone();
            material.extension.reflection = scene.reflection.clone();
            material.extension.displacement = displacement;
            material.extension.normals = normals;
        }
        if runtime.gpu_dirty && !runtime.gpu_simulated {
            if let Some(mut image) = images.get_mut(&drawing.state) {
                image.data = state_image(&shown).data;
            }
            if let Some(mut image) = images.get_mut(&drawing.foam) {
                image.data = foam_image(&shown).data;
            }
            runtime.gpu_dirty = false;
        }
        if runtime.gpu_simulated {
            let next = water::GpuFlow {
                bed: drawing.bed.clone(),
                state: drawing.state.clone(),
                foam: drawing.foam.clone(),
                width: w as u32,
                height: h as u32,
                origin: shown.origin,
                cell: shown.cell,
                borders: domain.packed_borders(),
                roughness: domain.roughness,
                max_speed: domain.max_speed,
                foam_rate: domain.foam,
                foam_decay: runtime.settings.foam_decay,
                dt,
                substeps: domain.max_steps.clamp(1, 8),
                reset_version: 0,
                modifiers: gpu_mods.clone(),
            };
            match gpu_flow {
                Some(mut current) => *current = next,
                None => {
                    commands.entity(entity).try_insert(next);
                }
            }
        } else if gpu_flow.is_some() {
            commands.entity(entity).try_remove::<water::GpuFlow>();
        }
        if let Ok((mut transform, mut visibility, mut aabb)) = meshes_q.get_mut(drawing.entity) {
            transform.set_if_neq(domain_place(&shown));
            visibility.set_if_neq(if visible.get() { Visibility::Inherited } else { Visibility::Hidden });
            aabb.set_if_neq(domain_bounds(&shown));
        }
    }
}

/// Writes a window back into a copy of the whole state, for drawing.
fn paste(state: &mut FlowState, window: &FlowState, at: (usize, usize)) {
    for y in 0..window.height {
        for x in 0..window.width {
            let i = (at.1 + y) * state.width + at.0 + x;
            state.depth[i] = window.depth[y * window.width + x];
            state.foam[i] = window.foam[y * window.width + x];
        }
        for x in 0..=window.width {
            state.u[(at.1 + y) * (state.width + 1) + at.0 + x] = window.u[y * (window.width + 1) + x];
        }
    }
    for y in 0..=window.height {
        for x in 0..window.width {
            state.v[(at.1 + y) * state.width + at.0 + x] = window.v[y * window.width + x];
        }
    }
}

/// The grid mesh spans the cell centres of the domain.
fn domain_place(state: &FlowState) -> Transform {
    let span = Vec2::new((state.width - 1) as f32, (state.height - 1) as f32) * state.cell;
    Transform::from_translation(state.origin.extend(0.0)).with_scale(span.extend(1.0))
}

fn domain_bounds(state: &FlowState) -> Aabb {
    let (low, high) = state
        .bed
        .iter()
        .zip(&state.depth)
        .fold((f32::MAX, f32::MIN), |(lo, hi), (b, d)| (lo.min(*b), hi.max(b + d)));
    Aabb::from_min_max(Vec3::new(0.0, 0.0, low - 2.0), Vec3::new(1.0, 1.0, high + 2.0))
}

/// Surface height, depth, velocity per cell (`Rgba32Float`).
fn state_image(state: &FlowState) -> Image {
    let mut bytes = Vec::with_capacity(state.cells() * 16);
    for y in 0..state.height {
        for x in 0..state.width {
            let i = y * state.width + x;
            let depth = state.depth[i];
            let velocity = state.cell_velocity(x, y);
            let surface = state.bed[i] + depth.max(0.0);
            for v in [surface, if depth > DRY { depth } else { 0.0 }, velocity.x, velocity.y] {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    let extent = Extent3d { width: state.width as u32, height: state.height as u32, depth_or_array_layers: 1 };
    let mut image = Image::new(extent, TextureDimension::D2, bytes, TextureFormat::Rgba32Float, RenderAssetUsages::default());
    image.texture_descriptor.usage = TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING | TextureUsages::COPY_DST;
    image.sampler = bevy::image::ImageSampler::nearest();
    image
}

/// Foam per cell (`R16Float`: the shader filters it).
fn foam_image(state: &FlowState) -> Image {
    let mut bytes = Vec::with_capacity(state.cells() * 2);
    for value in &state.foam {
        bytes.extend_from_slice(&crate::surface::half_bits(*value).to_le_bytes());
    }
    let extent = Extent3d { width: state.width as u32, height: state.height as u32, depth_or_array_layers: 1 };
    let mut image = Image::new(extent, TextureDimension::D2, bytes, TextureFormat::R16Float, RenderAssetUsages::default());
    image.texture_descriptor.usage = TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING | TextureUsages::COPY_DST;
    image.sampler = bevy::image::ImageSampler::linear();
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_local_window_is_as_long_as_asked_where_the_domain_is_narrow() {
        // A long, narrow domain (168 × 28 cells of 25 cm): a 48 m window is
        // the whole width and 48 m along it, not a 7 m square.
        let base = FlowState::new(&Grid::new(Vec2::new(10.125, -3.375), 0.25, 168, 28, 0.0));
        let (x0, y0, w, h) = window_cells(&base, 48.0, Vec2::new(20.0, 0.0));
        assert_eq!((y0, h), (0, 28));
        assert_eq!(w, 168.min(192));
        assert_eq!(x0, 0);
        let (x0, _, w, _) = window_cells(&base, 10.0, Vec2::new(30.0, 0.0));
        assert_eq!(w, 40);
        assert!((base.origin.x + (x0 as f32 + w as f32 / 2.0) * 0.25 - 30.0).abs() < 0.3);
    }

    #[test]
    fn a_domain_counts_its_cells_and_centres_them() {
        let domain = FlowDomain { size: Vec2::new(10.0, 4.0), cell: 0.5, ..default() };
        assert_eq!(domain.cells(), (20, 8));
        let origin = domain.origin(Vec3::new(100.0, 50.0, 0.0));
        assert_eq!(origin, Vec2::new(95.25, 48.25));
    }

    #[test]
    fn a_crop_and_a_paste_give_back_the_state() {
        let mut state = FlowState::new(&Grid::new(Vec2::ZERO, 1.0, 10, 8, 0.0));
        for (i, d) in state.depth.iter_mut().enumerate() {
            *d = i as f32;
        }
        for (i, u) in state.u.iter_mut().enumerate() {
            *u = i as f32 * 0.5;
        }
        let window = crop(&state, 2, 3, 4, 4);
        assert_eq!(window.depth[0], state.depth[3 * 10 + 2]);
        assert_eq!(window.origin, Vec2::new(2.0, 3.0));
        let mut copy = state.clone();
        paste(&mut copy, &window, (2, 3));
        assert_eq!(copy, state);
    }

    #[test]
    fn big_live_domains_get_a_warning_with_the_fix() {
        let domain = FlowDomain { size: Vec2::new(2048.0, 1024.0), cell: 1.0, mode: FlowMode::Live, ..default() };
        let warnings = warnings(&domain, None, 16.7);
        assert!(warnings.iter().any(|w| w.contains("2.1 million") && w.contains("2 m")), "{warnings:?}");
        let baked = FlowDomain { mode: FlowMode::Baked, baked: "flow/river.oxflow".into(), ..domain };
        assert!(super::warnings(&baked, None, 16.7).is_empty());
    }

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(prepare_domains).initialize(&mut World::new());
        IntoSystem::into_system(gather_edges).initialize(&mut World::new());
        IntoSystem::into_system(run_domains).initialize(&mut World::new());
        IntoSystem::into_system(draw_domains).initialize(&mut World::new());
    }
}
