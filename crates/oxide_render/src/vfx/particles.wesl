//! Particelle: simulazione (compute) e disegno (quad orientati alla camera).
//!
//! Un emettitore ha un buffer di `capacity` particelle usato come anello: a
//! ogni frame le `spawn.y` celle da `spawn.x` (modulo la capacità) nascono, le
//! altre vive si muovono. Una particella con `age >= lifetime` è morta (il
//! buffer parte a zero: tutte morte).

import bevy_render::view::View;

struct Particle {
    position: vec3<f32>,
    age: f32,
    velocity: vec3<f32>,
    lifetime: f32,
    rotation: f32,
    spin: f32,
    size_scale: f32,
    seed: f32,
}

/// `GpuEmitterParams` in `render.rs`.
struct Params {
    world_from_local: mat4x4<f32>,
    /// xyz direzione (locale), w apertura del cono in radianti.
    direction: vec4<f32>,
    /// x forma, y raggio.
    shape: vec4<f32>,
    box_size: vec4<f32>,
    /// xyz gravità, w attrito.
    gravity: vec4<f32>,
    /// velocità min/max, vita min/max.
    speed_life: vec4<f32>,
    color_start: vec4<f32>,
    color_mid: vec4<f32>,
    color_end: vec4<f32>,
    /// dimensione iniziale, finale, variazione, allungamento.
    size: vec4<f32>,
    /// rotazione min/max (rad/s), turbolenza, tempo del colore di mezzo.
    spin_turb: vec4<f32>,
    /// colonne, righe, fotogrammi al secondo, intensità.
    flipbook: vec4<f32>,
    /// distanza delle soft particles, texture sì/no, tempo, dt.
    misc: vec4<f32>,
    /// prima cella da far nascere, quante, capacità, seme.
    spawn: vec4<u32>,
}

const SHAPE_POINT: u32 = 0u;
const SHAPE_SPHERE: u32 = 1u;
const SHAPE_HEMISPHERE: u32 = 2u;
const SHAPE_CONE: u32 = 3u;
const SHAPE_BOX: u32 = 4u;
const TAU: f32 = 6.2831853;

@group(1) @binding(0) var<uniform> params: Params;
@group(1) @binding(1) var<storage, read_write> particles: array<Particle>;

// ---------------------------------------------------------------------------
// Casuale.

fn hash(x: u32) -> u32 {
    var v = x * 747796405u + 2891336453u;
    let w = ((v >> ((v >> 28u) + 4u)) ^ v) * 277803737u;
    return (w >> 22u) ^ w;
}

/// Numero in [0, 1) dallo stato, che avanza.
fn rand(state: ptr<function, u32>) -> f32 {
    *state = hash(*state);
    return f32(*state >> 8u) / 16777216.0;
}

fn rand_unit_vector(state: ptr<function, u32>) -> vec3<f32> {
    let z = rand(state) * 2.0 - 1.0;
    let a = rand(state) * TAU;
    let r = sqrt(max(1.0 - z * z, 0.0));
    return vec3(r * cos(a), r * sin(a), z);
}

/// Direzione casuale nel cono di asse `axis` e semiapertura `angle`.
fn rand_cone(axis: vec3<f32>, angle: f32, state: ptr<function, u32>) -> vec3<f32> {
    let cos_max = cos(angle);
    let z = mix(cos_max, 1.0, rand(state));
    let a = rand(state) * TAU;
    let r = sqrt(max(1.0 - z * z, 0.0));
    let local = vec3(r * cos(a), r * sin(a), z);
    let helper = select(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0), abs(axis.x) > 0.9);
    let t = normalize(cross(helper, axis));
    let b = cross(axis, t);
    return t * local.x + b * local.y + axis * local.z;
}

/// Rumore liscio per la turbolenza (somma di sinusoidi sfasate).
fn turbulence(p: vec3<f32>, t: f32) -> vec3<f32> {
    return vec3(
        sin(p.y * 1.7 + t * 1.3) + sin(p.z * 2.3 - t * 0.7),
        sin(p.z * 1.9 + t * 1.1) + sin(p.x * 2.1 + t * 0.9),
        sin(p.x * 1.5 - t * 1.7) + sin(p.y * 2.7 + t * 0.5),
    ) * 0.5;
}

// ---------------------------------------------------------------------------
// Simulazione.

fn spawn_particle(index: u32) -> Particle {
    var state = hash(index * 9781u + params.spawn.w * 6271u + 17u);
    let shape = u32(params.shape.x);
    let radius = params.shape.y;
    let axis = normalize(params.direction.xyz + vec3(0.0, 1e-6, 0.0));
    var local_position = vec3(0.0);
    var local_direction = rand_cone(axis, params.direction.w, &state);
    if shape == SHAPE_SPHERE || shape == SHAPE_HEMISPHERE {
        var n = rand_unit_vector(&state);
        if shape == SHAPE_HEMISPHERE && dot(n, axis) < 0.0 {
            n = -n;
        }
        local_position = n * radius * pow(rand(&state), 1.0 / 3.0);
        local_direction = n;
    } else if shape == SHAPE_CONE {
        // Base del cono: un disco di raggio `radius` perpendicolare all'asse.
        let helper = select(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0), abs(axis.x) > 0.9);
        let t = normalize(cross(helper, axis));
        let b = cross(axis, t);
        let a = rand(&state) * TAU;
        let r = radius * sqrt(rand(&state));
        local_position = (t * cos(a) + b * sin(a)) * r;
    } else if shape == SHAPE_BOX {
        local_position = (vec3(rand(&state), rand(&state), rand(&state)) - 0.5) * params.box_size.xyz;
    }
    let m = params.world_from_local;
    var p: Particle;
    p.position = (m * vec4(local_position, 1.0)).xyz;
    let world_direction = normalize((m * vec4(local_direction, 0.0)).xyz + vec3(0.0, 1e-6, 0.0));
    p.velocity = world_direction * mix(params.speed_life.x, params.speed_life.y, rand(&state));
    p.lifetime = max(mix(params.speed_life.z, params.speed_life.w, rand(&state)), 1e-3);
    p.age = 0.0;
    p.rotation = rand(&state) * TAU;
    p.spin = mix(params.spin_turb.x, params.spin_turb.y, rand(&state));
    p.size_scale = 1.0 + (rand(&state) * 2.0 - 1.0) * params.size.z;
    p.seed = rand(&state);
    return p;
}

@compute @workgroup_size(64, 1, 1)
fn simulate(@builtin(global_invocation_id) id: vec3<u32>) {
    let capacity = params.spawn.z;
    let index = id.x;
    if index >= capacity {
        return;
    }
    // Nasce se è nell'anello di questo frame.
    let offset = (index + capacity - params.spawn.x % capacity) % capacity;
    if offset < params.spawn.y {
        particles[index] = spawn_particle(index);
        return;
    }
    var p = particles[index];
    if p.age >= p.lifetime {
        return;
    }
    let dt = params.misc.w;
    let force = params.gravity.xyz + turbulence(p.position * 0.7, params.misc.z + p.seed * 10.0) * params.spin_turb.z;
    p.velocity = (p.velocity + force * dt) * max(1.0 - params.gravity.w * dt, 0.0);
    p.position += p.velocity * dt;
    p.rotation += p.spin * dt;
    p.age += dt;
    particles[index] = p;
}

/// Quante particelle sono vive (solo per l'anteprima dell'editor).
@group(1) @binding(5) var<storage, read_write> alive: atomic<u32>;

@compute @workgroup_size(64, 1, 1)
fn count_alive(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x < arrayLength(&particles) && particles[id.x].age < particles[id.x].lifetime {
        atomicAdd(&alive, 1u);
    }
}

// ---------------------------------------------------------------------------
// Disegno.

@group(0) @binding(0) var<uniform> view: View;
/// Profondità del prepass (Bevy + Facet) per le soft particles; 1×1 se manca.
@group(0) @binding(1) var scene_depth: texture_depth_2d;
@group(1) @binding(2) var particle_texture: texture_2d<f32>;
@group(1) @binding(3) var particle_sampler: sampler;
/// Lo stesso buffer della simulazione, in sola lettura (il vertex shader non
/// può scrivere).
@group(1) @binding(4) var<storage, read> particles_read: array<Particle>;

struct Immediates {
    /// 1 se `scene_depth` è la depth del prepass della vista.
    soft: u32,
    _pad: u32,
}

var<immediate> immediates: Immediates;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    /// Profondità lineare della particella (metri dalla camera).
    @location(2) view_depth: f32,
    @location(3) @interpolate(flat) frame: u32,
}

fn color_over_life(t: f32) -> vec4<f32> {
    let mid = clamp(params.spin_turb.w, 0.001, 0.999);
    if t < mid {
        return mix(params.color_start, params.color_mid, t / mid);
    }
    return mix(params.color_mid, params.color_end, (t - mid) / (1.0 - mid));
}

@vertex
fn particle_vertex(@builtin(instance_index) index: u32, @builtin(vertex_index) vertex: u32) -> VertexOutput {
    var out: VertexOutput;
    let p = particles_read[index];
    if p.age >= p.lifetime {
        out.position = vec4(bitcast<f32>(0x7fc00000u));
        return out;
    }
    let t = clamp(p.age / p.lifetime, 0.0, 1.0);
    // Due triangoli: (0,1,2) (2,1,3) sugli angoli del quad.
    let corners = array(vec2(-0.5, -0.5), vec2(0.5, -0.5), vec2(-0.5, 0.5), vec2(-0.5, 0.5), vec2(0.5, -0.5), vec2(0.5, 0.5));
    let corner = corners[vertex];
    let size = mix(params.size.x, params.size.y, t) * p.size_scale;

    let right = normalize(view.world_from_view[0].xyz);
    let up = normalize(view.world_from_view[1].xyz);
    var axis_x = right;
    var axis_y = up;
    var extent = vec2(size, size);
    let speed = length(p.velocity);
    if params.size.w > 0.0 && speed > 1e-4 {
        // Allungata lungo la velocità vista dalla camera (scintille).
        let forward = normalize(view.world_from_view[2].xyz);
        let along = p.velocity - forward * dot(p.velocity, forward);
        if length(along) > 1e-4 {
            axis_y = normalize(along);
            axis_x = normalize(cross(axis_y, forward));
            extent.y = size * (1.0 + params.size.w * speed);
        }
    } else {
        let c = cos(p.rotation);
        let s = sin(p.rotation);
        axis_x = right * c + up * s;
        axis_y = up * c - right * s;
    }
    let world = p.position + axis_x * corner.x * extent.x + axis_y * corner.y * extent.y;
    out.position = view.clip_from_world * vec4(world, 1.0);
    out.uv = vec2(corner.x + 0.5, 0.5 - corner.y);
    out.color = color_over_life(t) * vec4(vec3(params.flipbook.w), 1.0);
    out.view_depth = -(view.view_from_world * vec4(world, 1.0)).z;

    let frames = u32(max(params.flipbook.x, 1.0) * max(params.flipbook.y, 1.0));
    var frame = 0u;
    if frames > 1u {
        if params.flipbook.z > 0.0 {
            frame = u32(p.age * params.flipbook.z + p.seed * f32(frames)) % frames;
        } else {
            frame = min(u32(t * f32(frames)), frames - 1u);
        }
    }
    out.frame = frame;
    return out;
}

/// Profondità lineare dalla depth reverse-Z della prospettiva infinita di Bevy.
fn linear_depth(ndc_depth: f32) -> f32 {
    let near = view.clip_from_view[3][2];
    return near / max(ndc_depth, 1e-7);
}

@fragment
fn particle_fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    var color = in.color;
    if params.misc.y > 0.5 {
        let cols = max(params.flipbook.x, 1.0);
        let rows = max(params.flipbook.y, 1.0);
        let cell = vec2(f32(in.frame % u32(cols)), f32(in.frame / u32(cols)));
        let uv = (cell + in.uv) / vec2(cols, rows);
        color *= textureSample(particle_texture, particle_sampler, uv);
    } else {
        // Disco morbido.
        let d = length(in.uv - 0.5) * 2.0;
        color.a *= clamp(1.0 - d * d, 0.0, 1.0);
    }
    if immediates.soft == 1u && params.misc.x > 0.0 {
        let scene = linear_depth(textureLoad(scene_depth, vec2<i32>(in.position.xy), 0));
        color.a *= clamp((scene - in.view_depth) / params.misc.x, 0.0, 1.0);
    }
    // Colore premoltiplicato: additivo (One, One) o alpha (One, 1 − a).
    return vec4(color.rgb * color.a, color.a);
}
