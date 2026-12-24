/// How far above a point what hides the sun is still told apart, in metres: beyond, the
/// shadow is as soft as from here.
const SUN_REACH: f32 = 45.0;
/// The widest penumbra, in texels of the shadow map: a wider one would show its samples.
const SUN_WIDEST: f32 = 16.0;
/// The same where every pixel takes the same samples.
const SUN_WIDEST_STILL: f32 = 8.0;
/// Up to here, in texels, Bevy's even filter is as wide: it has no grain, and below it the
/// texels themselves would show.
const SUN_NARROWEST: f32 = 2.0;
const SUN_SEARCH: u32 = 16u;
const SUN_SAMPLES: u32 = 32u;

/// A point of a disc of radius one: `count` of them cover it evenly.
fn sun_disc(index: u32, count: u32, random: f32) -> vec3<f32> {
    let radius = sqrt((f32(index) + fract(random * 7.0)) / f32(count));
    let angle = f32(index) * 2.3999632 + random * PI_2;
    return vec3(cos(angle) * radius, sin(angle) * radius, radius);
}

/// The shadow of a sun with a size: sharp next to what casts it, softer the farther that is,
/// and as wide in metres in every cascade, so that where one ends is not seen.
///
/// `place` is the place in the shadow map with the depth, `metres` how long its depth is,
/// `texel` how wide one of its texels is and `slope` the tangent of half the angle of the sun.
fn sample_shadow_map_sun(place: vec3<f32>, layer: i32, metres: f32, texel: f32, slope: f32, frag_coord_xy: vec2<f32>) -> f32 {
    let size = vec2<f32>(textureDimensions(view_bindings::directional_shadow_textures).xy);
    let map_per_metre = 1.0 / (texel * size);
    // Every pixel and every frame takes samples of its own only for who puts the frames
    // together (temporal anti-aliasing, which asks for sharper mips). The others would see dots:
    // for them the samples are the same everywhere, and closer to one another.
    let temporal = view_bindings::view.mip_bias < 0.0;
    var random = 0.0;
    if temporal {
        random = utils::interleaved_gradient_noise(frag_coord_xy, view_bindings::globals.frame_count);
    }
    let widest = select(SUN_WIDEST_STILL, SUN_WIDEST, temporal);

    // Where the texels are large the whole penumbra is narrower than they are.
    let narrow = SUN_NARROWEST * texel;
    let reach = min(slope * SUN_REACH, widest * texel);
    if reach < narrow * 1.75 {
        return sample_shadow_map_castano_thirteen(place.xy, place.z, layer);
    }

    // How high is what hides the sun? Something at a distance `r` from the ray that goes to
    // the middle of the sun stands before its disc only when it is `r / slope` above: this
    // also leaves out the surface itself, however steep.
    var above = 0.0;
    var found = 0.0;
    for (var i = 0u; i < SUN_SEARCH; i++) {
        // The same places for every pixel: found by chance, a gap or a leaf changed the
        // softness of single pixels, and left dots that the frames together did not hide.
        let p = sun_disc(i, SUN_SEARCH, 0.0) * reach;
        let at = clamp((place.xy + p.xy * map_per_metre) * size, vec2(0.0), size - 1.0);
        let height = (textureLoad(view_bindings::directional_shadow_textures, vec2<i32>(at), layer, 0) - place.z) * metres;
        if height > 0.0 && height * slope >= p.z - narrow {
            above += height;
            found += 1.0;
        }
    }
    // Nothing hides the sun, or everything around does: no wide edge to soften. There may
    // still be a narrow one: what is close is found only by the sample in the middle, and
    // without the even filter the shadow of a leaf on the next one ended where a texel ends.
    if found == 0.0 || (found == f32(SUN_SEARCH) && above / found * slope < reach * 0.5) {
        return sample_shadow_map_castano_thirteen(place.xy, place.z, layer);
    }

    let radius = min(above / found * slope, reach);
    if radius < narrow {
        return sample_shadow_map_castano_thirteen(place.xy, place.z, layer);
    }
    var lit = 0.0;
    for (var i = 0u; i < SUN_SAMPLES; i++) {
        let p = sun_disc(i, SUN_SAMPLES, random) * radius;
        // Away from the middle a surface that leans is not a shadow on itself.
        let lean = max(p.z - narrow, 0.0) * 3.0 / metres;
        lit += textureSampleCompareLevel(
            view_bindings::directional_shadow_textures,
            view_bindings::directional_shadow_textures_comparison_sampler,
            place.xy + p.xy * map_per_metre,
            layer,
            place.z + lean,
        );
    }
    return lit / f32(SUN_SAMPLES);
}

