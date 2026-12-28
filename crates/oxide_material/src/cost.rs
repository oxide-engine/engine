//! How the cost of a shader is shown. The cost itself is measured by the renderer
//! (`oxide_render::shader_cost`), which reads the compiled shader.

/// The colour of a normalized cost (0 = free, 1 = `COST_SCALE` of the renderer), as the view
/// draws it, in linear RGB: green, yellow, red, then pink to white beyond the
/// scale. The view's shader has the same ramp (`shader_complexity.wesl`).
pub fn cost_color(normalized: f32) -> [f32; 3] {
    const STOPS: [(f32, [f32; 3]); 6] = [
        (0.0, [0.0, 0.18, 0.0]),
        (0.25, [0.0, 0.85, 0.0]),
        (0.5, [0.95, 0.9, 0.0]),
        (0.75, [1.0, 0.1, 0.0]),
        (1.0, [1.0, 0.25, 0.6]),
        (1.5, [1.0, 1.0, 1.0]),
    ];
    let t = normalized.max(0.0);
    for pair in STOPS.windows(2) {
        let ((a, ca), (b, cb)) = (pair[0], pair[1]);
        if t <= b {
            let f = (t - a) / (b - a);
            return [ca[0] + (cb[0] - ca[0]) * f, ca[1] + (cb[1] - ca[1]) * f, ca[2] + (cb[2] - ca[2]) * f];
        }
    }
    STOPS[STOPS.len() - 1].1
}
