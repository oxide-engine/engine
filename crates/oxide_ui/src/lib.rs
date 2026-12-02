//! La UI di gioco di Oxide: interfacce descritte da file del Content.
//!
//! - **Documenti `.oxui`** (RON, modello in [`oxide_protocol::ui`]): alberi di
//!   widget con layout flex e griglia, classi di stile, binding ai dati del
//!   gioco e azioni. Si mettono in scena con [`UiRoot`]; si ricaricano a caldo.
//! - **Temi `.oxtheme`**: colori, font, misure e classi di stile riusabili, con
//!   gli stati hover/pressed/focus/disabled/checked.
//! - **Stringhe `.oxloc`**: una tabella per lingua; la lingua è nelle
//!   impostazioni del giocatore ([`GameSettings`]).
//! - **Widget**: testo, immagine (anche 9-slice), bottone, toggle, slider,
//!   barra di progresso, campo di testo, lista scorrevole (anche generata dai
//!   dati), dropdown, schede, finestra, tasto rimappabile.
//! - **Navigazione** con tastiera e gamepad tramite le azioni di input del
//!   gameplay framework (contesto `ui`), focus e schermate impilate.
//! - **Scala** per DPI e risoluzione ([`UiScaling`]); **UI nel mondo** sopra
//!   le entità ([`UiWorldAnchor`]).
//! - **Schermate standard** ([`screens`]): menu principale, pausa,
//!   impostazioni, salvataggi, HUD.
//!
//! È costruita su `bevy_ui` e `bevy_ui_widgets` (vedi `docs/ui.md`).
//! `oxide_runtime` la aggiunge con la feature `ui`, attiva di default.

pub mod actions;
pub mod assets;
pub mod binding;
mod brp;
mod builtin;
mod build;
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
pub use root::{UiCommandsExt, UiRoot, UiRootState, UiScreen, UiTree, UiWidget};
pub use settings::{GameSettings, GraphicsQuality, SettingsFile};
pub use world::{UiScaling, UiWorldAnchor};

/// Configurazione della UI.
#[derive(Resource, Debug, Clone)]
pub struct UiConfig {
    /// Cartella delle tabelle di stringhe nel Content.
    pub locale_dir: String,
    /// Tema dei documenti che non ne indicano uno.
    pub default_theme: String,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self { locale_dir: "ui/locale".into(), default_theme: "ui/theme.oxtheme".into() }
    }
}

/// Gli insiemi di sistemi della UI, in `PostUpdate` prima del layout di `bevy_ui`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum UiSystems {
    /// Input di navigazione e azioni (in `Update`).
    Input,
    /// Costruzione degli alberi dai documenti.
    Build,
    /// Binding, stati e stili.
    Sync,
}

/// Tutta la UI.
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
                preview::plugin,
                screens::plugin,
            ));
    }
}

/// Tutto quello che serve a un gioco.
pub mod prelude {
    pub use crate::assets::UiAppExt;
    pub use crate::model::{UiAction, UiDocument, Widget, WidgetKind};
    pub use crate::root::{UiCommandsExt, UiRoot, UiScreen};
    pub use crate::screens::StandardScreens;
    pub use crate::settings::{GameSettings, GraphicsQuality};
    pub use crate::world::{UiScaling, UiWorldAnchor};
    pub use crate::{Localization, OxideUiPlugin, UiEvent, UiFocus};
}
