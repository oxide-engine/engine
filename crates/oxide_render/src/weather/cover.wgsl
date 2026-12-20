// How much sky there is above the camera (`weather/cover.rs`), from the precipitation
// map of this frame.

struct CoverParams {
    // The ears of the camera, in the world.
    position: vec3<f32>,
    // Around which to look, metres.
    radius: f32,
}

struct Cover {
    open: f32,
}

@group(0) @binding(0) var oxw_map_depth: texture_2d<f32>;
@group(0) @binding(1) var<uniform> oxw_map: OxwMap;
@group(0) @binding(2) var<uniform> params: CoverParams;
@group(0) @binding(3) var<storage, read_write> cover: Cover;

const SAMPLES: u32 = 48u;

@compute @workgroup_size(1)
fn measure_cover() {
    let size = vec2<i32>(textureDimensions(oxw_map_depth));
    // Something thinner than this above the head is not a roof.
    let bias = 0.5 / max(oxw_map.info.y, 1.0);
    var open = 0.0;
    for (var i = 0u; i < SAMPLES; i++) {
        // A sunflower: the same density all over the disc.
        let r = sqrt((f32(i) + 0.5) / f32(SAMPLES)) * params.radius;
        let a = f32(i) * 2.399963;
        let p = params.position + vec3<f32>(cos(a), sin(a), 0.0) * r;
        let clip = oxw_map.clip_from_world * vec4<f32>(p, 1.0);
        let ndc = clip.xyz / clip.w;
        let texel = vec2<i32>(vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * vec2<f32>(size));
        let above = textureLoad(oxw_map_depth, clamp(texel, vec2<i32>(0), size - 1), 0).x;
        open += select(1.0, 0.0, above > ndc.z + bias);
    }
    cover.open = open / f32(SAMPLES);
}
