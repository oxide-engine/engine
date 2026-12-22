//! `mesh.collision.*` of the control API: what a model collides with.

use crate::model_collision;
use crate::model_options::ModelChange;
use anyhow::{Context as _, Result, bail};
use gpui::App;
use oxide_project::collision::{AddedShape, SimpleShape};
use oxide_protocol::editor_control::methods;
use serde_json::{Value, json};

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Value>> {
    Some(match method {
        methods::MESH_COLLISION_GET => path(params).and_then(|path| model_collision::to_json(path, cx)),
        methods::MESH_COLLISION_SET => set(params, cx),
        methods::MESH_COLLISION_ADD => add(params, cx),
        methods::MESH_COLLISION_REMOVE => remove(params, cx),
        methods::MESH_COLLISION_REGENERATE => regenerate(params, cx),
        methods::MESH_COLLISION_VIEW => view(params, cx),
        _ => return None,
    })
}

fn path(params: &Value) -> Result<&str> {
    params.get("path").and_then(Value::as_str).context("path required: a model of the Content folder")
}

/// The mode and the number of pieces, and nothing else.
fn collision_change(params: &Value) -> Result<ModelChange> {
    let change = ModelChange::from_json(params)?;
    Ok(ModelChange { collision: change.collision, max_hulls: change.max_hulls, ..Default::default() })
}

fn set(params: &Value, cx: &mut App) -> Result<Value> {
    let path = path(params)?;
    let change = collision_change(params)?;
    if change.is_empty() {
        bail!("nothing to set: collision or max_hulls");
    }
    model_collision::change(path, cx, |settings, _| {
        change.apply(settings);
        Ok(())
    })?;
    model_collision::to_json(path, cx)
}

fn add(params: &Value, cx: &mut App) -> Result<Value> {
    let path = path(params)?;
    let key = params.get("shape").and_then(Value::as_str).context("shape required: box, sphere or capsule")?;
    let shape = SimpleShape::from_key(key).with_context(|| format!("unknown shape {key:?}: box, sphere, capsule"))?;
    let vector = |key: &str| -> Result<Option<[f32; 3]>> {
        let Some(value) = params.get(key).filter(|value| !value.is_null()) else { return Ok(None) };
        let vector: [f32; 3] = serde_json::from_value(value.clone()).with_context(|| format!("{key}: [x, y, z]"))?;
        anyhow::ensure!(vector.iter().all(|value| value.is_finite()), "{key}: three numbers");
        Ok(Some(vector))
    };
    let size = vector("size")?;
    if size.is_some_and(|size| size.iter().any(|side| *side <= 0.)) {
        bail!("size: three lengths above zero, in metres");
    }
    let added = AddedShape {
        name: params.get("name").and_then(Value::as_str).unwrap_or_default().trim().to_owned(),
        shape,
        position: vector("position")?,
        rotation: vector("rotation")?,
        size,
    };
    let name = model_collision::change(path, cx, |settings, made| model_collision::add(settings, added, made))?;
    let mut answer = model_collision::to_json(path, cx)?;
    answer["name"] = json!(name);
    Ok(answer)
}

fn remove(params: &Value, cx: &mut App) -> Result<Value> {
    let path = path(params)?;
    let names: Vec<String> = match (params.get("name"), params.get("names")) {
        (Some(Value::String(name)), None) => vec![name.clone()],
        (None, Some(names)) => serde_json::from_value(names.clone()).context("names: a list of names")?,
        _ => bail!("name or names required: mesh.collision.get lists them"),
    };
    model_collision::change(path, cx, |settings, made| names.iter().try_for_each(|name| model_collision::remove(settings, name, made)))?;
    model_collision::to_json(path, cx)
}

fn regenerate(params: &Value, cx: &mut App) -> Result<Value> {
    let path = path(params)?;
    let change = collision_change(params)?;
    model_collision::change(path, cx, |settings, _| {
        model_collision::regenerate(settings, &change);
        Ok(())
    })?;
    model_collision::to_json(path, cx)
}

fn view(params: &Value, cx: &mut App) -> Result<Value> {
    if let Some(path) = params.get("path").and_then(Value::as_str) {
        // An error here if it is not a model.
        model_collision::to_json(path, cx)?;
        crate::asset_actions::open_asset(path, cx);
    }
    if let Some(show) = params.get("show") {
        crate::model_viewer::show_collision(show.as_bool().context("show: true or false")?, cx);
    }
    Ok(json!({ "shown": crate::model_viewer::collision_shown(cx) }))
}
