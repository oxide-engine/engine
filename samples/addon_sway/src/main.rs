//! Sway: an add-on for the editor to start from (docs/addons.md in the engine).
//!
//! It makes a character sway: a sequence of leans, each with its length and its angle. It is
//! small, and still has a bit of everything: a panel, a command for people and for agents, a
//! document with Undo, a timeline, a preview with a handle, work that takes time.

use oxide_addon::clip::{self, Clip};
use oxide_addon::elements::{MarkerDrag, MarkerShape, Overlay, OverlayMarker, Preview, PreviewClip, Segment, TextInput, Timeline, Track, Tone};
use oxide_addon::serde_json::{Map, Value, json};
use oxide_addon::{Addon, CommandRun, DocumentText, Editor, Element, Hello, PanelEvent, ProjectPaths, Reply, Task, is_inside_path, view};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const FPS: f32 = 30.0;
const REPLACE: &str = "Replace the File That Is There";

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

/// Where a clip goes: its path in Content, and the file. The name may come from an agent: it
/// must not lead elsewhere, nor to a file that nobody said to replace.
fn place(content: &str, name: &str, replace: bool) -> Result<(String, PathBuf), String> {
    let path = format!("animations/{name}.glb");
    if name.is_empty() || !is_inside_path(&path) {
        return Err(format!("\"{name}\" cannot be the name of a clip"));
    }
    let file = Path::new(content).join(&path);
    if !replace && file.exists() {
        return Err(format!("{path} is there already: choose another name, or replace it"));
    }
    Ok((path, file))
}

/// The clip of a document for its preview. The name says whose it is to who looks in the
/// folder; the number keeps apart those of `a/b` and `a_b`.
fn preview_file(folder: &Path, document: &str) -> PathBuf {
    let name: String = document.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let mut hash = DefaultHasher::new();
    document.hash(&mut hash);
    folder.join(format!("{name}-{:016x}.glb", hash.finish()))
}

struct Sample {
    project: Option<ProjectPaths>,
    settings: Map<String, Value>,
    /// What is written in the small panel.
    name: String,
    seconds: f64,
    degrees: f64,
    replace: bool,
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
            replace: false,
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
            view::toggle("replace", REPLACE, self.replace),
            view::row([view::spacer(), view::primary("make", "Make", "sway")]),
        ])
    }

    fn stage(&self, path: &str, open: &Open) -> Element {
        let folder = self.project.as_ref().map(|project| PathBuf::from(&project.temp)).unwrap_or_else(std::env::temp_dir);
        let file = preview_file(&folder, path);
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
    fn make(&self, task: Task, name: &str, sway: Sway, replace: bool, editor: &Editor) {
        let Some(project) = &self.project else { return task.failed("no project is open") };
        let name = name.trim().to_owned();
        let (path, file) = match place(&project.content, &name, replace) {
            Ok(place) => place,
            Err(error) => return task.failed(error),
        };
        let slow = self.settings.get("slow").and_then(Value::as_bool).unwrap_or(false);
        let (editor, canceled) = (editor.clone(), self.canceled.clone());
        std::thread::spawn(move || {
            let steps = if slow { 60 } else { 1 };
            for step in 0..steps {
                if canceled.lock().unwrap().remove(&task.id()) {
                    return task.canceled();
                }
                task.progress("Swaying", Some(step as f32 / steps as f32), Some((steps - step) as f32 * 0.03));
                std::thread::sleep(Duration::from_millis(if slow { 30 } else { 0 }));
            }
            if let Err(error) = sway.clip(&name).write(&file) {
                return task.failed(error);
            }
            match editor.call("content.import", json!({ "files": [file.to_string_lossy()] })) {
                Ok(_) => task.done(json!({ "clip": path })),
                Err(error) => task.failed(error),
            }
        });
    }

    /// Changes a document: the editor keeps the history, where a drag is one step, and what is
    /// on the screen follows.
    fn change(&mut self, path: &str, label: &str, editor: &Editor, change: impl FnOnce(&mut Open)) {
        let Some(open) = self.documents.get_mut(path) else { return };
        let before = open.sway.clone();
        change(open);
        if open.sway != before {
            editor.edit_document(path, open.sway.write(), label, None);
        }
        self.draw_document(path, editor);
    }

    fn document_event(&mut self, path: &str, event: &PanelEvent, editor: &Editor) {
        let value = &event.value;
        let number = |key: &str| value.get(key).and_then(Value::as_f64);
        let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        match (event.element.as_str(), event.event.as_str()) {
            ("label", _) => {
                let label = value.as_str().unwrap_or_default().to_owned();
                self.change(path, "Rename", editor, |open| open.with_selected(|lean| lean.label = label));
            }
            ("degrees", _) => {
                let degrees = value.as_f64().unwrap_or_default();
                self.change(path, "Change the Angle", editor, |open| open.with_selected(|lean| lean.degrees = degrees));
            }
            ("character", _) => {
                let character = value.as_str().unwrap_or_default().to_owned();
                self.change(path, "Change the Character", editor, |open| open.sway.character = character);
            }
            ("leans" | "timeline", "select") => {
                let chosen = value.get(0).and_then(Value::as_str).unwrap_or_default().to_owned();
                self.change(path, "", editor, |open| open.selected = chosen);
            }
            ("timeline", "resize") => {
                let (id, seconds) = (text("segment"), number("length").unwrap_or(1.0));
                self.change(path, "Change the Duration", editor, |open| {
                    if let Some(lean) = open.sway.leans.iter_mut().find(|lean| lean.id == id) {
                        lean.seconds = seconds;
                    }
                });
            }
            ("timeline", "move") if event.done => {
                let (id, index) = (text("segment"), number("index").unwrap_or(0.0) as usize);
                self.change(path, "Move", editor, |open| {
                    if let Some(from) = open.sway.leans.iter().position(|lean| lean.id == id) {
                        let lean = open.sway.leans.remove(from);
                        open.sway.leans.insert(index.min(open.sway.leans.len()), lean);
                    }
                });
            }
            ("add", _) | ("timeline", "add") => self.change(path, "Add a Lean", editor, |open| {
                let id = (1..).map(|id: u32| id.to_string()).find(|id| open.sway.leans.iter().all(|lean| lean.id != *id)).unwrap_or_default();
                open.selected.clone_from(&id);
                open.sway.leans.push(Lean { id, label: "one more".into(), seconds: 1.0, degrees: 10.0 });
            }),
            ("timeline" | "leans", "menu") if text("item") == "delete" => self.change(path, "Delete", editor, |open| {
                let selected = open.selected.clone();
                open.sway.leans.retain(|lean| lean.id != selected);
            }),
            ("stage", "change") => {
                let yaw = number("yaw").unwrap_or_default();
                self.change(path, "Change the Direction", editor, |open| open.sway.toward = yaw);
            }
            ("create", _) => self.create(path, editor),
            _ => {}
        }
    }

    /// Asks where, then writes the clip.
    fn create(&self, path: &str, editor: &Editor) {
        let Some(open) = self.documents.get(path) else { return };
        let name = path.rsplit('/').next().unwrap_or(path).split('.').next().unwrap_or("sway").to_owned();
        let answer = editor.dialog("Create Animation", "Create", view::column([
            view::text_input("name", "Name", name).into(),
            view::toggle("replace", REPLACE, false),
            view::dim("It goes in Content/animations."),
        ]));
        let (editor, sway, slow) = (editor.clone(), open.sway.clone(), self.settings.clone());
        let (project, canceled) = (self.project.clone(), self.canceled.clone());
        std::thread::spawn(move || {
            let Ok(Ok(values)) = answer.recv() else { return };
            // Closed without accepting.
            let Some(name) = values.get("name").and_then(Value::as_str).filter(|name| !name.trim().is_empty()) else { return };
            let replace = values.get("replace").and_then(Value::as_bool).unwrap_or(false);
            let maker = Sample { project, settings: slow, canceled, ..Sample::new(Hello::default()) };
            match editor.task("Create Animation") {
                Ok(task) => maker.make(task, name, sway, replace, &editor),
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
        let replace = run.args.get("replace").and_then(Value::as_bool).unwrap_or(false);
        self.make(reply.task(), &name, Sway { leans: vec![lean], ..Sway::new() }, replace, editor);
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
            "replace" => self.replace = event.value.as_bool().unwrap_or(false),
            "make" if !self.name.trim().is_empty() => {
                let lean = Lean { id: "1".into(), label: self.name.clone(), seconds: self.seconds, degrees: self.degrees };
                let sway = Sway { leans: vec![lean], ..Sway::new() };
                // The answer of the editor is read by another thread: this may wait for it.
                match editor.task("Make a Sway") {
                    Ok(task) => self.make(task, &self.name, sway, self.replace, editor),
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
    fn a_clip_stays_in_content_and_replaces_only_when_told() {
        let content = std::env::temp_dir().join(format!("sway_{}", std::process::id()));
        std::fs::create_dir_all(content.join("animations")).unwrap();
        std::fs::write(content.join("animations/walk.glb"), "").unwrap();
        let place = |name: &str, replace| place(&content.to_string_lossy(), name, replace);
        assert_eq!(place("slow/sway", false).unwrap().1, content.join("animations/slow/sway.glb"));
        for bad in ["", "../sway", "a/../../../sway", "c:/sway", "/sway"] {
            assert!(place(bad, true).is_err(), "{bad}");
        }
        assert!(place("walk", false).unwrap_err().contains("is there already"));
        assert!(place("walk", true).is_ok());
        std::fs::remove_dir_all(&content).unwrap();
    }

    #[test]
    fn two_documents_never_share_a_preview() {
        let file = |document| preview_file(Path::new("temp"), document);
        assert_ne!(file("a/b.sway.oxdoc"), file("a_b.sway.oxdoc"));
        assert_eq!(file("a/b.sway.oxdoc"), file("a/b.sway.oxdoc"));
    }

    #[test]
    fn the_views_are_right() {
        let open = Open { sway: Sway::new(), selected: "1".into() };
        for view in [controls(&open), timeline(&open), Sample::new(Hello::default()).quick()] {
            Element::read(&view.to_value()).unwrap();
        }
    }
}
