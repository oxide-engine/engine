// Which directional light is the sun. Bevy puts the lights without shadows first, so the
// flash of a lightning, or a second light added by hand, comes before the sun: with
// `directional_lights[0]` the clouds and their shadows followed the lightning.

import bevy_pbr::render::mesh_view_bindings::lights;
import bevy_pbr::render::mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT;

/// The first directional light with shadows, or the first one when none has them.
fn sun_index() -> u32 {
    for (var i = 0u; i < lights.n_directional_lights; i += 1u) {
        if (lights.directional_lights[i].flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u {
            return i;
        }
    }
    return 0u;
}
