// What stands in Bevy's `shadows.wesl` in the place of `sample.wesl` until the virtual shadow maps
// are on for the first time (`virtual_shadows::read_pages`): the same functions, for a sun that is
// never virtual. The code of the pages costs time in every shader that holds it, whether it
// runs or not: with it the height fog took half as long again.

fn vsm_is_virtual(depth_bias: f32) -> bool {
    return false;
}

fn vsm_sun_shadow(world: vec3<f32>, surface_normal: vec3<f32>, frag_coord_xy: vec2<f32>, slope: f32) -> f32 {
    return 1.0;
}

fn vsm_point_shadow(world: vec3<f32>) -> f32 {
    return 1.0;
}

