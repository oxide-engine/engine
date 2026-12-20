//! The document of a graph open in the editor: the graph, its validation,
//! the selection, undo and all the edits. No GPUI: the views call these
//! methods and redraw.
//!
//! Undo keeps whole copies of the graph (graphs are small): every edit
//! calls [`Document::checkpoint`] before changing, a drag only once at the
//! start.

use super::layout;
use oxide_render::material_graph::core::codegen::{FunctionLibrary, NodePins, Severity, Validation, node_pins, validate};
use oxide_render::material_graph::core::nodes::{self, NodeDef, PinKind};
use oxide_render::material_graph::core::{Comment, Link, MaterialGraph, Node, NodeId, PinRef, PinType, Value, conversion};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// Undo steps kept in memory.
const UNDO_LIMIT: usize = 200;

/// The material functions read from the project Content.
pub struct DiskFunctions {
    content: PathBuf,
    cache: RefCell<HashMap<String, Option<MaterialGraph>>>,
}

impl DiskFunctions {
    pub fn new(content: PathBuf) -> Self {
        Self { content, cache: RefCell::new(HashMap::new()) }
    }

    /// Forgets the files read (after a reimport).
    pub fn clear(&self) {
        self.cache.borrow_mut().clear();
    }
}

impl FunctionLibrary for DiskFunctions {
    fn function(&self, path: &str) -> Option<MaterialGraph> {
        let path = path.trim().replace('\\', "/");
        if let Some(cached) = self.cache.borrow().get(&path) {
            return cached.clone();
        }
        let loaded = std::fs::read_to_string(self.content.join(&path)).ok().and_then(|text| MaterialGraph::from_ron(&text).ok());
        self.cache.borrow_mut().insert(path, loaded.clone());
        loaded
    }
}

/// When the file was last written.
pub(super) fn modified(file: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(file).and_then(|data| data.modified()).ok()
}

struct Snapshot {
    label: String,
    graph: MaterialGraph,
    selection: BTreeSet<NodeId>,
}

/// A piece of graph on the clipboard.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Clip {
    /// To recognise the text on the clipboard.
    pub oxide_material_clip: u32,
    pub nodes: Vec<Node>,
    pub links: Vec<Link>,
    pub comments: Vec<Comment>,
}

pub struct Document {
    /// Path in the Content.
    pub path: String,
    pub file: PathBuf,
    pub graph: MaterialGraph,
    pub validation: Validation,
    /// The pins of each node (those of function calls come from the file).
    pub pins: BTreeMap<NodeId, NodePins>,
    /// Selected nodes and comments (ids are unique across the two).
    pub selection: BTreeSet<NodeId>,
    pub functions: DiskFunctions,
    /// Grows with every graph edit: whoever shows the preview compares it.
    pub revision: u64,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    saved: MaterialGraph,
    /// When the file was last read or written here.
    stamp: Option<std::time::SystemTime>,
}

impl Document {
    pub fn open(path: &str, content: &Path) -> anyhow::Result<Self> {
        let file = content.join(path);
        let text = std::fs::read_to_string(&file)?;
        let graph = MaterialGraph::from_ron(&text)?;
        Ok(Self::from_graph(path, file, content, graph))
    }

    pub fn from_graph(path: &str, file: PathBuf, content: &Path, graph: MaterialGraph) -> Self {
        let mut document = Self {
            path: path.to_owned(),
            stamp: modified(&file),
            file,
            saved: graph.clone(),
            graph,
            validation: Validation::default(),
            pins: BTreeMap::new(),
            selection: BTreeSet::new(),
            functions: DiskFunctions::new(content.to_path_buf()),
            revision: 0,
            undo: Vec::new(),
            redo: Vec::new(),
        };
        document.refresh();
        document
    }

    /// Recomputes pins and validation after an edit.
    fn refresh(&mut self) {
        self.pins = self.graph.nodes.iter().map(|node| (node.id, node_pins(node, &self.functions))).collect();
        self.validation = validate(&self.graph, &self.functions);
        self.selection.retain(|id| self.graph.node(*id).is_some() || self.graph.comments.iter().any(|c| c.id == *id));
        self.revision += 1;
    }

    /// The function files changed on disk: they are read again.
    pub fn reload_functions(&mut self) {
        self.functions.clear();
        self.refresh();
    }

    pub fn is_dirty(&self) -> bool {
        self.graph != self.saved
    }

    pub fn save(&mut self) -> std::io::Result<()> {
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&self.file, self.graph.to_ron())?;
        self.saved = self.graph.clone();
        self.stamp = modified(&self.file);
        Ok(())
    }

    /// The file may have been changed by someone else (a text editor, git, an
    /// asset renamed): without edits of its own the document takes the new
    /// graph, as an undoable edit. With edits it keeps them, and is compared
    /// with the new file from now on. `true` if the graph changed.
    pub fn follow_file(&mut self) -> bool {
        let stamp = modified(&self.file);
        if stamp.is_none() || stamp == self.stamp {
            return false;
        }
        // Half written: it is read again at the next change of the project.
        let Some(graph) = std::fs::read_to_string(&self.file).ok().and_then(|text| MaterialGraph::from_ron(&text).ok()) else { return false };
        self.stamp = stamp;
        let dirty = self.is_dirty();
        if graph == self.saved {
            return false;
        }
        self.saved = graph.clone();
        if dirty {
            return false;
        }
        self.edit("Changed on Disk", |current| *current = graph);
        true
    }

    /// Goes back to the graph of the last save, as an undoable edit.
    pub fn revert(&mut self) {
        let saved = self.saved.clone();
        self.edit("Revert", |graph| *graph = saved);
    }

    pub fn errors(&self) -> usize {
        self.validation.diagnostics.iter().filter(|d| d.severity == Severity::Error).count()
    }

    pub fn node_has_error(&self, node: NodeId) -> bool {
        self.validation.errors_of(node).any(|d| d.severity == Severity::Error)
    }

    // ----- undo ------------------------------------------------------------

    /// Saves the current state for undo. Call it before changing.
    pub fn checkpoint(&mut self, label: &str) {
        self.undo.push(Snapshot { label: label.to_owned(), graph: self.graph.clone(), selection: self.selection.clone() });
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Removes the last checkpoint if nothing changed in the meantime
    /// (a click without a drag).
    pub fn discard_checkpoint_if_unchanged(&mut self) {
        if self.undo.last().is_some_and(|snapshot| snapshot.graph == self.graph) {
            self.undo.pop();
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Undoes the last edit; returns its label.
    pub fn undo(&mut self) -> Option<String> {
        let snapshot = self.undo.pop()?;
        let label = snapshot.label.clone();
        self.redo.push(Snapshot { label: label.clone(), graph: std::mem::replace(&mut self.graph, snapshot.graph), selection: self.selection.clone() });
        self.selection = snapshot.selection;
        self.refresh();
        Some(label)
    }

    pub fn redo(&mut self) -> Option<String> {
        let snapshot = self.redo.pop()?;
        let label = snapshot.label.clone();
        self.undo.push(Snapshot { label: label.clone(), graph: std::mem::replace(&mut self.graph, snapshot.graph), selection: self.selection.clone() });
        self.selection = snapshot.selection;
        self.refresh();
        Some(label)
    }

    /// Any edit of the graph, with its undo step.
    pub fn edit(&mut self, label: &str, change: impl FnOnce(&mut MaterialGraph)) {
        self.checkpoint(label);
        change(&mut self.graph);
        self.discard_checkpoint_if_unchanged();
        self.refresh();
    }

    /// An edit inside a drag already opened with [`Self::checkpoint`].
    pub fn edit_live(&mut self, change: impl FnOnce(&mut MaterialGraph)) {
        change(&mut self.graph);
        self.refresh();
    }

    // ----- nodes -----------------------------------------------------------

    pub fn add_node(&mut self, kind: &str, pos: layout::Point) -> NodeId {
        self.checkpoint("Add Node");
        let id = self.graph.add_node(kind, pos);
        if nodes::find(kind).is_some_and(|def| def.parameter.is_some()) {
            let name = self.unique_parameter_name(nodes::find(kind).map_or("Param", |def| def.title.trim_end_matches(" Parameter")));
            self.graph.set_prop(id, "name", Value::Text(name));
        }
        self.selection = BTreeSet::from([id]);
        self.refresh();
        id
    }

    /// Runs a change that may fail as one undo step (nothing is recorded if it fails).
    fn try_edit<T>(&mut self, label: &str, change: impl FnOnce(&mut MaterialGraph) -> Result<T, String>) -> Result<T, String> {
        self.checkpoint(label);
        match change(&mut self.graph) {
            Ok(value) => {
                self.refresh();
                Ok(value)
            }
            Err(problem) => {
                self.undo.pop();
                Err(problem)
            }
        }
    }

    /// "Convert to Parameter" on a node (see [`super::promote`]); the
    /// parameter node ends up selected.
    pub fn convert_to_parameter(&mut self, id: NodeId) -> Result<NodeId, String> {
        let parameter = self.try_edit("Convert to Parameter", |graph| super::promote::to_parameter(graph, id))?;
        self.selection = BTreeSet::from([parameter]);
        Ok(parameter)
    }

    /// "Convert to Constant" on a parameter node.
    pub fn convert_to_constant(&mut self, id: NodeId) -> Result<(), String> {
        self.try_edit("Convert to Constant", |graph| super::promote::to_constant(graph, id))
    }

    /// "Promote to Parameter" on an unconnected input pin (from its context
    /// menu, or from a wire pulled out of it and dropped at `at`); the new
    /// parameter node ends up selected.
    pub fn promote_input_at(&mut self, node: NodeId, pin: &str, at: Option<layout::Point>) -> Result<NodeId, String> {
        let parameter = self.try_edit("Promote to Parameter", |graph| super::promote::promote_input(graph, node, pin, at))?;
        self.selection = BTreeSet::from([parameter]);
        Ok(parameter)
    }

    /// A Texture Sample reading `texture`, at `pos` (a texture dropped from
    /// the Content Browser). One undo step.
    pub fn add_texture_sample(&mut self, texture: &str, pos: layout::Point) -> NodeId {
        let id = self.add_node("texture_sample", pos);
        self.edit_live(|graph| graph.set_prop(id, "texture", Value::Texture(texture.to_owned())));
        id
    }

    /// Back to the library default: a property of a node, or the value of an
    /// unconnected input (which then follows the pin's default).
    pub fn reset_prop(&mut self, node: NodeId, prop: &str) {
        let Some(default) = self.graph.node(node).and_then(|n| super::promote::prop_default(&n.kind, prop)) else { return };
        self.edit("Reset to Default", |graph| graph.set_prop(node, prop, default));
    }

    pub fn reset_input(&mut self, node: NodeId, pin: &str) {
        self.edit("Reset to Default", |graph| {
            if let Some(node) = graph.node_mut(node) {
                node.inputs.remove(pin);
            }
        });
    }

    /// A call to the material function `function` (path in the Content).
    pub fn add_function_call(&mut self, function: &str, pos: layout::Point) -> NodeId {
        self.checkpoint("Add Material Function");
        let id = self.graph.add_node(nodes::FUNCTION_CALL, pos);
        self.graph.set_prop(id, "function", Value::Text(function.to_owned()));
        self.selection = BTreeSet::from([id]);
        self.refresh();
        id
    }

    fn unique_parameter_name(&self, base: &str) -> String {
        let taken: Vec<String> = self.graph.nodes.iter().filter_map(|n| n.prop_text("name").map(str::to_owned)).collect();
        let base = if base.is_empty() { "Param" } else { base };
        if !taken.iter().any(|name| name == base) {
            return base.to_owned();
        }
        (2..).map(|index| format!("{base} {index}")).find(|name| !taken.contains(name)).unwrap_or_else(|| base.to_owned())
    }

    /// A comment box around the selection (or at `pos` if it is empty).
    pub fn add_comment(&mut self, pos: layout::Point) -> NodeId {
        self.checkpoint("Add Comment");
        let around = layout::bounds_of(&self.graph, &self.pins, self.selection.iter().copied().filter(|id| self.graph.node(*id).is_some()));
        let (origin, size) = match around {
            Some((origin, size)) => ([origin[0] - 30., origin[1] - 30. - layout::COMMENT_TITLE], [size[0] + 60., size[1] + 60. + layout::COMMENT_TITLE]),
            None => (pos, [320., 200.]),
        };
        let id = self.graph.alloc_id();
        self.graph.comments.push(Comment { id, title: "Comment".to_owned(), pos: origin, size, color: [0.25, 0.35, 0.5] });
        self.selection = BTreeSet::from([id]);
        self.refresh();
        id
    }

    /// Deletes the selection (Material Output stays). Returns how many items it removed.
    pub fn delete_selection(&mut self) -> usize {
        let doomed: Vec<NodeId> = self
            .selection
            .iter()
            .copied()
            .filter(|id| self.graph.node(*id).is_none_or(|node| node.kind != nodes::MATERIAL_OUTPUT))
            .collect();
        if doomed.is_empty() {
            return 0;
        }
        self.checkpoint("Delete");
        for id in &doomed {
            // Removing a reroute does not break the wire: whoever read it reads its source.
            if self.graph.node(*id).is_some_and(layout::is_reroute)
                && let Some(source) = self.graph.source_of(*id, "in").cloned()
            {
                for link in &mut self.graph.links {
                    if link.from.node == *id {
                        link.from = source.clone();
                    }
                }
            }
            self.graph.remove_node(*id);
            self.graph.comments.retain(|comment| comment.id != *id);
        }
        self.selection.clear();
        self.refresh();
        doomed.len()
    }

    /// The selected piece of graph, for copy and duplicate.
    pub fn clip(&self) -> Option<Clip> {
        let nodes: Vec<Node> =
            self.graph.nodes.iter().filter(|node| self.selection.contains(&node.id) && node.kind != nodes::MATERIAL_OUTPUT).cloned().collect();
        let comments: Vec<Comment> = self.graph.comments.iter().filter(|comment| self.selection.contains(&comment.id)).cloned().collect();
        if nodes.is_empty() && comments.is_empty() {
            return None;
        }
        let ids: BTreeSet<NodeId> = nodes.iter().map(|node| node.id).collect();
        // The wires internal to the selection, plus those entering from outside (pasting in the same graph keeps them connected).
        let links = self.graph.links.iter().filter(|link| ids.contains(&link.to.node)).cloned().collect();
        Some(Clip { oxide_material_clip: 1, nodes, links, comments })
    }

    pub fn copy_text(&self) -> Option<String> {
        self.clip().and_then(|clip| ron::to_string(&clip).ok())
    }

    /// Pastes a piece of graph shifted by `offset`; the new items stay selected.
    pub fn paste(&mut self, clip: &Clip, offset: layout::Point, label: &str) -> usize {
        if clip.nodes.is_empty() && clip.comments.is_empty() {
            return 0;
        }
        self.checkpoint(label);
        let mut map: HashMap<NodeId, NodeId> = HashMap::new();
        let mut selection = BTreeSet::new();
        for node in &clip.nodes {
            // A material has only one Material Output.
            if node.kind == nodes::MATERIAL_OUTPUT {
                continue;
            }
            let id = self.graph.alloc_id();
            let mut copy = node.clone();
            copy.id = id;
            copy.pos = [node.pos[0] + offset[0], node.pos[1] + offset[1]];
            self.graph.nodes.push(copy);
            map.insert(node.id, id);
            selection.insert(id);
        }
        for comment in &clip.comments {
            let id = self.graph.alloc_id();
            let mut copy = comment.clone();
            copy.id = id;
            copy.pos = [comment.pos[0] + offset[0], comment.pos[1] + offset[1]];
            self.graph.comments.push(copy);
            selection.insert(id);
        }
        for link in &clip.links {
            let Some(to) = map.get(&link.to.node) else { continue };
            // The source: the copy if it was pasted, otherwise the original
            // node if it still exists in this graph.
            let from = match map.get(&link.from.node) {
                Some(from) => *from,
                None if self.graph.node(link.from.node).is_some() => link.from.node,
                None => continue,
            };
            self.graph.links.push(Link { from: PinRef::new(from, &link.from.pin), to: PinRef::new(*to, &link.to.pin) });
        }
        let count = selection.len();
        self.selection = selection;
        self.refresh();
        count
    }

    pub fn paste_text(&mut self, text: &str, at: Option<layout::Point>) -> usize {
        let Ok(clip) = ron::from_str::<Clip>(text) else { return 0 };
        let origin = clip.nodes.iter().map(|n| n.pos).chain(clip.comments.iter().map(|c| c.pos)).fold([f32::MAX; 2], |min, p| [min[0].min(p[0]), min[1].min(p[1])]);
        let offset = match at {
            Some(at) if origin[0] != f32::MAX => [at[0] - origin[0], at[1] - origin[1]],
            _ => [40., 40.],
        };
        self.paste(&clip, offset, "Paste")
    }

    pub fn duplicate_selection(&mut self) -> usize {
        match self.clip() {
            Some(clip) => self.paste(&clip, [40., 40.], "Duplicate"),
            None => 0,
        }
    }

    /// The items that move when dragging the selection: the selected ones
    /// plus the nodes inside the selected comment boxes.
    pub fn drag_set(&self) -> BTreeSet<NodeId> {
        let mut set = self.selection.clone();
        for comment in self.graph.comments.iter().filter(|comment| self.selection.contains(&comment.id)) {
            set.extend(layout::nodes_in_comment(&self.graph, comment));
        }
        set
    }

    /// Moves nodes and comments by `delta` from the positions `origins`.
    pub fn move_to(&mut self, origins: &BTreeMap<NodeId, layout::Point>, delta: layout::Point, snap: Option<f32>) {
        let place = |origin: layout::Point| {
            let mut pos = [origin[0] + delta[0], origin[1] + delta[1]];
            if let Some(grid) = snap.filter(|grid| *grid > 0.) {
                pos = [(pos[0] / grid).round() * grid, (pos[1] / grid).round() * grid];
            }
            pos
        };
        for node in &mut self.graph.nodes {
            if let Some(origin) = origins.get(&node.id) {
                node.pos = place(*origin);
            }
        }
        for comment in &mut self.graph.comments {
            if let Some(origin) = origins.get(&comment.id) {
                comment.pos = place(*origin);
            }
        }
        // Moving changes neither pins nor validation: just mark the edit.
        self.revision += 1;
    }

    pub fn position_of(&self, id: NodeId) -> Option<layout::Point> {
        self.graph.node(id).map(|node| node.pos).or_else(|| self.graph.comments.iter().find(|c| c.id == id).map(|c| c.pos))
    }

    // ----- links -----------------------------------------------------------

    /// The type of an output, if validation could compute it.
    pub fn output_type(&self, pin: &PinRef) -> Option<PinType> {
        self.validation.pin_types.get(&(pin.node, pin.pin.clone())).copied()
    }

    /// The declared type of an input.
    pub fn input_kind(&self, pin: &PinRef) -> Option<PinKind> {
        self.pins.get(&pin.node)?.inputs.iter().find(|p| p.name == pin.pin).map(|p| p.kind)
    }

    /// `true` if `node` depends (even indirectly) on `ancestor`.
    fn depends_on(&self, node: NodeId, ancestor: NodeId) -> bool {
        let mut stack = vec![node];
        let mut seen = BTreeSet::new();
        while let Some(current) = stack.pop() {
            if current == ancestor {
                return true;
            }
            if seen.insert(current) {
                stack.extend(self.graph.links.iter().filter(|link| link.to.node == current).map(|link| link.from.node));
            }
        }
        false
    }

    /// Why `from` (output) cannot be connected to `to` (input), if it cannot.
    pub fn connection_problem(&self, from: &PinRef, to: &PinRef) -> Option<String> {
        if from.node == to.node {
            return Some("A node cannot be connected to itself".to_owned());
        }
        if self.depends_on(from.node, to.node) {
            return Some("This link would create a cycle".to_owned());
        }
        let kind = self.input_kind(to)?;
        let source = self.output_type(from)?;
        match kind {
            PinKind::Fixed(target) if conversion(source, target).is_none() => Some(format!("Cannot connect {} to {}", source.label(), target.label())),
            PinKind::Dynamic if !source.is_numeric() && source != PinType::Bool => Some(format!("Cannot connect {} to a numeric input", source.label())),
            _ => None,
        }
    }

    /// Connects an output to an input. `Err` with the reason if it cannot.
    pub fn connect(&mut self, from: PinRef, to: PinRef) -> Result<(), String> {
        if let Some(problem) = self.connection_problem(&from, &to) {
            return Err(problem);
        }
        if self.graph.source_of(to.node, &to.pin) == Some(&from) {
            return Ok(());
        }
        self.edit("Connect", |graph| graph.connect(from, to));
        Ok(())
    }

    /// Removes the links of a pin (Alt+click).
    pub fn disconnect_pin(&mut self, node: NodeId, pin: &str, output: bool) {
        self.edit("Disconnect", |graph| {
            graph.links.retain(|link| if output { !(link.from.node == node && link.from.pin == pin) } else { !(link.to.node == node && link.to.pin == pin) });
        });
    }

    pub fn remove_link(&mut self, index: usize) {
        if index < self.graph.links.len() {
            self.edit("Delete Link", |graph| {
                graph.links.remove(index);
            });
        }
    }

    /// A reroute in the middle of link `index`.
    pub fn insert_reroute(&mut self, index: usize, pos: layout::Point) -> Option<NodeId> {
        let link = self.graph.links.get(index)?.clone();
        self.checkpoint("Add Reroute");
        let id = self.graph.add_node(nodes::REROUTE, [pos[0] - layout::REROUTE / 2., pos[1] - layout::REROUTE / 2.]);
        self.graph.links.remove(index);
        self.graph.connect(link.from, PinRef::new(id, "in"));
        self.graph.connect(PinRef::new(id, "out"), link.to);
        self.selection = BTreeSet::from([id]);
        self.refresh();
        Some(id)
    }

    /// The library nodes that can be connected to the given pin, with the pin
    /// to use: for the menu that opens when a wire is dropped on empty space.
    pub fn compatible_nodes(&self, pin: &PinRef, output: bool) -> Vec<(&'static NodeDef, String)> {
        let mut found = Vec::new();
        for def in nodes::all() {
            if def.hidden || def.kind == nodes::FUNCTION_CALL {
                continue;
            }
            if output {
                // From an output: needs an input that accepts its type.
                let Some(source) = self.output_type(pin) else { continue };
                let accepts = def.inputs.iter().find(|input| match input.kind {
                    PinKind::Fixed(target) => conversion(source, target).is_some(),
                    PinKind::Dynamic => source.is_numeric() || source == PinType::Bool,
                    PinKind::Any => true,
                });
                if let Some(input) = accepts {
                    found.push((def, input.name.clone()));
                }
            } else {
                // From an input: needs an output that converts to it.
                let Some(kind) = self.input_kind(pin) else { continue };
                let gives = def.outputs.iter().find(|out| match (kind, out.kind) {
                    (PinKind::Fixed(target), PinKind::Fixed(source)) => conversion(source, target).is_some(),
                    (PinKind::Fixed(target), PinKind::Dynamic) => target.is_numeric() || target == PinType::Bool,
                    (PinKind::Dynamic, PinKind::Fixed(source)) => source.is_numeric() || source == PinType::Bool,
                    _ => true,
                });
                if let Some(out) = gives {
                    found.push((def, out.name.clone()));
                }
            }
        }
        found
    }

    // ----- selection -------------------------------------------------------

    pub fn select_only(&mut self, id: NodeId) {
        self.selection = BTreeSet::from([id]);
    }

    pub fn toggle_selected(&mut self, id: NodeId) {
        if !self.selection.remove(&id) {
            self.selection.insert(id);
        }
    }

    pub fn select_all(&mut self) {
        self.selection = self.graph.nodes.iter().map(|n| n.id).chain(self.graph.comments.iter().map(|c| c.id)).collect();
    }

    /// Selects what touches the rectangle (in graph units).
    pub fn select_rect(&mut self, a: layout::Point, b: layout::Point, add: bool) {
        let min = [a[0].min(b[0]), a[1].min(b[1])];
        let max = [a[0].max(b[0]), a[1].max(b[1])];
        if !add {
            self.selection.clear();
        }
        let empty = NodePins::default();
        for node in &self.graph.nodes {
            let size = layout::node_size(node, self.pins.get(&node.id).unwrap_or(&empty));
            if node.pos[0] <= max[0] && node.pos[0] + size[0] >= min[0] && node.pos[1] <= max[1] && node.pos[1] + size[1] >= min[1] {
                self.selection.insert(node.id);
            }
        }
        // A comment is selected if the rectangle contains its title bar.
        for comment in &self.graph.comments {
            if comment.pos[0] >= min[0] && comment.pos[0] + comment.size[0] <= max[0] && comment.pos[1] >= min[1] && comment.pos[1] + layout::COMMENT_TITLE <= max[1] {
                self.selection.insert(comment.id);
            }
        }
    }

    /// The only selected node, if there is exactly one.
    pub fn single_selected_node(&self) -> Option<&Node> {
        let mut nodes = self.selection.iter().filter_map(|id| self.graph.node(*id));
        let first = nodes.next()?;
        nodes.next().is_none().then_some(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_render::material_graph::core::GraphKind;

    fn document() -> Document {
        let dir = std::env::temp_dir().join(format!("oxide-matdoc-{}-{:?}", std::process::id(), std::thread::current().id()));
        Document::from_graph("materials/test.oxmat", dir.join("materials/test.oxmat"), &dir, MaterialGraph::new_material())
    }

    fn output(document: &Document) -> NodeId {
        document.graph.output_node().unwrap().id
    }

    #[test]
    fn edits_undo_and_redo() {
        let mut doc = document();
        assert!(!doc.is_dirty() && !doc.can_undo());
        let constant = doc.add_node("constant", [10., 20.]);
        let out = output(&doc);
        doc.connect(PinRef::new(constant, "out"), PinRef::new(out, "roughness")).unwrap();
        assert!(doc.is_dirty());
        assert_eq!(doc.graph.links.len(), 1);
        assert_eq!(doc.undo().as_deref(), Some("Connect"));
        assert!(doc.graph.links.is_empty());
        assert_eq!(doc.undo().as_deref(), Some("Add Node"));
        assert!(doc.graph.node(constant).is_none() && !doc.is_dirty());
        assert_eq!(doc.redo().as_deref(), Some("Add Node"));
        assert_eq!(doc.redo().as_deref(), Some("Connect"));
        assert_eq!(doc.graph.links.len(), 1);
        // A new edit discards redo.
        doc.undo();
        doc.add_node("add", [0., 0.]);
        assert!(!doc.can_redo());
        // An edit that changes nothing leaves no undo step.
        let steps = doc.undo.len();
        doc.edit("Nothing", |_| {});
        assert_eq!(doc.undo.len(), steps);
    }

    #[test]
    fn connections_check_types_and_cycles() {
        let mut doc = document();
        let out = output(&doc);
        let uv = doc.add_node("tex_coord", [0., 0.]);
        let add = doc.add_node("add", [0., 0.]);
        let multiply = doc.add_node("multiply", [0., 0.]);
        let texture = doc.add_node("texture_object", [0., 0.]);
        // vec2 → vec3: rejected, the graph does not change.
        let error = doc.connect(PinRef::new(uv, "uv"), PinRef::new(out, "base_color")).unwrap_err();
        assert!(error.contains("Vector 2"), "{error}");
        assert!(doc.graph.links.is_empty());
        // Texture into a numeric input.
        assert!(doc.connect(PinRef::new(texture, "texture"), PinRef::new(add, "a")).is_err());
        // Cycle.
        doc.connect(PinRef::new(add, "out"), PinRef::new(multiply, "a")).unwrap();
        let error = doc.connect(PinRef::new(multiply, "out"), PinRef::new(add, "b")).unwrap_err();
        assert!(error.contains("cycle"));
        assert!(doc.connect(PinRef::new(add, "out"), PinRef::new(add, "a")).is_err());
        // An input has a single wire: the second replaces the first.
        doc.connect(PinRef::new(uv, "uv"), PinRef::new(multiply, "a")).unwrap();
        assert_eq!(doc.graph.links.len(), 1);
        assert_eq!(doc.errors(), 0);
        doc.disconnect_pin(multiply, "a", false);
        assert!(doc.graph.links.is_empty());
    }

    #[test]
    fn copy_paste_duplicate_and_delete() {
        let mut doc = document();
        let out = output(&doc);
        let outside = doc.add_node("constant", [-400., 0.]);
        let a = doc.add_node("add", [-200., 0.]);
        let b = doc.add_node("one_minus", [0., 0.]);
        doc.connect(PinRef::new(outside, "out"), PinRef::new(a, "a")).unwrap();
        doc.connect(PinRef::new(a, "out"), PinRef::new(b, "value")).unwrap();
        doc.connect(PinRef::new(b, "out"), PinRef::new(out, "roughness")).unwrap();
        doc.selection = BTreeSet::from([a, b, out]);
        let text = doc.copy_text().unwrap();
        let before = doc.graph.nodes.len();
        assert_eq!(doc.paste_text(&text, Some([500., 500.])), 2, "Material Output is not copied");
        assert_eq!(doc.graph.nodes.len(), before + 2);
        let pasted: Vec<NodeId> = doc.selection.iter().copied().collect();
        // The internal wire and the one entering from outside were recreated; the one to the output was not.
        assert_eq!(doc.graph.links.len(), 5);
        assert!(doc.graph.links.iter().any(|l| l.from.node == outside && pasted.contains(&l.to.node)));
        let min_x = pasted.iter().map(|id| doc.graph.node(*id).unwrap().pos[0]).fold(f32::MAX, f32::min);
        assert_eq!(min_x, 500.);
        assert_eq!(doc.duplicate_selection(), 2);
        assert_eq!(doc.undo().as_deref(), Some("Duplicate"));
        assert_eq!(doc.undo().as_deref(), Some("Paste"));
        assert_eq!(doc.graph.nodes.len(), before);
        // Any other text on the clipboard: nothing.
        assert_eq!(doc.paste_text("hello", None), 0);

        doc.select_all();
        let removed = doc.delete_selection();
        assert_eq!(removed, 3);
        assert_eq!(doc.graph.nodes.len(), 1, "Material Output stays");
        assert!(doc.graph.links.is_empty());
    }

    #[test]
    fn reroutes_keep_the_wire_when_deleted() {
        let mut doc = document();
        let out = output(&doc);
        let constant = doc.add_node("constant", [-300., 0.]);
        doc.connect(PinRef::new(constant, "out"), PinRef::new(out, "metallic")).unwrap();
        let reroute = doc.insert_reroute(0, [-100., 40.]).unwrap();
        assert_eq!(doc.graph.links.len(), 2);
        assert_eq!(doc.errors(), 0);
        assert_eq!(doc.output_type(&PinRef::new(reroute, "out")), Some(PinType::Float));
        doc.selection = BTreeSet::from([reroute]);
        doc.delete_selection();
        assert_eq!(doc.graph.links, vec![Link { from: PinRef::new(constant, "out"), to: PinRef::new(out, "metallic") }]);
    }

    #[test]
    fn comments_move_their_nodes() {
        let mut doc = document();
        let a = doc.add_node("constant", [0., 0.]);
        let b = doc.add_node("constant", [100., 60.]);
        let far = doc.add_node("constant", [900., 900.]);
        doc.selection = BTreeSet::from([a, b]);
        let comment = doc.add_comment([0., 0.]);
        assert_eq!(doc.selection, BTreeSet::from([comment]));
        let set = doc.drag_set();
        assert!(set.contains(&a) && set.contains(&b) && !set.contains(&far));
        let origins: BTreeMap<NodeId, layout::Point> = set.iter().filter_map(|id| doc.position_of(*id).map(|p| (*id, p))).collect();
        doc.checkpoint("Move");
        doc.move_to(&origins, [13., 7.], Some(10.));
        assert_eq!(doc.graph.node(a).unwrap().pos, [10., 10.]);
        assert_eq!(doc.graph.node(b).unwrap().pos, [110., 70.]);
        assert_eq!(doc.graph.node(far).unwrap().pos, [900., 900.]);
        doc.undo();
        assert_eq!(doc.graph.node(a).unwrap().pos, [0., 0.]);
    }

    #[test]
    fn parameters_get_unique_names_and_compatible_nodes_are_filtered() {
        let mut doc = document();
        let first = doc.add_node("scalar_parameter", [0., 0.]);
        let second = doc.add_node("scalar_parameter", [0., 0.]);
        assert_eq!(doc.graph.node(first).unwrap().prop_text("name"), Some("Scalar"));
        assert_eq!(doc.graph.node(second).unwrap().prop_text("name"), Some("Scalar 2"));
        assert_eq!(doc.errors(), 0);

        let texture = doc.add_node("texture_parameter", [0., 0.]);
        let from_texture = doc.compatible_nodes(&PinRef::new(texture, "texture"), true);
        assert!(from_texture.iter().any(|(def, pin)| def.kind == "texture_sample" && pin == "texture"));
        assert!(!from_texture.iter().any(|(def, _)| def.kind == "add"), "a texture does not go into Add");
        let out = output(&doc);
        let into_normal = doc.compatible_nodes(&PinRef::new(out, "normal"), false);
        assert!(into_normal.iter().any(|(def, _)| def.kind == "normal_map"));
        assert!(!into_normal.iter().any(|(def, _)| def.kind == "texture_object"));
        assert!(!into_normal.iter().any(|(def, _)| def.kind == "tex_coord"), "a vec2 does not go into a vec3");
    }

    #[test]
    fn save_and_reopen() {
        let dir = std::env::temp_dir().join(format!("oxide-matdoc-save-{}", std::process::id()));
        let file = dir.join("materials/saved.oxmat");
        let mut doc = Document::from_graph("materials/saved.oxmat", file.clone(), &dir, MaterialGraph::new_material());
        doc.add_node("noise_fbm", [5., 5.]);
        assert!(doc.is_dirty());
        doc.save().unwrap();
        assert!(!doc.is_dirty());
        let reopened = Document::open("materials/saved.oxmat", &dir).unwrap();
        assert_eq!(reopened.graph, doc.graph);
        assert_eq!(reopened.graph.kind, GraphKind::Material);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
