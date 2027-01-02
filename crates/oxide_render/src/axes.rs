//! The axes of the world on screen: X forward, Y right, Z up (`oxide_axes`,
//! docs/axes.md).
//!
//! Bevy's math is right-handed and the world is left-handed: the two meet in
//! the cameras. [`AxesPlugin`] mirrors the picture of every [`Camera3d`]: the
//! matrix that goes from the view to the screen gets its x flipped, right after
//! Bevy computes it. Everything that goes through that matrix follows by itself:
//! `world_to_viewport` and `viewport_to_world`, picking, motion vectors, the
//! light clusters, the passes that rebuild a position from the depth.
//!
//! A mirrored view sees the triangles wound the other way round.
//! `Camera::invert_culling` makes Bevy's materials cull the right side (Bevy
//! forgets it in the prepass and in the deferred pass: [`invert_prepass_culling`]);
//! a material with its own pipeline calls [`cull_mode_for`]. Some of Bevy's
//! shaders take a view that is not mirrored, or a world with Y up, for granted:
//! [`PATCHES`] corrects them when they load.
//!
//! **Cubemaps** (skyboxes, environment maps, reflection probes) are the usual
//! ones, authored with Y up and +Z in front: [`cube_direction`] says which texel
//! a direction of the world reads. The middle of the +Z face is in front (+X),
//! +X is on the right (+Y), +Y at the top (+Z). Whoever fills a cubemap goes back
//! with [`cube_direction_back`].
//!
//! A camera that renders for a computation and not for a person (the faces of a
//! cubemap, the cards of Patina) keeps Bevy's picture with [`Unmirrored`].

use bevy::asset::AssetEventSystems;
use bevy::camera::CameraUpdateSystems;
use bevy::mesh::{MeshVertexAttribute, VertexAttributeValues};
use bevy::pbr::{MeshPipelineKey, ViewKeyPrepassCache, check_prepass_views_need_specialization};
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use bevy::render::camera::{DirtySpecializations, camera_system};
use bevy::render::render_resource::Face;
use bevy::render::view::{ExtractedView, RetainedViewEntity};
use bevy::render::{Render, RenderApp, RenderSystems};
use bevy::shader::Source;

pub use oxide_axes::*;

/// A 3D camera that keeps Bevy's right-handed picture.
#[derive(Component, Clone, Copy, Default, Debug, Reflect)]
#[reflect(Component, Default)]
pub struct Unmirrored;

pub struct AxesPlugin;

impl Plugin for AxesPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<Unmirrored>()
            .add_systems(PostStartup, mirror_cameras.after(camera_system).in_set(CameraUpdateSystems))
            .add_systems(PostUpdate, (mirror_cameras.after(camera_system).in_set(CameraUpdateSystems), patch_shaders.after(AssetEventSystems)));
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app.init_resource::<InvertedPrepasses>().add_systems(
                Render,
                (restore_prepass_keys.before(check_prepass_views_need_specialization), invert_prepass_culling.after(check_prepass_views_need_specialization))
                    .in_set(RenderSystems::PrepareAssets)
                    .run_if(resource_exists::<ViewKeyPrepassCache>),
            );
        }
    }
}

/// The views whose prepass culls the other side.
#[derive(Resource, Default)]
struct InvertedPrepasses(HashSet<RetainedViewEntity>);

/// Before Bevy compares the keys of the prepasses with its own, without
/// `INVERT_CULLING`: a difference would specialize every mesh again, each frame.
fn restore_prepass_keys(mut keys: ResMut<ViewKeyPrepassCache>, inverted: Res<InvertedPrepasses>) {
    for view in &inverted.0 {
        if let Some(key) = keys.get_mut(view) {
            key.remove(MeshPipelineKey::INVERT_CULLING);
        }
    }
}

/// Bevy gives `INVERT_CULLING` to the main pass only: in the prepass, the
/// deferred one included, a mirrored view would keep the back of the meshes.
fn invert_prepass_culling(
    views: Query<&ExtractedView>,
    mut keys: ResMut<ViewKeyPrepassCache>,
    mut inverted: ResMut<InvertedPrepasses>,
    mut dirty: ResMut<DirtySpecializations>,
) {
    let mut now = HashSet::default();
    for view in &views {
        if view.invert_culling
            && let Some(key) = keys.get_mut(&view.retained_view_entity)
        {
            key.insert(MeshPipelineKey::INVERT_CULLING);
            now.insert(view.retained_view_entity);
        }
    }
    dirty.views.extend(now.symmetric_difference(&inverted.0).copied());
    inverted.0 = now;
}

/// Mirrors the projection of the cameras. `camera_system` writes a fresh matrix
/// only when something changes, so this looks at the sign before flipping it.
fn mirror_cameras(mut cameras: Query<(&mut Camera, Has<Unmirrored>), With<Camera3d>>) {
    for (mut camera, unmirrored) in &mut cameras {
        let mirrored = !unmirrored;
        let x = camera.computed.clip_from_view.x_axis.x;
        if x != 0.0 && (x < 0.0) != mirrored {
            let clip_from_view = mirror(camera.computed.clip_from_view);
            camera.computed.clip_from_view = clip_from_view;
        }
        if camera.invert_culling != mirrored {
            camera.invert_culling = mirrored;
        }
    }
}

/// The same projection with left and right exchanged.
pub fn mirror(clip_from_view: Mat4) -> Mat4 {
    Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0)) * clip_from_view
}

/// The side to cull in a pipeline of ours: the back for a normal view (a shadow
/// map), the front for a mirrored one.
pub fn cull_mode_for(key: MeshPipelineKey, side: Option<Face>) -> Option<Face> {
    if !key.contains(MeshPipelineKey::INVERT_CULLING) {
        return side;
    }
    side.map(|side| match side {
        Face::Front => Face::Back,
        Face::Back => Face::Front,
    })
}

/// The direction that samples a cubemap (right, up, forward) for a direction of
/// the world. The patched shaders of Bevy do the same with `.yzx`.
pub fn cube_direction(world: Vec3) -> Vec3 {
    world.yzx()
}

/// The direction of the world a texel of a cubemap shows.
pub fn cube_direction_back(cube: Vec3) -> Vec3 {
    cube.zxy()
}

/// A correction to a shader of Bevy: the file (the end of its path), what to
/// look for and what to write instead.
struct Patch {
    file: &'static str,
    edits: &'static [(&'static str, &'static str)],
}

/// The place of a point in the shadow map of a spot light, with how far in front of the light
/// it is never below a tenth of a millimetre.
const LEVEL_WITH_THE_SPOT: &str =
    "    let away = max(-projected_position.z, 1e-4);\n    let f_div_minus_z = 1.0 / ((*light).spot_light_tan_angle * away);\n";

/// Exact texts of Bevy 0.20.1 (the version is pinned): a text that is not there
/// any more is an error in the log, and the test below fails.
const PATCHES: &[Patch] = &[
    // Double-sided materials turn the normal of the side they see from behind:
    // in a mirrored view `front_facing` says the opposite.
    Patch {
        file: "bevy_pbr/render/pbr_functions.wesl",
        edits: &[
            ("return is_front == positive_determinant;", "let mirrored = view_bindings::view.clip_from_view[0][0] < 0.0;\n    return (is_front != mirrored) == positive_determinant;"),
            // Not about the mirror: the noise of the contact shadows changes at every frame only
            // for who puts the frames together, as that of the sun's (`shaders/sun_shadow.wesl`).
            // For the others it would flicker.
            ("i32(view_bindings::globals.frame_count % noise_layers),", "i32(select(0u, view_bindings::globals.frame_count % noise_layers, view_bindings::view.mip_bias < 0.0)),"),
            (
                "utils::interleaved_gradient_noise(frag_coord, view_bindings::globals.frame_count)",
                "utils::interleaved_gradient_noise(frag_coord, select(0u, view_bindings::globals.frame_count, view_bindings::view.mip_bias < 0.0))",
            ),
            // Not about the mirror: two directions of length one, give or take the rounding, have
            // a cosine a little above 1 on a surface seen straight on. The Fresnel term takes a power
            // of what is left to 1, and that of a negative number is not a number.
            ("let NdotV = max(dot(in.N, in.V), 0.0001);", "let NdotV = clamp(dot(in.N, in.V), 0.0001, 1.0);"),
            ("let clearcoat_NdotV = max(dot(clearcoat_N, in.V), 0.0001);", "let clearcoat_NdotV = clamp(dot(clearcoat_N, in.V), 0.0001, 1.0);"),
            // A surface turned away from a sun with a virtual shadow map (`virtual_shadows`) has
            // none of its light, and no shadow worth looking up.
            (
                "            shadow = shadows::fetch_directional_shadow(i, in.world_position, in.world_normal, view_z, in.frag_coord.xy);\n",
                "            let sun_from = view_bindings::lights.directional_lights[i].direction_to_light.xyz;\n            if shadows::vsm_is_virtual(view_bindings::lights.directional_lights[i].shadow_depth_bias) && max(dot(in.world_normal, sun_from), dot(in.N, sun_from)) <= 0.0 {\n                shadow = 0.0;\n            } else {\n                shadow = shadows::fetch_directional_shadow(i, in.world_position, in.world_normal, view_z, in.frag_coord.xy);\n            }\n",
            ),
        ],
    },
    // Not about the mirror: sharpening looks for the room left before black and white in the
    // four neighbours of a pixel and not in the pixel. One darker than all of them, a leaf in
    // front of the sky, went below zero and came out black, and white had no limit at all.
    // Temporal antialiasing leaves no pixel alone and hid it.
    Patch {
        file: "bevy_anti_alias/contrast_adaptive_sharpening/robust_contrast_adaptive_sharpening.wesl",
        edits: &[
            ("const peakC = vec2<f32>(10.0, -40.0);", "const peakC = vec2<f32>(1.0, -4.0);"),
            ("let mn4 = min(min(b, d), min(f, h));", "let mn4 = clamp(min(e.rgb, min(min(b, d), min(f, h))), vec3(0.0), vec3(0.999));"),
            ("let mx4 = max(max(b, d), max(f, h));", "let mx4 = clamp(max(e.rgb, max(max(b, d), max(f, h))), vec3(0.0001), vec3(1.0));"),
        ],
    },
    // Not about the mirror: a pixel that is not a number never leaves the frames put together,
    // and spreads to those around it. Ours has the same (`temporal_upscale.wesl`); this is Bevy's,
    // for the cameras that share their target.
    Patch {
        file: "bevy_anti_alias/taa/taa.wesl",
        edits: &[
            (
                "fn rcp(x: f32) -> f32 { return 1.0 / x; }\n",
                "fn storable(color: vec3<f32>) -> vec3<f32> {\n    let is_number = (bitcast<vec3<u32>>(color) & vec3(0x7FFFFFFFu)) <= vec3(0x7F800000u);\n    return select(vec3(0.0), clamp(color, vec3(0.0), vec3(65000.0)), is_number);\n}\nfn rcp(x: f32) -> f32 { return 1.0 / x; }\n",
            ),
            ("    var sample = textureSample(view_target, nearest_sampler, uv).rgb;\n", "    var sample = storable(textureSample(view_target, nearest_sampler, uv).rgb);\n"),
            ("    var current_color = original_color.rgb;\n", "    var current_color = storable(original_color.rgb);\n"),
        ],
    },
    // Not about the mirror: the shadows of the sun end at the last cascade with a cut that
    // slides over a landscape with the camera. They fade out over its last part instead.
    // And they are as soft as the size of the sun makes them (`sun_shadows`).
    // Bevy's volumetric fog looks in the cascades by itself: a sun with a virtual shadow map
    // (`virtual_shadows`) has none.
    Patch {
        file: "bevy_pbr/volumetric_fog/volumetric_fog.wesl",
        edits: &[
            (
                "import package::render::shadows::{get_cascade_index, world_to_directional_light_local};",
                "import package::render::shadows::{get_cascade_index, world_to_directional_light_local, vsm_is_virtual, vsm_point_shadow};",
            ),
            // (The bias of a virtual sun is a mark and not a distance, `VIRTUAL_BIAS`: this is where the
            // fog also asks the atmosphere for the colour of the sun.)
            (
                "        let depth_offset = (*light).shadow_depth_bias * L;\n",
                "        let virtual_sun = vsm_is_virtual((*light).shadow_depth_bias);\n        let depth_offset = select((*light).shadow_depth_bias, 0.0, virtual_sun) * L;\n",
            ),
            // The plane of a spot light, as on the surfaces (`shadows.wesl`, below).
            ("    let f_div_minus_z = 1.0 / ((*light).spot_light_tan_angle * -projected_position.z);\n", LEVEL_WITH_THE_SPOT),
            ("    let depth = 0.1 / -projected_position.z;\n", "    let depth = 0.1 / away;\n"),
            (
                "            var local_light_attenuation = f32(light_local.w != 0.0);\n",
                "            var local_light_attenuation = f32(light_local.w != 0.0);\n            if virtual_sun {\n                local_light_attenuation = 0.0;\n            }\n",
            ),
            (
                "            if (local_light_attenuation != 0.0) {\n                let light_attenuation = exp(",
                "            if virtual_sun {\n                local_light_attenuation = vsm_point_shadow(P_world);\n            }\n            if (local_light_attenuation != 0.0) {\n                let light_attenuation = exp(",
            ),
        ],
    },
    // And a sun may have a virtual shadow map in the place of the cascades (`virtual_shadows`). The
    // code that reads it goes in only when it is on (`virtual_shadows::read_pages`).
    Patch {
        file: "bevy_pbr/render/shadows.wesl",
        edits: &[
            ("    mesh_view_bindings as view_bindings,\n", "    mesh_view_bindings as view_bindings,\n    utils,\n"),
            ("        sample_shadow_map, sample_shadow_map_pcss,\n", "        sample_shadow_map, sample_shadow_map_pcss, sample_shadow_map_castano_thirteen,\n"),
            ("fn sample_directional_cascade(\n", concat!(include_str!("shaders/sun_shadow.wesl"), include_str!("virtual_shadows/none.wesl"), "fn sample_directional_cascade(\n")),
            // Not about the mirror: the shadow of a spot light divides by how far in front of the
            // light a point is, and a surface level with the light is at zero, as the underside of
            // a beam at the height of the lamps. No light gets there, but nothing times
            // a shadow that is not a number is not a number.
            ("    let f_div_minus_z = 1.0 / ((*light).spot_light_tan_angle * -projected_position.z);\n", LEVEL_WITH_THE_SPOT),
            ("    let depth = near_z / -projected_position.z;\n", "    let depth = near_z / away;\n"),
            // A sun with a virtual shadow map (`virtual_shadows`) has no cascades to look in.
            (
                "    let light = &view_bindings::lights.directional_lights[light_id];\n    let cascade_index = get_cascade_index(light_id, view_z);\n",
                "    let light = &view_bindings::lights.directional_lights[light_id];\n    if vsm_is_virtual((*light).shadow_depth_bias) {\n        return vsm_sun_shadow(frag_position.xyz, surface_normal, frag_coord_xy, (*light).soft_shadow_size);\n    }\n    let cascade_index = get_cascade_index(light_id, view_z);\n",
            ),
            (
                "        return sample_shadow_map_pcss(\n            light_local.xy,\n            light_local.z,\n            array_index,\n            frag_coord_xy,\n            texel_size,\n            (*light).soft_shadow_size,\n        );",
                "        let towards = (*cascade).clip_from_world;\n        let metres = 1.0 / length(vec3(towards[0].z, towards[1].z, towards[2].z));\n        return sample_shadow_map_sun(light_local.xyz, array_index, metres, texel_size, (*light).soft_shadow_size, frag_coord_xy);",
            ),
            (
            "    return shadow;\n}\n\nfn cascade_debug_visualization(",
            "    let end = (*light).cascades[(*light).num_cascades - 1u].far_bound;\n    let fade = saturate((-view_z / end - 0.8) / 0.2);\n    return mix(shadow, 1.0, fade * fade * (3.0 - 2.0 * fade));\n}\n\nfn cascade_debug_visualization(",
            ),
        ],
    },
    // Not about the mirror: what hides the ambient light from a surface (the occlusion of its
    // material, the inside of a crown) hides the sky it mirrors too, as the occlusion on the
    // screen does. Without it leaves in the shade were grey and blue.
    Patch {
        file: "bevy_pbr/deferred/deferred_lighting.wesl",
        edits: &[
            ("@if(SCREEN_SPACE_AMBIENT_OCCLUSION) {\n        let ssao_tex_pos", "    let own_occlusion = pbr_input.diffuse_occlusion.r;\n@if(SCREEN_SPACE_AMBIENT_OCCLUSION) {\n        let ssao_tex_pos"),
            (
                "        output_color = pbr_functions::apply_pbr_lighting(pbr_input);",
                "        let own_facing = max(dot(pbr_input.N, pbr_input.V), 0.0001);\n        let own_roughness = pbr_input.material.perceptual_roughness * pbr_input.material.perceptual_roughness;\n        pbr_input.specular_occlusion = min(pbr_input.specular_occlusion, saturate(pow(own_facing + own_occlusion, exp2(-16.0 * own_roughness - 1.0)) - 1.0 + own_occlusion));\n        output_color = pbr_functions::apply_pbr_lighting(pbr_input);",
            ),
        ],
    },
    // Ambient occlusion walks on the screen along directions of the view.
    Patch {
        file: "bevy_pbr/ssao/ssao.wesl",
        edits: &[
            ("safe_radius * view.clip_from_view[0][0])", "safe_radius * abs(view.clip_from_view[0][0]))"),
            ("vec2<f32>(omega.x, -omega.y) * sample_scale", "vec2<f32>(omega.x * sign(view.clip_from_view[0][0]), -omega.y) * sample_scale"),
        ],
    },
    // Cubemaps: Bevy reads them with `(x, y, -z)`, here the world has X forward,
    // Y right and Z up ([`cube_direction`]). Whoever writes one for them (the sky
    // of the atmosphere) goes the other way.
    Patch { file: "bevy_core_pipeline/skybox/skybox.wesl", edits: &[("ray_direction * vec3(1.0, 1.0, -1.0)", "ray_direction.yzx")] },
    Patch {
        file: "bevy_pbr/light_probe/environment_map.wesl",
        edits: &[
            ("    sample_dir.z = -sample_dir.z;\n    return sample_dir;", "    return sample_dir.yzx;"),
            ("irradiance_sample_dir.z = -irradiance_sample_dir.z;", "irradiance_sample_dir = irradiance_sample_dir.yzx;"),
            ("radiance_sample_dir.z = -radiance_sample_dir.z;", "radiance_sample_dir = radiance_sample_dir.yzx;"),
        ],
    },
    Patch { file: "bevy_pbr/atmosphere/environment.wesl", edits: &[("ray_dir_ws.z = -ray_dir_ws.z;", "ray_dir_ws = ray_dir_ws.zxy;")] },
    // The axes of the sky around a camera. Bevy takes its horizontal ones from
    // the world's Z, with a fallback only exactly at the pole of the planet: a few
    // metres from there (always, with Z up) what is left of Z is rounding noise,
    // and the sky tilts. Here they come from Y; up (the second column) is right.
    Patch {
        file: "bevy_pbr/atmosphere/functions.wesl",
        edits: &[
            (
                "/// Converts a direction in world space to atmosphere space\n",
                "fn sky_axes() -> mat3x3<f32> {\n    let up = atmosphere_transforms.world_from_atmosphere[1].xyz;\n    let back = vec3(0.0, -1.0, 0.0) + up * up.y;\n    return mat3x3(cross(up, back), up, back);\n}\n\n/// Converts a direction in world space to atmosphere space\n",
            ),
            ("let dir_as = atmosphere_transforms.atmosphere_from_world * vec4(dir_ws, 0.0);\n    return dir_as.xyz;", "return dir_ws * sky_axes();"),
            ("let dir_ws = atmosphere_transforms.world_from_atmosphere * vec4(dir_as, 0.0);\n    return dir_ws.xyz;", "return sky_axes() * dir_as;"),
        ],
    },
    // Decals ([`crate::decals`]): the top of the picture is the local +X, its
    // right the local +Y. Bevy's parallax of the forward ones divides the
    // tangents by a scale that is only right without a rotation.
    Patch { file: "bevy_pbr/decal/clustered.wesl", edits: &[("decal_space_vector.xy * vec2(1.0, -1.0)", "vec2(decal_space_vector.y, -decal_space_vector.x)")] },
    Patch {
        file: "bevy_pbr/decal/forward.wesl",
        edits: &[
            (
                "let scale = (world_from_local * vec4(1.0, 1.0, 1.0, 0.0)).xyz;",
                "let picture_size = vec2(length(world_from_local[1].xyz), length(world_from_local[0].xyz));",
            ),
            ("let scaled_tangent = vec4(in.world_tangent.xyz / scale, in.world_tangent.w);", ""),
            ("calculate_tbn_mikktspace(in.world_normal, scaled_tangent)", "calculate_tbn_mikktspace(in.world_normal, in.world_tangent)"),
            ("let T = TBN[0];", "let T = TBN[0] / picture_size.x;"),
            ("let B = TBN[1];", "let B = TBN[1] / picture_size.y;"),
        ],
    },
    // The picture a directional light projects (`DirectionalLightTexture`): the local +X of a
    // light is its left. (For those of spot lights, `spot_light_picture` in our copy of Bevy's.)
    Patch {
        file: "bevy_pbr/render/pbr_lighting.wesl",
        edits: &[
            // Not about the mirror: a floor under what the terms of the light divide by. Each is
            // far below the smallest value it has where there is light. Between a light and a
            // viewer exactly opposite there is no direction; a reflection that passes exactly
            // through a lamp has nothing to move; and seen and lit from the plane of the
            // surface both sides of the visibility are zero.
            ("var H: vec3<f32> = normalize(L + V);", "let between = L + V;\n    var H: vec3<f32> = between * inverseSqrt(max(dot(between, between), 1e-12));"),
            ("inverseSqrt(dot(centerToRay, centerToRay))", "inverseSqrt(max(dot(centerToRay, centerToRay), 1e-12))"),
            ("let v = 0.5 / (lambdaV + lambdaL);", "let v = 0.5 / max(lambdaV + lambdaL, 1e-7);"),
            ("let v = 0.5 / (GGX_V + GGX_L);", "let v = 0.5 / max(GGX_V + GGX_L, 1e-7);"),
            ("local_position.xy * vec2(-0.5, 0.5) + 0.5", "local_position.xy * vec2(-0.5, -0.5) + 0.5"),
        ],
    },
    // Screen-space transmission: Bevy's `render_sky` is not ordered before
    // `main_transmissive_pass_3d`, so sky pixels (`depth == 0.0`) can still hold
    // black `clear_color` when copied into `view_transmission_texture`. Fall back
    // to the transmitted environment map (the atmosphere sky) on unrendered sky pixels.
    // Each replacement stays ONE statement: the `@if(DEPTH_PREPASS)` above it
    // covers only the next one, and what follows would stay without a depth prepass.
    Patch {
        file: "bevy_pbr/transmission.wesl",
        edits: &[
            (
                "fn ior_corrected_roughness(",
                "fn not_behind_the_glass(depth: f32, glass: f32, color: vec4<f32>) -> bool {\n    return depth > glass || (depth == 0.0 && max(color.r, max(color.g, color.b)) < 1e-4);\n}\n\nfn ior_corrected_roughness(",
            ),
            (
                "if prepass_utils::prepass_depth(vec4<f32>(offset_position * view_bindings::view.viewport.zw, 0.0, 0.0), 0u) > frag_coord.z {",
                "if not_behind_the_glass(prepass_utils::prepass_depth(vec4<f32>(offset_position * view_bindings::view.viewport.zw, 0.0, 0.0), 0u), frag_coord.z, background_color) {",
            ),
            (
                "if prepass_utils::prepass_depth(vec4<f32>(modified_offset_position * view_bindings::view.viewport.zw, 0.0, 0.0), 0u) > frag_coord.z {",
                "if not_behind_the_glass(prepass_utils::prepass_depth(vec4<f32>(modified_offset_position * view_bindings::view.viewport.zw, 0.0, 0.0), 0u), frag_coord.z, sample) {",
            ),
        ],
    },
];

/// Applies the edits of a patch, or says which text is missing.
///
/// The texts to look for end their lines with a line feed. The shaders of the crates we
/// keep a copy of (`third_party/bevy_pbr`) come from a checkout, and Git for Windows gives
/// them carriage returns too: four corrections stopped applying, and with them the soft
/// shadows of the sun and the axes of the sky. The source is read without them.
fn apply(patch: &Patch, source: &str) -> Result<String, &'static str> {
    let mut text = source.replace("\r\n", "\n");
    for &(find, replace) in patch.edits {
        if text.matches(find).count() != 1 {
            return Err(find);
        }
        text = text.replacen(find, replace, 1);
    }
    Ok(text)
}

/// A shader of Bevy as the renderer sees it.
#[cfg(test)]
pub(crate) fn corrected(path: &str, source: &str) -> String {
    match PATCHES.iter().find(|patch| path.ends_with(patch.file)) {
        Some(patch) => apply(patch, source).unwrap_or_else(|missing| panic!("{path}: {missing:?}")),
        None => source.replace("\r\n", "\n"),
    }
}

/// Corrects Bevy's shaders in the frame they load, before the renderer sees them.
pub(crate) fn patch_shaders(
    mut events: MessageReader<AssetEvent<Shader>>,
    mut shaders: ResMut<Assets<Shader>>,
    mut done: Local<Vec<AssetId<Shader>>>,
    mut pages: Option<ResMut<crate::virtual_shadows::ShadersReadPages>>,
) {
    for event in events.read() {
        let AssetEvent::Added { id } = event else { continue };
        let Some(shader) = shaders.get(*id) else { continue };
        let Some(patch) = PATCHES.iter().find(|patch| shader.path.ends_with(patch.file)) else { continue };
        if done.contains(id) {
            continue;
        }
        let (Source::Wesl(source) | Source::Wgsl(source)) = &shader.source else { continue };
        match apply(patch, source) {
            Ok(text) => {
                done.push(*id);
                if text.contains(crate::virtual_shadows::NOT_IN_SHADERS)
                    && let Some(pages) = &mut pages
                {
                    pages.shader = Some(*id);
                }
                if let Some(mut shader) = shaders.get_mut(*id) {
                    shader.source = Source::Wesl(text.into());
                }
            }
            Err(missing) => error!("{}: the correction does not apply, {missing:?} not found", patch.file),
        }
    }
}

/// Meshes authored with Y up, as the ones Bevy generates.
pub trait MeshFromYUp {
    /// The same mesh in the engine's axes: the +Y of the source is up, its +Z
    /// the front. Sizes change places with it: [`y_up::size_back`] gives the
    /// size to ask Bevy for.
    fn from_y_up(self) -> Mesh;
}

impl MeshFromYUp for Mesh {
    fn from_y_up(mut self) -> Mesh {
        let vectors = |mesh: &mut Mesh, attribute: MeshVertexAttribute| {
            if let Some(VertexAttributeValues::Float32x3(values)) = mesh.attribute_mut(attribute) {
                for value in values {
                    *value = y_up::point(Vec3::from_array(*value)).to_array();
                }
            }
        };
        vectors(&mut self, Mesh::ATTRIBUTE_POSITION);
        vectors(&mut self, Mesh::ATTRIBUTE_NORMAL);
        if let Some(VertexAttributeValues::Float32x4(values)) = self.attribute_mut(Mesh::ATTRIBUTE_TANGENT) {
            for value in values {
                let [x, y, z, w] = *value;
                *value = y_up::point(Vec3::new(x, y, z)).extend(-w).to_array();
            }
        }
        if let Err(error) = self.invert_winding() {
            warn!("mesh with Y up: {error}");
        }
        self
    }
}

impl<T: Into<Mesh>> MeshFromYUpShape for T {}

/// The same, straight from a shape: `Cylinder::new(0.5, 2.0).z_up()`.
pub trait MeshFromYUpShape: Into<Mesh> {
    fn z_up(self) -> Mesh {
        self.into().from_y_up()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use bevy::camera::{CameraProjection, PerspectiveProjection};

    fn app() -> App {
        let mut app = App::new();
        app.add_systems(Update, mirror_cameras);
        app
    }

    fn camera(at: Transform) -> (Camera, GlobalTransform) {
        let projection = PerspectiveProjection { aspect_ratio: 1.0, ..default() };
        let mut camera = Camera::default();
        camera.computed.clip_from_view = projection.get_clip_from_view();
        (camera, at.into())
    }

    /// Where a point ends up on the screen, from -1 to 1 (x right, y up).
    fn on_screen(camera: &Camera, at: &GlobalTransform, point: Vec3) -> Vec3 {
        camera.world_to_ndc(at, point).unwrap()
    }

    #[test]
    fn the_systems_have_no_conflicts() {
        IntoSystem::into_system(mirror_cameras).initialize(&mut World::new());
        IntoSystem::into_system(patch_shaders).initialize(&mut World::new());
        IntoSystem::into_system(restore_prepass_keys).initialize(&mut World::new());
        IntoSystem::into_system(invert_prepass_culling).initialize(&mut World::new());
    }

    /// The key of the prepass of a mirrored view inverts the culling, the one of
    /// another view does not, and the meshes are specialized again only once.
    #[test]
    fn the_prepass_of_a_mirrored_view_inverts_the_culling() {
        let mut app = App::new();
        app.init_resource::<ViewKeyPrepassCache>()
            .init_resource::<InvertedPrepasses>()
            .init_resource::<DirtySpecializations>()
            .add_systems(Update, (restore_prepass_keys, check_prepass_views_need_specialization, invert_prepass_culling).chain());
        let views = [true, false].map(|invert_culling| {
            let entity = app.world_mut().spawn_empty().id();
            let retained_view_entity = RetainedViewEntity::new(entity.into(), None, 0);
            app.world_mut().entity_mut(entity).insert((
                Msaa::Off,
                ExtractedView {
                    retained_view_entity,
                    clip_from_view: Mat4::IDENTITY,
                    world_from_view: GlobalTransform::IDENTITY,
                    clip_from_world: None,
                    target_format: bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
                    viewport: UVec4::ZERO,
                    color_grading: default(),
                    invert_culling,
                },
            ));
            retained_view_entity
        });
        for frame in 0..3 {
            app.world_mut().resource_mut::<DirtySpecializations>().views.clear();
            app.update();
            let inverted = views.map(|view| app.world().resource::<ViewKeyPrepassCache>()[&view].contains(MeshPipelineKey::INVERT_CULLING));
            assert_eq!(inverted, [true, false]);
            assert_eq!(app.world().resource::<DirtySpecializations>().views.is_empty(), frame > 0);
        }
    }

    #[test]
    fn y_is_on_the_right_of_the_screen_and_z_at_the_top() {
        let mut app = app();
        let entity = app.world_mut().spawn((Camera3d::default(), camera(Transform::from_rotation(LOOK_FORWARD)))).id();
        // Twice: the flip must not undo itself.
        app.update();
        app.update();
        let (camera, at) = app.world_mut().query::<(&Camera, &GlobalTransform)>().get(app.world(), entity).unwrap();
        assert!(camera.invert_culling);
        assert!(on_screen(camera, at, FORWARD * 10.0 + RIGHT).x > 0.01);
        assert!(on_screen(camera, at, FORWARD * 10.0 + UP).y > 0.01);
        // And back: the ray of a point on the right goes right.
        let far = camera.ndc_to_world(at, Vec3::new(0.5, 0.0, 0.5)).unwrap();
        assert!(far.y > 0.0 && far.x > 0.0, "{far}");
    }

    #[test]
    fn a_camera_can_keep_bevys_picture() {
        let mut app = app();
        let entity = app.world_mut().spawn((Camera3d::default(), camera(Transform::IDENTITY))).id();
        app.update();
        app.world_mut().entity_mut(entity).insert(Unmirrored);
        app.update();
        let camera = app.world().get::<Camera>(entity).unwrap();
        assert!(!camera.invert_culling && camera.computed.clip_from_view.x_axis.x > 0.0);
    }

    /// A cubemap is upright and reads from left to right, with its front ahead.
    #[test]
    fn cubemaps_look_forward() {
        assert_eq!(cube_direction(FORWARD), Vec3::Z);
        assert_eq!(cube_direction(RIGHT), Vec3::X);
        assert_eq!(cube_direction(UP), Vec3::Y);
        let v = Vec3::new(1.0, 2.0, 3.0);
        assert_eq!(cube_direction_back(cube_direction(v)), v);
        assert_eq!(cube_direction_back(Vec3::NEG_X), LEFT);
    }

    /// The faces of the generated meshes look outwards and the cylinder stands.
    #[test]
    fn generated_meshes_are_converted() {
        let size = Vec3::new(1.0, 2.0, 4.0);
        for (mesh, half) in [(Cuboid::from_size(y_up::size_back(size)).z_up(), size / 2.0), (Cylinder::new(0.5, 4.0).z_up(), Vec3::new(0.5, 0.5, 2.0))] {
            let Some(VertexAttributeValues::Float32x3(positions)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else { panic!() };
            let Some(VertexAttributeValues::Float32x3(normals)) = mesh.attribute(Mesh::ATTRIBUTE_NORMAL) else { panic!() };
            let top = positions.iter().fold(Vec3::ZERO, |top, p| top.max(Vec3::from_array(*p)));
            assert!(top.abs_diff_eq(half, 0.02), "{top} {half}");
            let indices: Vec<usize> = mesh.indices().unwrap().iter().collect();
            for t in indices.chunks_exact(3) {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from_array(positions[i]));
                let face = (b - a).cross(c - a);
                assert!(face.dot(Vec3::from_array(normals[t[0]])) >= 0.0);
            }
        }
    }

    pub(crate) fn bevy_sources() -> std::path::PathBuf {
        let home = std::env::var("CARGO_HOME").map(std::path::PathBuf::from).unwrap_or_else(|_| std::path::PathBuf::from(std::env::var("USERPROFILE").unwrap()).join(".cargo"));
        let sources = std::fs::read_dir(home.join("registry/src")).unwrap();
        sources.flatten().map(|entry| entry.path()).find(|path| path.join("bevy_pbr-0.20.1").is_dir()).expect("the sources of bevy_pbr 0.20.1")
    }

    fn shader_of(registry: &std::path::Path, patch: &Patch) -> String {
        let (name, path) = patch.file.split_once('/').unwrap();
        std::fs::read_to_string(registry.join(format!("{name}-0.20.1/src")).join(path)).unwrap().replace("\r\n", "\n")
    }

    /// The texts the corrections look for are in the shaders of this Bevy.
    #[test]
    fn the_corrections_apply_to_bevys_shaders() {
        let registry = bevy_sources();
        for patch in PATCHES {
            let text = shader_of(&registry, patch);
            if let Err(missing) = apply(patch, &text) {
                panic!("{}: {missing:?}", patch.file);
            }
        }
    }

    /// The functions `names` of a shader, one after the other.
    fn functions(text: &str, names: &[&str]) -> String {
        let of = |name: &&str| {
            let from = text.find(&format!("\nfn {name}(")).unwrap_or_else(|| panic!("no {name}"));
            text[from..from + text[from..].find("\n}\n").unwrap() + 3].to_owned()
        };
        names.iter().map(of).collect()
    }

    fn corrected(file: &str) -> String {
        let patch = PATCHES.iter().find(|patch| patch.file == file).unwrap();
        apply(patch, &shader_of(&bevy_sources(), patch)).unwrap()
    }

    fn validate(source: &str) {
        let module = naga::front::wgsl::parse_str(source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
    }

    /// A surface level with a spot light, or a light in the plane of a surface, divides by
    /// nothing (#237), and the functions are shaders as they were.
    #[test]
    fn a_light_in_the_plane_of_a_surface_gives_a_number() {
        let light = "struct Light { position_radius: vec4<f32>, light_custom_data: vec4<f32>, flags: u32, shadow_depth_bias: f32,
                shadow_normal_bias: f32, spot_light_tan_angle: f32, soft_shadow_size: f32 }
            struct Clustered { data: array<Light> } struct Lights { spot_light_shadowmap_offset: i32 }
            @group(0) @binding(0) var<storage, read> clustered_lights: Clustered;
            @group(0) @binding(1) var<storage, read> lights: Lights;
            const POINT_LIGHT_FLAGS_SPOT_LIGHT_Y_NEGATIVE: u32 = 2u; const SPOT_SHADOW_TEXEL_SIZE: f32 = 0.01;
            fn orthonormalize(z: vec3<f32>) -> mat3x3<f32> { return mat3x3(z, z, z); }
            fn sample_shadow_map(at: vec2<f32>, depth: f32, layer: i32, frag: vec2<f32>, texel: f32) -> f32 { return depth; }
            fn sample_shadow_map_pcss(at: vec2<f32>, depth: f32, layer: i32, frag: vec2<f32>, texel: f32, size: f32) -> f32 { return depth; }\n";
        for (file, name) in [
            ("bevy_pbr/render/shadows.wesl", "fetch_spot_shadow"),
            ("bevy_pbr/volumetric_fog/volumetric_fog.wesl", "fetch_spot_shadow_without_normal"),
        ] {
            let spot = functions(&corrected(file), &[name]).replace("view_bindings::", "");
            assert!(!spot.contains("-projected_position.z)") && !spot.contains("/ -projected_position.z"), "{name}");
            validate(&format!("{light}{spot}"));
        }
        let lighting = corrected("bevy_pbr/render/pbr_lighting.wesl");
        let terms = functions(&lighting, &["V_SmithGGXCorrelated", "V_GGX_anisotropic", "derive_lighting_input"]);
        validate(&format!("struct DerivedLightingInput {{ H: vec3<f32>, NdotL: f32, NdotH: f32, LdotH: f32 }}\n{terms}"));

        // What the floor is for: the light times the shadow, level with the light and in front.
        let (near, slope, side) = (0.1f32, 1.0f32, 2.0f32);
        let place = |away: f32| [side / (slope * away) * 0.5 + 0.5, near / away];
        assert!(!place(0.0).iter().any(|value| (0.0 * value).is_finite()), "without it");
        for away in [-3.0, -0.0, 0.0, 1e-30] {
            assert!(place(f32::max(away, 1e-4)).iter().all(|value| (0.0 * value).is_finite()));
        }
        assert_eq!(place(f32::max(0.5, 1e-4)), place(0.5));
        // And the floor of the visibility is below all it can be: the roughness of the lights has
        // a floor of its own, and so has the cosine of the view.
        let (roughness, seen) = (0.089f32 * 0.089, 0.0001f32);
        assert!(seen * roughness > 1e-7);
    }

    /// An `@if` covers the statement after it and no more: a correction of that
    /// statement stays one statement, or what follows is left without its first
    /// half where the feature is off (the glass without a depth prepass, #107).
    #[test]
    fn the_corrections_apply_to_shaders_checked_out_on_windows() {
        let registry = bevy_sources();
        for patch in PATCHES {
            let windows = shader_of(&registry, patch).replace("\r\n", "\n").replace('\n', "\r\n");
            assert!(apply(patch, &windows).is_ok(), "{}", patch.file);
        }
    }

    #[test]
    fn a_correction_under_a_condition_is_one_statement() {
        let registry = bevy_sources();
        let mut conditional = 0;
        for patch in PATCHES {
            let text = shader_of(&registry, patch);
            for (old, new) in patch.edits {
                let before = text[..text.find(old).unwrap()].lines().rev().map(str::trim);
                if !before.into_iter().find(|line| !line.is_empty() && !line.starts_with("//")).is_some_and(|line| line.starts_with("@if(") && line.ends_with(')')) {
                    continue;
                }
                conditional += 1;
                let mut depth = 0;
                for (at, character) in new.char_indices() {
                    match character {
                        '{' | '(' => depth += 1,
                        '}' | ')' => depth -= 1,
                        ';' => assert!(depth > 0 || new[at + 1..].trim().is_empty(), "{}: {new}", patch.file),
                        _ => {}
                    }
                }
            }
        }
        assert!(conditional >= 2, "the glass has two");
    }

    /// The skies on a cube have their own axes ([`cube_direction`]): a shader turns the
    /// direction with `.yzx`. Bevy's shaders flip Z instead, which here shows another
    /// part of the sky, so nobody copies that line from them.
    #[test]
    fn the_shaders_read_the_skies_with_our_axes() {
        fn shaders(folder: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    shaders(&path, found);
                } else if path.extension().is_some_and(|e| e == "wesl" || e == "wgsl") {
                    found.push(path);
                }
            }
        }
        let mut found = Vec::new();
        shaders(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found);
        assert!(found.len() > 10, "the shaders are elsewhere");
        for path in found {
            let source = std::fs::read_to_string(&path).unwrap();
            for (i, line) in source.lines().enumerate() {
                let code = line.split("//").next().unwrap().replace(' ', "");
                let flipped = code.split_once(".z=-").is_some_and(|(to, from)| from.strip_suffix(".z;") == Some(to));
                assert!(!flipped, "{}:{}: a cube is read with `.yzx`: {line}", path.display(), i + 1);
            }
        }
    }
}
