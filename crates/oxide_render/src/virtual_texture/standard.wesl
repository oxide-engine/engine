// The fragment of a `StandardMaterial` with virtual textures (`standard.rs`): the one of Bevy,
// `pbr.wesl`, on a material without them, and then what they say.

import bevy_pbr::{
    render::{
        pbr_types,
        pbr_bindings,
        pbr_functions,
        pbr_functions::alpha_discard,
        pbr_fragment::pbr_input_from_standard_material,
        mesh_view_bindings::view,
    },
    decal::clustered::apply_decals,
};

@if(PREPASS_PIPELINE)
import bevy_pbr::{
    prepass::io::{VertexOutput, FragmentOutput},
    deferred::functions::deferred_output,
};
@else
import bevy_pbr::render::{
    forward_io::{VertexOutput, FragmentOutput},
    pbr_functions::{apply_pbr_lighting, main_pass_post_lighting_processing},
};

@if(VISIBILITY_RANGE_DITHER)
import bevy_pbr::render::pbr_functions::visibility_range_dither;

@if(BINDLESS)
import bevy_render::bindless::{bindless_samplers_filtering, bindless_textures_2d};
@if(BINDLESS)
import bevy_pbr::render::mesh_bindings::mesh;

import oxide_render::virtual_texture::virtual_texture::{
    VirtualPlace, vt_alike, vt_asking, vt_asks, vt_clamped, vt_packed, vt_place, vt_tiles, vt_view, vt_view_color,
};

// `GpuVirtualStandard` in `standard.rs`.
struct VirtualStandard {
    // The numbers of the textures (`vt_packed`): colour, metallic and roughness, normal,
    // emissive, occlusion. 0 for the ones that are not virtual.
    textures: vec2<u32>,
    // A bit for each one that takes the second UVs, and `TWO_COMPONENTS`.
    flags: u32,
    _pad: u32,
}

const TWO_COMPONENTS: u32 = 32u;

@if(BINDLESS) {
// Where the ones of a material are in the arrays of all: `INDEX_TABLE` in `standard.rs`.
struct VirtualStandardPlaces {
    material: u32,
    small: array<u32, 5>,
    small_sampler: u32,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(160) var<storage> virtual_places: array<VirtualStandardPlaces>;
@group(constants::MATERIAL_BIND_GROUP) @binding(161) var<storage> virtual_standards: array<VirtualStandard>;
}
@else {
@group(constants::MATERIAL_BIND_GROUP) @binding(160) var<uniform> virtual_standard_alone: VirtualStandard;
// The small levels.
@group(constants::MATERIAL_BIND_GROUP) @binding(161) var small_base_color: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(162) var small_metallic_roughness: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(163) var small_normal: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(164) var small_emissive: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(165) var small_occlusion: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(166) var small_sampler: sampler;
}

// The material of the pixel, and its place among the ones drawn with it.
var<private> virtual_standard: VirtualStandard;
var<private> slot: u32 = 0u;

fn small_texel(k: u32, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
@if(BINDLESS)
    return textureSampleGrad(
        bindless_textures_2d[virtual_places[slot].small[k]],
        bindless_samplers_filtering[virtual_places[slot].small_sampler],
        uv,
        dx,
        dy,
    );
@if(!BINDLESS) {
    if k == 0u {
        return textureSampleGrad(small_base_color, small_sampler, uv, dx, dy);
    }
    if k == 1u {
        return textureSampleGrad(small_metallic_roughness, small_sampler, uv, dx, dy);
    }
    if k == 2u {
        return textureSampleGrad(small_normal, small_sampler, uv, dx, dy);
    }
    if k == 3u {
        return textureSampleGrad(small_emissive, small_sampler, uv, dx, dy);
    }
    return textureSampleGrad(small_occlusion, small_sampler, uv, dx, dy);
}
}

// The two UVs of the pixel, and how much they change from a pixel to the next ones.
struct Uvs {
    a: vec2<f32>,
    b: vec2<f32>,
    a_dx: vec2<f32>,
    a_dy: vec2<f32>,
    b_dx: vec2<f32>,
    b_dy: vec2<f32>,
}

var<private> place: VirtualPlace;
// The texture and the UVs `place` is for: 0 for none.
var<private> placed: u32 = 0u;

fn texel(k: u32, uvs: Uvs) -> vec4<f32> {
    let index = vt_packed(virtual_standard.textures, k);
    let second = (virtual_standard.flags & (1u << k)) != 0u;
    let now = (index << 1u) | u32(second);
    if placed == 0u || (placed & 1u) != (now & 1u) || !vt_alike(placed >> 1u, index) {
        if second {
            place = vt_place(index, vt_clamped(index), uvs.b, uvs.b_dx, uvs.b_dy);
        } else {
            place = vt_place(index, vt_clamped(index), uvs.a, uvs.a_dx, uvs.a_dy);
        }
        placed = now;
    }
    let tiles = vt_tiles(index, place);
    if tiles.small <= 0.0 {
        return tiles.texel;
    }
    return tiles.texel + tiles.small * small_texel(k, place.free, place.dx, place.dy);
}

fn is_virtual(k: u32) -> bool {
    return vt_packed(virtual_standard.textures, k) != 0u;
}

fn uvs_of(in: VertexOutput) -> Uvs {
    var uvs: Uvs;
@if(BINDLESS)
    let transform = pbr_bindings::material_array[pbr_bindings::material_indices[slot].material].uv_transform;
@if(!BINDLESS)
    let transform = pbr_bindings::material.uv_transform;
    let sharper = exp2(view.mip_bias);
@if(VERTEX_UVS_A) {
    uvs.a = (transform * vec3<f32>(in.uv, 1.0)).xy;
    uvs.a_dx = dpdx(uvs.a) * sharper;
    uvs.a_dy = dpdy(uvs.a) * sharper;
}
@if(VERTEX_UVS_B) {
    uvs.b = (transform * vec3<f32>(in.uv_b, 1.0)).xy;
    uvs.b_dx = dpdx(uvs.b) * sharper;
    uvs.b_dy = dpdy(uvs.b) * sharper;
}
    return uvs;
}

fn shade(in: VertexOutput, is_front: bool) -> FragmentOutput {
@if(VISIBILITY_RANGE_DITHER)
    visibility_range_dither(in.position, in.visibility_range_dither);

@if(BINDLESS) {
    slot = mesh[in.instance_index].material_and_lightmap_bind_group_slot & 0xffffu;
    virtual_standard = virtual_standards[virtual_places[slot].material];
}
@if(!BINDLESS)
    virtual_standard = virtual_standard_alone;
    let uvs = uvs_of(in);
    vt_asking = vt_asks(vec2<u32>(in.position.xy));
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    if is_virtual(0u) {
        // From the start: with a mask the material keeps its small texture, for the shadows.
@if(BINDLESS)
        var color = pbr_bindings::material_array[pbr_bindings::material_indices[slot].material].base_color;
@if(!BINDLESS)
        var color = pbr_bindings::material.base_color;
@if(VERTEX_COLORS)
        color *= in.color;
        pbr_input.material.base_color = color * texel(0u, uvs);
    }
    pbr_input.material.base_color = alpha_discard(
        pbr_input.material.flags,
        pbr_input.material.alpha_cutoff,
        pbr_input.material.base_color,
    );
    if is_virtual(1u) {
        let look = texel(1u, uvs);
        pbr_input.material.metallic *= look.b;
        pbr_input.material.perceptual_roughness *= look.g;
    }
    if is_virtual(3u) {
        let light = pbr_input.material.emissive.rgb * texel(3u, uvs).rgb;
        pbr_input.material.emissive = vec4<f32>(light, pbr_input.material.emissive.a);
    }
    if is_virtual(4u) {
        pbr_input.diffuse_occlusion = pbr_input.diffuse_occlusion * texel(4u, uvs).r;
    }
@if(VERTEX_TANGENTS) {
    if is_virtual(2u) {
        var flags = pbr_input.material.flags;
        if (virtual_standard.flags & TWO_COMPONENTS) != 0u {
            flags |= pbr_types::STANDARD_MATERIAL_FLAGS_TWO_COMPONENT_NORMAL_MAP;
        }
        pbr_input.N = pbr_functions::apply_normal_mapping(
            flags,
            pbr_functions::calculate_tbn_mikktspace(pbr_input.world_normal, in.world_tangent),
            (flags & pbr_types::STANDARD_MATERIAL_FLAGS_DOUBLE_SIDED_BIT) != 0u,
            pbr_functions::winding_corrected_front_facing(pbr_input.flags, is_front),
            texel(2u, uvs).rgb,
        );
    }
}
    apply_decals(&pbr_input);

    if vt_view() != 0u {
        pbr_input.material.base_color = vec4<f32>(vt_view_color(pbr_input.material.base_color.rgb), pbr_input.material.base_color.a);
        pbr_input.material.flags |= pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT;
    }

@if(PREPASS_PIPELINE)
    let out = deferred_output(in, pbr_input);
@if(!PREPASS_PIPELINE)
    var out: FragmentOutput;
@if(!PREPASS_PIPELINE)
    if (pbr_input.material.flags & pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT) == 0u {
        out.color = apply_pbr_lighting(pbr_input);
    } else {
        out.color = pbr_input.material.base_color;
    }
@if(!PREPASS_PIPELINE)
    out.color = main_pass_post_lighting_processing(pbr_input, out.color);
    return out;
}

// It writes the tiles it would like: where no pixel is thrown away the depth test is told to
// stay before the shading, which would otherwise be done for what is hidden too.
@if(VIRTUAL_OPAQUE)
@fragment
@early_depth_test()
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    return shade(in, is_front);
}

@if(!VIRTUAL_OPAQUE)
@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    return shade(in, is_front);
}
