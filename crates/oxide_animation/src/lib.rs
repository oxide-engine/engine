//! Oxide's animation, on top of Bevy 0.20's (choices in
//! `docs/animation.md`).
//!
//! Bevy samples glTF clips and blends them per bone in parallel
//! (`AnimationGraph`, `AnimationPlayer`); on top of that there are:
//! - data-driven state machines (`.oxanim`, RON, hot-reloaded) with
//!   parameters, conditional transitions and exit time, interruptible
//!   cross-fades;
//! - 1D and 2D blend spaces (Delaunay) with clips in phase;
//! - `Override` layers with bone masks and `Additive` ones (clips converted
//!   into differences from the reference pose);
//! - root motion (from the root bone to the character controller of
//!   `oxide_physics`, or to the `Transform`);
//! - events on clips (steps, hits) as messages and observers, with sound;
//! - two-bone IK, look-at and feet on the physics ground;
//! - retarget between humanoid skeletons;
//! - Asset Editor preview and `oxide.animation.*` BRP methods.
//!
//! Per-entity work runs in parallel (`par_iter_mut`): state machines,
//! driving the `AnimationPlayer`s, root motion removed from the pose, IK.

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
#[cfg(feature = "physics")]
pub mod locomotion;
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
#[cfg(feature = "physics")]
pub use locomotion::CharacterAnimation;
pub use oxide_protocol::animation::{AnimGraphDef, ParamValue};
pub use preview::{AnimPreview, AnimPreviewCamera, PREVIEW_LAYER};

pub mod prelude {
    pub use crate::{AnimNotify, Animator, IkChain, LookAt, RootMotionMode, TwoBoneIk};
    #[cfg(feature = "physics")]
    pub use crate::{CharacterAnimation, FootIk, FootIkLeg};
}

/// Types to keep across hot-restarts (besides those of scenes).
pub fn persistent_type_paths() -> Vec<&'static str> {
    vec![oxide_protocol::animation::ANIMATOR, "oxide_animation::ik::LookAt", "oxide_animation::ik::TwoBoneIk", "oxide_animation::foot_ik::FootIk"]
}

/// The animation systems, in `PostUpdate`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum AnimationControlSystems {
    /// Graphs, links, state machines, `AnimationPlayer`s: before
    /// Bevy samples the clips.
    Drive,
    /// Root motion, IK, look-at, events: after the animation and before
    /// transform propagation.
    Post,
}

/// Where the project's Content is (to write `.oxanim` files from the editor).
/// Set by `oxide_runtime`.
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
        #[cfg(feature = "physics")]
        locomotion::plugin(app);
        if app.is_plugin_added::<bevy::render::RenderPlugin>() {
            preview::plugin(app);
            bone_view::plugin(app);
        }
    }
}
