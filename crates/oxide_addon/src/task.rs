//! Work that takes time.

use crate::Editor;
use oxide_protocol::addon::methods;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often the editor is told how far it is.
const EVERY: Duration = Duration::from_millis(100);

/// Work that goes on: the user sees how far it is and can stop it, which comes as
/// [`crate::Addon::cancel`]. One that is dropped without an end has failed.
#[derive(Clone)]
pub struct Task {
    id: u64,
    editor: Editor,
    state: Arc<Mutex<State>>,
    _last: Arc<Last>,
}

struct State {
    ended: bool,
    said: Option<Instant>,
    stage: String,
}

/// What ends the task when nobody has it any more.
struct Last {
    id: u64,
    editor: Editor,
    state: Arc<Mutex<State>>,
}

impl Drop for Last {
    fn drop(&mut self) {
        if !std::mem::replace(&mut self.state.lock().unwrap().ended, true) {
            self.editor.tell(methods::TASK_FAILED, json!({ "task": self.id, "error": "the add-on stopped working on it" }));
        }
    }
}

impl Task {
    pub(crate) fn new(id: u64, editor: Editor) -> Self {
        let state = Arc::new(Mutex::new(State { ended: false, said: None, stage: String::new() }));
        Self { id, editor: editor.clone(), state: state.clone(), _last: Arc::new(Last { id, editor, state }) }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// `fraction` from 0 to 1, `left` in seconds; `None` when they are not known. It can be
    /// called as often as one likes: the editor is told ten times a second.
    pub fn progress(&self, stage: &str, fraction: Option<f32>, left: Option<f32>) {
        let mut state = self.state.lock().unwrap();
        if state.ended || (state.stage == stage && state.said.is_some_and(|said| said.elapsed() < EVERY)) {
            return;
        }
        state.said = Some(Instant::now());
        state.stage = stage.to_owned();
        self.editor.tell(methods::TASK_UPDATE, json!({ "task": self.id, "stage": stage, "fraction": fraction, "left": left }));
    }

    pub fn done(&self, result: impl Into<Value>) {
        self.end(methods::TASK_DONE, json!({ "task": self.id, "result": result.into() }));
    }

    /// The user stopped it from a panel of the add-on.
    pub fn canceled(&self) {
        self.failed(oxide_protocol::addon::CANCELED);
    }

    pub fn failed(&self, error: impl Into<String>) {
        self.end(methods::TASK_FAILED, json!({ "task": self.id, "error": error.into() }));
    }

    fn end(&self, method: &str, params: Value) {
        if !std::mem::replace(&mut self.state.lock().unwrap().ended, true) {
            self.editor.tell(method, params);
        }
    }
}
