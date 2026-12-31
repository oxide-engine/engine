//! The reference graph for the Reference Viewer: who uses whom among the
//! Content assets, the game's Rust code, the entities of the open level and
//! the project settings.
//!
//! - **Asset → asset**: the database dependencies (glTF, materials, animation
//!   graphs...) plus the quoted paths in the asset texts
//!   (scenes, materials, effects, UI) and the `use`s of the Tarsia scripts.
//! - **Code → asset**: the quoted paths in the game's `.rs` files
//!   (`"ai/hunter.ox"`, `include_str!("../Content/ui/hud.oxui")`).
//! - **Entity → asset**: what each entity of the level uses, asked of the
//!   game (`oxide.level.assets`): models, materials, the script of a
//!   `TarsiaScript`.
//! - **Project → level**: the start level of the project file.
//!
//! Arrows always go from the user to the used: in the graph the user is on the
//! left, the used on the right. No GPUI here: the panel is in
//! `panels::reference_viewer`.

use oxide_project::AssetKind;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// A node of the graph.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RefNode {
    /// A Content asset (path relative to `Content/`).
    Asset { path: String },
    /// A game code file (relative to the game folder).
    Code { path: String },
    /// An entity of the open level.
    Entity { id: u64, name: String },
    /// The project settings (the `.oxideprj` file).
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

/// An asset as the index sees it.
pub struct AssetInfo {
    pub path: String,
    pub kind: AssetKind,
    /// The dependencies known to the database (paths).
    pub dependencies: Vec<String>,
    /// The text, for assets that name other assets in their text.
    pub text: Option<String>,
}

/// Everything the index is built from.
#[derive(Default)]
pub struct IndexInput {
    pub assets: Vec<AssetInfo>,
    /// The game code files: (relative path, text).
    pub code: Vec<(String, String)>,
    pub start_level: Option<String>,
    /// The entities of the level: (id, name, assets used as Content paths).
    pub entities: Vec<(u64, String, Vec<String>)>,
    /// The actors declared in the game's code: (name, code file).
    pub actors: Vec<(String, String)>,
    /// The instances of those in the level: (id, name, actor).
    pub instances: Vec<(u64, String, String)>,
}

/// All the references of the project, in both directions.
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
        let actors: Vec<&str> = input.assets.iter().filter(|asset| asset.kind == AssetKind::Actor).map(|asset| asset.path.as_str()).collect();
        for asset in &input.assets {
            let from = RefNode::asset(&asset.path);
            for dependency in &asset.dependencies {
                index.link(&from, dependency);
            }
            let Some(text) = &asset.text else { continue };
            for quoted in quoted_paths(text) {
                index.link(&from, &quoted);
            }
            if matches!(asset.kind, AssetKind::Scene | AssetKind::Actor) {
                // `actor: "Turret"`, as the levels and the actors write it.
                for named in text.split("actor:").skip(1).filter_map(|rest| rest.trim_start().strip_prefix('"')?.split('"').next()) {
                    index.link_code(&from, named, &input.actors);
                }
            }
            if asset.kind == AssetKind::Script {
                for module in script_uses(text) {
                    if let Some(path) = resolve_module(&modules, &module) {
                        index.link(&from, path);
                    }
                }
                // `spawn Orc`: the actor whose file has that name.
                for name in oxide_tarsia::project::spawned_in(text).unwrap_or_default() {
                    if let [actor] = oxide_tarsia::actors::named(&name, actors.iter().copied())[..] {
                        index.link(&from, actor);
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
        for (id, name, actor) in &input.instances {
            index.link_code(&RefNode::Entity { id: *id, name: name.clone() }, actor, &input.actors);
        }
        index
    }

    /// `from` uses the actor called `actor`, if the game's code declares it.
    fn link_code(&mut self, from: &RefNode, actor: &str, declared: &[(String, String)]) {
        let Some((_, file)) = declared.iter().find(|(name, _)| name == actor) else { return };
        let to = RefNode::Code { path: file.clone() };
        self.uses.entry(from.clone()).or_default().insert(to.clone());
        self.used_by.entry(to).or_default().insert(from.clone());
    }

    /// `from` uses the asset `path`, if it exists and is another one.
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

    /// The nodes around `focus`: who uses it (on the left, up to
    /// `referencers` steps) and what it uses (on the right, up to `dependencies`).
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

    /// Every column in order of closeness to the nodes of the innermost column
    /// (barycenter), so the arrows cross little.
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

    /// First the level and its scripts, then the other assets by type, then the
    /// code; by name when equal.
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
        Script | AiQuery => 1,
        Actor | ProceduralGraph => 1,
        AddonDocument => 5,
        Gltf => 2,
        Material | MaterialInstance | MaterialFunction => 3,
        Texture | HdrTexture => 4,
        AnimGraph => 5,
        Effect | VectorField | Splat => 6,
        Audio | AudioMixer => 7,
        Ui | UiTheme | Font | Locale => 8,
        Terrain | WeatherPreset | Climate => 9,
        Shader => 10,
        Buffer => 11,
    }
}

/// How many steps and what to show.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphOptions {
    pub referencers: usize,
    pub dependencies: usize,
    /// Game code and project settings.
    pub code: bool,
    /// Entities of the open level.
    pub level: bool,
    /// Nodes at most per column: the others are counted.
    pub per_column: usize,
}

impl Default for GraphOptions {
    fn default() -> Self {
        Self { referencers: 1, dependencies: 1, code: true, level: true, per_column: 40 }
    }
}

/// The piece of graph to draw.
#[derive(Debug, Default)]
pub struct RefGraph {
    pub nodes: Vec<PlacedNode>,
    /// (user, used), indices into `nodes`.
    pub edges: Vec<(usize, usize)>,
    /// Nodes not shown per column (beyond `per_column`).
    pub hidden: BTreeMap<i32, usize>,
}

#[derive(Debug, Clone)]
pub struct PlacedNode {
    pub node: RefNode,
    /// 0 is the node in the center; negative the users, positive what it uses.
    pub column: i32,
    pub row: usize,
    /// How many nodes its column has.
    pub rows: usize,
}

/// The short name of a node.
pub fn title(node: &RefNode) -> String {
    match node {
        RefNode::Asset { path } | RefNode::Code { path } => path.rsplit('/').next().unwrap_or(path).to_owned(),
        RefNode::Entity { name, .. } => name.clone(),
        RefNode::Project => "Project Settings".to_owned(),
    }
}

/// The quoted paths in a text, without the part after `#`. A
/// path inside `Content/` (`include_str!("../Content/ai/hunter.ox")`)
/// becomes relative to the Content.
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

/// The modules a script imports: `use ai.common.{Helper}` → `ai.common`.
/// Without braces (`use ai.common.Helper`) the last piece may be the imported
/// name: [`resolve_module`] sorts it out.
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

/// Module name → script path (`ai/hunter.ox` is `ai.hunter`; the
/// `scripts.` prefix can be omitted, as in the compiler).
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
            ..Default::default()
        })
    }

    /// An actor declared in code is used by the levels, the actors and the objects that name it.
    #[test]
    fn actors_in_code_are_their_file() {
        let index = ReferenceIndex::build(IndexInput {
            assets: vec![
                asset("levels/main.scn.ron", AssetKind::Scene, &[], Some(r#"(actor: "Turret", changes: [])"#)),
                asset("props/tower.oxactor", AssetKind::Actor, &[], Some(r#"(actor:"Turret") (actor: "Door")"#)),
            ],
            actors: vec![("Turret".into(), "src/turret.rs".into())],
            instances: vec![(3, "Turret 2".into(), "Turret".into()), (4, "Door".into(), "Door".into())],
            ..Default::default()
        });
        let users: Vec<_> = index.used_by(&RefNode::Code { path: "src/turret.rs".into() }).cloned().collect();
        assert_eq!(users, [RefNode::asset("levels/main.scn.ron"), RefNode::asset("props/tower.oxactor"), RefNode::Entity { id: 3, name: "Turret 2".into() }]);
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
        // Only the assets that exist.
        assert_eq!(index.uses(&RefNode::Entity { id: 7, name: "Hunter".into() }).count(), 1);
    }

    #[test]
    fn a_script_uses_the_actors_it_spawns() {
        let source = "component Den { initial state S { spawn Orc { speed: 3 } spawn Lamp spawn \"b/lamp.oxactor\" } }";
        let actor = |path: &str| asset(path, AssetKind::Actor, &[], None);
        let assets = vec![asset("den.ox", AssetKind::Script, &[], Some(source)), actor("enemies/orc.oxactor"), actor("a/lamp.oxactor"), actor("b/lamp.oxactor")];
        let index = ReferenceIndex::build(IndexInput { assets, ..Default::default() });
        // Two files are called lamp: only the one written by its path is used.
        let used: Vec<_> = index.uses(&RefNode::asset("den.ox")).cloned().collect();
        assert_eq!(used, [RefNode::asset("b/lamp.oxactor"), RefNode::asset("enemies/orc.oxactor")]);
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
        // Every arrow goes from left to right.
        for &(from, to) in &graph.edges {
            assert!(graph.nodes[from].column < graph.nodes[to].column);
        }
        assert!(graph.edges.iter().any(|&(from, to)| graph.nodes[from].node == RefNode::Project && graph.nodes[to].column == -1));
        // Without code and level only the assets remain.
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
