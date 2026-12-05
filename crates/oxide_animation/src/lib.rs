//! L'animazione di Oxide, sopra quella di Bevy 0.20 (scelte in
//! `docs/animation.md`).
//!
//! Bevy campiona le clip glTF e le mescola per osso in parallelo
//! (`AnimationGraph`, `AnimationPlayer`); qui sopra ci sono:
//! - macchine a stati data-driven (`.oxanim`, RON, ricaricate a caldo) con
//!   parametri, transizioni a condizioni e tempo d'uscita, dissolvenze
//!   incrociate interrompibili;
//! - blend space 1D e 2D (Delaunay) con le clip in fase;
//! - layer `Override` con maschere di ossa e `Additive` (clip convertite in
//!   differenze dalla posa di riferimento);
//! - root motion (dall'osso radice al character controller di
//!   `oxide_physics`, o al `Transform`);
//! - eventi sulle clip (passi, colpi) come messaggi e observer, con suono;
//! - IK a due ossa, look-at e piedi sul suolo della fisica;
//! - retarget fra scheletri umanoidi;
//! - anteprima dell'Asset Editor e metodi BRP `oxide.animation.*`.
//!
//! Il lavoro per entità gira in parallelo (`par_iter_mut`): macchine a stati,
//! pilotaggio degli `AnimationPlayer`, root motion tolto dalla posa, IK.

pub mod animator;
pub mod asset;
pub mod blend;
pub mod bone_view;
pub mod brp;
pub mod compile;
pub mod curves;
#[cfg(feature = "physics")]
pub mod foot_ik;
pub mod ik;
pub mod library;
pub mod machine;
pub mod preview;
pub mod retarget;
pub mod skeleton;
#[cfg(test)]
mod tests;

use bevy::app::AnimationSystems;
use bevy::prelude::*;
use std::path::PathBuf;

pub use animator::{AnimNotify, AnimParam, AnimValue, Animator, AnimatorRuntime, RootMotionMode};
pub use asset::{AnimGraphAsset, AnimGraphLoader};
pub use brp::register_methods;
pub use ik::{IkChain, LookAt, TwoBoneIk};
#[cfg(feature = "physics")]
pub use foot_ik::{FootIk, FootIkLeg};
pub use library::AnimGraphLibrary;
pub use oxide_protocol::animation::{AnimGraphDef, ParamValue};
pub use preview::{AnimPreview, AnimPreviewCamera, PREVIEW_LAYER};

pub mod prelude {
    pub use crate::{AnimNotify, Animator, IkChain, LookAt, RootMotionMode, TwoBoneIk};
    #[cfg(feature = "physics")]
    pub use crate::{FootIk, FootIkLeg};
}

/// Tipi da conservare negli hot-restart (oltre a quelli delle scene).
pub fn persistent_type_paths() -> Vec<&'static str> {
    vec![oxide_protocol::animation::ANIMATOR, "oxide_animation::ik::LookAt", "oxide_animation::ik::TwoBoneIk", "oxide_animation::foot_ik::FootIk"]
}

/// I sistemi dell'animazione, in `PostUpdate`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum AnimationControlSystems {
    /// Grafi, collegamenti, macchine a stati, `AnimationPlayer`: prima che
    /// Bevy campioni le clip.
    Drive,
    /// Root motion, IK, look-at, eventi: dopo l'animazione e prima della
    /// propagazione dei transform.
    Post,
}

/// Dove sta il Content del progetto (per scrivere i `.oxanim` dall'editor).
/// Lo imposta `oxide_runtime`.
#[derive(Resource, Default, Clone)]
pub struct AnimationContent {
    pub content_dir: Option<PathBuf>,
}

#[derive(Default)]
pub struct OxideAnimationPlugin;

impl Plugin for OxideAnimationPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<bevy::animation::AnimationPlugin>() {
            app.add_plugins(bevy::animation::AnimationPlugin);
        }
        app.init_asset::<AnimGraphAsset>()
            .init_asset_loader::<AnimGraphLoader>()
            .register_type::<Animator>()
            .register_type::<AnimParam>()
            .register_type::<AnimValue>()
            .register_type::<RootMotionMode>()
            .register_type::<TwoBoneIk>()
            .register_type::<IkChain>()
            .register_type::<LookAt>()
            .init_resource::<AnimGraphLibrary>()
            .init_resource::<library::GraphRequests>()
            .init_resource::<AnimationContent>()
            .add_message::<AnimNotify>()
            .configure_sets(
                PostUpdate,
                (
                    AnimationControlSystems::Drive.before(AnimationSystems),
                    AnimationControlSystems::Post.after(AnimationSystems).before(TransformSystems::Propagate),
                ),
            )
            .add_systems(
                PostUpdate,
                (
                    (animator::request_graphs, library::drive_library, animator::bind_animators, animator::update_animators, animator::drive_players)
                        .chain()
                        .in_set(AnimationControlSystems::Drive),
                    (animator::strip_root_motion, animator::apply_root_motion, ik::solve_ik, animator::emit_events)
                        .chain()
                        .in_set(AnimationControlSystems::Post),
                ),
            );
        #[cfg(feature = "physics")]
        app.register_type::<foot_ik::FootIk>().register_type::<foot_ik::FootIkLeg>().add_systems(
            PostUpdate,
            foot_ik::solve_foot_ik.after(animator::apply_root_motion).before(ik::solve_ik).in_set(AnimationControlSystems::Post),
        );
        if app.is_plugin_added::<bevy::render::RenderPlugin>() {
            preview::plugin(app);
            bone_view::plugin(app);
        }
    }
}
