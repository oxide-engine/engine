//! Sway: an add-on for the editor to start from (docs/addons.md in the engine).
//!
//! It makes a character sway: a sequence of leans, each with its length and its angle. It is
//! small, and still has a bit of everything: a panel, a command for people and for agents, a
//! document with Undo, a timeline, a preview with a handle, work that takes time.

use oxide_addon::clip::{self, Clip};
use oxide_addon::elements::{MarkerDrag, MarkerShape, Overlay, OverlayMarker, Preview, PreviewClip, Segment, TextInput, Timeline, Track, Tone};
use oxide_addon::serde_json::{Map, Value, json};
use oxide_addon::{Addon, CommandRun, DocumentText, Editor, Element, Hello, PanelEvent, ProjectPaths, Reply, Task, view};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const FPS: f32 = 30.0;

/// A lean of the character: there and back.
#[derive(Clone, PartialEq)]
struct Lean {
    id: String,
    label: String,
    seconds: f64,
    degrees: f64,
}

/// What a `.sway.oxdoc` holds.
#[derive(Clone, PartialEq)]
struct Sway {
    character: String,
    /// Where it leans to: degrees from the front, to its right.
    toward: f64,
    leans: Vec<Lean>,
}

impl Sway {
    fn new() -> Self {
        let lean = |id: &str, label: &str, seconds, degrees| Lean { id: id.into(), label: label.into(), seconds, degrees };
        Self { character: String::new(), toward: 90.0, leans: vec![lean("1", "a small one", 1.5, 8.0), lean("2", "a large one", 2.0, 18.0)] }
    }

    fn read(data: &Value) -> Option<Self> {
        let leans = data.get("leans")?.as_array()?.iter().map(|lean| {
            let number = |key: &str, or| lean.get(key).and_then(Value::as_f64).unwrap_or(or);
            Some(Lean {
                id: lean.get("id")?.as_str()?.to_owned(),
                label: lean.get("label").and_then(Value::as_str).unwrap_or_default().to_owned(),
                seconds: number("seconds", 1.0),
                degrees: number("degrees", 10.0),
            })
        });
        Some(Self {
            character: data.get("character").and_then(Value::as_str).unwrap_or_default().to_owned(),
            toward: data.get("toward").and_then(Value::as_f64).unwrap_or(90.0),
            leans: leans.collect::<Option<_>>()?,
        })
    }

    fn write(&self) -> Value {
        let leans: Vec<Value> = self.leans.iter().map(|lean| json!({ "id": lean.id, "label": lean.label, "seconds": lean.seconds, "degrees": lean.degrees })).collect();
        json!({ "character": self.character, "toward": self.toward, "leans": leans })
    }

    /// The clip: the spine bends, the head stays a little behind.
    fn clip(&self, name: &str) -> Clip {
        let joints = clip::person();
        let mut rotations = vec![Vec::new(); joints.len()];
        let toward = (self.toward as f32).to_radians();
        // A lean to the front turns around the X of glTF; to the right, around Z.
        let axis = [toward.cos(), 0.0, toward.sin()];
        for lean in &self.leans {
            let frames = (lean.seconds as f32 * FPS).round().max(1.0) as usize;
            for frame in 0..frames {
                let phase = frame as f32 / frames as f32;
                let angle = (lean.degrees as f32).to_radians() * (phase * std::f32::consts::PI).sin().powi(2);
                for joint in 1..=3 {
                    rotations[joint].push(clip::turn(axis, angle / 3.0));
                }
                rotations[5].push(clip::turn(axis, -angle * 0.5));
            }
        }
        // It ends as it begins.
        for track in rotations.iter_mut().filter(|track| !track.is_empty()) {
            track.push(track[0]);
        }
        let translations = vec![Vec::new(); joints.len()];
        Clip { name: name.to_owned(), fps: FPS, joints, rotations, translations }
    }
}

struct Sample {
    project: Option<ProjectPaths>,
    settings: Map<String, Value>,
    /// What is written in the small panel.
    name: String,
    seconds: f64,
    degrees: f64,
    documents: HashMap<String, Open>,
    /// The panels on the screen.
    shown: HashSet<(String, Option<String>)>,
    canceled: Arc<Mutex<HashSet<u64>>>,
}

struct Open {
    sway: Sway,
    selected: String,
}

impl Sample {
    fn new(hello: Hello) -> Self {
        Self {
            project: hello.project,
            settings: hello.settings,
            name: "sway".into(),
            seconds: 2.0,
            degrees: 12.0,
            documents: HashMap::new(),
            shown: HashSet::new(),
            canceled: Arc::default(),
        }
    }

    // ---- What the panels show -------------------------------------------------------

    fn draw(&self, panel: &str, document: Option<&str>, editor: &Editor) {
        if !self.shown.contains(&(panel.to_owned(), document.map(str::to_owned))) {
            return;
        }
        let view = match document {
            None => self.quick(),
            Some(path) => {
                let Some(open) = self.documents.get(path) else { return };
                match panel {
                    "controls" => controls(open),
                    "timeline" => timeline(open),
                    _ => self.stage(path, open),
                }
            }
        };
        editor.set_panel(panel, document, view);
    }

    fn draw_document(&self, path: &str, editor: &Editor) {
        for panel in ["controls", "timeline", "stage"] {
            self.draw(panel, Some(path), editor);
        }
    }

    fn quick(&self) -> Element {
        let problem = if self.name.trim().is_empty() { "Type a name" } else { "" };
        view::column([
            view::text("Writes a clip that sways, on the character of your choice."),
            TextInput { error: problem.into(), ..view::text_input("name", "Name", self.name.as_str()) }.into(),
            view::slider("seconds", "Duration", self.seconds, 0.5..=10.0, 0.1, "s"),
            view::slider("degrees", "Lean", self.degrees, 0.0..=45.0, 1.0, "°"),
            view::row([view::spacer(), view::primary("make", "Make", "sway")]),
        ])
    }

    fn stage(&self, path: &str, open: &Open) -> Element {
        // The clip is written again when it changes: each has a name of its own.
        let folder = self.project.as_ref().map(|project| PathBuf::from(&project.temp)).unwrap_or_else(std::env::temp_dir);
        let stem: String = path.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let file = folder.join(format!("{stem}.glb"));
        let clip = match open.sway.clip("sway").write(&file) {
            Ok(()) => Some(PreviewClip { file: file.to_string_lossy().replace('\\', "/"), name: String::new() }),
            Err(error) => {
                eprintln!("{error}");
                None
            }
        };
        let handle = OverlayMarker {
            id: "toward".into(),
            shape: MarkerShape::Arrow,
            yaw: open.sway.toward as f32,
            drag: MarkerDrag::Turn,
            snap: 15.0,
            color: "#6fc3a8".into(),
            label: "Leans this way".into(),
            ..OverlayMarker::default()
        };
        Preview {
            id: "stage".into(),
            clock: "main".into(),
            character: open.sway.character.clone(),
            clip,
            looping: true,
            overlays: vec![Overlay::Marker(handle)],
            empty: "Add a lean to see it".into(),
            ..Preview::default()
        }
        .into()
    }

    // ---- What it does ---------------------------------------------------------------

    /// Writes a clip in Content, slowly enough to see a task.
    fn make(&self, task: Task, name: String, sway: Sway, editor: &Editor) {
        let Some(project) = self.project.clone() else { return task.failed("no project is open") };
        let slow = self.settings.get("slow").and_then(Value::as_bool).unwrap_or(false);
        let (editor, canceled) = (editor.clone(), self.canceled.clone());
        std::thread::spawn(move || {
            let steps = if slow { 60 } else { 1 };
            for step in 0..steps {
                if canceled.lock().unwrap().remove(&task.id()) {
                    return task.failed("canceled");
                }
                task.progress("Swaying", Some(step as f32 / steps as f32), Some((steps - step) as f32 * 0.03));
                std::thread::sleep(Duration::from_millis(if slow { 30 } else { 0 }));
            }
            let path = format!("animations/{name}.glb");
            let file = PathBuf::from(&project.content).join(&path);
            if let Err(error) = sway.clip(&name).write(&file) {
                return task.failed(error);
            }
            match editor.call("content.import", json!({ "files": [file.to_string_lossy()] })) {
                Ok(_) => task.done(json!({ "clip": path })),
                Err(error) => task.failed(error),
            }
        });
    }

    /// Changes a document: the editor keeps the history, and what is on the screen follows.
    fn change(&mut self, path: &str, label: &str, merge: Option<&str>, editor: &Editor, change: impl FnOnce(&mut Open)) {
        let Some(open) = self.documents.get_mut(path) else { return };
        let before = open.sway.clone();
        change(open);
        if open.sway != before {
            editor.edit_document(path, open.sway.write(), label, merge);
        }
        self.draw_document(path, editor);
    }

    fn document_event(&mut self, path: &str, event: &PanelEvent, editor: &Editor) {
        let value = &event.value;
        let number = |key: &str| value.get(key).and_then(Value::as_f64);
        let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        // One drag is one step of Undo.
        let merge = format!("{}-{}", event.element, event.event);
        let merge = (!event.done).then_some(merge.as_str());
        match (event.element.as_str(), event.event.as_str()) {
            ("label", _) => {
                let label = value.as_str().unwrap_or_default().to_owned();
                self.change(path, "Rename", merge, editor, |open| open.with_selected(|lean| lean.label = label));
            }
            ("degrees", _) => {
                let degrees = value.as_f64().unwrap_or_default();
                self.change(path, "Change the Angle", merge, editor, |open| open.with_selected(|lean| lean.degrees = degrees));
            }
            ("character", _) => {
                let character = value.as_str().unwrap_or_default().to_owned();
                self.change(path, "Change the Character", None, editor, |open| open.sway.character = character);
            }
            ("leans" | "timeline", "select") => {
                let chosen = value.get(0).and_then(Value::as_str).unwrap_or_default().to_owned();
                self.change(path, "", None, editor, |open| open.selected = chosen);
            }
            ("timeline", "resize") => {
                let (id, seconds) = (text("segment"), number("length").unwrap_or(1.0));
                self.change(path, "Change the Duration", merge, editor, |open| {
                    if let Some(lean) = open.sway.leans.iter_mut().find(|lean| lean.id == id) {
                        lean.seconds = seconds;
                    }
                });
            }
            ("timeline", "move") if event.done => {
                let (id, index) = (text("segment"), number("index").unwrap_or(0.0) as usize);
                self.change(path, "Move", None, editor, |open| {
                    if let Some(from) = open.sway.leans.iter().position(|lean| lean.id == id) {
                        let lean = open.sway.leans.remove(from);
                        open.sway.leans.insert(index.min(open.sway.leans.len()), lean);
                    }
                });
            }
            ("add", _) | ("timeline", "add") => self.change(path, "Add a Lean", None, editor, |open| {
                let id = (1..).map(|id: u32| id.to_string()).find(|id| open.sway.leans.iter().all(|lean| lean.id != *id)).unwrap_or_default();
                open.selected.clone_from(&id);
                open.sway.leans.push(Lean { id, label: "one more".into(), seconds: 1.0, degrees: 10.0 });
            }),
            ("timeline" | "leans", "menu") if text("item") == "delete" => self.change(path, "Delete", None, editor, |open| {
                let selected = open.selected.clone();
                open.sway.leans.retain(|lean| lean.id != selected);
            }),
            ("stage", "change") => {
                let yaw = number("yaw").unwrap_or_default();
                self.change(path, "Change the Direction", merge, editor, |open| open.sway.toward = yaw);
            }
            ("create", _) => self.create(path, editor),
            _ => {}
        }
    }

    /// Asks where, then writes the clip.
    fn create(&self, path: &str, editor: &Editor) {
        let Some(open) = self.documents.get(path) else { return };
        let name = path.rsplit('/').next().unwrap_or(path).split('.').next().unwrap_or("sway").to_owned();
        let answer = editor.dialog("Create Animation", "Create", view::column([view::text_input("name", "Name", name).into(), view::dim("It goes in Content/animations.")]));
        let (editor, sway, slow) = (editor.clone(), open.sway.clone(), self.settings.clone());
        let (project, canceled) = (self.project.clone(), self.canceled.clone());
        std::thread::spawn(move || {
            let Ok(Ok(values)) = answer.recv() else { return };
            // Closed without accepting.
            let Some(name) = values.get("name").and_then(Value::as_str).filter(|name| !name.trim().is_empty()) else { return };
            let maker = Sample { project, settings: slow, canceled, ..Sample::new(Hello::default()) };
            match editor.task("Create Animation") {
                Ok(task) => maker.make(task, name.to_owned(), sway, &editor),
                Err(error) => editor.error("Create Animation", &error),
            }
        });
    }
}

impl Open {
    fn with_selected(&mut self, change: impl FnOnce(&mut Lean)) {
        if let Some(lean) = self.sway.leans.iter_mut().find(|lean| lean.id == self.selected) {
            change(lean);
        }
    }
}

fn controls(open: &Open) -> Element {
    let delete = oxide_addon::elements::Action { key: "delete".into(), ..view::action("delete", "Delete") };
    let rows = open.sway.leans.iter().map(|lean| oxide_addon::elements::ListRow {
        id: lean.id.clone(),
        title: lean.label.clone(),
        text: format!("{:.1} s, {:.0}°", lean.seconds, lean.degrees),
        icon: "sway".into(),
        ..Default::default()
    });
    let list = oxide_addon::elements::List {
        id: "leans".into(),
        rows: rows.collect(),
        selected: vec![open.selected.clone()],
        empty: "No leans yet".into(),
        menu: vec![delete],
        ..Default::default()
    };
    let mut children = vec![
        view::asset("character", "Character", &open.sway.character, &["animation", "gltf"]),
        Element::from(list),
        view::row([view::button("add", "Add a Lean"), view::spacer(), view::primary("create", "Create Animation…", "sway")]),
    ];
    match open.sway.leans.iter().find(|lean| lean.id == open.selected) {
        Some(lean) => children.push(view::section(
            "lean",
            "Lean",
            [view::text_input("label", "Name", lean.label.as_str()).into(), view::slider("degrees", "Angle", lean.degrees, 0.0..=45.0, 1.0, "°")],
        )),
        None => children.push(view::notice(Tone::Info, "Choose a lean to change it").into()),
    }
    view::column(children)
}

fn timeline(open: &Open) -> Element {
    let mut start = 0.0;
    let segments = open.sway.leans.iter().map(|lean| {
        let segment = Segment {
            id: lean.id.clone(),
            label: lean.label.clone(),
            start,
            length: lean.seconds,
            min: Some(0.2),
            max: Some(10.0),
            snap: Some(0.1),
            color: "#3f8f78".into(),
            ..Segment::default()
        };
        start += lean.seconds;
        segment
    });
    let delete = oxide_addon::elements::Action { key: "delete".into(), ..view::action("delete", "Delete") };
    Timeline {
        id: "timeline".into(),
        clock: "main".into(),
        sequence: true,
        add: true,
        tracks: vec![Track { id: "leans".into(), segments: segments.collect(), ..Track::default() }],
        selected: vec![open.selected.clone()],
        menu: vec![delete],
        ..Timeline::default()
    }
    .into()
}

impl Addon for Sample {
    fn command(&mut self, run: CommandRun, reply: Reply, editor: &Editor) {
        let number = |key: &str, or| run.args.get(key).and_then(Value::as_f64).unwrap_or(or);
        let name = run.args.get("name").and_then(Value::as_str).unwrap_or("sway").to_owned();
        let lean = Lean { id: "1".into(), label: name.clone(), seconds: number("seconds", 2.0), degrees: number("degrees", 12.0) };
        self.make(reply.task(), name, Sway { leans: vec![lean], ..Sway::new() }, editor);
    }

    fn show(&mut self, panel: &str, document: Option<&str>, editor: &Editor) {
        self.shown.insert((panel.to_owned(), document.map(str::to_owned)));
        self.draw(panel, document, editor);
    }

    fn hide(&mut self, panel: &str, document: Option<&str>, _: &Editor) {
        self.shown.remove(&(panel.to_owned(), document.map(str::to_owned)));
    }

    fn event(&mut self, event: PanelEvent, editor: &Editor) {
        if let Some(path) = event.document.clone() {
            return self.document_event(&path, &event, editor);
        }
        match event.element.as_str() {
            "name" if event.event == "change" => self.name = event.value.as_str().unwrap_or_default().to_owned(),
            "seconds" => self.seconds = event.value.as_f64().unwrap_or(self.seconds),
            "degrees" => self.degrees = event.value.as_f64().unwrap_or(self.degrees),
            "make" if !self.name.trim().is_empty() => {
                let lean = Lean { id: "1".into(), label: self.name.clone(), seconds: self.seconds, degrees: self.degrees };
                let sway = Sway { leans: vec![lean], ..Sway::new() };
                // The answer of the editor is read by another thread: this may wait for it.
                match editor.task("Make a Sway") {
                    Ok(task) => self.make(task, self.name.trim().to_owned(), sway, editor),
                    Err(error) => editor.error("Sway", &error),
                }
            }
            _ => {}
        }
        self.draw("quick", None, editor);
    }

    fn document(&mut self, document: DocumentText, editor: &Editor) {
        let path = document.document;
        let sway = Sway::read(&document.data);
        if sway.is_none() {
            // Just made: this is what it starts from.
            editor.edit_document(&path, Sway::new().write(), "", None);
        }
        let sway = sway.unwrap_or_else(Sway::new);
        let selected = self.documents.get(&path).map(|open| open.selected.clone()).filter(|id| sway.leans.iter().any(|lean| lean.id == *id));
        let selected = selected.or_else(|| sway.leans.first().map(|lean| lean.id.clone())).unwrap_or_default();
        self.documents.insert(path.clone(), Open { sway, selected });
        self.draw_document(&path, editor);
    }

    fn document_closed(&mut self, document: &str, _: &Editor) {
        self.documents.remove(document);
    }

    fn cancel(&mut self, task: u64, _: &Editor) {
        self.canceled.lock().unwrap().insert(task);
    }

    fn settings(&mut self, settings: Map<String, Value>, _: &Editor) {
        self.settings = settings;
    }

    fn project(&mut self, project: Option<ProjectPaths>, _: &Editor) {
        self.project = project;
    }
}

fn main() {
    oxide_addon::run(|hello, _| Sample::new(hello));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_goes_and_comes_back() {
        let sway = Sway::new();
        assert!(Sway::read(&sway.write()) == Some(sway));
        assert!(Sway::read(&Value::Null).is_none());
    }

    #[test]
    fn the_clip_ends_as_it_begins() {
        let clip = Sway::new().clip("sway");
        assert_eq!(clip.duration(), 3.5);
        assert_eq!(clip.rotations[1].first(), clip.rotations[1].last());
        assert!(clip.to_glb().is_ok());
    }

    #[test]
    fn the_views_are_right() {
        let open = Open { sway: Sway::new(), selected: "1".into() };
        for view in [controls(&open), timeline(&open), Sample::new(Hello::default()).quick()] {
            Element::read(&view.to_value()).unwrap();
        }
    }
}
