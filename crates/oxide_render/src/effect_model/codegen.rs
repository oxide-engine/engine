//! From a stack of modules to a WESL shader, and from the values of its
//! parameters to the uniform that shader reads.
//!
//! Every module that is on gets a block of `vec4` slots in
//! `emitter.modules`, one per parameter, in the order of its table: numbers in
//! `x`, ranges in `xy`, vectors in `xyz`, colours in `xyzw`, choices and
//! switches as 0, 1, 2… The shader reads the slots by index, so it depends
//! only on which modules are on and in which order ([`StackKey`]): changing a
//! value rewrites the uniform, changing the stack makes another shader.
//!
//! The shader has three parts: `simulate` (compute: birth with the Spawn
//! modules, then the forces of the Update modules, the motion, and what comes
//! after it, like collisions), the functions of colour and size along the
//! life (the Render modules), and a vertex and fragment entry point for each
//! module that draws (`vertex_0`, `fragment_0` for the first one…).
//!
//! A renderer set to `Lit` is part of the stack (`sprite:lit`): only its
//! shader imports Bevy's lights and shadows and reads the view's light
//! bindings, so unlit effects pay nothing for lighting.

use super::{EffectDef, Module, ParticleBlend, ParticleLighting, Slot};
use std::fmt::Write as _;

/// What decides the shader: the kinds of the modules that are on, in order.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StackKey(pub Vec<&'static str>);

impl StackKey {
    pub fn of(def: &EffectDef) -> Self {
        Self(
            def.active()
                .map(|m| match m {
                    Module::Sprite(s) if s.lighting == ParticleLighting::Lit => "sprite:lit",
                    Module::Ribbon(r) if r.lighting == ParticleLighting::Lit => "ribbon:lit",
                    m => m.info().key,
                })
                .collect(),
        )
    }

    /// A short stable number for the cache of shaders and the file name.
    pub fn hash(&self) -> u64 {
        // FNV-1a: stable across runs (the shader path contains it).
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for key in &self.0 {
            for byte in key.bytes().chain([b'|']) {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        }
        hash
    }
}

/// A module that draws, in the order of the entry points.
#[derive(Clone, Debug, PartialEq)]
pub struct Renderer {
    /// Index of the module in the stack.
    pub module: usize,
    pub ribbon: bool,
    pub blend: ParticleBlend,
    /// Takes the lights of the scene (the shader reads the view's lights).
    pub lit: bool,
    /// Content path of the texture (empty: none).
    pub texture: String,
}

/// The renderers of an effect (Sprite and Ribbon modules that are on).
pub fn renderers(def: &EffectDef) -> Vec<Renderer> {
    def.modules
        .iter()
        .enumerate()
        .filter(|(_, m)| m.enabled())
        .filter_map(|(module, m)| match m {
            Module::Sprite(s) => Some(Renderer {
                module,
                ribbon: false,
                blend: s.blend,
                lit: s.lighting == ParticleLighting::Lit,
                texture: s.texture.trim().to_owned(),
            }),
            Module::Ribbon(r) => Some(Renderer {
                module,
                ribbon: true,
                blend: r.blend,
                lit: r.lighting == ParticleLighting::Lit,
                texture: r.texture.trim().to_owned(),
            }),
            _ => None,
        })
        .collect()
}

/// The first slot of every module that is on (`None` for those that are off).
fn offsets(def: &EffectDef) -> (Vec<Option<usize>>, usize) {
    let mut next = 0;
    let offsets = def
        .modules
        .iter()
        .map(|module| {
            module.enabled().then(|| {
                let at = next;
                next += module.info().params.len();
                at
            })
        })
        .collect();
    (offsets, next)
}

/// Slots in `emitter.modules` (at least one: WGSL has no empty arrays).
pub fn slot_count(def: &EffectDef) -> usize {
    offsets(def).1.max(1)
}

/// The values of the parameters, in the order the shader reads them.
pub fn pack(def: &EffectDef) -> Vec<[f32; 4]> {
    let mut slots = Vec::with_capacity(slot_count(def));
    for module in def.active() {
        for param in module.info().params {
            slots.push(module.slot(param.name).map_or([0.0; 4], Slot::pack));
        }
    }
    if slots.is_empty() {
        slots.push([0.0; 4]);
    }
    slots
}

/// Bytes of the part of the uniform before `modules` (`EmitterHeader` in
/// `vfx::render`).
pub const HEADER_BYTES: usize = 64 + 64 + 16 * 5;

/// Whether a renderer of the stack is lit: its shader needs the view's lights
/// (Bevy's mesh view bindings in group 0).
pub fn lit(def: &EffectDef) -> bool {
    renderers(def).iter().any(|r| r.lit)
}

/// The shader of a stack, with its imports (what Bevy compiles).
pub fn wesl(def: &EffectDef) -> String {
    if lit(def) {
        format!("{LIT_IMPORTS}\n{}{LIT_LIBRARY}", body(def))
    } else {
        format!("import bevy_render::view::View;\n\n@group(0) @binding(0) var<uniform> view: View;\n{}", body(def))
    }
}

/// The shader without imports and without `view`, which come from outside
/// (with a lit renderer also `particle_light`, see [`LIT_LIBRARY`]).
pub fn body(def: &EffectDef) -> String {
    let (offsets, slots) = offsets(def);
    let slots = slots.max(1);
    let mut out = String::new();
    let _ = writeln!(out, "// Generated by oxide_render::effect_model::codegen for: {}.", StackKey::of(def).0.join(", "));
    out.push_str(&LIBRARY.replace("MODULE_SLOTS", &slots.to_string()));

    // Birth.
    let mut spawn = String::new();
    // Update: forces, then after the velocity is integrated, then after the move.
    let (mut force, mut velocity, mut after) = (String::new(), String::new(), String::new());
    // Along the life.
    let (mut color, mut size) = (String::new(), String::new());
    let mut entries = String::new();
    let mut renderer = 0;
    for (index, module) in def.modules.iter().enumerate() {
        let Some(base) = offsets[index] else { continue };
        let p = |i: usize| format!("emitter.modules[{}]", base + i);
        let tag = format!("    // {} ({})\n", module.info().title, index);
        match module {
            Module::SpawnRate(_) | Module::SpawnBurst(_) | Module::Light(_) => {}
            Module::Lifetime(_) => {
                spawn += &tag;
                let _ = writeln!(spawn, "    p.lifetime = max(mix({0}.x, {0}.y, rand(&state)), 1e-3);", p(0));
            }
            Module::Shape(_) => {
                spawn += &tag;
                let _ = writeln!(
                    spawn,
                    "    {{\n        let s = sample_shape(u32({}.x), {}.x, {}.xyz, safe_normalize({}.xyz), {}.x > 0.5, &state);\n        position = s.position;\n        normal = s.normal;\n    }}",
                    p(0),
                    p(1),
                    p(2),
                    p(3),
                    p(4)
                );
            }
            Module::MeshSurface(_) => {
                spawn += &tag;
                let _ = writeln!(
                    spawn,
                    "    if emitter.clock.w > 0.5 {{\n        let s = sample_mesh(u32(emitter.clock.w), &state);\n        position = s.position + s.normal * {}.x;\n        normal = s.normal;\n    }}",
                    p(1)
                );
            }
            Module::Velocity(_) => {
                spawn += &tag;
                let _ = writeln!(
                    spawn,
                    "    {{\n        let axis = select(safe_normalize({dir}.xyz), safe_normalize(normal), {mode}.x > 0.5);\n        let local_direction = rand_cone(axis, radians(clamp({spread}.x, 0.0, 180.0)), &state);\n        let direction = safe_normalize((emitter.world_from_local * vec4(local_direction, 0.0)).xyz);\n        velocity += direction * mix({speed}.x, {speed}.y, rand(&state));\n    }}",
                    speed = p(0),
                    mode = p(1),
                    dir = p(2),
                    spread = p(3)
                );
            }
            Module::Rotation(_) => {
                spawn += &tag;
                let _ = writeln!(
                    spawn,
                    "    p.rotation = select(0.0, rand(&state) * TAU, {1}.x > 0.5);\n    p.spin = radians(mix({0}.x, {0}.y, rand(&state)));",
                    p(0),
                    p(1)
                );
            }
            Module::Gravity(_) => {
                force += &tag;
                let _ = writeln!(force, "    force += {}.xyz;", p(0));
            }
            Module::Drag(_) => {
                force += &tag;
                let _ = writeln!(force, "    drag += max({}.x, 0.0);", p(0));
            }
            Module::Turbulence(_) => {
                force += &tag;
                let _ = writeln!(force, "    force += turbulence(p.position * {1}.x, time * {2}.x + p.seed * 10.0) * {0}.x;", p(0), p(1), p(2));
            }
            Module::Attractor(_) => {
                force += &tag;
                let _ = writeln!(
                    force,
                    "    {{\n        let to = (emitter.world_from_local * vec4({pos}.xyz, 1.0)).xyz - p.position;\n        let dist = length(to);\n        var falloff = 1.0;\n        if {radius}.x > 0.0 {{\n            falloff = saturate(1.0 - dist / {radius}.x);\n        }}\n        if dist > 1e-4 {{\n            force += to / dist *{strength}.x * falloff;\n        }}\n    }}",
                    pos = p(0),
                    strength = p(1),
                    radius = p(2)
                );
                after += &tag;
                let _ = writeln!(
                    after,
                    "    if {kill}.x > 0.0 && distance((emitter.world_from_local * vec4({pos}.xyz, 1.0)).xyz, p.position) < {kill}.x {{\n        p.age = p.lifetime;\n    }}",
                    pos = p(0),
                    kill = p(3)
                );
            }
            Module::Vortex(_) => {
                force += &tag;
                let _ = writeln!(
                    force,
                    "    {{\n        let center = (emitter.world_from_local * vec4({c}.xyz, 1.0)).xyz;\n        let axis = safe_normalize((emitter.world_from_local * vec4({a}.xyz, 0.0)).xyz);\n        let r = p.position - center;\n        let radial = r - axis * dot(r, axis);\n        let dist = length(radial);\n        if dist > 1e-4 {{\n            let outward = radial / dist;\n            force += cross(axis, outward) * {s}.x - outward * {pull}.x;\n        }}\n    }}",
                    c = p(0),
                    a = p(1),
                    s = p(2),
                    pull = p(3)
                );
            }
            Module::VectorField(_) => {
                force += &tag;
                let (field, tight) = (format!("field_velocity_{index}"), format!("field_tightness_{index}"));
                let _ = writeln!(
                    force,
                    "    var {field} = vec3(0.0);\n    var {tight} = 0.0;\n    if emitter.field_max.w > 0.5 {{\n        let f = sample_field((emitter.local_from_world * vec4(p.position, 1.0)).xyz, {scale}.x, {tile}.x > 0.5);\n        if f.w > 0.5 {{\n            {field} = (emitter.world_from_local * vec4(f.xyz * {scale}.x, 0.0)).xyz * {strength}.x;\n            {tight} = saturate({tightness}.x);\n            force += {field} * (1.0 - {tight});\n        }}\n    }}",
                    strength = p(1),
                    tightness = p(2),
                    scale = p(3),
                    tile = p(4)
                );
                velocity += &tag;
                let _ = writeln!(velocity, "    p.velocity = mix(p.velocity, {field}, {tight});");
            }
            Module::Collision(_) => {
                after += &tag;
                let _ = writeln!(
                    after,
                    "    if {source}.x > 0.5 {{\n        collide_above(&p, {0}.x, {1}.x, {2}.x, {3}.x, {4}.x > 0.5);\n    }} else {{\n        collide(&p, {0}.x, {1}.x, {2}.x, {3}.x, {4}.x > 0.5);\n    }}",
                    p(0),
                    p(1),
                    p(2),
                    p(3),
                    p(4),
                    source = p(5)
                );
            }
            Module::CameraBox(_) => {
                spawn += &tag;
                let _ = writeln!(
                    spawn,
                    "    {{\n        let center = view.world_position + {off}.xyz;\n        let q = vec3(rand(&state), rand(&state), rand(&state)) - 0.5;\n        position = (emitter.local_from_world * vec4(center + q * max({size}.xyz, vec3(0.1)), 1.0)).xyz;\n        normal = vec3(0.0, 0.0, 1.0);\n    }}",
                    size = p(0),
                    off = p(1)
                );
                after += &tag;
                let _ = writeln!(
                    after,
                    "    if {wrap}.x > 0.5 {{\n        let center = view.world_position + {off}.xyz;\n        let size = max({size}.xyz, vec3(0.1));\n        let rel = p.position - center;\n        p.position = center + rel - size * round(rel / size);\n    }}",
                    size = p(0),
                    off = p(1),
                    wrap = p(2)
                );
            }
            Module::GroundSurface(_) => {
                spawn += &tag;
                let _ = writeln!(
                    spawn,
                    "    {{\n        let g = sample_ground({radius}.x, &state);\n        if g.w > 0.5 {{\n            position = (emitter.local_from_world * vec4(g.xyz + vec3(0.0, 0.0, {off}.x), 1.0)).xyz;\n            normal = vec3(0.0, 0.0, 1.0);\n        }} else {{\n            p.age = 3.0e38;\n        }}\n    }}",
                    radius = p(0),
                    off = p(1)
                );
            }
            Module::Wind(_) => {
                force += &tag;
                let _ = writeln!(
                    force,
                    "    {{\n        let air = emitter.wind.xyz * {strength}.x;\n        force += vec3((air - p.velocity).xy, 0.0) * {response}.x;\n    }}",
                    strength = p(0),
                    response = p(1)
                );
            }
            Module::ColorOverLife(_) => {
                color += &tag;
                let _ = writeln!(color, "    color *= gradient({}, {}, {}, {}.x, t) * vec4(vec3({}.x), 1.0);", p(0), p(1), p(2), p(3), p(4));
            }
            Module::SizeOverLife(_) => {
                size += &tag;
                let _ = writeln!(size, "    size = mix({0}.x, {1}.x, t) * max(1.0 + (fract(p.seed * 7919.0) * 2.0 - 1.0) * {2}.x, 0.0);", p(0), p(1), p(2));
            }
            Module::Sprite(s) => {
                let light = lighting(s.lighting, &p(8));
                let _ = writeln!(
                    entries,
                    "\n// {title} ({index})\n@vertex\nfn vertex_{r}(@builtin(instance_index) instance: u32, @builtin(vertex_index) vertex: u32) -> VertexOutput {{\n    return sprite_vertex(particles_read[particle_index(instance)], vertex, {stretch}.x, {cols}.x, {rows}.x, {fps}.x);\n}}\n\n@fragment\nfn fragment_{r}(in: VertexOutput) -> @location(0) vec4<f32> {{\n    let color = sprite_fragment(in, {texture}.x > 0.5, {cols}.x, {rows}.x, {soft}.x);\n{light}    return color;\n}}",
                    title = module.info().title,
                    r = renderer,
                    texture = p(0),
                    cols = p(1),
                    rows = p(2),
                    fps = p(3),
                    stretch = p(4),
                    soft = p(6),
                );
                renderer += 1;
            }
            Module::Ribbon(ribbon) => {
                let light = lighting(ribbon.lighting, &p(5));
                let _ = writeln!(
                    entries,
                    "\n// {title} ({index})\n@vertex\nfn vertex_{r}(@builtin(instance_index) instance: u32, @builtin(vertex_index) vertex: u32) -> VertexOutput {{\n    return ribbon_vertex(particle_index(instance), vertex, {width}.x);\n}}\n\n@fragment\nfn fragment_{r}(in: VertexOutput) -> @location(0) vec4<f32> {{\n    let color = ribbon_fragment(in, {texture}.x > 0.5, {soft}.x);\n{light}    return color;\n}}",
                    title = module.info().title,
                    r = renderer,
                    texture = p(0),
                    width = p(1),
                    soft = p(3),
                );
                renderer += 1;
            }
        }
    }

    let _ = write!(
        out,
        "
// ---------------------------------------------------------------------------
// Birth: the Spawn modules.

fn spawn_particle(index: u32) -> Particle {{
    var state = hash(index * 9781u + emitter.spawn.w * 6271u + 17u);
    var p: Particle;
    p.age = 0.0;
    p.lifetime = 1.0;
    p.rotation = 0.0;
    p.spin = 0.0;
    p.extra = 0.0;
    p.seed = rand(&state);
    // In the space of the effect.
    var position = vec3(0.0);
    var normal = vec3(0.0, 0.0, 1.0);
    // In the world.
    var velocity = vec3(0.0);
{spawn}    p.position = (emitter.world_from_local * vec4(position, 1.0)).xyz;
    p.velocity = velocity;
    return p;
}}

// ---------------------------------------------------------------------------
// Every frame: the Update modules.

@compute @workgroup_size(64, 1, 1)
fn simulate(@builtin(global_invocation_id) id: vec3<u32>) {{
    let capacity = emitter.spawn.z;
    let index = id.x;
    if index >= capacity {{
        return;
    }}
    // Born if it is in the part of the ring of this frame.
    let offset = (index + capacity - emitter.spawn.x % capacity) % capacity;
    if offset < emitter.spawn.y {{
        particles[index] = spawn_particle(index);
        return;
    }}
    var p = particles[index];
    if p.age >= p.lifetime {{
        return;
    }}
    let time = emitter.clock.x;
    let dt = emitter.clock.y;
    var force = vec3(0.0);
    var drag = 0.0;
{force}    p.velocity = (p.velocity + force * dt) * max(1.0 - drag * dt, 0.0);
{velocity}    p.position += p.velocity * dt;
    p.rotation += p.spin * dt;
    p.age += dt;
{after}    particles[index] = p;
}}

// ---------------------------------------------------------------------------
// Along the life: the Render modules.

fn particle_color(p: Particle, t: f32) -> vec4<f32> {{
    var color = vec4(1.0);
{color}    return color;
}}

fn particle_size(p: Particle, t: f32) -> f32 {{
    var size = 0.1;
{size}    return size;
}}
{entries}"
    );
    out
}

/// The code that lights a fragment of a renderer (nothing when unlit): the
/// colour is premultiplied, so the light multiplies it as it is. `wrap` is
/// the slot of its Light Wrap.
fn lighting(lighting: ParticleLighting, wrap: &str) -> String {
    match lighting {
        ParticleLighting::Unlit => String::new(),
        ParticleLighting::Lit => format!(
            "    if color.a > 1e-3 {{\n        return vec4(color.rgb * particle_light(in.world, safe_normalize(in.normal), saturate({wrap}.x)), color.a);\n    }}\n"
        ),
    }
}

/// What every stack shares: the particle, the bindings, randomness, noise,
/// shapes, collisions and the two ways of drawing.
const LIBRARY: &str = r#"
struct Particle {
    position: vec3<f32>,
    age: f32,
    velocity: vec3<f32>,
    lifetime: f32,
    rotation: f32,
    /// Radians per second.
    spin: f32,
    extra: f32,
    /// Random in [0, 1), fixed for the life of the particle.
    seed: f32,
}

/// `EmitterHeader` in `vfx/render.rs`, then the parameters of the modules.
struct Emitter {
    world_from_local: mat4x4<f32>,
    local_from_world: mat4x4<f32>,
    /// x time, y dt, z unused, w triangles of the mesh (Mesh Surface).
    clock: vec4<f32>,
    /// The box of the vector field in its own space; `field_max.w` is 1 when there is one.
    field_min: vec4<f32>,
    field_max: vec4<f32>,
    /// First cell to be born, how many, capacity, seed of the frame.
    spawn: vec4<u32>,
    /// The weather's wind of this moment (m/s, gust included); `w` is the gust factor.
    wind: vec4<f32>,
    modules: array<vec4<f32>, MODULE_SLOTS>,
}

const TAU: f32 = 6.2831853;

// `view` (group 0, binding 0) comes from outside: a uniform of its own, or
// Bevy's mesh view bindings for a lit stack.

/// Depth of the prepass (Bevy and Facet): soft particles and collisions. A
/// 1×1 texture at 0 (infinitely far) when the view has none.
@group(2) @binding(0) var scene_depth: texture_depth_2d;

/// The weather's precipitation map: the depth seen from where the rain comes
/// (`weather::depth_map`), an orthographic view around the camera.
struct PrecipitationMap {
    clip_from_world: mat4x4<f32>,
    world_from_clip: mat4x4<f32>,
    /// x 1 when there is a map, y depth range in metres, z side in metres, w texels per side.
    info: vec4<f32>,
}

/// Reverse-Z depth of the map (1 at the top, 0 nothing below).
@group(2) @binding(1) var precip_depth: texture_2d<f32>;
@group(2) @binding(2) var<uniform> precip: PrecipitationMap;

@group(1) @binding(0) var<uniform> emitter: Emitter;
@group(1) @binding(1) var<storage, read_write> particles: array<Particle>;
@group(1) @binding(2) var particle_texture: texture_2d<f32>;
@group(1) @binding(3) var particle_sampler: sampler;
/// The same buffer as the simulation, read only (vertex shaders cannot write).
@group(1) @binding(4) var<storage, read> particles_read: array<Particle>;
@group(1) @binding(6) var field_texture: texture_3d<f32>;
@group(1) @binding(7) var field_sampler: sampler;
/// Three `vec4` per triangle; `w` of the first is the share of the area up to it.
@group(1) @binding(8) var<storage, read> mesh_triangles: array<vec4<f32>>;
/// The particles back to front for this view (`vfx/sort.wesl`), when
/// `immediates.sorted` is 1.
@group(1) @binding(5) var<storage, read> order: array<u32>;

// ---------------------------------------------------------------------------
// Randomness.

fn hash(x: u32) -> u32 {
    var v = x * 747796405u + 2891336453u;
    let w = ((v >> ((v >> 28u) + 4u)) ^ v) * 277803737u;
    return (w >> 22u) ^ w;
}

/// A number in [0, 1) from the state, which moves on.
fn rand(state: ptr<function, u32>) -> f32 {
    *state = hash(*state);
    return f32(*state >> 8u) / 16777216.0;
}

fn safe_normalize(v: vec3<f32>) -> vec3<f32> {
    let len = length(v);
    return select(vec3(0.0, 0.0, 1.0), v / len, len > 1e-6);
}

fn rand_unit_vector(state: ptr<function, u32>) -> vec3<f32> {
    let z = rand(state) * 2.0 - 1.0;
    let a = rand(state) * TAU;
    let r = sqrt(max(1.0 - z * z, 0.0));
    return vec3(r * cos(a), r * sin(a), z);
}

/// Two directions perpendicular to `axis` and to each other.
fn basis(axis: vec3<f32>) -> mat2x3<f32> {
    let helper = select(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0), abs(axis.x) > 0.9);
    let t = normalize(cross(helper, axis));
    return mat2x3(t, cross(axis, t));
}

/// A random direction in the cone around `axis` with half-angle `angle`.
fn rand_cone(axis: vec3<f32>, angle: f32, state: ptr<function, u32>) -> vec3<f32> {
    let z = mix(cos(angle), 1.0, rand(state));
    let a = rand(state) * TAU;
    let r = sqrt(max(1.0 - z * z, 0.0));
    let b = basis(axis);
    return b[0] * r * cos(a) + b[1] * r * sin(a) + axis * z;
}

/// Smooth noise for turbulence (shifted sines).
fn turbulence(p: vec3<f32>, t: f32) -> vec3<f32> {
    return vec3(
        sin(p.y * 1.7 + t * 1.3) + sin(p.z * 2.3 - t * 0.7),
        sin(p.z * 1.9 + t * 1.1) + sin(p.x * 2.1 + t * 0.9),
        sin(p.x * 1.5 - t * 1.7) + sin(p.y * 2.7 + t * 0.5),
    ) * 0.5;
}

// ---------------------------------------------------------------------------
// Shapes.

struct ShapeSample {
    position: vec3<f32>,
    normal: vec3<f32>,
}

/// 0 point, 1 sphere, 2 dome, 3 disc, 4 box, 5 ring (`ShapeKind`).
fn sample_shape(kind: u32, radius: f32, box_size: vec3<f32>, axis: vec3<f32>, surface: bool, state: ptr<function, u32>) -> ShapeSample {
    var s: ShapeSample;
    s.position = vec3(0.0);
    s.normal = axis;
    switch kind {
        case 1u, 2u: {
            var n = rand_unit_vector(state);
            if kind == 2u && dot(n, axis) < 0.0 {
                n = -n;
            }
            s.position = n * select(radius * pow(rand(state), 1.0 / 3.0), radius, surface);
            s.normal = n;
        }
        case 3u, 5u: {
            let b = basis(axis);
            let a = rand(state) * TAU;
            let around = b[0] * cos(a) + b[1] * sin(a);
            let rim = surface || kind == 5u;
            s.position = around * select(radius * sqrt(rand(state)), radius, rim);
            s.normal = select(axis, around, kind == 5u);
        }
        case 4u: {
            var q = vec3(rand(state), rand(state), rand(state)) - 0.5;
            if surface {
                // A face, chosen by its area.
                let size = abs(box_size);
                let areas = vec3(size.y * size.z, size.x * size.z, size.x * size.y);
                let pick = rand(state) * max(areas.x + areas.y + areas.z, 1e-6);
                let side = select(-0.5, 0.5, rand(state) < 0.5);
                var n = vec3(0.0);
                if pick < areas.x {
                    q.x = side;
                    n.x = sign(side);
                } else if pick < areas.x + areas.y {
                    q.y = side;
                    n.y = sign(side);
                } else {
                    q.z = side;
                    n.z = sign(side);
                }
                s.normal = n;
            }
            s.position = q * box_size;
        }
        default: {}
    }
    return s;
}

/// A point on the mesh, uniform over its area.
fn sample_mesh(count: u32, state: ptr<function, u32>) -> ShapeSample {
    let x = rand(state);
    var low = 0u;
    var high = count - 1u;
    loop {
        if low >= high {
            break;
        }
        let middle = (low + high) / 2u;
        if mesh_triangles[middle * 3u].w < x {
            low = middle + 1u;
        } else {
            high = middle;
        }
    }
    let a = mesh_triangles[low * 3u].xyz;
    let b = mesh_triangles[low * 3u + 1u].xyz;
    let c = mesh_triangles[low * 3u + 2u].xyz;
    var u = rand(state);
    var v = rand(state);
    if u + v > 1.0 {
        u = 1.0 - u;
        v = 1.0 - v;
    }
    var s: ShapeSample;
    s.position = a + (b - a) * u + (c - a) * v;
    s.normal = safe_normalize(cross(b - a, c - a));
    return s;
}

/// The vector of the field at a point of the effect; `w` is 0 outside the box.
fn sample_field(local: vec3<f32>, scale: f32, tile: bool) -> vec4<f32> {
    let low = emitter.field_min.xyz;
    let size = max(emitter.field_max.xyz - low, vec3(1e-4));
    var uvw = (local / max(scale, 1e-3) - low) / size;
    let inside = all(uvw >= vec3(0.0)) && all(uvw <= vec3(1.0));
    if tile {
        uvw = fract(uvw);
    } else if !inside {
        return vec4(0.0);
    }
    return vec4(textureSampleLevel(field_texture, field_sampler, uvw, 0.0).xyz, 1.0);
}

// ---------------------------------------------------------------------------
// The depth of the scene.

/// Linear depth from the reverse-Z depth of Bevy's infinite perspective.
fn linear_depth(ndc_depth: f32) -> f32 {
    let near = view.clip_from_view[3][2];
    return near / max(ndc_depth, 1e-7);
}

fn depth_at(pixel: vec2<i32>) -> f32 {
    let size = vec2<i32>(textureDimensions(scene_depth)) - 1;
    return textureLoad(scene_depth, clamp(pixel, vec2(0), size), 0);
}

/// The point of the scene seen at a pixel.
fn world_at(pixel: vec2<i32>, depth: f32) -> vec3<f32> {
    let uv = (vec2<f32>(pixel) + 0.5 - view.viewport.xy) / view.viewport.zw;
    let world = view.world_from_clip * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    return world.xyz / world.w;
}

/// The normal of the scene at a pixel, from its neighbours (the flatter side).
fn depth_normal(pixel: vec2<i32>, center: vec3<f32>) -> vec3<f32> {
    let right = world_at(pixel + vec2(1, 0), depth_at(pixel + vec2(1, 0))) - center;
    let left = center - world_at(pixel - vec2(1, 0), depth_at(pixel - vec2(1, 0)));
    let down = world_at(pixel + vec2(0, 1), depth_at(pixel + vec2(0, 1))) - center;
    let up = center - world_at(pixel - vec2(0, 1), depth_at(pixel - vec2(0, 1)));
    let dx = select(right, left, dot(left, left) < dot(right, right));
    let dy = select(down, up, dot(up, up) < dot(down, down));
    var n = safe_normalize(cross(dy, dx));
    if dot(n, view.world_position - center) < 0.0 {
        n = -n;
    }
    return n;
}

/// Bounces a particle off the surface the camera sees in front of it.
fn collide(p: ptr<function, Particle>, bounce: f32, friction: f32, radius: f32, thickness: f32, kill: bool) {
    let clip = view.clip_from_world * vec4((*p).position, 1.0);
    if clip.w <= 0.0 {
        return;
    }
    let ndc = clip.xy / clip.w;
    if any(abs(ndc) >= vec2(1.0)) {
        return;
    }
    let pixel = vec2<i32>(view.viewport.xy + (ndc * vec2(0.5, -0.5) + 0.5) * view.viewport.zw);
    let depth = depth_at(pixel);
    if depth <= 0.0 {
        // The sky, or a view without depth.
        return;
    }
    let surface_depth = linear_depth(depth);
    let particle_depth = -(view.view_from_world * vec4((*p).position, 1.0)).z;
    if particle_depth < surface_depth - radius || particle_depth > surface_depth + thickness {
        return;
    }
    let surface = world_at(pixel, depth);
    let n = depth_normal(pixel, surface);
    let vn = dot((*p).velocity, n);
    if vn >= 0.0 && particle_depth < surface_depth {
        // In front of the surface and leaving it.
        return;
    }
    if kill {
        (*p).age = (*p).lifetime;
        return;
    }
    (*p).position = surface + n * radius;
    let tangent = (*p).velocity - n * vn;
    (*p).velocity = tangent * (1.0 - friction) - n * min(vn, 0.0) * bounce;
}

/// Where a point of the world falls in the precipitation map: uv and depth.
fn precip_uv(world: vec3<f32>) -> vec3<f32> {
    let clip = precip.clip_from_world * vec4(world, 1.0);
    let ndc = clip.xyz / clip.w;
    return vec3(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5, ndc.z);
}

fn precip_surface(uv: vec2<f32>) -> f32 {
    let size = vec2<i32>(textureDimensions(precip_depth));
    let texel = clamp(vec2<i32>(uv * vec2<f32>(size)), vec2(0), size - 1);
    return textureLoad(precip_depth, texel, 0).x;
}

fn precip_world(uv: vec2<f32>, depth: f32) -> vec3<f32> {
    let w = precip.world_from_clip * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    return w.xyz / w.w;
}

/// A point of the ground (or of a roof) around the camera, as the map sees it;
/// `w` is 0 when there is none.
fn sample_ground(radius: f32, state: ptr<function, u32>) -> vec4<f32> {
    if precip.info.x < 0.5 {
        return vec4(0.0);
    }
    let center = precip_uv(view.world_position).xy;
    let a = rand(state) * TAU;
    let r = sqrt(rand(state)) * radius / max(precip.info.z, 1e-3);
    let uv = center + vec2(cos(a), sin(a)) * r;
    if any(uv < vec2(0.0)) || any(uv > vec2(1.0)) {
        return vec4(0.0);
    }
    let depth = precip_surface(uv);
    if depth <= 0.0 {
        return vec4(0.0);
    }
    return vec4(precip_world(uv, depth), 1.0);
}

/// Bounces a particle off the ground and the roofs seen from above (or kills it):
/// rain stops under a roof, also behind the camera and behind walls.
fn collide_above(p: ptr<function, Particle>, bounce: f32, friction: f32, radius: f32, thickness: f32, kill: bool) {
    if precip.info.x < 0.5 {
        return;
    }
    let m = precip_uv((*p).position);
    if any(m.xy < vec2(0.0)) || any(m.xy > vec2(1.0)) {
        return;
    }
    let surface = precip_surface(m.xy);
    if surface <= 0.0 || m.z > surface {
        // Nothing below, or still above the first surface.
        return;
    }
    if kill {
        (*p).age = (*p).lifetime;
        return;
    }
    let below = (surface - m.z) * precip.info.y;
    if below > thickness {
        // Under cover: it was born or blown under a roof.
        (*p).age = (*p).lifetime;
        return;
    }
    // Back on the surface, along the direction the map looks.
    let up = safe_normalize(precip_world(m.xy, 1.0) - precip_world(m.xy, 0.0));
    (*p).position = precip_world(m.xy, surface) + up * radius;
    let vn = dot((*p).velocity, up);
    let tangent = (*p).velocity - up * vn;
    (*p).velocity = tangent * (1.0 - friction) - up * min(vn, 0.0) * bounce;
}

// ---------------------------------------------------------------------------
// Drawing.

struct Immediates {
    /// 1 when `scene_depth` is the depth of the prepass of the view.
    soft: u32,
    /// 1 when the particles are drawn in the order of `order` (back to front).
    sorted: u32,
    _pad0: u32,
    _pad1: u32,
    /// Light of the sky for lit particles (the ambient of Patina's views), linear.
    sky: vec4<f32>,
}

var<immediate> immediates: Immediates;

/// The particle drawn by an instance: in buffer order, or back to front.
fn particle_index(instance: u32) -> u32 {
    if immediates.sorted == 1u {
        return order[instance];
    }
    return instance;
}

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    /// Linear depth of the particle (meters from the camera).
    @location(2) view_depth: f32,
    @location(3) @interpolate(flat) frame: u32,
    /// Where the fragment is and which way it faces (lit renderers).
    @location(4) world: vec3<f32>,
    @location(5) normal: vec3<f32>,
}

fn alive(p: Particle) -> bool {
    return p.age < p.lifetime;
}

/// A vertex that draws nothing.
fn hidden() -> VertexOutput {
    var out: VertexOutput;
    out.position = vec4(bitcast<f32>(0x7fc00000u));
    return out;
}

/// Colour along the life: three colours, the middle one at `middle`.
fn gradient(start: vec4<f32>, middle: vec4<f32>, end: vec4<f32>, middle_time: f32, t: f32) -> vec4<f32> {
    let m = clamp(middle_time, 0.001, 0.999);
    if t < m {
        return mix(start, middle, t / m);
    }
    return mix(middle, end, (t - m) / (1.0 - m));
}

/// The x axis of the view is the right of the picture (1) or, in the views the
/// engine mirrors (`axes.rs`), its left (-1).
fn picture_side() -> f32 {
    return sign(view.clip_from_view[0][0]);
}

fn sprite_vertex(p: Particle, vertex: u32, stretch: f32, columns: f32, rows: f32, fps: f32) -> VertexOutput {
    if !alive(p) {
        return hidden();
    }
    var out: VertexOutput;
    let t = clamp(p.age / p.lifetime, 0.0, 1.0);
    // Two triangles: (0,1,2) (2,1,3) on the corners of the quad.
    let corners = array(vec2(-0.5, -0.5), vec2(0.5, -0.5), vec2(-0.5, 0.5), vec2(-0.5, 0.5), vec2(0.5, -0.5), vec2(0.5, 0.5));
    let corner = corners[vertex];
    let size = particle_size(p, t);

    let right = normalize(view.world_from_view[0].xyz) * picture_side();
    let up = normalize(view.world_from_view[1].xyz);
    var axis_x = right;
    var axis_y = up;
    var extent = vec2(size, size);
    let speed = length(p.velocity);
    var stretched = false;
    if stretch > 0.0 && speed > 1e-4 {
        // Along the velocity seen by the camera (sparks).
        let back = normalize(view.world_from_view[2].xyz);
        let along = p.velocity - back * dot(p.velocity, back);
        if length(along) > 1e-4 {
            axis_y = normalize(along);
            axis_x = normalize(cross(axis_y, back)) * picture_side();
            // Only the motion across the picture lengthens it: a spark that comes
            // towards the camera is a dot.
            extent.y = size * (1.0 + stretch * length(along));
            stretched = true;
        }
    }
    if !stretched {
        let c = cos(p.rotation);
        let s = sin(p.rotation);
        axis_x = right * c + up * s;
        axis_y = up * c - right * s;
    }
    let world = p.position + axis_x * corner.x * extent.x + axis_y * corner.y * extent.y;
    // Lit like the near half of a ball: facing the camera in the middle,
    // turning away towards the edges (so the sun lights one side).
    out.world = world;
    out.normal = safe_normalize(view.world_position - p.position) + (axis_x * corner.x + axis_y * corner.y) * 1.6;
    out.position = view.clip_from_world * vec4(world, 1.0);
    out.uv = vec2(corner.x + 0.5, 0.5 - corner.y);
    out.color = particle_color(p, t);
    if stretched {
        // A drop right in front of the camera would be a bar across the picture.
        out.color.a *= smoothstep(0.6, 2.0, distance(view.world_position, p.position));
    }
    out.view_depth = -(view.view_from_world * vec4(world, 1.0)).z;

    let frames = u32(max(columns, 1.0) * max(rows, 1.0));
    var frame = 0u;
    if frames > 1u {
        if fps > 0.0 {
            frame = u32(p.age * fps + p.seed * f32(frames)) % frames;
        } else {
            frame = min(u32(t * f32(frames)), frames - 1u);
        }
    }
    out.frame = frame;
    return out;
}

/// Fades against the scene and premultiplies (additive is One, One; alpha One, 1 − a).
fn finish(in: VertexOutput, color: vec4<f32>, soft: f32) -> vec4<f32> {
    var c = color;
    if immediates.soft == 1u && soft > 0.0 {
        let scene = linear_depth(textureLoad(scene_depth, vec2<i32>(in.position.xy), 0));
        c.a *= clamp((scene - in.view_depth) / soft, 0.0, 1.0);
    }
    return vec4(c.rgb * c.a, c.a);
}

fn sprite_fragment(in: VertexOutput, textured: bool, columns: f32, rows: f32, soft: f32) -> vec4<f32> {
    var color = in.color;
    if textured {
        let cols = max(columns, 1.0);
        let cell = vec2(f32(in.frame % u32(cols)), f32(in.frame / u32(cols)));
        let uv = (cell + in.uv) / vec2(cols, max(rows, 1.0));
        color *= textureSample(particle_texture, particle_sampler, uv);
    } else {
        // A soft disc.
        let d = length(in.uv - 0.5) * 2.0;
        color.a *= clamp(1.0 - d * d, 0.0, 1.0);
    }
    return finish(in, color, soft);
}

/// One piece of ribbon between particle `index` and the next one born, which
/// is the next cell of the ring.
fn ribbon_vertex(index: u32, vertex: u32, width: f32) -> VertexOutput {
    let capacity = arrayLength(&particles_read);
    let next = (index + 1u) % capacity;
    let a = particles_read[index];
    let b = particles_read[next];
    // The newest particle is followed by the oldest one: no piece there.
    if !alive(a) || !alive(b) || b.age > a.age {
        return hidden();
    }
    let ends = array(0u, 1u, 0u, 0u, 1u, 1u);
    let sides = array(-1.0, -1.0, 1.0, 1.0, -1.0, 1.0);
    let end = ends[vertex];
    let side = sides[vertex];
    var me = a;
    var tangent = b.position - a.position;
    if end == 0u {
        let before = particles_read[(index + capacity - 1u) % capacity];
        if alive(before) && before.age >= a.age {
            tangent = b.position - before.position;
        }
    } else {
        me = b;
        let after = particles_read[(next + 1u) % capacity];
        if alive(after) && after.age <= b.age {
            tangent = after.position - a.position;
        }
    }
    let t = clamp(me.age / me.lifetime, 0.0, 1.0);
    let size = particle_size(me, t) * width;
    let across = safe_normalize(cross(tangent, view.world_position - me.position)) * picture_side();
    let world = me.position + across * side * size * 0.5;
    var out: VertexOutput;
    out.world = world;
    out.normal = safe_normalize(view.world_position - me.position) + across * side * 0.8;
    out.position = view.clip_from_world * vec4(world, 1.0);
    out.uv = vec2(t, side * 0.5 + 0.5);
    out.color = particle_color(me, t);
    out.view_depth = -(view.view_from_world * vec4(world, 1.0)).z;
    out.frame = 0u;
    return out;
}

fn ribbon_fragment(in: VertexOutput, textured: bool, soft: f32) -> vec4<f32> {
    var color = in.color;
    if textured {
        color *= textureSample(particle_texture, particle_sampler, in.uv);
    } else {
        // Soft edges across the band.
        let d = in.uv.y * 2.0 - 1.0;
        color.a *= clamp(1.0 - d * d, 0.0, 1.0);
    }
    return finish(in, color, soft);
}
"#;

/// What a lit stack imports from Bevy: the view's lights and shadows.
const LIT_IMPORTS: &str = "import bevy_pbr::render::mesh_view_bindings::{view, lights, clustered_lights};
import bevy_pbr::render::mesh_view_types::{DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT, POINT_LIGHT_FLAGS_SPOT_LIGHT_Y_NEGATIVE};
import bevy_pbr::render::shadow_sampling::sample_shadow_map_hardware;
import bevy_pbr::render::shadows::{get_cascade_index, world_to_directional_light_local, vsm_is_virtual, vsm_point_shadow};
import bevy_pbr::render::clustered_forward as clustering;
import bevy_pbr::render::pbr_lighting::getDistanceAttenuation;
";

/// The light reaching a particle, per fragment: the directional lights with
/// their cascaded shadows, the point and spot lights of the cluster (no
/// shadows), the ambient of the view and the sky (at least a fifth of the
/// sun, for levels lit by an environment map). Diffuse with a wrap, so
/// smoke lit from one side is soft and not a hard ball.
pub const LIT_LIBRARY: &str = r#"
// ---------------------------------------------------------------------------
// Light (lit renderers only).

const PARTICLE_INV_PI: f32 = 0.31830988;

/// How much of a light coming from `l` reaches a side facing `n`.
fn wrapped(n: vec3<f32>, l: vec3<f32>, wrap: f32) -> f32 {
    return saturate((dot(n, l) + wrap) / (1.0 + wrap));
}

/// How much of the sun `index` reaches a point: 1 outside its cascades.
fn sun_visibility(index: u32, world: vec3<f32>, view_z: f32) -> f32 {
    let light = &lights.directional_lights[index];
    if ((*light).flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) == 0u {
        return 1.0;
    }
    // A sun with a virtual shadow map (`virtual_shadows`) has no cascades to look in.
    if vsm_is_virtual((*light).shadow_depth_bias) {
        return vsm_point_shadow(world);
    }
    let cascade = get_cascade_index(index, view_z);
    if cascade >= (*light).num_cascades {
        return 1.0;
    }
    let offset = (*light).shadow_depth_bias * (*light).direction_to_light.xyz;
    let local = world_to_directional_light_local(index, cascade, vec4(world + offset, 1.0));
    if local.w == 0.0 {
        return 1.0;
    }
    return sample_shadow_map_hardware(local.xy, local.z, i32((*light).depth_texture_base_index + cascade));
}

/// The light that reaches a point facing `normal`, exposed for the view: the
/// colour of the particle multiplies it, as the albedo of a surface.
fn particle_light(world: vec3<f32>, normal: vec3<f32>, wrap: f32) -> vec3<f32> {
    let view_z = (view.view_from_world * vec4(world, 1.0)).z;
    var total = lights.ambient_color.rgb + immediates.sky.rgb;
    // A level lit by an environment map (the weather's sky) has little or no
    // ambient light, and particles in the shade went black: there the sky is
    // taken as a fifth of the sun above the horizon, as the water does.
    var sky_floor = vec3(0.0);
    for (var i = 0u; i < lights.n_directional_lights; i++) {
        let light = &lights.directional_lights[i];
        sky_floor += (*light).color.rgb * (saturate((*light).direction_to_light.z) * 0.2 * PARTICLE_INV_PI);
        let amount = wrapped(normal, (*light).direction_to_light.xyz, wrap);
        if amount > 0.0 {
            total += (*light).color.rgb * (amount * sun_visibility(i, world, view_z) * PARTICLE_INV_PI);
        }
    }
    total += max(sky_floor - lights.ambient_color.rgb - immediates.sky.rgb, vec3(0.0));
    // Point and spot lights: those of the cluster the vertex falls in.
    let clip = view.clip_from_world * vec4(world, 1.0);
    if clip.w > 0.0 {
        let ndc = clamp(clip.xy / clip.w, vec2(-0.999), vec2(0.999));
        let frag = view.viewport.xy + (ndc * vec2(0.5, -0.5) + 0.5) * view.viewport.zw;
        let is_orthographic = view.clip_from_view[3].w == 1.0;
        let cluster = clustering::view_fragment_cluster_index(frag, view_z, is_orthographic);
        let ranges = clustering::unpack_clusterable_object_index_ranges(cluster);
        for (var i = ranges.first_point_light_index_offset; i < ranges.first_rect_light_index_offset; i += 1u) {
            let light = &clustered_lights.data[clustering::get_clusterable_object_id(i)];
            let to_light = (*light).position_radius.xyz - world;
            let distance_square = dot(to_light, to_light);
            var attenuation = getDistanceAttenuation(distance_square, (*light).color_inverse_square_range.w);
            if attenuation <= 0.0 {
                continue;
            }
            let l = to_light * inverseSqrt(max(distance_square, 1e-8));
            if i >= ranges.first_spot_light_index_offset {
                var spot_dir = vec3((*light).light_custom_data.x, 0.0, (*light).light_custom_data.y);
                spot_dir.y = sqrt(max(0.0, 1.0 - spot_dir.x * spot_dir.x - spot_dir.z * spot_dir.z));
                if ((*light).flags & POINT_LIGHT_FLAGS_SPOT_LIGHT_Y_NEGATIVE) != 0u {
                    spot_dir.y = -spot_dir.y;
                }
                let cone = saturate(dot(-spot_dir, l) * (*light).light_custom_data.z + (*light).light_custom_data.w);
                attenuation *= cone * cone;
            }
            total += (*light).color_inverse_square_range.rgb * (attenuation * wrapped(normal, l, wrap) * PARTICLE_INV_PI);
        }
    }
    return total * view.exposure;
}
"#;
