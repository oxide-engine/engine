// How many particles of an effect are alive (the preview of the editor).
// `Particle` mirrors the generated shaders (`effect_model::codegen`).

struct Particle {
    position: vec3<f32>,
    age: f32,
    velocity: vec3<f32>,
    lifetime: f32,
    rotation: f32,
    spin: f32,
    extra: f32,
    seed: f32,
}

@group(0) @binding(0) var<storage, read> particles: array<Particle>;
@group(0) @binding(1) var<storage, read_write> alive: atomic<u32>;

@compute @workgroup_size(64, 1, 1)
fn count_alive(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x < arrayLength(&particles) && particles[id.x].age < particles[id.x].lifetime {
        atomicAdd(&alive, 1u);
    }
}
