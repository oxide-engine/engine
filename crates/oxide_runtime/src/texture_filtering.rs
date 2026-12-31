//! Texture filtering of ordinary meshes: anisotropic unless the model asks for texels.
//!
//! Bevy samples the textures of a model with one sample along the slope of a surface: a
//! floor or a road seen at a grazing angle turns into a smear a few metres from the eye.
//! Facet, the material graphs and the terrain layers already sample with [`ANISOTROPY`];
//! here the same goes for the textures of a glTF file and for every image loaded without
//! a sampler of its own ([`sampler`], given to `ImagePlugin` and `GltfPlugin`).
//!
//! An anisotropic sampler must be linear in all its filters, and with one as its default
//! Bevy's glTF loader no longer reads the filters a file asks for. A texture whose sampler
//! asks for nearest filtering (pixel art) is therefore given that sampler back here, as
//! soon as it loads ([`TextureFilteringPlugin`]).

use std::sync::{Arc, Mutex};

use bevy::asset::AssetEventSystems;
use bevy::gltf::extensions::{ErasedGltfExtensionHandler, GltfExtensionHandler, GltfExtensionHandlers};
use bevy::gltf::gltf::texture::{MagFilter, MinFilter, Texture, WrappingMode};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;

/// Samples along the slope of a surface, as in Facet and in the material graphs.
pub const ANISOTROPY: u16 = 8;

/// The sampler of a texture that does not bring its own: trilinear and anisotropic.
pub fn sampler() -> ImageSamplerDescriptor {
    ImageSamplerDescriptor { anisotropy_clamp: ANISOTROPY, ..ImageSamplerDescriptor::linear() }
}

/// The sampler of a glTF texture that asks for nearest filtering when it is enlarged or
/// reduced, as Bevy's loader reads it without anisotropy. `None`: it is filtered, and the
/// default sampler is the right one.
fn unfiltered(mag: Option<MagFilter>, min: Option<MinFilter>, wrap: [WrappingMode; 2]) -> Option<ImageSamplerDescriptor> {
    let nearest_min = matches!(min, Some(MinFilter::Nearest | MinFilter::NearestMipmapNearest | MinFilter::NearestMipmapLinear));
    if mag != Some(MagFilter::Nearest) && !nearest_min {
        return None;
    }
    let filter = |nearest: bool| if nearest { ImageFilterMode::Nearest } else { ImageFilterMode::Linear };
    let between_mips = matches!(min, Some(MinFilter::Nearest | MinFilter::Linear | MinFilter::NearestMipmapNearest | MinFilter::LinearMipmapNearest));
    let address = |mode: WrappingMode| match mode {
        WrappingMode::ClampToEdge => ImageAddressMode::ClampToEdge,
        WrappingMode::Repeat => ImageAddressMode::Repeat,
        WrappingMode::MirroredRepeat => ImageAddressMode::MirrorRepeat,
    };
    Some(ImageSamplerDescriptor {
        address_mode_u: address(wrap[0]),
        address_mode_v: address(wrap[1]),
        mag_filter: filter(mag == Some(MagFilter::Nearest)),
        min_filter: filter(nearest_min),
        mipmap_filter: filter(between_mips),
        ..ImageSamplerDescriptor::linear()
    })
}

/// The textures the glTF loader met that ask for nearest filtering, with their sampler.
#[derive(Resource, Clone, Default)]
struct UnfilteredTextures(Arc<Mutex<Vec<(Handle<Image>, ImageSamplerDescriptor)>>>);

impl GltfExtensionHandler for UnfilteredTextures {
    fn dyn_clone(&self) -> Box<dyn ErasedGltfExtensionHandler> {
        Box::new(self.clone())
    }

    fn on_texture(&mut self, texture: &Texture, image: Handle<Image>) {
        let source = texture.sampler();
        let Some(sampler) = unfiltered(source.mag_filter(), source.min_filter(), [source.wrap_s(), source.wrap_t()]) else { return };
        if let Ok(mut waiting) = self.0.lock() {
            waiting.push((image, sampler));
        }
    }
}

/// Gives the textures that asked for it their nearest sampler, once they are loaded. It
/// runs before the events of the assets go out, so a texture that loaded in this frame
/// reaches the GPU with the right sampler the first time.
fn restore_unfiltered(textures: Res<UnfilteredTextures>, server: Res<AssetServer>, mut images: ResMut<Assets<Image>>) {
    let Ok(mut waiting) = textures.0.lock() else { return };
    waiting.retain(|(handle, sampler)| {
        if let Some(mut image) = images.get_mut(handle) {
            image.sampler = ImageSampler::Descriptor(sampler.clone());
            return false;
        }
        // A texture that failed to load never comes.
        !server.load_state(handle).is_failed()
    });
}

/// Keeps nearest filtering on the glTF textures that ask for it, now that the default
/// sampler ([`sampler`]) is anisotropic.
pub struct TextureFilteringPlugin;

impl Plugin for TextureFilteringPlugin {
    fn build(&self, app: &mut App) {
        let textures = UnfilteredTextures::default();
        app.init_resource::<GltfExtensionHandlers>();
        // (Not `write_blocking`: a browser has none. Nobody loads a model while the plugins are built.)
        let handlers = app.world().resource::<GltfExtensionHandlers>().0.clone();
        handlers.try_write().expect("no model loads while the plugins are built").push(Box::new(textures.clone()));
        app.insert_resource(textures).add_systems(PostUpdate, restore_unfiltered.before(AssetEventSystems));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPEAT: [WrappingMode; 2] = [WrappingMode::Repeat; 2];

    #[test]
    fn the_default_sampler_is_valid_for_the_gpu() {
        // wgpu refuses anisotropy with a filter that is not linear.
        let sampler = sampler();
        assert_eq!(sampler.anisotropy_clamp, ANISOTROPY);
        assert!([sampler.mag_filter, sampler.min_filter, sampler.mipmap_filter].iter().all(|filter| *filter == ImageFilterMode::Linear));
    }

    #[test]
    fn filtered_textures_keep_the_default_sampler() {
        assert!(unfiltered(None, None, REPEAT).is_none());
        assert!(unfiltered(Some(MagFilter::Linear), Some(MinFilter::LinearMipmapLinear), REPEAT).is_none());
        // Linear without a blend between the mips is still a smooth texture: anisotropy wins.
        assert!(unfiltered(Some(MagFilter::Linear), Some(MinFilter::LinearMipmapNearest), REPEAT).is_none());
        assert!(unfiltered(Some(MagFilter::Linear), Some(MinFilter::Linear), REPEAT).is_none());
    }

    #[test]
    fn pixel_art_keeps_its_texels() {
        let sampler = unfiltered(Some(MagFilter::Nearest), Some(MinFilter::NearestMipmapLinear), [WrappingMode::ClampToEdge, WrappingMode::Repeat]).unwrap();
        assert_eq!(sampler.mag_filter, ImageFilterMode::Nearest);
        assert_eq!(sampler.min_filter, ImageFilterMode::Nearest);
        assert_eq!(sampler.mipmap_filter, ImageFilterMode::Linear);
        assert_eq!(sampler.anisotropy_clamp, 1);
        assert_eq!((sampler.address_mode_u, sampler.address_mode_v), (ImageAddressMode::ClampToEdge, ImageAddressMode::Repeat));

        // Enlarged as texels, reduced smoothly: what Blender writes for "Closest".
        let sampler = unfiltered(Some(MagFilter::Nearest), Some(MinFilter::LinearMipmapLinear), REPEAT).unwrap();
        assert_eq!((sampler.mag_filter, sampler.min_filter, sampler.mipmap_filter), (ImageFilterMode::Nearest, ImageFilterMode::Linear, ImageFilterMode::Linear));
        assert_eq!(sampler.anisotropy_clamp, 1);

        let sampler = unfiltered(None, Some(MinFilter::Nearest), REPEAT).unwrap();
        assert_eq!((sampler.mag_filter, sampler.min_filter, sampler.mipmap_filter), (ImageFilterMode::Linear, ImageFilterMode::Nearest, ImageFilterMode::Nearest));
    }

    #[test]
    fn the_handler_is_registered_and_the_system_initializes() {
        let mut app = App::new();
        app.add_plugins(TextureFilteringPlugin);
        assert_eq!(app.world().resource::<GltfExtensionHandlers>().0.read_blocking().len(), 1);
        IntoSystem::into_system(restore_unfiltered).initialize(&mut World::new());
    }
}
