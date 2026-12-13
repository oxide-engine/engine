//! Il documento di un grafo aperto nell'editor: il grafo, la sua validazione,
//! la selezione, l'annulla e tutte le modifiche. Niente GPUI: le viste
//! chiamano questi metodi e ridisegnano.
//!
//! L'annulla tiene copie intere del grafo (i grafi sono piccoli): ogni
//! modifica chiama [`Document::checkpoint`] prima di cambiare, un
//! trascinamento una volta sola all'inizio.

use super::layout;
use oxide_render::material_graph::core::codegen::{FunctionLibrary, NodePins, Severity, Validation, node_pins, validate};
use oxide_render::material_graph::core::nodes::{self, NodeDef, PinKind};
use oxide_render::material_graph::core::{Comment, Link, MaterialGraph, Node, NodeId, PinRef, PinType, Value, conversion};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// Passi di annulla tenuti in memoria.
const UNDO_LIMIT: usize = 200;

/// Le funzioni di materiale lette dal Content del progetto.
pub struct DiskFunctions {
    content: PathBuf,
    cache: RefCell<HashMap<String, Option<MaterialGraph>>>,
}

impl DiskFunctions {
    pub fn new(content: PathBuf) -> Self {
        Self { content, cache: RefCell::new(HashMap::new()) }
    }

    /// Dimentica i file letti (dopo un reimport).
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

struct Snapshot {
    label: String,
    graph: MaterialGraph,
    selection: BTreeSet<NodeId>,
}

/// Un pezzo di grafo negli appunti.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Clip {
    /// Per riconoscere il testo negli appunti.
    pub oxide_material_clip: u32,
    pub nodes: Vec<Node>,
    pub links: Vec<Link>,
    pub comments: Vec<Comment>,
}

pub struct Document {
    /// Percorso nel Content.
    pub path: String,
    pub file: PathBuf,
    pub graph: MaterialGraph,
    pub validation: Validation,
    /// I pin di ogni nodo (quelli delle chiamate a funzione vengono dal file).
    pub pins: BTreeMap<NodeId, NodePins>,
    /// Nodi e commenti selezionati (gli id sono unici fra i due).
    pub selection: BTreeSet<NodeId>,
    pub functions: DiskFunctions,
    /// Cresce a ogni modifica del grafo: chi mostra l'anteprima lo confronta.
    pub revision: u64,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    saved: MaterialGraph,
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

    /// Ricalcola pin e validazione dopo una modifica.
    fn refresh(&mut self) {
        self.pins = self.graph.nodes.iter().map(|node| (node.id, node_pins(node, &self.functions))).collect();
        self.validation = validate(&self.graph, &self.functions);
        self.selection.retain(|id| self.graph.node(*id).is_some() || self.graph.comments.iter().any(|c| c.id == *id));
        self.revision += 1;
    }

    /// I file delle funzioni sono cambiati sul disco: si rileggono.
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
        Ok(())
    }

    /// Torna al grafo dell'ultimo salvataggio, come una modifica annullabile.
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

    // ----- annulla ---------------------------------------------------------

    /// Salva lo stato corrente per l'annulla. Va chiamato prima di cambiare.
    pub fn checkpoint(&mut self, label: &str) {
        self.undo.push(Snapshot { label: label.to_owned(), graph: self.graph.clone(), selection: self.selection.clone() });
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Toglie l'ultimo checkpoint se nel frattempo non è cambiato niente
    /// (un click senza trascinamento).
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

    /// Annulla l'ultima modifica; restituisce la sua etichetta.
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

    /// Una modifica qualunque del grafo, con il suo passo di annulla.
    pub fn edit(&mut self, label: &str, change: impl FnOnce(&mut MaterialGraph)) {
        self.checkpoint(label);
        change(&mut self.graph);
        self.discard_checkpoint_if_unchanged();
        self.refresh();
    }

    /// Una modifica dentro un trascinamento già aperto con [`Self::checkpoint`].
    pub fn edit_live(&mut self, change: impl FnOnce(&mut MaterialGraph)) {
        change(&mut self.graph);
        self.refresh();
    }

    // ----- nodi ------------------------------------------------------------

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

    /// Una chiamata alla funzione di materiale `function` (percorso nel Content).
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

    /// Un riquadro di commento intorno alla selezione (o in `pos` se è vuota).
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

    /// Elimina la selezione (Material Output resta). Restituisce quanti elementi ha tolto.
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
            // Togliere un reroute non spezza il filo: chi lo leggeva legge la sua sorgente.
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

    /// Il pezzo di grafo selezionato, per copia e duplica.
    pub fn clip(&self) -> Option<Clip> {
        let nodes: Vec<Node> =
            self.graph.nodes.iter().filter(|node| self.selection.contains(&node.id) && node.kind != nodes::MATERIAL_OUTPUT).cloned().collect();
        let comments: Vec<Comment> = self.graph.comments.iter().filter(|comment| self.selection.contains(&comment.id)).cloned().collect();
        if nodes.is_empty() && comments.is_empty() {
            return None;
        }
        let ids: BTreeSet<NodeId> = nodes.iter().map(|node| node.id).collect();
        // I fili interni alla selezione, più quelli che entrano da fuori (incollando nello stesso grafo restano collegati).
        let links = self.graph.links.iter().filter(|link| ids.contains(&link.to.node)).cloned().collect();
        Some(Clip { oxide_material_clip: 1, nodes, links, comments })
    }

    pub fn copy_text(&self) -> Option<String> {
        self.clip().and_then(|clip| ron::to_string(&clip).ok())
    }

    /// Incolla un pezzo di grafo spostato di `offset`; i nuovi elementi restano selezionati.
    pub fn paste(&mut self, clip: &Clip, offset: layout::Point, label: &str) -> usize {
        if clip.nodes.is_empty() && clip.comments.is_empty() {
            return 0;
        }
        self.checkpoint(label);
        let mut map: HashMap<NodeId, NodeId> = HashMap::new();
        let mut selection = BTreeSet::new();
        for node in &clip.nodes {
            // In un materiale c'è un solo Material Output.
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
            // La sorgente: la copia se è stata incollata, altrimenti il nodo
            // originale se in questo grafo esiste ancora.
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

    /// Gli elementi che si muovono trascinando la selezione: i selezionati
    /// più i nodi dentro i riquadri di commento selezionati.
    pub fn drag_set(&self) -> BTreeSet<NodeId> {
        let mut set = self.selection.clone();
        for comment in self.graph.comments.iter().filter(|comment| self.selection.contains(&comment.id)) {
            set.extend(layout::nodes_in_comment(&self.graph, comment));
        }
        set
    }

    /// Sposta nodi e commenti di `delta` rispetto alle posizioni `origins`.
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
        // Spostare non cambia né pin né validazione: basta segnare la modifica.
        self.revision += 1;
    }

    pub fn position_of(&self, id: NodeId) -> Option<layout::Point> {
        self.graph.node(id).map(|node| node.pos).or_else(|| self.graph.comments.iter().find(|c| c.id == id).map(|c| c.pos))
    }

    // ----- collegamenti ----------------------------------------------------

    /// Il tipo di un'uscita, se la validazione l'ha potuto calcolare.
    pub fn output_type(&self, pin: &PinRef) -> Option<PinType> {
        self.validation.pin_types.get(&(pin.node, pin.pin.clone())).copied()
    }

    /// Il tipo dichiarato di un ingresso.
    pub fn input_kind(&self, pin: &PinRef) -> Option<PinKind> {
        self.pins.get(&pin.node)?.inputs.iter().find(|p| p.name == pin.pin).map(|p| p.kind)
    }

    /// `true` se `node` dipende (anche indirettamente) da `ancestor`.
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

    /// Perché `from` (uscita) non si può collegare a `to` (ingresso), se non si può.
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

    /// Collega un'uscita a un ingresso. `Err` con il motivo se non si può.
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

    /// Toglie i collegamenti di un pin (Alt+click).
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

    /// Un reroute in mezzo al collegamento `index`.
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

    /// I nodi della libreria che si possono collegare al pin dato, con il pin
    /// da usare: per il menu che si apre lasciando un filo nel vuoto.
    pub fn compatible_nodes(&self, pin: &PinRef, output: bool) -> Vec<(&'static NodeDef, String)> {
        let mut found = Vec::new();
        for def in nodes::all() {
            if def.hidden || def.kind == nodes::FUNCTION_CALL {
                continue;
            }
            if output {
                // Da un'uscita: serve un ingresso che accetti il suo tipo.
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
                // Da un ingresso: serve un'uscita che ci si possa convertire.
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

    // ----- selezione -------------------------------------------------------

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

    /// Seleziona ciò che tocca il rettangolo (in unità del grafo).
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
        // Un commento si seleziona se il rettangolo ne contiene la barra del titolo.
        for comment in &self.graph.comments {
            if comment.pos[0] >= min[0] && comment.pos[0] + comment.size[0] <= max[0] && comment.pos[1] >= min[1] && comment.pos[1] + layout::COMMENT_TITLE <= max[1] {
                self.selection.insert(comment.id);
            }
        }
    }

    /// Il solo nodo selezionato, se è uno.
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
        // Una modifica nuova butta il ripeti.
        doc.undo();
        doc.add_node("add", [0., 0.]);
        assert!(!doc.can_redo());
        // Una modifica che non cambia niente non lascia un passo di annulla.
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
        // vec2 → vec3: rifiutato, il grafo non cambia.
        let error = doc.connect(PinRef::new(uv, "uv"), PinRef::new(out, "base_color")).unwrap_err();
        assert!(error.contains("Vector 2"), "{error}");
        assert!(doc.graph.links.is_empty());
        // Texture in un ingresso numerico.
        assert!(doc.connect(PinRef::new(texture, "texture"), PinRef::new(add, "a")).is_err());
        // Ciclo.
        doc.connect(PinRef::new(add, "out"), PinRef::new(multiply, "a")).unwrap();
        let error = doc.connect(PinRef::new(multiply, "out"), PinRef::new(add, "b")).unwrap_err();
        assert!(error.contains("cycle"));
        assert!(doc.connect(PinRef::new(add, "out"), PinRef::new(add, "a")).is_err());
        // Un ingresso ha un solo filo: il secondo sostituisce il primo.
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
        // Il filo interno e quello che entra da fuori sono stati ricreati; quello verso l'uscita no.
        assert_eq!(doc.graph.links.len(), 5);
        assert!(doc.graph.links.iter().any(|l| l.from.node == outside && pasted.contains(&l.to.node)));
        let min_x = pasted.iter().map(|id| doc.graph.node(*id).unwrap().pos[0]).fold(f32::MAX, f32::min);
        assert_eq!(min_x, 500.);
        assert_eq!(doc.duplicate_selection(), 2);
        assert_eq!(doc.undo().as_deref(), Some("Duplicate"));
        assert_eq!(doc.undo().as_deref(), Some("Paste"));
        assert_eq!(doc.graph.nodes.len(), before);
        // Testo qualunque negli appunti: niente.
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
