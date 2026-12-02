// Luce indiretta di Patina nella nebbia volumetrica (cap. 09 §4.8): lungo il
// raggio del pixel, slice per slice del volume di froxel, la densità dei
// `FogVolume` di Bevy (scatola = Transform dell'entità) diffonde la radianza
// media del froxel (fase isotropa). Si somma all'immagine dopo la nebbia
// volumetrica di Bevy, che fa già assorbimento e luce diretta.

import bevy_render::view::View;
import package::patina::shaders::translucency_common::{
    VolumeParams, froxel_depth, froxel_slice, froxel_world_position,
};

struct FogVolumeGpu {
    local_from_world: mat4x4<f32>,
    // x: coefficiente di scattering (densità · scattering); y: estinzione.
    coefficients: vec4<f32>,
    // rgb: colore della nebbia (albedo dello scattering).
    color: vec4<f32>,
};

struct FogParams {
    // x: numero di volumi; y: 1 = solo il visualizer.
    info: vec4<u32>,
    volumes: array<FogVolumeGpu, 8>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> params: VolumeParams;
@group(0) @binding(2) var depth_buffer: texture_depth_2d;
@group(0) @binding(3) var volume_ambient: texture_3d<f32>;
@group(0) @binding(4) var volume_sampler: sampler;
@group(0) @binding(5) var<uniform> fog: FogParams;

struct FullscreenInput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

fn density_at(p: vec3<f32>) -> vec4<f32> {
    // rgb: scattering colorato; a: estinzione.
    var result = vec4(0.0);
    for (var i = 0u; i < min(fog.info.x, 8u); i++) {
        let v = fog.volumes[i];
        let local = (v.local_from_world * vec4(p, 1.0)).xyz;
        if all(abs(local) <= vec3(0.5)) {
            result += vec4(v.color.rgb * v.coefficients.x, v.coefficients.y);
        }
    }
    return result;
}

@fragment
fn fragment(in: FullscreenInput) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(in.position.xy);
    let raw_depth = textureLoad(depth_buffer, pixel, 0);
    let scene_depth = select(params.values.w, view.clip_from_view[3][2] / max(raw_depth, 1e-12), raw_depth > 0.0);
    let end = min(scene_depth, params.values.w);
    let slices = params.info.z;
    var transmittance = 1.0;
    var inscatter = vec3(0.0);
    for (var k = 0u; k < slices; k++) {
        let near = froxel_depth(params, f32(k));
        if near >= end {
            break;
        }
        let far = min(froxel_depth(params, f32(k) + 1.0), end);
        let dz = far - near;
        let mid = 0.5 * (near + far);
        // dz è lungo l'asse della vista: il tratto sul raggio è più lungo.
        let p = froxel_world_position(view, in.uv, mid);
        let ray_length = dz * length(p - view.world_position) / max(mid, 1e-4);
        let medium = density_at(p);
        if medium.a <= 0.0 {
            continue;
        }
        let uvw = vec3(in.uv, (f32(k) + 0.5) / f32(slices));
        let radiance = textureSampleLevel(volume_ambient, volume_sampler, uvw, 0.0).rgb;
        let step_transmittance = exp(-medium.a * ray_length);
        // Integrale esatto su un tratto omogeneo: (1 - T) / σt.
        inscatter += transmittance * medium.rgb * radiance * (1.0 - step_transmittance) / medium.a;
        transmittance *= step_transmittance;
    }
    return vec4(inscatter / params.values.x * view.exposure, 0.0);
}
