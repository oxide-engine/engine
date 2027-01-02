// The selection outline (`outline/mod.rs`), over the finished picture.
//
// Around each pixel, within `reach`, the nearest pixel of a mask region
// other than the pixel's own is looked for, per class and per visible or
// hidden. The distance to it gives the coverage of a line `width` pixels
// wide with one pixel of soft edge. Classes: 1 main selection, 2 selection,
// 3 under the cursor; a stronger class draws over a weaker one, also inside
// it (the main selection in front of another selected mesh).

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct Outline {
    primary: vec4<f32>,
    selected: vec4<f32>,
    hovered: vec4<f32>,
    width: f32,
    hover_width: f32,
    hidden: f32,
    reach: i32,
    /// Pixels of the mask for each one of the picture: less than one when the picture
    /// was made larger before (temporal upscaling).
    mask_scale: vec2<f32>,
}

@group(0) @binding(0) var mask: texture_2d<u32>;
@if(MULTISAMPLED)
@group(0) @binding(1) var scene_depth: texture_depth_multisampled_2d;
@else
@group(0) @binding(1) var scene_depth: texture_depth_2d;
@group(0) @binding(2) var<uniform> outline: Outline;

const HIDDEN: u32 = 4u;
const FAR: f32 = 1e9;
/// The gizmo is drawn with a depth bias towards the near plane (strokes at
/// about 1.0, fills and halos above 0.95 even kilometres away): the line
/// passes under it. Geometry that deep is a few centimetres from the eye.
const GIZMO_DEPTH: f32 = 0.95;
/// A faint light over the visible part of the mesh under the cursor.
const HOVER_FILL: f32 = 0.06;

fn class_color(tier: u32) -> vec4<f32> {
    switch tier {
        case 1u: { return outline.primary; }
        case 2u: { return outline.selected; }
        default: { return outline.hovered; }
    }
}

/// Coverage of a line `width` pixels wide at `distance` from a mask pixel
/// (the edge of the mask is half a pixel from its centre).
fn coverage(distance: f32, width: f32) -> f32 {
    return clamp(width + 1.0 - distance, 0.0, 1.0);
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(mask));
    let pixel = vec2<i32>(in.position.xy * outline.mask_scale);
    // The depth is as large as what was drawn, or as the picture when an effect wanted it so.
    if textureLoad(scene_depth, vec2<i32>(in.uv * vec2<f32>(textureDimensions(scene_depth))), 0) > GIZMO_DEPTH {
        discard;
    }
    let own = textureLoad(mask, pixel, 0).r;
    let own_class = own & 3u;

    // Nearest distance per class (1..3), visible and hidden.
    var visible = array<f32, 4>(FAR, FAR, FAR, FAR);
    var hidden = array<f32, 4>(FAR, FAR, FAR, FAR);
    let reach = outline.reach;
    let disc = f32(reach * reach) + 0.5;
    // Where in the mask this pixel is: in a picture made larger, between its pixels, or the
    // line would have steps as large as the pixels drawn.
    let here = in.position.xy * outline.mask_scale;
    for (var y = -reach; y <= reach; y++) {
        for (var x = -reach; x <= reach; x++) {
            let squared = f32(x * x + y * y);
            if squared == 0.0 || squared > disc {
                continue;
            }
            let at = pixel + vec2(x, y);
            if any(at < vec2(0)) || any(at >= size) {
                continue;
            }
            let other = textureLoad(mask, at, 0).r;
            let tier = other & 3u;
            // Nothing there, the same region, or a weaker class than the pixel's own.
            if tier == 0u || tier == own_class || (own_class != 0u && own_class < tier) {
                continue;
            }
            let distance = length(vec2<f32>(at) + 0.5 - here);
            if (other & HIDDEN) == 0u {
                visible[tier] = min(visible[tier], distance);
            } else {
                hidden[tier] = min(hidden[tier], distance);
            }
        }
    }

    // From the weakest class to the strongest, each over the previous
    // (premultiplied colour).
    var color = vec3(0.0);
    var alpha = 0.0;
    if own_class == 3u && (own & HIDDEN) == 0u {
        color = outline.hovered.rgb * HOVER_FILL;
        alpha = HOVER_FILL;
    }
    for (var tier = 3u; tier >= 1u; tier--) {
        let width = select(outline.width, outline.hover_width, tier == 3u);
        var line = coverage(visible[tier], width);
        // The highlight under the cursor shows only where it is seen.
        if tier != 3u {
            line = max(line, coverage(hidden[tier], width) * outline.hidden);
        }
        let tint = class_color(tier);
        let a = line * tint.a;
        color = tint.rgb * a + color * (1.0 - a);
        alpha = a + alpha * (1.0 - a);
    }
    if alpha <= 0.0 {
        discard;
    }
    // The pipeline blends straight alpha.
    return vec4(color / alpha, alpha);
}
