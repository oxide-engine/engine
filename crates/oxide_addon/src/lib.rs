//! To write an add-on for the editor (`docs/addons.md`).
//!
//! An add-on is a type that implements [`Addon`], given to [`run`]: its functions are called
//! one at a time, from the thread of `run`. What it wants from the editor goes through
//! [`Editor`], which is cheap to clone and can go to other threads: long work belongs there.
//!
//! ```no_run
//! use oxide_addon::{Addon, CommandRun, Editor, Reply, view};
//!
//! struct Hello;
//!
//! impl Addon for Hello {
//!     fn command(&mut self, run: CommandRun, reply: Reply, editor: &Editor) {
//!         editor.toast("Hello", run.args["name"].as_str().unwrap_or("you"));
//!         reply.ok("done");
//!     }
//!
//!     fn show(&mut self, panel: &str, document: Option<&str>, editor: &Editor) {
//!         editor.set_panel(panel, document, view::column([view::title("Hello"), view::button("hi", "Say Hi")]));
//!     }
//! }
//!
//! fn main() {
//!     oxide_addon::run(|_hello, _editor| Hello);
//! }
//! ```
//!
//! The standard output belongs to the protocol: use [`Editor::log`] or `eprintln!`, which goes
//! in the Output Log.

use oxide_protocol::addon::{DocumentEdit, MAX_LINE, Message, PanelRef, PanelSet, methods};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::HashMap;
use std::io::{BufRead as _, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub mod clip;
pub mod task;
pub mod view;

pub use oxide_protocol::addon::{
    CommandRun, DocumentText, DownloadState, DownloadStatus, Hello, PanelEvent, ProjectPaths, color, is_inside_path, view as elements, view::Element,
};
pub use serde_json;
pub use task::Task;

/// What an add-on does. Everything has a default that does nothing.
#[allow(unused_variables)]
pub trait Addon {
    /// One of its commands. The answer goes through `reply`, now or later, from any thread.
    fn command(&mut self, run: CommandRun, reply: Reply, editor: &Editor) {
        reply.error(format!("the command \"{}\" does nothing yet", run.command));
    }

    /// A panel is on the screen: it is time to send its view.
    fn show(&mut self, panel: &str, document: Option<&str>, editor: &Editor) {}

    fn hide(&mut self, panel: &str, document: Option<&str>, editor: &Editor) {}

    /// The user did something in a panel.
    fn event(&mut self, event: PanelEvent, editor: &Editor) {}

    /// A document of the add-on was opened, or its content changed: undo, redo, revert, the
    /// file on the disk. Views follow from it.
    fn document(&mut self, document: DocumentText, editor: &Editor) {}

    fn document_closed(&mut self, document: &str, editor: &Editor) {}

    /// The user, or an agent, wants to stop a task.
    fn cancel(&mut self, task: u64, editor: &Editor) {}

    fn settings(&mut self, settings: serde_json::Map<String, Value>, editor: &Editor) {}

    fn project(&mut self, project: Option<ProjectPaths>, editor: &Editor) {}

    /// The selection in the level: the ids of the objects.
    fn selection(&mut self, entities: Vec<u64>, editor: &Editor) {}

    fn downloads(&mut self, downloads: Vec<DownloadState>, editor: &Editor) {}

    /// The editor is closing the add-on: there are a few seconds.
    fn shutdown(&mut self) {}
}

type Waiting = Arc<Mutex<HashMap<u64, Sender<Result<Value, String>>>>>;

thread_local! {
    /// The gesture that [`Addon::event`] is told of. Only its own thread has it: what another
    /// one does in the meantime is not of the hand.
    static GESTURE: Cell<Option<u64>> = const { Cell::new(None) };
}

/// The editor, seen from the add-on.
#[derive(Clone)]
pub struct Editor {
    lines: Sender<String>,
    waiting: Waiting,
    next: Arc<AtomicU64>,
}

/// How long the editor may take to answer: an import can be long.
const PATIENCE: Duration = Duration::from_secs(600);

impl Editor {
    fn new(lines: Sender<String>) -> Self {
        Self { lines, waiting: Waiting::default(), next: Arc::new(AtomicU64::new(1)) }
    }

    fn send(&self, message: &Message) {
        // If the editor is gone the loop ends by itself.
        let _ = self.lines.send(message.line());
    }

    /// Tells the editor something, with no answer.
    pub fn tell(&self, method: &str, params: Value) {
        self.send(&Message::news(method, params));
    }

    /// A request whose answer comes in the channel.
    pub fn ask(&self, method: &str, params: Value) -> Receiver<Result<Value, String>> {
        let (sender, receiver) = channel();
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.waiting.lock().unwrap().insert(id, sender);
        self.send(&Message::request(id, method, params));
        receiver
    }

    /// Calls a method of the control API of the editor (`oxide editor help`) and waits for the
    /// answer. The editor answers while the functions of [`Addon`] run too, but nothing else
    /// of the add-on goes on in the meantime: long calls belong in a thread.
    pub fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.ask(method, params).recv_timeout(PATIENCE).unwrap_or_else(|_| Err(format!("the editor did not answer to {method}")))
    }

    /// [`Editor::call`], with an answer that is read into a type.
    pub fn get<T: DeserializeOwned>(&self, method: &str, params: Value) -> Result<T, String> {
        serde_json::from_value(self.call(method, params)?).map_err(|error| format!("{method}: {error}"))
    }

    /// What a panel shows from now on.
    pub fn set_panel(&self, panel: &str, document: Option<&str>, view: impl Into<Element>) {
        let set = PanelSet { panel: panel.to_owned(), document: document.map(str::to_owned), view: view.into().to_value() };
        self.tell(methods::PANEL_SET, serde_json::to_value(set).unwrap_or_default());
    }

    /// Changes a document: `data` is the whole of it, `label` is what Undo will say.
    ///
    /// From inside [`Addon::event`] all that a gesture changes, from its first event to the
    /// last, is one step of Undo, with nothing to do for it. `merge` is for the rest, such as
    /// work in a thread: edits in a row with the same one are one step.
    pub fn edit_document(&self, document: &str, data: Value, label: &str, merge: Option<&str>) {
        let edit = DocumentEdit { document: document.to_owned(), data, label: label.to_owned(), gesture: GESTURE.get(), merge: merge.map(str::to_owned) };
        self.tell(methods::DOCUMENT_EDIT, json!(edit));
    }

    /// Asks for a download of the manifest: the editor shows what it is and its licences.
    pub fn need_download(&self, id: &str) {
        self.tell(methods::DOWNLOADS_NEED, json!({ "id": id }));
    }

    /// Work that takes time and that no command asked for. With a command, see [`Reply::task`].
    pub fn task(&self, title: &str) -> Result<Task, String> {
        let answer = self.call(methods::TASK_UPDATE, json!({ "title": title }))?;
        let id = answer.get("task").and_then(Value::as_u64).ok_or("the editor did not open the task")?;
        Ok(Task::new(id, self.clone()))
    }

    /// A small window. The answer is `{ "id of an element": value }`, or `null` if the user
    /// closed it: it comes in the channel.
    pub fn dialog(&self, title: &str, accept: &str, view: impl Into<Element>) -> Receiver<Result<Value, String>> {
        self.ask(methods::DIALOG_OPEN, json!({ "title": title, "accept": accept, "view": view.into().to_value() }))
    }

    pub fn toast(&self, title: &str, text: &str) {
        self.tell("toast.show", json!({ "kind": "info", "title": title, "text": text }));
    }

    pub fn error(&self, title: &str, text: &str) {
        self.tell("toast.show", json!({ "kind": "error", "title": title, "text": text }));
    }

    /// A line in the Output Log: `level` is `info`, `warn` or `error`.
    pub fn log(&self, level: &str, text: &str) {
        self.tell(methods::LOG, json!({ "level": level, "text": text }));
    }
}

/// The answer to a command, given once.
pub struct Reply {
    id: Option<u64>,
    task: u64,
    editor: Editor,
}

impl Reply {
    fn answer(&mut self, result: Result<Value, String>) {
        if let Some(id) = self.id.take() {
            self.editor.send(&Message::answer(id, result));
        }
    }

    pub fn ok(mut self, result: impl Into<Value>) {
        self.answer(Ok(result.into()));
    }

    pub fn error(mut self, error: impl Into<String>) {
        self.answer(Err(error.into()));
    }

    /// The work goes on, as a task that the user sees and can stop: its end is the result of
    /// the command.
    pub fn task(mut self) -> Task {
        let id = self.task;
        self.answer(Ok(json!({ "task": id })));
        Task::new(id, self.editor.clone())
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        self.answer(Err("the add-on gave no answer".into()));
    }
}

/// Runs the add-on until the editor closes it.
pub fn run<A: Addon>(make: impl FnOnce(Hello, &Editor) -> A) {
    let (lines, to_write) = channel::<String>();
    let writer = std::thread::spawn(move || {
        let mut out = std::io::stdout();
        for line in to_write {
            if out.write_all(line.as_bytes()).and_then(|()| out.flush()).is_err() {
                return;
            }
        }
    });
    let editor = Editor::new(lines);
    let (messages, to_do) = channel::<Message>();
    let waiting = editor.waiting.clone();
    // The answers are given from here: whoever waits for one may be the loop below.
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { return };
            if line.trim().is_empty() || line.len() > MAX_LINE {
                continue;
            }
            match serde_json::from_str::<Message>(&line) {
                Ok(message) if message.method.is_none() => {
                    let sender = message.id.and_then(|id| waiting.lock().unwrap().remove(&id));
                    if let Some(sender) = sender {
                        let _ = sender.send(match message.error {
                            Some(error) => Err(error.message),
                            None => Ok(message.result.unwrap_or_default()),
                        });
                    }
                }
                Ok(message) => {
                    if messages.send(message).is_err() {
                        return;
                    }
                }
                Err(error) => eprintln!("a line that is not a message: {error}"),
            }
        }
    });
    serve(make, to_do, &editor);
    // The last lines go out before the end.
    drop(editor);
    let until = std::time::Instant::now() + Duration::from_millis(500);
    while !writer.is_finished() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn params<T: DeserializeOwned>(message: &Message) -> Result<T, String> {
    serde_json::from_value(message.params.clone().unwrap_or_default()).map_err(|error| format!("{}: {error}", message.method.as_deref().unwrap_or_default()))
}

fn serve<A: Addon>(make: impl FnOnce(Hello, &Editor) -> A, to_do: Receiver<Message>, editor: &Editor) {
    let Ok(first) = to_do.recv() else { return };
    let hello: Hello = match params(&first) {
        Ok(hello) if first.method.as_deref() == Some(methods::HELLO) => hello,
        Ok(_) => return eprintln!("the editor did not say hello"),
        Err(error) => return eprintln!("{error}"),
    };
    let mut addon = make(hello, editor);
    if let Some(id) = first.id {
        editor.send(&Message::answer(id, Ok(json!({}))));
    }
    for message in to_do {
        if message.method.as_deref() == Some(methods::SHUTDOWN) {
            addon.shutdown();
            return;
        }
        if let Err(error) = give(&mut addon, &message, editor) {
            eprintln!("{error}");
            if let Some(id) = message.id {
                editor.send(&Message::answer(id, Err(error)));
            }
        }
    }
}

fn give(addon: &mut impl Addon, message: &Message, editor: &Editor) -> Result<(), String> {
    match message.method.as_deref().unwrap_or_default() {
        methods::COMMAND_RUN => {
            let run: CommandRun = params(message)?;
            let reply = Reply { id: message.id, task: run.task, editor: editor.clone() };
            addon.command(run, reply, editor);
        }
        methods::PANEL_SHOW => {
            let place: PanelRef = params(message)?;
            addon.show(&place.panel, place.document.as_deref(), editor);
        }
        methods::PANEL_HIDE => {
            let place: PanelRef = params(message)?;
            addon.hide(&place.panel, place.document.as_deref(), editor);
        }
        methods::PING => {
            if let Some(id) = message.id {
                editor.send(&Message::answer(id, Ok(Value::Null)));
            }
        }
        methods::PANEL_EVENT => {
            let event: PanelEvent = params(message)?;
            GESTURE.set(Some(event.gesture));
            addon.event(event, editor);
            GESTURE.set(None);
        }
        methods::DOCUMENT_OPEN | methods::DOCUMENT_TEXT => addon.document(params(message)?, editor),
        methods::DOCUMENT_CLOSE => addon.document_closed(&params::<DocumentText>(message)?.document, editor),
        methods::TASK_CANCEL => {
            let task = message.params.as_ref().and_then(|params| params.get("task")).and_then(Value::as_u64).ok_or("task.cancel without `task`")?;
            addon.cancel(task, editor);
        }
        methods::SETTINGS_CHANGED => addon.settings(params(message)?, editor),
        methods::PROJECT_CHANGED => addon.project(params(message)?, editor),
        methods::SELECTION_CHANGED => addon.selection(params(message)?, editor),
        methods::DOWNLOADS_CHANGED => addon.downloads(params(message)?, editor),
        other => return Err(format!("the editor asked for \"{other}\", which this add-on does not know")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;

    impl Addon for Echo {
        fn command(&mut self, run: CommandRun, reply: Reply, _: &Editor) {
            match run.command.as_str() {
                "echo" => reply.ok(Value::Object(run.args)),
                "work" => reply.task().done(json!(3)),
                _ => {}
            }
        }

        fn event(&mut self, event: PanelEvent, editor: &Editor) {
            editor.edit_document("a", event.value, "by hand", None);
            let editor = editor.clone();
            std::thread::spawn(move || editor.edit_document("a", json!(0), "by a thread", Some("work"))).join().unwrap();
        }

        fn selection(&mut self, _: Vec<u64>, editor: &Editor) {
            editor.edit_document("a", json!(1), "by the level", None);
        }
    }

    /// The messages that come out for those that go in.
    fn talk(messages: Vec<Message>) -> Vec<Message> {
        let (lines, out) = channel();
        let (sender, to_do) = channel();
        let editor = Editor::new(lines);
        for message in messages {
            sender.send(message).unwrap();
        }
        drop(sender);
        serve(|_, _| Echo, to_do, &editor);
        drop(editor);
        out.iter().map(|line| serde_json::from_str(&line).unwrap()).collect()
    }

    fn run_command(id: u64, command: &str) -> Message {
        Message::request(id, methods::COMMAND_RUN, json!({ "command": command, "args": { "a": 1 }, "task": 40 + id }))
    }

    #[test]
    fn commands_have_an_answer() {
        let hello = Message::request(1, methods::HELLO, serde_json::to_value(Hello::default()).unwrap());
        let answers = talk(vec![hello, run_command(2, "echo"), run_command(3, "work"), run_command(4, "nothing"), Message::request(5, "what", json!({}))]);
        assert_eq!(answers[0].result, Some(json!({})));
        assert_eq!(answers[1].result, Some(json!({ "a": 1 })));
        assert_eq!(answers[2].result, Some(json!({ "task": 43 })));
        assert_eq!((answers[3].method.as_deref(), &answers[3].params), (Some(methods::TASK_DONE), &Some(json!({ "task": 43, "result": 3 }))));
        assert_eq!(answers[4].error.as_ref().unwrap().message, "the add-on gave no answer");
        assert!(answers[5].error.as_ref().unwrap().message.contains("does not know"));
    }

    #[test]
    fn what_a_gesture_changes_says_which_gesture_it_is() {
        let hello = Message::request(1, methods::HELLO, serde_json::to_value(Hello::default()).unwrap());
        let event = PanelEvent { panel: "p".into(), element: "e".into(), event: "change".into(), gesture: 7, ..PanelEvent::default() };
        let out = talk(vec![hello, Message::news(methods::PANEL_EVENT, json!(event)), Message::news(methods::SELECTION_CHANGED, json!([]))]);
        let edits: Vec<DocumentEdit> = out.into_iter().filter(|message| message.method.is_some()).map(|message| params(&message).unwrap()).collect();
        let whose: Vec<_> = edits.iter().map(|edit| (edit.label.as_str(), edit.gesture, edit.merge.as_deref())).collect();
        assert_eq!(whose, [("by hand", Some(7), None), ("by a thread", None, Some("work")), ("by the level", None, None)]);
    }

    #[test]
    fn a_program_that_does_not_say_hello_is_not_served() {
        assert!(talk(vec![run_command(2, "echo")]).is_empty());
    }
}
