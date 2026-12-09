//! Il grafo dei riferimenti per il Reference Viewer: chi usa chi fra gli
//! asset del Content, il codice Rust del gioco, le entità del livello aperto e
//! le impostazioni del progetto.
//!
//! - **Asset → asset**: le dipendenze del database (glTF, materiali, grafi di
//!   animazione...) più i percorsi fra virgolette nei testi degli asset
//!   (scene, materiali, effetti, UI) e i `use` degli script Tarsia.
//! - **Codice → asset**: i percorsi fra virgolette nei `.rs` del gioco
//!   (`"ai/hunter.ox"`, `include_str!("../Content/ui/hud.oxui")`).
//! - **Entità → asset**: quello che ogni entità del livello usa, chiesto al
//!   gioco (`oxide.level.assets`): modelli, materiali, lo script di un
//!   `TarsiaScript`.
//! - **Progetto → livello**: il livello di partenza del file di progetto.
//!
//! Le frecce vanno sempre da chi usa a chi è usato: nel grafo chi usa sta a
//! sinistra, chi è usato a destra. Niente GPUI qui: il pannello sta in
//! `panels::reference_viewer`.

use oxide_project::AssetKind;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Un nodo del grafo.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RefNode {
    /// Un asset del Content (percorso relativo a `Content/`).
    Asset { path: String },
    /// Un file del codice del gioco (relativo alla cartella del gioco).
    Code { path: String },
    /// Un'entità del livello aperto.
    Entity { id: u64, name: String },
    /// Le impostazioni del progetto (il file `.oxideprj`).
    Project,
}

impl RefNode {
    pub fn asset(path: impl Into<String>) -> Self {
        Self::Asset { path: path.into() }
    }

    pub fn asset_path(&self) -> Option<&str> {
        match self {
            Self::Asset { path } => Some(path),
            _ => None,
        }
    }
}

/// Un asset come lo vede l'indice.
pub struct AssetInfo {
    pub path: String,
    pub kind: AssetKind,
    /// Le dipendenze note al database (percorsi).
    pub dependencies: Vec<String>,
    /// Il testo, per gli asset che nominano altri asset nel testo.
    pub text: Option<String>,
}

/// Tutto quello da cui si costruisce l'indice.
#[derive(Default)]
pub struct IndexInput {
    pub assets: Vec<AssetInfo>,
    /// I file del codice del gioco: (percorso relativo, testo).
    pub code: Vec<(String, String)>,
    pub start_level: Option<String>,
    /// Le entità del livello: (id, nome, asset usati come percorsi del Content).
    pub entities: Vec<(u64, String, Vec<String>)>,
}

/// Tutti i riferimenti del progetto, nei due versi.
#[derive(Default, Debug)]
pub struct ReferenceIndex {
    uses: BTreeMap<RefNode, BTreeSet<RefNode>>,
    used_by: BTreeMap<RefNode, BTreeSet<RefNode>>,
    kinds: HashMap<String, AssetKind>,
}

impl ReferenceIndex {
    pub fn build(input: IndexInput) -> Self {
        let mut index = Self { kinds: input.assets.iter().map(|asset| (asset.path.clone(), asset.kind)).collect(), ..Self::default() };
        let modules = script_modules(input.assets.iter().filter(|asset| asset.kind == AssetKind::Script).map(|asset| asset.path.as_str()));
        for asset in &input.assets {
            let from = RefNode::asset(&asset.path);
            for dependency in &asset.dependencies {
                index.link(&from, dependency);
            }
            let Some(text) = &asset.text else { continue };
            for quoted in quoted_paths(text) {
                index.link(&from, &quoted);
            }
            if asset.kind == AssetKind::Script {
                for module in script_uses(text) {
                    if let Some(path) = resolve_module(&modules, &module) {
                        index.link(&from, path);
                    }
                }
            }
        }
        for (file, text) in &input.code {
            let from = RefNode::Code { path: file.clone() };
            for quoted in quoted_paths(text) {
                index.link(&from, &quoted);
            }
        }
        if let Some(level) = &input.start_level {
            index.link(&RefNode::Project, level);
        }
        for (id, name, assets) in &input.entities {
            let from = RefNode::Entity { id: *id, name: name.clone() };
            for asset in assets {
                index.link(&from, asset);
            }
        }
        index
    }

    /// `from` usa l'asset `path`, se esiste ed è un altro.
    fn link(&mut self, from: &RefNode, path: &str) {
        if !self.kinds.contains_key(path) || from.asset_path() == Some(path) {
            return;
        }
        let to = RefNode::asset(path);
        self.uses.entry(from.clone()).or_default().insert(to.clone());
        self.used_by.entry(to).or_default().insert(from.clone());
    }

    pub fn kind(&self, path: &str) -> Option<AssetKind> {
        self.kinds.get(path).copied()
    }

    pub fn uses(&self, node: &RefNode) -> impl Iterator<Item = &RefNode> {
        self.uses.get(node).into_iter().flatten()
    }

    pub fn used_by(&self, node: &RefNode) -> impl Iterator<Item = &RefNode> {
        self.used_by.get(node).into_iter().flatten()
    }

    /// I nodi attorno a `focus`: chi lo usa (a sinistra, fino a
    /// `referencers` passi) e cosa usa (a destra, fino a `dependencies`).
    pub fn neighborhood(&self, focus: &RefNode, options: &GraphOptions) -> RefGraph {
        let visible = |node: &RefNode| match node {
            RefNode::Asset { .. } => true,
            RefNode::Code { .. } | RefNode::Project => options.code,
            RefNode::Entity { .. } => options.level,
        };
        let mut columns: BTreeMap<i32, Vec<RefNode>> = BTreeMap::new();
        let mut placed: HashSet<RefNode> = HashSet::from([focus.clone()]);
        let mut hidden: BTreeMap<i32, usize> = BTreeMap::new();
        columns.insert(0, vec![focus.clone()]);
        for (side, depth) in [(1i32, options.dependencies), (-1, options.referencers)] {
            let mut frontier = vec![focus.clone()];
            for step in 1..=depth as i32 {
                let mut next: Vec<RefNode> = Vec::new();
                for node in &frontier {
                    let neighbours: Vec<&RefNode> = if side > 0 { self.uses(node).collect() } else { self.used_by(node).collect() };
                    for neighbour in neighbours {
                        if visible(neighbour) && !placed.contains(neighbour) && !next.contains(neighbour) {
                            next.push(neighbour.clone());
                        }
                    }
                }
                if next.is_empty() {
                    break;
                }
                next.sort_by_cached_key(|node| self.sort_key(node));
                let column = side * step;
                if next.len() > options.per_column {
                    hidden.insert(column, next.len() - options.per_column);
                    next.truncate(options.per_column);
                }
                placed.extend(next.iter().cloned());
                columns.insert(column, next.clone());
                frontier = next;
            }
        }
        self.order_columns(&mut columns);

        let mut nodes = Vec::new();
        let mut at: HashMap<RefNode, (usize, i32)> = HashMap::new();
        for (column, list) in &columns {
            for (row, node) in list.iter().enumerate() {
                at.insert(node.clone(), (nodes.len(), *column));
                nodes.push(PlacedNode { node: node.clone(), column: *column, row, rows: list.len() });
            }
        }
        let mut edges = Vec::new();
        for (from, &(a, column_a)) in &at {
            for to in self.uses(from) {
                if let Some(&(b, column_b)) = at.get(to)
                    && column_a < column_b
                {
                    edges.push((a, b));
                }
            }
        }
        edges.sort_unstable();
        RefGraph { nodes, edges, hidden }
    }

    /// Ogni colonna in ordine di vicinanza ai nodi della colonna più interna
    /// (baricentro), così le frecce si incrociano poco.
    fn order_columns(&self, columns: &mut BTreeMap<i32, Vec<RefNode>>) {
        let keys: Vec<i32> = columns.keys().copied().collect();
        let mut outward: Vec<i32> = keys.iter().copied().filter(|c| *c > 0).collect();
        outward.sort_unstable();
        let mut inward: Vec<i32> = keys.iter().copied().filter(|c| *c < 0).collect();
        inward.sort_unstable_by(|a, b| b.cmp(a));
        for column in outward.into_iter().chain(inward) {
            let inner = column - column.signum();
            let Some(inner_nodes) = columns.get(&inner).cloned() else { continue };
            let row_of: HashMap<&RefNode, usize> = inner_nodes.iter().enumerate().map(|(row, node)| (node, row)).collect();
            let Some(list) = columns.get_mut(&column) else { continue };
            let centre = |node: &RefNode| {
                let rows: Vec<usize> = self.uses(node).chain(self.used_by(node)).filter_map(|other| row_of.get(other).copied()).collect();
                if rows.is_empty() { f32::MAX } else { rows.iter().sum::<usize>() as f32 / rows.len() as f32 }
            };
            let mut keyed: Vec<(f32, RefNode)> = list.drain(..).map(|node| (centre(&node), node)).collect();
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
            list.extend(keyed.into_iter().map(|(_, node)| node));
        }
    }

    /// Prima il livello e i suoi script, poi gli altri asset per tipo, poi il
    /// codice; a parità per nome.
    fn sort_key(&self, node: &RefNode) -> (u8, String) {
        match node {
            RefNode::Project => (0, String::new()),
            RefNode::Entity { name, .. } => (1, name.to_lowercase()),
            RefNode::Asset { path } => (2 + self.kind(path).map_or(20, kind_rank), title(node).to_lowercase()),
            RefNode::Code { path } => (40, path.to_lowercase()),
        }
    }
}

fn kind_rank(kind: AssetKind) -> u8 {
    use AssetKind::*;
    match kind {
        Scene => 0,
        Script => 1,
        Gltf => 2,
        Material | MaterialInstance | MaterialFunction => 3,
        Texture | HdrTexture => 4,
        AnimGraph => 5,
        Effect | VectorField | Splat => 6,
        Audio | AudioMixer => 7,
        Ui | UiTheme | Font | Locale => 8,
        Terrain => 9,
        Shader => 10,
        Buffer => 11,
    }
}

/// Quanti passi e che cosa mostrare.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphOptions {
    pub referencers: usize,
    pub dependencies: usize,
    /// Codice del gioco e impostazioni del progetto.
    pub code: bool,
    /// Entità del livello aperto.
    pub level: bool,
    /// Nodi al massimo per colonna: gli altri si contano.
    pub per_column: usize,
}

impl Default for GraphOptions {
    fn default() -> Self {
        Self { referencers: 1, dependencies: 1, code: true, level: true, per_column: 40 }
    }
}

/// Il pezzo di grafo da disegnare.
#[derive(Debug, Default)]
pub struct RefGraph {
    pub nodes: Vec<PlacedNode>,
    /// (chi usa, chi è usato), indici in `nodes`.
    pub edges: Vec<(usize, usize)>,
    /// Nodi non mostrati per colonna (oltre `per_column`).
    pub hidden: BTreeMap<i32, usize>,
}

#[derive(Debug, Clone)]
pub struct PlacedNode {
    pub node: RefNode,
    /// 0 è il nodo al centro; negativo chi lo usa, positivo cosa usa.
    pub column: i32,
    pub row: usize,
    /// Quanti nodi ha la sua colonna.
    pub rows: usize,
}

/// Il nome breve di un nodo.
pub fn title(node: &RefNode) -> String {
    match node {
        RefNode::Asset { path } | RefNode::Code { path } => path.rsplit('/').next().unwrap_or(path).to_owned(),
        RefNode::Entity { name, .. } => name.clone(),
        RefNode::Project => "Project Settings".to_owned(),
    }
}

/// I percorsi fra virgolette in un testo, senza la parte dopo `#`. Un
/// percorso dentro `Content/` (`include_str!("../Content/ai/hunter.ox")`)
/// diventa relativo al Content.
pub fn quoted_paths(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = text;
    while let Some(start) = rest.find('"') {
        let after = &rest[start + 1..];
        let Some(end) = after.find(['"', '\n']) else { break };
        let quoted = &after[..end];
        rest = &after[end + 1..];
        if quoted.is_empty() || quoted.len() > 260 || !quoted.contains('.') {
            continue;
        }
        let path = quoted.split('#').next().unwrap_or(quoted).replace('\\', "/");
        let path = match path.rfind("Content/") {
            Some(at) => path[at + "Content/".len()..].to_owned(),
            None => path,
        };
        out.insert(path);
    }
    out
}

/// I moduli che uno script importa: `use ai.common.{Helper}` → `ai.common`.
/// Senza graffe (`use ai.common.Helper`) l'ultimo pezzo può essere il nome
/// importato: lo scioglie [`resolve_module`].
pub fn script_uses(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix("use ") else { continue };
        let rest = rest.trim().trim_end_matches(';').trim();
        let module = rest.split(".{").next().unwrap_or(rest).split(['{', ' ']).next().unwrap_or("").trim_end_matches('.');
        if !module.is_empty() {
            out.push(module.to_owned());
        }
    }
    out
}

/// Nome del modulo → percorso dello script (`ai/hunter.ox` è `ai.hunter`; il
/// prefisso `scripts.` si può omettere, come nel compilatore).
fn script_modules<'a>(paths: impl Iterator<Item = &'a str>) -> HashMap<String, String> {
    let mut modules = HashMap::new();
    for path in paths {
        let module = path.trim_end_matches(".ox").replace('/', ".");
        if let Some(short) = module.strip_prefix("scripts.") {
            modules.insert(short.to_owned(), path.to_owned());
        }
        modules.insert(module, path.to_owned());
    }
    modules
}

fn resolve_module<'a>(modules: &'a HashMap<String, String>, module: &str) -> Option<&'a String> {
    modules.get(module).or_else(|| module.rsplit_once('.').and_then(|(parent, _)| modules.get(parent)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(path: &str, kind: AssetKind, dependencies: &[&str], text: Option<&str>) -> AssetInfo {
        AssetInfo {
            path: path.into(),
            kind,
            dependencies: dependencies.iter().map(|d| d.to_string()).collect(),
            text: text.map(str::to_owned),
        }
    }

    fn demo() -> ReferenceIndex {
        ReferenceIndex::build(IndexInput {
            assets: vec![
                asset("levels/main.scn.ron", AssetKind::Scene, &[], Some(r#"(script: "ai/hunter.ox", model: "props/rock.glb#Scene0")"#)),
                asset("ai/hunter.ox", AssetKind::Script, &[], Some("use ai.common.{Helper}\ncomponent Hunter {}")),
                asset("ai/common.ox", AssetKind::Script, &[], Some("pub fn helper() {}")),
                asset("props/rock.glb", AssetKind::Gltf, &["props/rock.png"], None),
                asset("props/rock.png", AssetKind::Texture, &[], None),
            ],
            code: vec![("src/hunter.rs".into(), r#"const S: &str = include_str!("../Content/ai/hunter.ox"); "missing/thing.ox""#.into())],
            start_level: Some("levels/main.scn.ron".into()),
            entities: vec![(7, "Hunter".into(), vec!["ai/hunter.ox".into(), "not/an/asset.png".into()])],
        })
    }

    #[test]
    fn collects_every_kind_of_reference() {
        let index = demo();
        let hunter = RefNode::asset("ai/hunter.ox");
        let users: Vec<_> = index.used_by(&hunter).cloned().collect();
        assert_eq!(
            users,
            [
                RefNode::asset("levels/main.scn.ron"),
                RefNode::Code { path: "src/hunter.rs".into() },
                RefNode::Entity { id: 7, name: "Hunter".into() },
            ]
        );
        assert_eq!(index.uses(&hunter).cloned().collect::<Vec<_>>(), [RefNode::asset("ai/common.ox")]);
        assert_eq!(index.uses(&RefNode::Project).cloned().collect::<Vec<_>>(), [RefNode::asset("levels/main.scn.ron")]);
        assert_eq!(index.uses(&RefNode::asset("props/rock.glb")).cloned().collect::<Vec<_>>(), [RefNode::asset("props/rock.png")]);
        // Solo gli asset che esistono.
        assert_eq!(index.uses(&RefNode::Entity { id: 7, name: "Hunter".into() }).count(), 1);
    }

    #[test]
    fn places_users_left_and_dependencies_right() {
        let index = demo();
        let options = GraphOptions { referencers: 2, dependencies: 2, ..Default::default() };
        let graph = index.neighborhood(&RefNode::asset("ai/hunter.ox"), &options);
        let column = |node: RefNode| graph.nodes.iter().find(|placed| placed.node == node).map(|placed| placed.column);
        assert_eq!(column(RefNode::asset("ai/hunter.ox")), Some(0));
        assert_eq!(column(RefNode::asset("ai/common.ox")), Some(1));
        assert_eq!(column(RefNode::asset("levels/main.scn.ron")), Some(-1));
        assert_eq!(column(RefNode::Project), Some(-2));
        // Ogni freccia va da sinistra a destra.
        for &(from, to) in &graph.edges {
            assert!(graph.nodes[from].column < graph.nodes[to].column);
        }
        assert!(graph.edges.iter().any(|&(from, to)| graph.nodes[from].node == RefNode::Project && graph.nodes[to].column == -1));
        // Senza codice e livello restano solo gli asset.
        let only_assets = index.neighborhood(&RefNode::asset("ai/hunter.ox"), &GraphOptions { level: false, code: false, ..options });
        assert!(only_assets.nodes.iter().all(|placed| matches!(placed.node, RefNode::Asset { .. })));
    }

    #[test]
    fn caps_crowded_columns() {
        let assets = (0..10).map(|i| asset(&format!("t/{i}.png"), AssetKind::Texture, &[], None)).chain([asset(
            "m.glb",
            AssetKind::Gltf,
            &(0..10).map(|i| format!("t/{i}.png")).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>(),
            None,
        )]);
        let index = ReferenceIndex::build(IndexInput { assets: assets.collect(), ..Default::default() });
        let graph = index.neighborhood(&RefNode::asset("m.glb"), &GraphOptions { per_column: 4, ..Default::default() });
        assert_eq!(graph.nodes.len(), 5);
        assert_eq!(graph.hidden.get(&1), Some(&6));
    }

    #[test]
    fn reads_script_imports() {
        assert_eq!(script_uses("use ai.common.{A, B}\n  use util.math.Vec\nlet x = 1"), ["ai.common", "util.math.Vec"]);
        let modules = script_modules(["scripts/util/math.ox", "ai/common.ox"].into_iter());
        assert_eq!(resolve_module(&modules, "util.math.Vec").map(String::as_str), Some("scripts/util/math.ox"));
        assert_eq!(resolve_module(&modules, "ai.common").map(String::as_str), Some("ai/common.ox"));
    }
}
