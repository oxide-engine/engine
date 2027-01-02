// Copy of the G-buffer of a capture camera into the surface cache atlas, for all the
// cards that are in its picture: one 8×8 tile of a card per workgroup
// (ch. 03 §6.3 and §6.6): albedo (its root, see `cached_albedo`), normal in the space
// of the card, pre-exposed emissive radiance, depth along the axis of the card.

struct CaptureParams {
    axis_x: vec4<f32>,
    axis_y: vec4<f32>,
    // x: from the emissive of the G-buffer to the cache. Bevy shows emissive
    // colours as they are (`emissive_exposure_weight` 0): they are in the units of
    // the screen, so they are divided by the exposure of the view to become
    // radiance, then multiplied by the pre-exposure of the cache.
    emissive: vec4<f32>,
};

struct CapturedCard {
    // Atlas rectangle: x, y, w, h.
    rect: vec4<u32>,
    // Where the card is in the picture: corner and size, 0 to 1.
    place: vec4<f32>,
    // From the depth of the view to that of the card (factor, addend), and how far
    // out of its box a surface can be.
    depth: vec4<f32>,
};

@group(0) @binding(0) var gbuffer: texture_2d<u32>;
@group(0) @binding(1) var depth_buffer: texture_depth_2d;
@group(0) @binding(2) var albedo_out: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(3) var normal_out: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(4) var emissive_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var depth_out: texture_storage_2d<r32float, write>;
@group(0) @binding(6) var<uniform> params: CaptureParams;
@group(0) @binding(7) var<storage, read> cards: array<CapturedCard>;
// Card in the high half, then row and column of the tile.
@group(0) @binding(8) var<storage, read> tiles: array<u32>;

fn octahedral_decode(v: vec2<f32>) -> vec3<f32> {
    let f = v * 2.0 - 1.0;
    var n = vec3(f.xy, 1.0 - abs(f.x) - abs(f.y));
    let t = saturate(-n.z);
    let w = select(vec2(t), vec2(-t), n.xy >= vec2(0.0));
    n = vec3(n.xy + w, n.z);
    return normalize(n);
}

fn rgb9e5_to_vec3(v: u32) -> vec3<f32> {
    let exponent = i32(extractBits(v, 27u, 5u)) - 15 - 9;
    let scale = exp2(f32(exponent));
    return vec3(f32(extractBits(v, 0u, 9u)), f32(extractBits(v, 9u, 9u)), f32(extractBits(v, 18u, 9u))) * scale;
}

// How much of the light from all around a fully rough metal sends back, before its colour:
// the GGX lobe of roughness 1 with height-correlated Smith shadowing, as Bevy lights with it.
// There D is 1/π and the visibility 0.5 / (n·l + n·v), so a surface seen at the cosine μ sends
// back E(μ) = ∫ x / (x + μ) dx = 1 − μ ln(1 + 1/μ), and on average over the hemisphere
// 2 ∫ E(μ) μ dμ = 4/3 (1 − ln 2). Light that bounces more than once between the grains is not
// counted: the cache errs on the dark side, and its bounces die out.
const ROUGH_METAL: f32 = 0.40913709;

// The albedo of a surface in the cache, the only one that a ray finds at a hit, whatever it
// is traced against. The cache has diffuse light alone, and a metal has none: it was black in
// every reflection (#190). It counts as if it were fully rough, so it gives its colour to what
// mirrors it. Without metal the second term is zero, to the bit.
fn cached_albedo(base_color: vec3<f32>, metallic: f32) -> vec3<f32> {
    return base_color * (1.0 - metallic) + base_color * (metallic * ROUGH_METAL);
}

@compute @workgroup_size(8, 8, 1)
fn capture(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let tile = tiles[group.x];
    let card = cards[tile >> 16u];
    let id = vec2(tile & 0xFFu, (tile >> 8u) & 0xFFu) * 8u + local.xy;
    if any(id >= card.rect.zw) {
        return;
    }
    // The texel of the card is read at the corresponding point of the picture
    // (sampling at the texel centre).
    let capture_size = vec2<f32>(textureDimensions(depth_buffer));
    let at = card.place.xy + (vec2<f32>(id) + 0.5) / vec2<f32>(card.rect.zw) * card.place.zw;
    let pixel = vec2<i32>(clamp(at * capture_size, vec2(0.0), capture_size - 1.0));
    let out = vec2<i32>(card.rect.xy + id);
    let ndc_depth = textureLoad(depth_buffer, pixel, 0);
    // Reverse-Z orthographic projection: 1 on the near side of the view, 0 at the back.
    // For the card, 0 is its face and 1 the back of its box: what is out of it belongs
    // to another card.
    let card_depth = (1.0 - ndc_depth) * card.depth.x + card.depth.y;
    if ndc_depth <= 0.0 || card_depth < -card.depth.z || card_depth > 1.0 + card.depth.z {
        // No geometry: depth 1.0 = invalid texel (R03-02).
        textureStore(albedo_out, out, vec4(0.0));
        textureStore(normal_out, out, vec4(0.5, 0.5, 0.0, 0.0));
        textureStore(emissive_out, out, vec4(0.0));
        textureStore(depth_out, out, vec4(1.0));
        return;
    }
    let g = textureLoad(gbuffer, pixel, 0);
    let color_roughness = unpack4x8unorm(g.x);
    let props = unpack4x8unorm(g.z);
    let base_color = pow(color_roughness.rgb, vec3(2.2));
    let albedo = cached_albedo(base_color, props.y);
    let normal_packed = g.w;
    let n = octahedral_decode(vec2(f32(normal_packed & 0xFFFu), f32((normal_packed >> 12u) & 0xFFFu)) / 4095.0);
    let card_normal = vec2(dot(n, params.axis_x.xyz), dot(n, params.axis_y.xyz));
    // Under the half-float limit of the atlas: a very bright emissive with a
    // very dark exposure would become infinite, and then NaN in the rays.
    let emissive = min(rgb9e5_to_vec3(g.y) * params.emissive.x, vec3(60000.0));
    textureStore(albedo_out, out, vec4(sqrt(albedo), 1.0));
    textureStore(normal_out, out, vec4(card_normal * 0.5 + 0.5, 0.0, 1.0));
    textureStore(emissive_out, out, vec4(emissive, 1.0));
    textureStore(depth_out, out, vec4(clamp(card_depth, 0.0, 0.99998)));
}
