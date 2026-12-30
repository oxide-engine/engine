// The sun through a thin leaf, shared by the pass that adds it (`foliage_sss.wesl`) and
// by the one that takes the sun away under the clouds (`cloud_shadows.wesl`): the two
// must agree, or leaves glow under a closed sky.

import bevy_pbr::render::mesh_view_bindings::lights;
import bevy_pbr::render::mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT;
import bevy_pbr::render::shadows;

@if(ATMOSPHERE)
import bevy_pbr::{
    atmosphere::functions::{calculate_visible_sun_ratio, clamp_to_surface},
    render::{mesh_view_bindings::atmosphere, pbr_lighting::sample_transmittance_lut},
};

const INV_PI: f32 = 0.31830988618;

/// The strength of the light through the leaf, from the flags of the G-buffer: 0 is off.
fn subsurface_of(flags: u32) -> f32 {
    return f32((flags >> 4u) & 0x0fu) / 15.0;
}

/// What the light takes from the leaf going through it: the pigment, a little more
/// saturated than by reflection.
fn leaf_tint(base_color: vec3<f32>, metallic: f32) -> vec3<f32> {
    let lum = dot(base_color, vec3<f32>(0.2126, 0.7152, 0.0722));
    return max(mix(vec3<f32>(lum), base_color, 1.1), vec3<f32>(0.0)) * (1.0 - metallic);
}

/// The light of the directional light `i` that comes out of the other side of a leaf,
/// with its shadows: a glow looking towards the sun, and a soft light on the back.
fn sun_through_leaf(i: u32, world: vec3<f32>, n: vec3<f32>, v: vec3<f32>, view_z: f32, receives_shadows: bool, frag: vec2<f32>) -> vec3<f32> {
    let light = &lights.directional_lights[i];
    let l = normalize((*light).direction_to_light);
    let towards = normalize(l + n * 0.35);
    let glow = pow(saturate(dot(v, -towards)), 4.0) * 0.8;
    let back = saturate((-dot(n, l) + 0.35) / 1.35) * 0.35;
    // The side of a leaf that faces the sun, looked at with the sun behind: nothing comes
    // through to it, and its shadow is not worth looking up.
    if glow + back < 0.002 {
        return vec3<f32>(0.0);
    }
    var shadow = 1.0;
    if receives_shadows && ((*light).flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u {
        // A little towards the light, so a thin leaf does not shade itself.
        let off = world + l * 0.08;
        let virtual_map = shadows::vsm_is_virtual((*light).shadow_depth_bias);
        if virtual_map {
            // With an even filter as wide as the texels, not as the sun: inside a leaf nobody
            // sees how soft the edge of a shadow is.
            shadow = shadows::vsm_sun_shadow(off, l, frag, 0.0);
        } else {
            shadow = shadows::fetch_directional_shadow(i, vec4<f32>(off, 1.0), l, view_z, frag);
        }
        // Beyond the shadow maps nobody knows whether a hill is in the way: without
        // this the far trees glow in the shade of the mountain.
        // (A sun with a virtual shadow map has shadows everywhere, and its cascades are
        // something else: `virtual_shadows`.)
        let cascades = (*light).num_cascades;
        if cascades > 0u && !virtual_map {
            let far = (*light).cascades[cascades - 1u].far_bound;
            shadow *= 1.0 - smoothstep(far * 0.7, far, -view_z);
        }
    }
    var color = (*light).color.rgb;
    // The colour the sun has down here, orange at sunset, as in Bevy's `directional_light`.
    @if(ATMOSPHERE) {
        let p = clamp_to_surface(atmosphere, (atmosphere.world_to_atmosphere * vec4<f32>(world, 1.0)).xyz);
        let r = length(p);
        let mu = dot(l, normalize(p));
        color *= sample_transmittance_lut(r, mu) * calculate_visible_sun_ratio(atmosphere, r, mu, (*light).sun_disk_angular_size);
    }
    return (glow + back) * shadow * color * INV_PI;
}
