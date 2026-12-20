// The surface pass of the weather (`weather/surface.rs`): wet, puddles, ripples,
// streaks, snow and dust written into the G-buffer before the lighting.
//
// What the weather does to a surface is in `functions.wgsl`, shared with the materials;
// `weather/shader.rs` puts it in place of the marker below.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_render::view::View;
import bevy_render::utils::{octahedral_encode, octahedral_decode};
import bevy_pbr::deferred::types::{
    unpack_24bit_normal, unpack_flags, pack_24bit_normal_and_flags, unpack_unorm4x8_, pack_unorm4x8_, DEFERRED_FLAGS_UNLIT_BIT,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var gbuffer: texture_2d<u32>;
@group(0) @binding(2) var depth_texture: texture_depth_2d;
@group(0) @binding(3) var<uniform> oxw_data: OxwData;
@group(0) @binding(4) var oxw_map_depth: texture_2d<f32>;
@group(0) @binding(5) var<uniform> oxw_map: OxwMap;

//<weather>

/// A material that looks after the weather itself (Weather: None or Custom).
const DEFERRED_FLAGS_WEATHER_HANDLED_BIT: u32 = 8u;

/// The G-buffer as it is, into the copy.
@fragment
fn copy(in: FullscreenVertexOutput) -> @location(0) vec4<u32> {
    return textureLoad(gbuffer, vec2<i32>(in.position.xy), 0);
}

@fragment
fn apply(in: FullscreenVertexOutput) -> @location(0) vec4<u32> {
    let pixel = vec2<i32>(in.position.xy);
    var g = textureLoad(gbuffer, pixel, 0);
    let depth = textureLoad(depth_texture, pixel, 0);
    if depth <= 0.0 {
        // The sky.
        discard;
    }
    let flags = unpack_flags(g.a);
    if (flags & (DEFERRED_FLAGS_UNLIT_BIT | DEFERRED_FLAGS_WEATHER_HANDLED_BIT)) != 0u {
        discard;
    }
    let ndc = vec2(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0);
    let world_h = view.world_from_clip * vec4(ndc, depth, 1.0);
    let world = world_h.xyz / world_h.w;

    let base_rough = unpack_unorm4x8_(g.r);
    var props = unpack_unorm4x8_(g.b);
    var s: OxwSurface;
    s.albedo = pow(base_rough.rgb, vec3(2.2));
    s.roughness = base_rough.a;
    s.metallic = props.g;
    s.normal = octahedral_decode(unpack_24bit_normal(g.a));

    let sky = oxw_active();
    let open = select(1.0, oxw_open_sky(world, s.normal), sky);
    s = oxw_rained(s, world, open, -1.0, -1.0, 1.0);
    // Snow and dust lie on what faces up, in the open.
    if sky {
        s = oxw_snowed(s, world, oxw_snow_amount(world, s.normal, oxw_data.surface.z * open));
        s = oxw_dusted(s, world, oxw_data.surface.w * open);
    }

    g.r = pack_unorm4x8_(vec4(pow(max(s.albedo, vec3(0.0)), vec3(1.0 / 2.2)), saturate(s.roughness)));
    props.g = saturate(s.metallic);
    g.b = pack_unorm4x8_(props);
    g.a = pack_24bit_normal_and_flags(octahedral_encode(normalize(s.normal)), flags);
    return g;
}
