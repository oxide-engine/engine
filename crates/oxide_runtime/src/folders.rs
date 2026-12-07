//! Le cartelle dell'Outliner, come quelle di Unreal: servono solo a tenere in
//! ordine il livello nell'editor. Un'entità radice ricorda la sua cartella
//! ([`EditorFolder`], salvato con il livello); gerarchia, trasformazioni e
//! gioco non cambiano. Le cartelle vuote vivono solo nell'editor.

use bevy::prelude::*;

/// La cartella dell'Outliner in cui sta un'entità radice: un percorso con `/`
/// (`Enemies/Guards`). Sui figli non conta: seguono il genitore.
#[derive(Component, Reflect, Clone, Default, Debug, PartialEq, Eq)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct EditorFolder {
    pub path: String,
}

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<EditorFolder>();
}
