//! Annulla/ripeti come log di comandi.
//!
//! Ogni modifica al mondo fatta dall'editor (inspector, gizmo) diventa un
//! [`Edit`] con il valore prima e dopo. Annullare riscrive il valore "prima",
//! ripetere quello "dopo". Il log non parla con il gioco: restituisce la
//! scrittura da fare, e la sessione la esegue via BRP.

use serde_json::Value;

/// Una scrittura su un campo di un componente.
#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    pub label: String,
    pub entity: u64,
    /// Nome completo del tipo del componente.
    pub component: String,
    /// Percorso di reflection dentro il componente; vuoto per l'intero componente.
    pub path: String,
    pub before: Value,
    pub after: Value,
}

/// La scrittura da eseguire per annullare o ripetere.
#[derive(Debug, Clone, PartialEq)]
pub struct Write {
    pub entity: u64,
    pub component: String,
    pub path: String,
    pub value: Value,
}

#[derive(Default)]
pub struct UndoLog {
    done: Vec<Edit>,
    undone: Vec<Edit>,
}

/// Oltre questo numero di passi i più vecchi si dimenticano.
const LIMIT: usize = 500;

impl UndoLog {
    /// Registra una modifica già applicata. Cancella la storia da ripetere.
    pub fn record(&mut self, edit: Edit) {
        if edit.before == edit.after {
            return;
        }
        self.undone.clear();
        if self.done.len() == LIMIT {
            self.done.remove(0);
        }
        self.done.push(edit);
    }

    pub fn undo(&mut self) -> Option<(String, Write)> {
        let edit = self.done.pop()?;
        let write = Write {
            entity: edit.entity,
            component: edit.component.clone(),
            path: edit.path.clone(),
            value: edit.before.clone(),
        };
        let label = edit.label.clone();
        self.undone.push(edit);
        Some((label, write))
    }

    pub fn redo(&mut self) -> Option<(String, Write)> {
        let edit = self.undone.pop()?;
        let write = Write {
            entity: edit.entity,
            component: edit.component.clone(),
            path: edit.path.clone(),
            value: edit.after.clone(),
        };
        let label = edit.label.clone();
        self.done.push(edit);
        Some((label, write))
    }

    pub fn can_undo(&self) -> bool {
        !self.done.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty()
    }

    /// Dopo il caricamento di una scena o il riavvio del gioco le entità
    /// registrate non esistono più.
    pub fn clear(&mut self) {
        self.done.clear();
        self.undone.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn edit(path: &str, before: Value, after: Value) -> Edit {
        Edit {
            label: "Modifica".into(),
            entity: 1,
            component: "T".into(),
            path: path.into(),
            before,
            after,
        }
    }

    #[test]
    fn undo_and_redo_swap_values() {
        let mut log = UndoLog::default();
        log.record(edit(".x", json!(0), json!(5)));
        let (_, write) = log.undo().unwrap();
        assert_eq!(write.value, json!(0));
        assert!(log.undo().is_none());
        let (_, write) = log.redo().unwrap();
        assert_eq!(write.value, json!(5));
        assert!(log.redo().is_none());
    }

    #[test]
    fn a_new_edit_drops_the_redo_history() {
        let mut log = UndoLog::default();
        log.record(edit(".x", json!(0), json!(1)));
        log.undo();
        log.record(edit(".y", json!(0), json!(2)));
        assert!(!log.can_redo());
    }

    #[test]
    fn no_op_edits_are_ignored() {
        let mut log = UndoLog::default();
        log.record(edit(".x", json!(1), json!(1)));
        assert!(!log.can_undo());
    }
}
