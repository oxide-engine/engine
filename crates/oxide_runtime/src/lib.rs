//! Il runtime di Oxide: ciò che un gioco importa.
//!
//! ```no_run
//! use bevy::prelude::*;
//! use oxide_runtime::OxidePlugins;
//!
//! App::new().add_plugins(OxidePlugins::new("Il mio gioco")).run();
//! ```

pub mod assets;
pub mod diagnostics;

use bevy::app::PluginGroupBuilder;
use bevy::log::LogPlugin;
use bevy::prelude::*;
use oxide_protocol::LaunchArgs;
use oxide_remote::OxideRemotePlugin;

/// I plugin di Bevy più quelli dell'engine. Lo stesso eseguibile gira sia da
/// solo sia dentro l'editor: la differenza la fanno gli argomenti di avvio.
pub struct OxidePlugins {
    title: String,
}

impl OxidePlugins {
    pub fn new(title: impl Into<String>) -> Self {
        Self { title: title.into() }
    }
}

impl PluginGroup for OxidePlugins {
    fn build(self) -> PluginGroupBuilder {
        let launch = LaunchArgs::from_env();
        let hosted = launch.parent_hwnd.is_some();
        // Prima di LogPlugin: il layer del file deve trovare il file già aperto.
        diagnostics::init(&self.title, hosted);
        DefaultPlugins
            .build()
            .set(LogPlugin { custom_layer: diagnostics::file_layer, ..default() })
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: self.title,
                    // Dentro l'editor la finestra nasce nascosta e senza bordi:
                    // diventa visibile solo dopo l'aggancio al viewport.
                    decorations: !hosted,
                    visible: !hosted,
                    ..default()
                }),
                ..default()
            })
            .add(OxideRemotePlugin { launch })
            .add(diagnostics::DebugPanicPlugin)
    }
}
