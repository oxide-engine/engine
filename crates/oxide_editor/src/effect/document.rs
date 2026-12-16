//! The document of an effect: the model, the text of the file and the undo
//! steps. It is edited from the modules or as text; what is not saved is the
//! draft of the document, as with the other text assets.

use crate::panels::asset_document;
use oxide_render::effect_model::EffectDef;
use oxide_render::material_graph::core::Value;
use std::path::{Path, PathBuf};

const MAX_UNDO: usize = 200;

#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    model: EffectDef,
    text: String,
}

pub struct Document {
    pub path: String,
    file: PathBuf,
    now: Snapshot,
    saved: Snapshot,
    /// Why the text is not a valid effect: the model stays the last good one.
    pub error: Option<String>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// The draft we left behind: if it disappears, someone else saved or discarded it.
    drafted: bool,
}

/// The comments at the top of the file: they stay even when saving from the modules.
fn header(text: &str) -> &str {
    let end = text.split_inclusive('\n').take_while(|line| line.trim_start().starts_with("//") || line.trim().is_empty()).map(str::len).sum();
    &text[..end]
}

impl Document {
    pub fn open(path: &str, content: &Path) -> anyhow::Result<Self> {
        let file = content.join(path);
        let text = std::fs::read_to_string(&file)?;
        Ok(Self::from_text(path, file, text))
    }

    pub fn from_text(path: &str, file: PathBuf, text: String) -> Self {
        let (model, error) = match EffectDef::from_ron(&text) {
            Ok(model) => (model, None),
            Err(error) => (EffectDef::default(), Some(error.to_string())),
        };
        let now = Snapshot { model, text };
        Self { path: path.to_owned(), file, saved: now.clone(), now, error, undo: Vec::new(), redo: Vec::new(), drafted: false }
    }

    pub fn model(&self) -> &EffectDef {
        &self.now.model
    }

    /// The effect as it is in the file.
    pub fn saved(&self) -> &EffectDef {
        &self.saved.model
    }

    pub fn text(&self) -> &str {
        &self.now.text
    }

    pub fn is_dirty(&self) -> bool {
        self.now.text != self.saved.text
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// The start of an edit: a whole drag is a single step.
    pub fn checkpoint(&mut self) {
        self.undo.push(self.now.clone());
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// The edit is over: if it changed nothing it leaves no step.
    pub fn settle(&mut self) {
        if self.undo.last() == Some(&self.now) {
            self.undo.pop();
        }
    }

    /// Changes a field, without an undo step. An invalid text is fixed first
    /// as text: here it would be lost.
    pub fn set_live(&mut self, field: &str, value: &Value) -> bool {
        if self.error.is_some() {
            return false;
        }
        let mut model = self.now.model.clone();
        if !model.set(field, value) {
            return false;
        }
        // Ranges stay ordered: one end pushes the other.
        if let (Some(Value::Vec2(before)), Some(Value::Vec2(mut range))) = (self.now.model.get(field), model.get(field))
            && range[0] > range[1]
        {
            let moved = if before[0] != range[0] { range[0] } else { range[1] };
            range = [moved, moved];
            model.set(field, &Value::Vec2(range));
        }
        self.put(model);
        true
    }

    pub fn set(&mut self, field: &str, value: &Value) -> bool {
        let before = self.now.clone();
        let done = self.set_live(field, value);
        self.record(before);
        done
    }

    /// A change to the stack of modules, with its undo step. `None` if it
    /// cannot be done (or the text is not valid).
    pub fn edit_stack<T>(&mut self, edit: impl FnOnce(&mut EffectDef) -> Option<T>) -> Option<T> {
        if self.error.is_some() {
            return None;
        }
        let before = self.now.clone();
        let mut model = self.now.model.clone();
        let done = edit(&mut model)?;
        self.put(model);
        self.record(before);
        Some(done)
    }

    fn put(&mut self, model: EffectDef) {
        if model == self.now.model {
            return;
        }
        // Back to the file: its text, with the comments and the order of before.
        self.now.text =
            if model == self.saved.model { self.saved.text.clone() } else { format!("{}{}\n", header(&self.now.text), model.to_ron()) };
        self.now.model = model;
    }

    /// The hand-written text. If it is not valid the model stays as it was.
    pub fn set_text(&mut self, text: String) {
        match EffectDef::from_ron(&text) {
            Ok(model) => {
                self.now.model = model;
                self.error = None;
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        self.now.text = text;
    }

    /// A whole new text, with its undo step.
    pub fn replace_text(&mut self, text: String) {
        let before = self.now.clone();
        self.set_text(text);
        self.record(before);
    }

    fn restore(&mut self, snapshot: Snapshot) {
        self.error = EffectDef::from_ron(&snapshot.text).err().map(|error| error.to_string());
        self.now = snapshot;
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else { return false };
        self.redo.push(self.now.clone());
        self.restore(previous);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(self.now.clone());
        self.restore(next);
        true
    }

    /// Goes back to the saved file (it can be undone).
    pub fn revert(&mut self) {
        let before = self.now.clone();
        self.restore(self.saved.clone());
        self.record(before);
    }

    /// An undo step, if something changed.
    fn record(&mut self, before: Snapshot) {
        if before != self.now {
            self.undo.push(before);
            self.redo.clear();
        }
    }

    pub fn mark_saved(&mut self) {
        self.saved = self.now.clone();
        self.drafted = false;
    }

    /// Keeps the document's draft equal to what is shown. `true` if the
    /// modified dot changed.
    pub fn sync_draft(&mut self) -> bool {
        let before = asset_document::is_dirty(&self.path);
        if self.drafted && !before {
            // Saved or discarded by others (closing, Save All, control API).
            self.drafted = false;
            match std::fs::read_to_string(&self.file) {
                Ok(disk) if disk == self.now.text => self.saved = self.now.clone(),
                Ok(disk) => self.load(disk),
                Err(_) => {}
            }
        }
        let dirty = self.is_dirty();
        if dirty {
            asset_document::set_draft(&self.path, self.now.text.clone());
        } else {
            asset_document::discard_draft(&self.path);
        }
        self.drafted = dirty;
        before != dirty
    }

    fn load(&mut self, text: String) {
        let fresh = Self::from_text(&self.path, self.file.clone(), text);
        *self = fresh;
    }

    /// The file changed outside here (Particles panel, another editor):
    /// with no edits in progress we follow it.
    pub fn follow_file(&mut self) -> bool {
        if self.is_dirty() {
            return false;
        }
        match std::fs::read_to_string(&self.file) {
            Ok(disk) if disk != self.saved.text && !disk.trim().is_empty() => {
                self.load(disk);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(text: &str) -> Document {
        Document::from_text("a.oxfx", PathBuf::new(), text.to_owned())
    }

    #[test]
    fn comments_survive_and_returning_to_the_file_is_not_a_change() {
        let mut doc = document("// Fire.
(
    modules: [SpawnRate(rate: 10.0)], // ten
)
");
        assert!(doc.set("spawn_rate", &Value::Float(20.0)) && doc.is_dirty());
        assert!(doc.text().starts_with("// Fire.
("));
        assert_eq!(EffectDef::from_ron(doc.text()).unwrap().spawn_rate(), 20.0);
        assert!(doc.set("spawn_rate.rate", &Value::Float(10.0)));
        assert!(!doc.is_dirty() && doc.text().contains("// ten"));
        assert!(doc.undo() && doc.model().spawn_rate() == 20.0 && doc.undo() && !doc.undo());
        assert!(!doc.is_dirty() && doc.redo() && doc.is_dirty());
    }

    #[test]
    fn a_drag_is_one_step_and_ranges_stay_ordered() {
        let mut doc = document("(modules: [Velocity(speed: (1.0, 2.0))])");
        doc.checkpoint();
        for x in [1.5, 2.5, 3.0] {
            doc.set_live("velocity.speed", &Value::Vec2([x, 2.0]));
        }
        doc.settle();
        assert_eq!(doc.model().get("velocity.speed"), Some(Value::Vec2([3.0, 3.0])));
        doc.set("velocity.speed", &Value::Vec2([3.0, 0.5]));
        assert_eq!(doc.model().get("velocity.speed"), Some(Value::Vec2([0.5, 0.5])));
        doc.undo();
        doc.undo();
        assert_eq!(doc.model().get("velocity.speed"), Some(Value::Vec2([1.0, 2.0])));
        // A click that changes nothing leaves no step.
        doc.set("velocity.speed", &Value::Vec2([1.0, 2.0]));
        assert!(!doc.can_undo());
    }

    #[test]
    fn stack_changes_are_steps() {
        let mut doc = document("(modules: [Drag(amount: 1.0)])");
        assert_eq!(doc.edit_stack(|def| def.add_module("gravity", None)), Some(1));
        assert_eq!(doc.edit_stack(|def| def.add_module("no such module", None)), None);
        assert_eq!(doc.model().module_ids(), ["drag", "gravity"]);
        assert!(doc.undo() && doc.model().modules.len() == 1 && !doc.can_undo());
    }

    #[test]
    fn broken_text_keeps_the_last_good_effect() {
        let mut doc = document("(modules: [Drag(amount: 1.0)])");
        doc.set_text("(modules: [".into());
        assert!(doc.error.is_some() && doc.is_dirty() && doc.model().get("drag") == Some(Value::Float(1.0)));
        assert!(doc.edit_stack(|def| def.add_module("gravity", None)).is_none());
        doc.set_text("(modules: [Drag(amount: 2.0)])".into());
        assert!(doc.error.is_none() && doc.model().get("drag") == Some(Value::Float(2.0)));
        doc.revert();
        assert!(!doc.is_dirty() && doc.model().get("drag") == Some(Value::Float(1.0)));
        assert!(document("not an effect").error.is_some());
    }
}
