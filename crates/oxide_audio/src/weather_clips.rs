//! The engine's sounds of the weather: CC0 recordings from Freesound, in the executable.
//!
//! The Sky names a clip of the Content for each sound it wants to change; the others are
//! these. The source and licence of each is in `assets/weather/<name>.LICENSE.md`.

use bevy::asset::io::embedded::EmbeddedAssetRegistry;
use bevy::prelude::*;
use std::path::{Path, PathBuf};

macro_rules! clips {
    ($($(#[$doc:meta])* $name:ident = $file:literal;)*) => {
        $($(#[$doc])* pub const $name: &str = concat!("embedded://oxide_audio/weather/", $file);)*

        const FILES: &[(&str, &[u8])] = &[$((concat!("oxide_audio/weather/", $file), include_bytes!(concat!("../assets/weather/", $file)))),*];
    };
}

clips! {
    RAIN_LIGHT = "rain_light.ogg";
    RAIN_MEDIUM = "rain_medium.ogg";
    RAIN_HEAVY = "rain_heavy_concrete.ogg";
    /// The same downpour among trees, for a Sky over a forest.
    RAIN_HEAVY_FOREST = "rain_heavy_forest.ogg";
    /// Rain heard from inside, on a skylight.
    RAIN_INTERIOR = "rain_interior_skylight.ogg";
    /// Rain heard from a loft.
    RAIN_INTERIOR_ROOF = "rain_interior_roof.ogg";
    WIND_LIGHT = "wind_light.ogg";
    WIND_STRONG = "wind_strong.ogg";
    WIND_GUSTS = "wind_gusts.ogg";
    WIND_DUST = "wind_dust.ogg";
    BLIZZARD = "blizzard_arctic.ogg";
    /// A recorded winter storm.
    BLIZZARD_STORM = "blizzard_noreaster.ogg";
    THUNDER_NEAR_1 = "thunder_near_01.ogg";
    THUNDER_NEAR_2 = "thunder_near_02.ogg";
    THUNDER_NEAR_3 = "thunder_near_03.ogg";
    THUNDER_NEAR_4 = "thunder_near_04.ogg";
    THUNDER_FAR_1 = "thunder_far_01.ogg";
    THUNDER_FAR_2 = "thunder_far_02.ogg";
}

/// The cracks of a near strike and the rumbles of a far one.
pub const THUNDER_NEAR: [&str; 4] = [THUNDER_NEAR_1, THUNDER_NEAR_2, THUNDER_NEAR_3, THUNDER_NEAR_4];
pub const THUNDER_FAR: [&str; 2] = [THUNDER_FAR_1, THUNDER_FAR_2];

pub(crate) fn build(app: &mut App) {
    let Some(registry) = app.world().get_resource::<EmbeddedAssetRegistry>() else { return };
    for (path, bytes) in FILES {
        registry.insert_asset(PathBuf::from(path), Path::new(path), *bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_clip_decodes_and_has_its_licence() {
        for (path, bytes) in FILES {
            let clip = crate::AudioClip::from_bytes(bytes.to_vec()).unwrap_or_else(|err| panic!("{path}: {err}"));
            assert!(clip.duration.as_secs_f32() > 5.0, "{path}");
            let name = path.rsplit('/').next().unwrap().trim_end_matches(".ogg");
            let licence = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("assets/weather/{name}.LICENSE.md"));
            let text = std::fs::read_to_string(&licence).unwrap_or_else(|_| panic!("{}", licence.display()));
            assert!(text.contains("CC0"), "{path}");
        }
        assert_eq!(FILES.len(), 18);
    }

    #[test]
    fn the_clips_load_by_their_path() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<crate::AudioClip>().init_asset_loader::<crate::AudioClipLoader>();
        build(&mut app);
        let clip: Handle<crate::AudioClip> = app.world().resource::<AssetServer>().load(RAIN_LIGHT);
        for _ in 0..400 {
            app.update();
            if app.world().resource::<Assets<crate::AudioClip>>().contains(&clip) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("{RAIN_LIGHT} does not load");
    }
}
