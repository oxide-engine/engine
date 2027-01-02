//! The pattern of a spot light: a picture in front of the lamp, that says how much of its
//! light goes each way. The shape of a headlight on the road, a window, leaves, a torch with
//! a dirty glass.
//!
//! [`LightPattern`] is plain data saved in the level. What draws it is Bevy's
//! [`SpotLightTexture`], that this module puts on the light: a game may also set that one by
//! itself, with an image that has no file (a camera's picture, a video).
//!
//! The picture fills the cone: its sides touch the circle of the outer angle, so its corners
//! are never seen. It is seen as who stands at the light sees it, with the local +Y of the light
//! at the top. Only its red channel is read. An image that is not a flat picture (the cubemap of
//! a reflection probe) leaves the light plain, with a warning in the log.
//!
//! Who sees it:
//! - every surface lit through Bevy's `apply_pbr_lighting`, which is all of them: meshes, Facet,
//!   terrain, foliage, water (`spot_light_picture` in `third_party/bevy_pbr`), times the shadow;
//! - the fog of the height (`height_fog.wesl`);
//! - Patina, from a small copy of the picture (`patina/light_pictures.rs`): the light that the
//!   road sends back is that of the headlight.
//!
//! Lit particles and Bevy's fog volumes take the whole cone. So does everything on a device
//! without arrays of textures (a browser, old cards): there the light is a plain one, for
//! Patina too ([`are_drawn`]).

use bevy::light::SpotLightTexture;
use bevy::pbr::decal::clustered::clustered_decals_are_usable;
use bevy::prelude::*;
use bevy::render::renderer::{RenderAdapter, RenderDevice};

/// The picture a spot light projects. On another light it does nothing.
#[derive(Component, Reflect, Clone, PartialEq, Eq, Debug, Default)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct LightPattern {
    /// Black and white picture, path in the Content: white lets the light through, black stops
    /// it. Empty = the whole cone.
    pub image: String,
}

pub struct LightPatternPlugin;

impl Plugin for LightPatternPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<LightPattern>().add_systems(PostUpdate, apply_patterns);
    }
}

/// Whether the device draws the patterns.
pub fn are_drawn(device: &RenderDevice, adapter: &RenderAdapter) -> bool {
    clustered_decals_are_usable(device, adapter)
}

/// Gives the lights with a new or changed pattern their picture, and takes it from those that
/// lost it. A light without a [`LightPattern`] keeps what the game gave it.
#[allow(clippy::type_complexity)]
fn apply_patterns(
    mut commands: Commands,
    changed: Query<(Entity, &LightPattern), (With<SpotLight>, Or<(Changed<LightPattern>, Added<SpotLight>)>)>,
    mut without_pattern: RemovedComponents<LightPattern>,
    mut without_light: RemovedComponents<SpotLight>,
    patterns: Query<Has<SpotLight>, With<LightPattern>>,
    assets: Res<AssetServer>,
) {
    for entity in without_pattern.read() {
        if !patterns.contains(entity)
            && let Ok(mut light) = commands.get_entity(entity)
        {
            light.remove::<SpotLightTexture>();
        }
    }
    for entity in without_light.read() {
        // The picture of Bevy brings a spot light with it: it goes with its light.
        if !patterns.get(entity).unwrap_or(false)
            && let Ok(mut light) = commands.get_entity(entity)
        {
            light.remove::<SpotLightTexture>();
        }
    }
    for (entity, pattern) in &changed {
        let mut light = commands.entity(entity);
        if pattern.image.trim().is_empty() {
            light.remove::<SpotLightTexture>();
        } else {
            light.insert(SpotLightTexture { image: assets.load(crate::decals::content_texture_path(&pattern.image)) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), LightPatternPlugin)).init_asset::<Image>();
        app
    }

    fn picture(app: &App, light: Entity) -> Option<String> {
        app.world().get::<SpotLightTexture>(light).map(|texture| texture.image.path().unwrap().to_string())
    }

    #[test]
    fn the_systems_have_no_conflicts() {
        IntoSystem::into_system(apply_patterns).initialize(&mut World::new());
    }

    /// What reads the picture, with what it imports put in front of it by hand. Without its
    /// conditions it is WGSL.
    #[test]
    fn the_shader_is_valid() {
        let lighting = include_str!("../../../third_party/bevy_pbr/src/render/pbr_lighting.wesl").replace("\r\n", "\n");
        for (name, source) in [("pbr_lighting", lighting.as_str()), ("height_fog", include_str!("height_fog.wesl"))] {
            if let Err(error) = wgsl_parse::parse_str(source) {
                panic!("{name}: {error}");
            }
        }
        let start = lighting.find("fn pixel_size(").unwrap();
        let end = lighting.find("fn spot_light(\n").unwrap();
        let source = format!(
            "enable wgpu_binding_array;
            struct View {{ clip_from_view: mat4x4<f32>, viewport: vec4<f32>, world_position: vec3<f32>, mip_bias: f32 }}
            struct Light {{ position_radius: vec4<f32>, spot_light_tan_angle: f32, decal_index: u32 }}
            struct Lights {{ data: array<Light> }}
            struct Decal {{ local_from_world: mat4x4<f32>, base_color_texture_index: i32 }}
            struct Decals {{ decals: array<Decal> }}
            @group(0) @binding(0) var<uniform> view: View;
            @group(0) @binding(1) var<storage> clustered_lights: Lights;
            @group(0) @binding(2) var<storage> clustered_decals: Decals;
            @group(0) @binding(3) var clustered_decal_textures: binding_array<texture_2d<f32>, 8u>;
            @group(0) @binding(4) var clustered_decal_sampler: sampler;
            {}
            @fragment fn main(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {{
                return vec4(spot_light_picture(0u, at.xyz, pixel_size(at.xyz)));
            }}",
            lighting[start..end].replace("view_bindings::", "").replace("@if(LIGHT_TEXTURES)", "")
        );
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
    }

    /// The list of Details has every `.ktx2` of the project, and a game sets what it wants. What
    /// is not a flat picture must not get to the device.
    #[test]
    fn only_a_flat_texture_is_a_picture() {
        use bevy::pbr::decal::clustered::can_be_flat_picture;
        use bevy::render::render_resource::{TextureDescriptor, TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor, TextureViewDimension};
        use bevy::render::settings::WgpuFeatures;
        let is = |image: &Image, features| can_be_flat_picture(&image.texture_descriptor, image.texture_view_descriptor.as_ref(), features);
        let plain = |change: &dyn Fn(&mut TextureDescriptor<'static>)| {
            let mut image = Image::default();
            change(&mut image.texture_descriptor);
            image
        };
        let none = WgpuFeatures::empty();
        assert!(is(&Image::default(), none));
        assert!(is(&plain(&|texture| texture.format = TextureFormat::Bc4RUnorm), none));
        assert!(is(&Image::new_target_texture(64, 64, TextureFormat::Rgba8UnormSrgb, None), none), "one that the game draws");
        // The cubemap of a probe, with its view and without.
        let mut cube = plain(&|texture| texture.size.depth_or_array_layers = 6);
        assert!(!is(&cube, none));
        cube.texture_view_descriptor = Some(TextureViewDescriptor { dimension: Some(TextureViewDimension::Cube), ..default() });
        assert!(!is(&cube, none));
        cube.texture_view_descriptor = Some(TextureViewDescriptor { dimension: Some(TextureViewDimension::D2), ..default() });
        assert!(is(&cube, none), "one face of it is flat");
        assert!(!is(&plain(&|texture| texture.dimension = TextureDimension::D3), none));
        assert!(!is(&plain(&|texture| texture.sample_count = 4), none));
        assert!(!is(&plain(&|texture| texture.usage = TextureUsages::COPY_DST), none));
        for format in [TextureFormat::Depth32Float, TextureFormat::R8Uint] {
            assert!(!is(&plain(&|texture| texture.format = format), none), "{format:?}");
        }
        // An `.hdr` has 32 bits for each colour, that not every device filters.
        let hdr = plain(&|texture| texture.format = TextureFormat::Rgba32Float);
        assert!(!is(&hdr, none) && is(&hdr, WgpuFeatures::FLOAT32_FILTERABLE));
    }

    /// A file imported again is written in the texture that is there: all its mips, or from far
    /// away the light keeps the old picture (`texture_parts` in `third_party/bevy_render`).
    #[test]
    fn a_texture_loaded_again_is_written_whole() {
        use bevy::render::render_resource::{TextureDataOrder, TextureFormat};
        use bevy::render::texture::texture_parts;
        let mut texture = Image::default().texture_descriptor;
        // An imported picture: blocks of 4x4 texels in 8 bytes, down to one texel.
        texture.format = TextureFormat::Bc4RUnorm;
        (texture.size.width, texture.size.height, texture.mip_level_count) = (16, 8, 5);
        let parts = texture_parts(&texture, TextureDataOrder::MipMajor);
        let of: Vec<_> = parts.iter().map(|part| (part.mip, part.data.clone(), part.size.width, part.size.height)).collect();
        assert_eq!(of, [(0, 0..64, 16, 8), (1, 64..80, 8, 4), (2, 80..88, 4, 4), (3, 88..96, 4, 4), (4, 96..104, 4, 4)]);
        assert_eq!(parts[0].layout.bytes_per_row, Some(32));
        // With layers, in the order of each kind of file.
        texture.format = TextureFormat::Rgba8Unorm;
        (texture.size.width, texture.size.height, texture.mip_level_count) = (2, 2, 2);
        texture.size.depth_or_array_layers = 2;
        let of = |order| texture_parts(&texture, order).into_iter().map(|part| (part.mip, part.layer, part.data)).collect::<Vec<_>>();
        assert_eq!(of(TextureDataOrder::MipMajor), [(0, 0, 0..16), (0, 1, 16..32), (1, 0, 32..36), (1, 1, 36..40)]);
        assert_eq!(of(TextureDataOrder::LayerMajor), [(0, 0, 0..16), (1, 0, 16..20), (0, 1, 20..36), (1, 1, 36..40)]);
        // A frame of a video is one part.
        assert_eq!(texture_parts(&Image::default().texture_descriptor, TextureDataOrder::LayerMajor).len(), 1);
    }

    #[test]
    fn a_light_has_the_picture_of_its_pattern() {
        let mut app = app();
        let light = app.world_mut().spawn((SpotLight::default(), LightPattern { image: "lights/road.png".into() })).id();
        app.update();
        assert_eq!(picture(&app, light).as_deref(), Some("lights/road.ktx2"));
        app.world_mut().get_mut::<LightPattern>(light).unwrap().image = "lights/window.png".into();
        app.update();
        assert_eq!(picture(&app, light).as_deref(), Some("lights/window.ktx2"));
        app.world_mut().get_mut::<LightPattern>(light).unwrap().image.clear();
        app.update();
        assert_eq!(picture(&app, light), None);
        app.world_mut().get_mut::<LightPattern>(light).unwrap().image = "lights/window.png".into();
        app.update();
        app.world_mut().entity_mut(light).remove::<LightPattern>();
        app.update();
        assert_eq!(picture(&app, light), None);
    }

    /// Bevy's component requires a spot light: on another light it would add one.
    #[test]
    fn a_pattern_never_makes_a_spot_light() {
        let mut app = app();
        let pattern = || LightPattern { image: "lights/road.png".into() };
        let point = app.world_mut().spawn((PointLight::default(), pattern())).id();
        let spot = app.world_mut().spawn((SpotLight::default(), pattern())).id();
        app.update();
        assert!(!app.world().entity(point).contains::<SpotLight>() && picture(&app, point).is_none());
        app.world_mut().entity_mut(spot).remove::<SpotLight>();
        app.update();
        app.update();
        assert!(!app.world().entity(spot).contains::<SpotLight>() && picture(&app, spot).is_none());
        // And it is there again with its light.
        app.world_mut().entity_mut(spot).insert(SpotLight::default());
        app.update();
        assert!(picture(&app, spot).is_some());
    }

    #[test]
    fn the_picture_of_the_game_stays() {
        let mut app = app();
        let image = app.world().resource::<AssetServer>().load::<Image>("video.ktx2");
        let light = app.world_mut().spawn(SpotLightTexture { image }).id();
        app.update();
        app.update();
        assert_eq!(picture(&app, light).as_deref(), Some("video.ktx2"));
    }
}
