//! For the tests: a shader with all it imports, as the renderer composes it, without a device.
//!
//! It goes through Bevy's own cache of shaders, with the corrections of [`crate::axes`], and ends
//! in naga, that says what the driver would: a name not imported, a binding in use twice, a type
//! that does not match. A shader that imports from Bevy can be checked whole.

use bevy::prelude::*;
use bevy::shader::{ShaderCache, ShaderCacheSource, ShaderDefVal};
use std::path::Path;

/// The WGSL of `root` (`bevy_pbr/deferred/deferred_lighting.wesl`) with these definitions.
pub(crate) fn compose(root: &str, defs: &[&'static str]) -> String {
    let ours = Path::new(env!("CARGO_MANIFEST_DIR"));
    let copies = ours.join("../../third_party");
    let registry = crate::axes::tests::bevy_sources();
    let mut cache = ShaderCache::<String, ()>::new((), |_, source, _| match source {
        ShaderCacheSource::Wgsl(source) => Ok(source),
        ShaderCacheSource::SpirV(_) => unreachable!("the shaders are text"),
    });
    let mut count = 0;
    let mut wanted = None;
    for (name, folder) in [
        ("bevy_pbr", copies.join("bevy_pbr/src")),
        ("bevy_render", copies.join("bevy_render/src")),
        ("bevy_core_pipeline", registry.join("bevy_core_pipeline-0.20.1/src")),
        ("oxide_render", ours.join("src")),
    ] {
        for (path, source) in shaders(&folder) {
            let path = format!("{name}/{path}");
            count += 1;
            let id = AssetId::Uuid { uuid: bevy::asset::uuid::Uuid::from_u128(count) };
            if path == root {
                wanted = Some(id);
            }
            let source = crate::axes::corrected(&path, &source);
            cache.set_shader(id, Shader::from_wesl(source, format!("embedded://{path}")));
        }
    }
    let number = |name: &'static str, value| ShaderDefVal::UInt(name.into(), value);
    let mut all = vec![
        number("MAX_DIRECTIONAL_LIGHTS", 10),
        number("MAX_CASCADES_PER_LIGHT", 10),
        number("MAX_RECT_LIGHTS", 8),
        number("MATERIAL_BIND_GROUP", 3),
        number("AVAILABLE_STORAGE_BUFFER_BINDINGS", 64),
        "AVAILABLE_STORAGE_BUFFER_BINDINGS__GE_3".into(),
        "AVAILABLE_STORAGE_BUFFER_BINDINGS__GE_6".into(),
    ];
    all.extend(defs.iter().map(|def| ShaderDefVal::from(*def)));
    let id = wanted.unwrap_or_else(|| panic!("{root} is not a shader"));
    let source = cache.get(0, id, &all).unwrap_or_else(|error| panic!("{root} {defs:?}: {error}"));
    (*source).clone()
}

/// The same, checked by naga.
pub(crate) fn valid(root: &str, defs: &[&'static str]) -> String {
    let source = compose(root, defs);
    let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{root} {defs:?}: {}", error.emit_to_string(&source)));
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|error| panic!("{root} {defs:?}: {}", error.emit_to_string(&source)));
    source
}

fn shaders(folder: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(next) = folders.pop() {
        for entry in std::fs::read_dir(&next).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "wesl") {
                let name = path.strip_prefix(folder).unwrap().to_string_lossy().replace('\\', "/");
                found.push((name, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a card with arrays of textures gets, and one without.
    const ARRAYS: [&str; 3] = ["MULTIPLE_LIGHT_PROBES_IN_ARRAY", "CLUSTERED_DECALS_ARE_USABLE", "LIGHT_TEXTURES"];

    fn with(defs: &[&'static str], more: &[&'static str]) -> Vec<&'static str> {
        [defs, more].concat()
    }

    /// The lighting of the G-buffer: Facet, the terrain, the foliage, the opaque meshes.
    #[test]
    fn the_deferred_lighting_reads_the_pictures_of_the_lights() {
        let lighting = ["DEFERRED_LIGHTING_PIPELINE", "DEFERRED_PREPASS", "DEPTH_PREPASS", "STANDARD_MATERIAL_CLEARCOAT", "SHADOW_FILTER_METHOD_GAUSSIAN"];
        for more in [&[][..], &["ENVIRONMENT_MAP"]] {
            let lighting = with(&lighting, more);
            let pictures = valid("bevy_pbr/deferred/deferred_lighting.wesl", &with(&lighting, &ARRAYS));
            assert!(pictures.contains("spot_light_picture"));
            let plain = valid("bevy_pbr/deferred/deferred_lighting.wesl", &lighting);
            assert!(!plain.contains("spot_light_picture") && !plain.contains("clustered_decal_textures"));
        }
    }

    /// Materials drawn forward read the pictures, and look for decals only with their feature.
    #[test]
    fn a_material_reads_the_pictures_and_not_the_decals() {
        let material = with(&ARRAYS, &["VERTEX_POSITIONS", "VERTEX_NORMALS", "VERTEX_UVS", "VERTEX_UVS_A", "VERTEX_OUTPUT_INSTANCE_INDEX", "STANDARD_MATERIAL_CLEARCOAT", "SHADOW_FILTER_METHOD_GAUSSIAN"]);
        let source = valid("bevy_pbr/render/pbr.wesl", &material);
        assert!(source.contains("spot_light_picture") && !source.contains("clustered_decal_iterator_next"));
        let decals = valid("bevy_pbr/render/pbr.wesl", &with(&material, &["CLUSTERED_DECALS_IN_MATERIALS"]));
        assert!(decals.contains("clustered_decal_iterator_next"));
    }

    #[test]
    fn the_height_fog_has_the_pictures_only_when_asked() {
        for more in [&[][..], &["MULTISAMPLED"]] {
            let fog = with(&["SHADOW_FILTER_METHOD_HARDWARE_2X2"], more);
            assert!(!valid("oxide_render/height_fog.wesl", &fog).contains("clustered_decal_textures"));
            assert!(valid("oxide_render/height_fog.wesl", &with(&fog, &ARRAYS[1..])).contains("spot_light_picture"));
        }
    }

    #[test]
    fn the_light_of_patina_is_whole() {
        for pass in ["PASS_DIRECT", "PASS_RADIOSITY", "PASS_COMBINE"] {
            let source = valid("oxide_render/patina/shaders/lighting.wesl", &[pass]);
            assert_eq!(source.contains("light_picture_sampler"), pass == "PASS_DIRECT", "{pass}");
        }
        valid("oxide_render/patina/shaders/light_pictures.wesl", &[]);
    }
}
