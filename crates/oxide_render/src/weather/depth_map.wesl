// The depth of the precipitation map's camera into the map that lives on
// (`weather/depth_map.rs`). Reverse-Z: 1 at the camera, 0 where nothing was drawn.

@group(0) @binding(0) var source: texture_depth_2d;
@group(0) @binding(1) var target: texture_storage_2d<r32float, write>;

@compute @workgroup_size(8, 8, 1)
fn copy_depth(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(target);
    if id.x >= size.x || id.y >= size.y {
        return;
    }
    let depth = textureLoad(source, vec2<i32>(id.xy), 0);
    textureStore(target, vec2<i32>(id.xy), vec4(depth, 0.0, 0.0, 0.0));
}
