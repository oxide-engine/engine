//! Il renderer di Oxide sopra Bevy.
//!
//! - [`patina`]: illuminazione globale dinamica e riflessioni.
//! - [`visualize`]: i visualizer del viewport (buffer intermedi), condivisi da
//!   tutti i sottosistemi del renderer.
//!
//! I nuclei senza Bevy (`patina::core`) si compilano anche con
//! `default-features = false`: li usa la pipeline degli asset.

pub mod patina;
#[cfg(feature = "bevy")]
pub mod visualize;

#[cfg(feature = "bevy")]
pub use plugin::OxideRenderPlugin;

#[cfg(feature = "bevy")]
mod plugin {
    use bevy::prelude::*;

    /// Tutto il renderer di Oxide: i visualizer e Patina.
    pub struct OxideRenderPlugin {
        /// Materiali opachi deferred per tutte le camere (serve a Patina). Si
        /// spegne con l'argomento `--oxide-forward`, per confronto.
        pub deferred_by_default: bool,
    }

    impl Default for OxideRenderPlugin {
        fn default() -> Self {
            Self { deferred_by_default: !std::env::args().any(|arg| arg == "--oxide-forward") }
        }
    }

    impl Plugin for OxideRenderPlugin {
        fn build(&self, app: &mut App) {
            app.add_plugins((
                crate::visualize::VisualizePlugin,
                crate::patina::PatinaPlugin { deferred_by_default: self.deferred_by_default },
            ));
        }
    }
}
