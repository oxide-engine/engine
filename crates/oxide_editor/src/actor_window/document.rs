//! The document of an actor: the text its objects make when they are saved, and the undo
//! steps. The objects live in the game; whoever changes them (Details, the gizmo, the
//! control API), the text of after becomes a step here.

use crate::panels::asset_document;

const MAX_UNDO: usize = 200;

/// The objects, and the keys of those that were selected.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Step {
    pub text: String,
    pub selection: Vec<String>,
}

pub struct Document {
    pub path: String,
    /// `None` until the game has opened the actor the first time.
    now: Option<Step>,
    saved: String,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// The draft we left behind: if it disappears, someone else saved or discarded it.
    drafted: bool,
}

impl Document {
    pub fn new(path: &str) -> Self {
        Self { path: path.to_owned(), now: None, saved: String::new(), undo: Vec::new(), redo: Vec::new(), drafted: false }
    }

    /// The objects to open again after the game restarted.
    pub fn text(&self) -> Option<&str> {
        self.now.as_ref().map(|now| now.text.as_str())
    }

    /// The game read the file.
    pub fn opened(&mut self, text: String) {
        self.saved.clone_from(&text);
        self.now = Some(Step { text, selection: Vec::new() });
        self.undo.clear();
        self.redo.clear();
    }

    /// The objects are like this now. `true` if something changed.
    pub fn update(&mut self, text: String, selection: Vec<String>) -> bool {
        let Some(now) = &mut self.now else { return false };
        if now.text == text {
            now.selection = selection;
            return false;
        }
        self.undo.push(std::mem::replace(now, Step { text, selection }));
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
        true
    }

    /// What the objects go back to; the game opens it.
    pub fn undo(&mut self) -> Option<Step> {
        let previous = self.undo.pop()?;
        self.redo.extend(self.now.replace(previous));
        self.now.clone()
    }

    pub fn redo(&mut self) -> Option<Step> {
        let next = self.redo.pop()?;
        self.undo.extend(self.now.replace(next));
        self.now.clone()
    }

    /// Back to the file, with an undo step.
    pub fn revert(&mut self) -> Option<Step> {
        self.is_dirty().then(|| self.update(self.saved.clone(), Vec::new()));
        self.now.clone()
    }

    pub fn is_dirty(&self) -> bool {
        self.now.as_ref().is_some_and(|now| now.text != self.saved)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn mark_saved(&mut self) {
        self.saved = self.now.as_ref().map(|now| now.text.clone()).unwrap_or_default();
        self.drafted = false;
    }

    /// Keeps the draft of the document equal to its objects. `true` if the dot of the
    /// unsaved changes comes or goes.
    pub fn sync_draft(&mut self) -> bool {
        let before = asset_document::is_dirty(&self.path);
        if self.drafted && !before {
            // Save All, the question at closing, the control API.
            self.mark_saved();
        }
        self.drafted = self.is_dirty();
        match (&self.now, self.drafted) {
            (Some(now), true) => asset_document::set_draft(&self.path, now.text.clone()),
            _ => asset_document::discard_draft(&self.path),
        }
        before != self.drafted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_of_an_actor() {
        let mut doc = Document::new("doors/undo-test.oxactor");
        assert!(!doc.update("a".into(), vec![]) && doc.text().is_none() && !doc.is_dirty());
        doc.opened("a".into());
        assert!(!doc.update("a".into(), vec!["2".into()]) && !doc.can_undo());
        assert!(doc.update("b".into(), vec!["3".into()]) && doc.is_dirty());
        assert_eq!(doc.undo().unwrap(), Step { text: "a".into(), selection: vec!["2".into()] });
        assert!(!doc.is_dirty() && !doc.can_undo() && doc.undo().is_none());
        assert_eq!(doc.redo().unwrap().text, "b");
        doc.mark_saved();
        assert!(!doc.is_dirty());
        doc.update("c".into(), vec![]);
        assert_eq!(doc.revert().unwrap().text, "b");
        assert!(!doc.is_dirty() && doc.undo().unwrap().text == "c");
    }

    #[test]
    fn a_save_from_elsewhere_is_seen() {
        let mut doc = Document::new("doors/draft-test.oxactor");
        doc.opened("a".into());
        doc.update("b".into(), vec![]);
        assert!(doc.sync_draft() && asset_document::is_dirty(&doc.path));
        asset_document::discard_draft(&doc.path);
        doc.sync_draft();
        assert!(!doc.is_dirty());
    }
}
