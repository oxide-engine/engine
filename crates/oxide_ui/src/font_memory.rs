//! Pictures of letters that nobody draws any more give back their video memory.
//!
//! Bevy keeps an atlas (1 MB or more) for every font at every size in pixels, for good. But
//! the size in pixels changes with the scale of the interface, so with every size of the
//! window; and when a font goes away with its screen all the others are registered again, and
//! none finds its atlas. A match that starts left 6 MB behind, a window made larger by its
//! border many more. Here the atlases start again when what they were made for has changed.

use bevy::asset::AssetId;
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use bevy::text::{FontAtlasSet, detect_text_needs_rerender, load_font_assets_into_font_collection};
use bevy::ui::UiSystems;

pub(crate) fn plugin(app: &mut App) {
    app.add_systems(
        PostUpdate,
        // Before the texts are laid out: they draw their letters again in the same frame.
        forget_atlases.after(load_font_assets_into_font_collection).before(detect_text_needs_rerender).before(UiSystems::Content),
    );
}

fn forget_atlases(
    fonts: Res<Assets<Font>>,
    scale: Res<UiScale>,
    mut atlases: ResMut<FontAtlasSet>,
    mut texts: Query<&mut TextFont>,
    mut known: Local<HashSet<AssetId<Font>>>,
    mut drawn_at: Local<Option<f32>>,
) {
    let font_gone = known.iter().any(|font| !fonts.contains(*font));
    if font_gone {
        known.clear();
    }
    if known.len() != fonts.len() {
        known.extend(fonts.ids());
    }
    let rescaled = drawn_at.replace(scale.0).is_some_and(|before| before != scale.0);
    if (font_gone || rescaled) && !atlases.is_empty() {
        atlases.clear();
        for mut text in &mut texts {
            text.set_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::text::{FontAtlasKey, FontHinting, FontSmoothing};

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(forget_atlases).initialize(&mut World::new());
    }

    #[test]
    fn atlases_go_with_a_font_and_with_the_scale() {
        #[derive(Resource, Default)]
        struct Redrawn(usize);
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).init_resource::<Assets<Font>>().init_resource::<FontAtlasSet>().init_resource::<UiScale>().init_resource::<Redrawn>();
        app.add_systems(Update, (forget_atlases, |texts: Query<(), Changed<TextFont>>, mut redrawn: ResMut<Redrawn>| redrawn.0 = texts.iter().count()).chain());
        app.world_mut().spawn(TextFont::default());
        let stays = app.world_mut().resource_mut::<Assets<Font>>().add(Font::from_bytes(Vec::new()));
        let goes = app.world_mut().resource_mut::<Assets<Font>>().add(Font::from_bytes(Vec::new()));
        let key = FontAtlasKey { id: 1, index: 0, font_size_bits: 18f32.to_bits(), variations_hash: 0, hinting: FontHinting::default(), font_smoothing: FontSmoothing::default() };
        app.update();
        let after = |app: &mut App| {
            app.world_mut().resource_mut::<FontAtlasSet>().entry(key).or_default();
            app.update();
            (app.world().resource::<FontAtlasSet>().len(), app.world().resource::<Redrawn>().0)
        };
        assert_eq!(after(&mut app), (1, 0), "nothing changed");
        app.world_mut().resource_mut::<Assets<Font>>().remove(&goes);
        assert_eq!(after(&mut app), (0, 1));
        assert_eq!(after(&mut app), (1, 0));
        app.world_mut().resource_mut::<UiScale>().0 = 0.8;
        assert_eq!(after(&mut app), (0, 1));
        app.world_mut().resource_mut::<Assets<Font>>().add(Font::from_bytes(Vec::new()));
        assert_eq!(after(&mut app), (1, 0), "a new font takes nothing away");
        assert!(app.world().resource::<Assets<Font>>().contains(&stays));
    }
}
