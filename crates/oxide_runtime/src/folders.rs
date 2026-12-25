//! The Outliner folders, like Unreal's: they serve only to keep the
//! level tidy in the editor. A root entity remembers its folder
//! ([`EditorFolder`], saved with the level); hierarchy, transforms and
//! game do not change. Empty folders live only in the editor.

use bevy::prelude::*;

/// The Outliner folder an entity root is in: a path with `/`
/// (`Enemies/Guards`). It does not count on children: they follow the parent.
#[derive(Component, Reflect, Clone, Default, Debug, PartialEq, Eq)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct EditorFolder {
    pub path: String,
}

pub(crate) const FOLDER_TYPE: &str = "oxide_runtime::folders::EditorFolder";

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<EditorFolder>();
}
