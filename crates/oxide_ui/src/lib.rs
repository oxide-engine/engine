//! Oxide's game UI: interfaces described by Content files.
//!
//! - **`.oxui` documents** (RON, model in [`oxide_protocol::ui`]): widget
//!   trees with flex and grid layout, style classes, bindings to the game's
//!   data and actions. They are staged with [`UiRoot`]; they hot-reload.
//! - **`.oxtheme` themes**: reusable colours, fonts, measures and style classes, with
//!   hover/pressed/focus/disabled/checked states.
//! - **`.oxloc` strings**: one table per language; the language is in the
//!   player's settings ([`GameSettings`]).
//! - **Widgets**: text, image (also 9-slice), button, toggle, slider,
//!   progress bar, text field, scrolling list (also generated from
//!   data), dropdown, tabs, window, remappable key.
//! - **Navigation** with keyboard and gamepad through the input actions of the
//!   gameplay framework (`ui` context), focus and stacked screens.
//! - **Scale** for DPI and resolution ([`UiScaling`]); **UI in the world** above
//!   entities ([`UiWorldAnchor`]).
//! - **Standard screens** ([`screens`]): main menu, pause,
//!   settings, saves, HUD.
//!
//! It is built on `bevy_ui` and `bevy_ui_widgets` (see `docs/ui.md`).
//! `oxide_runtime` adds it with the `ui` feature, on by default.

pub mod actions;
pub mod assets;
pub mod binding;
mod brp;
mod builtin;
mod build;
mod font_memory;
pub mod locale;
pub mod nav;
pub mod preview;
pub mod root;
pub mod screens;
pub mod settings;
pub mod style;
pub mod widgets;
pub mod world;

use bevy::prelude::*;

pub use actions::{UiActionQueue, UiEvent};
pub use assets::{StringTableAsset, UiAppExt, UiContent, UiDocumentAsset, UiThemeAsset};
pub use binding::UiValue;
pub use brp::register_methods;
pub use locale::Localization;
pub use nav::UiFocus;
pub use oxide_protocol::ui as model;
pub use root::{UiCommandsExt, UiMouseOnly, UiPlayer, UiRoot, UiRootState, UiScreen, UiTree, UiWidget};
pub use settings::{GameSettings, GraphicsQuality, SettingsFile};
pub use world::{UiNotFor, UiScaling, UiWorldAnchor};

/// UI configuration.
#[derive(Resource, Debug, Clone)]
pub struct UiConfig {
    /// Folder of the string tables in the Content.
    pub locale_dir: String,
    /// Theme of documents that do not specify one.
    pub default_theme: String,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self { locale_dir: "ui/locale".into(), default_theme: "ui/theme.oxtheme".into() }
    }
}

/// The UI system sets, in `PostUpdate` before `bevy_ui` layout.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum UiSystems {
    /// Navigation input and actions (in `Update`).
    Input,
    /// Construction of trees from documents.
    Build,
    /// Bindings, states and styles.
    Sync,
}

/// The whole UI.
#[derive(Default)]
pub struct OxideUiPlugin;

impl Plugin for OxideUiPlugin {
    fn build(&self, app: &mut App) {
        assets::embed_builtin(app);
        app.init_asset::<UiDocumentAsset>()
            .init_asset::<UiThemeAsset>()
            .init_asset::<StringTableAsset>()
            .register_asset_loader(assets::UiDocumentLoader)
            .register_asset_loader(assets::UiThemeLoader)
            .register_asset_loader(assets::StringTableLoader)
            .init_resource::<UiConfig>()
            .init_resource::<UiContent>()
            .init_resource::<Localization>()
            .init_resource::<binding::TypeLookup>()
            .configure_sets(Update, UiSystems::Input)
            .configure_sets(
                PostUpdate,
                (UiSystems::Build, UiSystems::Sync).chain().before(bevy::ui::UiSystems::Prepare),
            )
            .add_systems(Startup, locale::load_tables)
            .add_systems(PreUpdate, locale::watch_tables)
            .add_plugins((
                root::plugin,
                widgets::plugin,
                actions::plugin,
                nav::plugin,
                settings::plugin,
                world::plugin,
                font_memory::plugin,
                preview::plugin,
                screens::plugin,
            ));
    }
}

/// Everything a game needs.
pub mod prelude {
    pub use crate::assets::UiAppExt;
    pub use crate::model::{UiAction, UiDocument, Widget, WidgetKind};
    pub use crate::root::{UiCommandsExt, UiMouseOnly, UiPlayer, UiRoot, UiScreen};
    pub use crate::screens::StandardScreens;
    pub use crate::settings::{GameSettings, GraphicsQuality};
    pub use crate::world::{UiNotFor, UiScaling, UiWorldAnchor};
    pub use crate::{Localization, OxideUiPlugin, UiEvent, UiFocus};
}
