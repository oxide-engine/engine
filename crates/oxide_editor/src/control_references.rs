//! Control API of the Reference Viewer: open it on an asset or an entity and
//! read the graph it shows.

use crate::panels::Panels;
use crate::project::ProjectState;
use crate::references::{GraphOptions, RefNode, title};
use crate::session::Session;
use crate::workspace::Workspace;
use anyhow::{Context as _, Result, bail};
use gpui::App;
use oxide_protocol::editor_control::methods;
use serde_json::{Value, json};

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Value>> {
    match method {
        methods::REFERENCES_SHOW => Some(show(params, cx)),
        methods::REFERENCES_STATE => Some(state(cx)),
        _ => None,
    }
}

fn show(params: &Value, cx: &mut App) -> Result<Value> {
    Workspace::try_global(cx).context("no project is open")?;
    let node = if let Some(path) = params.get("path").and_then(Value::as_str) {
        let state = ProjectState::global(cx).read(cx);
        let open = state.current.as_ref().context("no project is open")?;
        open.record(path).with_context(|| format!("no asset `{path}`"))?;
        RefNode::asset(path)
    } else if let Some(id) = params.get("entity").and_then(Value::as_u64) {
        let session = Session::global(cx).read(cx);
        let row = session.entities.iter().find(|row| row.id == id).with_context(|| format!("no entity {id}"))?;
        RefNode::Entity { id, name: row.name.clone().unwrap_or_else(|| crate::brp::entity_label(id)) }
    } else {
        bail!("give `path` (an asset) or `entity` (an entity id)");
    };
    let panel = cx.global::<Panels>().reference_viewer.clone();
    let mut options = panel.read(cx).options().clone();
    let steps = |name: &str, current: usize| params.get(name).and_then(Value::as_u64).map_or(current, |value| (value as usize).clamp(1, 6));
    options.referencers = steps("referencers", options.referencers);
    options.dependencies = steps("dependencies", options.dependencies);
    if let Some(level) = params.get("level").and_then(Value::as_bool) {
        options.level = level;
    }
    if let Some(code) = params.get("code").and_then(Value::as_bool) {
        options.code = code;
    }
    panel.update(cx, |panel, cx| panel.set_options(options, cx));
    crate::panels::reference_viewer::show_references(node.clone(), cx);
    Ok(json!({ "focus": node }))
}

fn state(cx: &mut App) -> Result<Value> {
    Workspace::try_global(cx).context("no project is open")?;
    let panel = cx.global::<Panels>().reference_viewer.clone();
    panel.update(cx, |panel, _| {
        let options = panel.options().clone();
        let focus = panel.current().cloned();
        let building = panel.is_building();
        let graph = panel.graph();
        let index = panel.index().cloned();
        let nodes: Vec<Value> = graph
            .iter()
            .flat_map(|graph| graph.nodes.iter())
            .map(|placed| {
                let kind = placed.node.asset_path().and_then(|path| index.as_ref().and_then(|index| index.kind(path)));
                json!({
                    "node": placed.node,
                    "title": title(&placed.node),
                    "kind": kind.map(crate::project::kind_key),
                    "column": placed.column,
                    "row": placed.row,
                })
            })
            .collect();
        let edges: Vec<Value> = graph.iter().flat_map(|graph| graph.edges.iter()).map(|(from, to)| json!([from, to])).collect();
        let hidden: Value = graph.as_ref().map_or(json!({}), |graph| json!(graph.hidden.iter().map(|(column, count)| (column.to_string(), count)).collect::<std::collections::BTreeMap<_, _>>()));
        Ok(json!({
            "focus": focus,
            "building": building,
            "options": options_json(&options),
            "nodes": nodes,
            "edges": edges,
            "hidden": hidden,
        }))
    })
}

fn options_json(options: &GraphOptions) -> Value {
    json!({
        "referencers": options.referencers,
        "dependencies": options.dependencies,
        "level": options.level,
        "code": options.code,
    })
}
